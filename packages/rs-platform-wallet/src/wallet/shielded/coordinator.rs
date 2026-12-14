//! Network-scoped shielded coordinator.
//!
//! The Orchard commitment tree is chain-wide: every wallet and
//! every account on the same network sees the same `cmx` stream
//! in the same order, backs the same frontier, and shares the
//! same anchor set. The current per-`PlatformWallet` shielded
//! shape (each wallet owning its own [`ShieldedWallet`] and its
//! own [`FileBackedShieldedStore`] handle) duplicates the
//! fetch + trial-decrypt + tree-append work N times for N
//! wallets, and opens N concurrent SQLite handles into a single
//! `shielded_tree_<network>.sqlite` file.
//!
//! [`NetworkShieldedCoordinator`] is the single object that owns
//! everything chain-wide about shielded sync — the SQLite-backed
//! commitment tree, the per-`SubwalletId` notes/sync state, the
//! flat registry of every bound account's **viewing keys** (no
//! spend authority), the caught-up cooldown stamp, and the
//! persister handle. One instance per [`PlatformWalletManager`];
//! lazily constructed on the first `bind_shielded` call so
//! networks where no wallet uses shielded never open a SQLite
//! file.
//!
//! Privilege separation: the coordinator's account registry
//! holds [`AccountViewingKeys`] only — FVK / IVK / OVK / default
//! address. The `SpendAuthorizingKey` lives only on the
//! per-wallet side (in [`OrchardKeySet`]) and is passed into the
//! coordinator's spend methods at call time, never stored at
//! coordinator scope.
//!
//! # Status (Phase 2b)
//!
//! - **Phase 0** (landed): type skeleton + viewing-key split.
//! - **Phase 1** (landed): the coordinator owns the single
//!   `Arc<RwLock<FileBackedShieldedStore>>` for the network;
//!   every `PlatformWallet::bind_shielded` reuses it.
//! - **Phase 2a** (landed): the coordinator owns the
//!   network-wide caught-up cooldown and the
//!   [`sync`](NetworkShieldedCoordinator::sync) entry point that
//!   `ShieldedSyncManager::sync_now` routes through.
//! - **Phase 2b** (this module): the coordinator drives sync
//!   itself via [`sync_notes_across`] — a single network-wide
//!   SDK fetch + multi-IVK trial-decrypt against the union of
//!   every registered subwallet, collapsing N per-wallet SDK
//!   calls per pass to 1. The consolidated changeset is split
//!   per-`WalletId` and queued through each registered
//!   [`WalletPersister`].
//! - **Phase 4** (later): delete `ShieldedWallet`, flatten
//!   `PlatformWallet`'s shielded surface, and have the
//!   coordinator own the spend path too (accepting an
//!   `OrchardKeySet` at call time for the ASK).
//!
//! [`sync_notes_across`]: super::sync::sync_notes_across

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::Arc;

use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::changeset::merge::Merge;

/// Callback fired once per chunk during a coordinator sync pass —
/// the **"downloaded"** progress signal.
/// Arguments: `(cumulative_scanned, latest_block_height)`. Forwarded
/// straight from the SDK stream's per-chunk download completion.
pub type ShieldedProgressCallback = Arc<dyn Fn(u64, u64) + Send + Sync>;

/// Callback fired as commitments are committed to the coordinator's
/// local Merkle tree — the **"checked / committed-to-tree"** progress
/// signal, distinct from [`ShieldedProgressCallback`] (network
/// download). Fired once per appended batch during the interleaved
/// stream consume in [`sync_notes_across`].
///
/// Arguments: `(cumulative_leaves_committed, total_leaves_target)`.
/// `total_leaves_target` is the on-chain MMR leaf count fetched once at
/// the start of the pass; it is `0` when that progress-only RPC failed,
/// which the UI should treat as an indeterminate total.
///
/// [`sync_notes_across`]: super::sync::sync_notes_across
pub type ShieldedTreeProgressCallback = Arc<dyn Fn(u64, u64) + Send + Sync>;
use std::time::Instant;

use tokio::sync::{watch, RwLock};

use super::activity::ShieldedActivityStatus;
use super::activity_recorder::{
    changeset_for_entry, identity_redrive_output_cmxs, with_status, IdentityRecoveryError,
};
use super::anchor_cache::RecordedAnchorCache;
use super::balance::{
    ShieldedBalanceSource, ShieldedLocalBalanceSnapshot, ShieldedLocalBalanceState,
};
use super::file_store::{raise_balance_change, BalanceChangeSignal, FileBackedShieldedStore};
use super::keys::AccountViewingKeys;
use super::store::{
    IdentityDebitRecoveryRecord, IdentityDebitRecoveryStatus, PrivatePaymentRecord, ShieldedStore,
    StalePendingSpend, SubwalletId,
};
use super::sync::{EpochWatch, NoteSyncOutcome, StoreEpoch};
use super::tips::is_shielded_identity_account;
use super::token_pool::{ShieldedTokenPoolBalance, ShieldedTokenPoolWatch, TokenPoolConnection};
use super::CAUGHT_UP_COOLDOWN;
use crate::changeset::{PlatformWalletChangeSet, PlatformWalletPersistence, ShieldedChangeSet};
use crate::error::PlatformWalletError;
use crate::manager::shielded_sync::{ShieldedSyncPassSummary, WalletShieldedOutcome};
use crate::manager::COORDINATOR_DRAIN_BUDGET;
use crate::wallet::identity::network::dashpay_contract;
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::WalletId;
use dash_sdk::platform::dashpay::PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME;
use dash_sdk::platform::private_document_scan::MAX_CONCURRENT_PRIVATE_DOCUMENT_PAGE_FETCHES;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::TokenContractPosition;
use dpp::prelude::Identifier;
use dpp::serialization::PlatformDeserializableTrusted;
use dpp::state_transition::shield_from_identity_transition::accessors::ShieldFromIdentityTransitionAccessorsV0;
use dpp::state_transition::StateTransition;
use dpp::tokens::calculate_token_id;
use dpp::version::PlatformVersion;
use futures::StreamExt;

/// Network-scoped shielded coordinator.
///
/// See module docs for the architectural rationale.
///
/// As of Phase 2b, the coordinator owns the entire sync path
/// for the network: a single SDK fetch + multi-IVK
/// trial-decrypt against the union of every registered
/// subwallet, with the consolidated changeset split per-`WalletId`
/// and queued through each registered persister.
pub struct NetworkShieldedCoordinator {
    /// Dash Platform SDK handle. The coordinator runs the note
    /// scan (which also detects spends) and broadcast against this
    /// SDK on behalf of every bound wallet.
    sdk: Arc<dash_sdk::Sdk>,

    /// Network this coordinator operates on. Pinned at
    /// construction and never mutated — networks each get their
    /// own coordinator instance.
    network: dashcore::Network,

    /// On-disk path to `shielded_tree_<network>.sqlite`. Stored so
    /// subsequent `configure_shielded` calls on the same manager
    /// can fail loudly if a caller passes a mismatched path
    /// (design-doc choice (c): explicit error rather than
    /// silently honor first or silently honor second).
    db_path: PathBuf,

    /// The single SQLite handle into `shielded_tree_<network>.sqlite`.
    /// Both the commitment tree (frontier, checkpoints, marked
    /// auth paths) and the per-[`SubwalletId`] notes / sync
    /// watermarks / nullifier checkpoints live here.
    ///
    /// Every wallet and every account on this network shares
    /// this `Arc<RwLock<_>>` — the single-handle property is
    /// what closes the SQLite-WAL contention and the
    /// delete-while-open race the prior architecture had.
    store: Arc<RwLock<FileBackedShieldedStore>>,

    /// Most recently fetched Platform recorded-anchor set, reused by the
    /// spend path while fresh so a send can skip that round trip. Filled by
    /// a send's fetch when it read the tree size first (not while a writer,
    /// such as a sync's append or commit, holds the store), and by the
    /// stranded-reservation release pass. A set
    /// helps only until the next sync appends to the tree. See
    /// [`RecordedAnchorCache`].
    anchor_cache: RecordedAnchorCache,

    /// Flat registry of every bound `(walletId, accountIndex)`
    /// pair's viewing keys, populated by
    /// [`register_wallet`](Self::register_wallet). The sync loop
    /// iterates this map once per pass to enumerate every IVK
    /// across every wallet, then trial-decrypts each fetched
    /// note against the union.
    ///
    /// Viewing-grade only: no [`SpendAuthorizingKey`] is ever
    /// stored at coordinator scope. Spend operations re-attach
    /// the ASK by accepting an [`OrchardKeySet`] parameter from
    /// the per-wallet caller.
    accounts: Arc<RwLock<BTreeMap<SubwalletId, AccountViewingKeys>>>,

    /// Per-wallet persister handles, populated by
    /// [`register_wallet`](Self::register_wallet) alongside the
    /// account registry. The Phase-2b sync builds a single
    /// consolidated [`ShieldedChangeSet`] spanning every
    /// touched subwallet, then
    /// [`ShieldedChangeSet::split_by_wallet_id`] fans it back
    /// out so each per-wallet `WalletPersister.store(...)` only
    /// sees its own `wallet_id`'s deltas. (The wire format
    /// requires this — `WalletPersister` is wallet-scoped and
    /// `inner.store(wallet_id, ...)` always passes its bound
    /// wallet_id to the durable layer.)
    persisters: Arc<RwLock<BTreeMap<WalletId, WalletPersister>>>,

    /// Timestamp of the last sync pass that observed no new
    /// commitments or newly-spent nullifiers — the caught-up
    /// cooldown stamp moves from per-`ShieldedWallet` scope to
    /// per-coordinator scope, so the cooldown applies once per
    /// network instead of once per wallet. Cleared on any
    /// activity; bypassed by `force` syncs.
    last_caught_up_at: std::sync::Mutex<Option<Instant>>,

    /// The journal records, by wallet and entry commitment, whose entry an
    /// expiry read found in DashPay's private store
    /// ([`Self::discharge_expired_private_payments`]): their payments
    /// executed, so they are no candidates for expiry and no later pass reads
    /// the store again for them. Each record stays, holding its pair, until a
    /// private sync reads its entry back and records the request, which
    /// discharges it; then it leaves this set too. In memory only: a restart
    /// reads the store for it once more.
    landed_private_payments: std::sync::Mutex<BTreeSet<(WalletId, [u8; 32])>>,

    /// Optional progress callback fired once per chunk inside
    /// `sync_shielded_notes`. Lets the manager translate chunk-level
    /// progress into `PlatformEventHandler::on_shielded_sync_progress`
    /// events without sync_notes_across knowing about the event
    /// manager. Installed by the manager via
    /// [`install_progress_handler`](Self::install_progress_handler);
    /// `None` (default) disables progress reporting (the test path).
    ///
    /// `std::sync::Mutex` rather than `ArcSwap` because `arc_swap`
    /// requires `T: Sized` and we need to hold a `dyn Fn`. The lock
    /// is taken once per sync pass to read the snapshot — no hot-path
    /// contention.
    progress_handler: std::sync::Mutex<Option<ShieldedProgressCallback>>,

    /// Optional tree-progress callback fired as commitments are
    /// committed to the local Merkle tree during the interleaved sync
    /// (the "checked" signal, distinct from `progress_handler`'s
    /// "downloaded" signal). Installed by the manager via
    /// [`install_tree_progress_handler`](Self::install_tree_progress_handler);
    /// `None` (default) disables tree-progress reporting.
    ///
    /// Same `std::sync::Mutex` rationale as `progress_handler`.
    tree_progress_handler: std::sync::Mutex<Option<ShieldedTreeProgressCallback>>,

    /// Serializes every shielded lifecycle TRANSACTION on this
    /// coordinator: a wallet's whole bind install (see
    /// [`ShieldedAdmission::begin_install`]),
    /// [`unregister_wallet`](Self::unregister_wallet), and
    /// a [Clear](Self::clear_admitted).
    ///
    /// Two properties depend on it.
    ///
    /// *Registry atomicity.* `accounts` / `persisters` sit behind
    /// separate `RwLock`s (readers like `sync()` take them
    /// independently), so without this outer mutex a concurrent
    /// register + unregister could interleave as *insert persister →
    /// remove accounts → insert accounts → remove persister*, leaving
    /// visible accounts with no persister — a state in which `sync()`
    /// silently drops that wallet's changeset. With the mutex, the
    /// only accounts-without-persister window a `sync()` pass can
    /// observe is a wallet being genuinely removed mid-pass, where
    /// dropping its changeset is the intended outcome.
    ///
    /// *Install atomicity.* A bind is not one map write but a
    /// sequence — compare the incoming registration, replace it,
    /// restore the host snapshot, commit the hydration flag — and each
    /// step reads state the previous one established. Serializing only
    /// the individual steps would let two binds of the same wallet
    /// commit their registrations in the opposite order to their
    /// key-slot writes (leaving the coordinator decrypting under one
    /// key while addresses and spends use another), and would let an
    /// `unregister_wallet` / `clear` purge state between a restore's
    /// registration check and its store write (repopulating a purged
    /// wallet and re-arming its hydration flag). Holding the mutex
    /// across the whole transaction is what makes "the registration a
    /// restore commits against is the one it checked" hold.
    ///
    /// Lock order is `lifecycle` → `store`; nothing takes them the
    /// other way round.
    lifecycle: tokio::sync::Mutex<()>,

    /// What tells a Clear that a shielded operation a caller started is in
    /// flight, so the Clear is refused at once instead of waiting for it.
    ///
    /// Shared: such an operation, for as long as it holds its admission
    /// ([`admit_operation`](Self::admit_operation)): a bind, an account add,
    /// a spend from the pool, a shield, a tip address preparation.
    /// Exclusive, taken without waiting: a Clear
    /// ([`try_admit_clear`](Self::try_admit_clear)), from before the manager
    /// stops the sync loop until the wipe has returned, so an operation that
    /// arrives meanwhile waits here for the Clear.
    ///
    /// Not held by what a Clear waits out instead, within its budget: a sync
    /// pass, a balance read, a private payment restoration, a wallet
    /// removal, a funding's two short admissions. Those take the
    /// [admission](Self::admit) alone.
    operation_admission: RwLock<()>,

    /// Whether a Clear holds the exclusive side of `operation_admission`
    /// ([`ShieldedClearAdmission`] sets and resets it). Read by
    /// [`clear_in_progress`](Self::clear_in_progress), which must not take
    /// the admission to ask: a shared permit held for an instant would
    /// refuse a Clear requested in that instant.
    clear_admission_held: AtomicBool,

    /// Wallets whose per-subwallet store state has been successfully
    /// hydrated from the host's persisted snapshot this session
    /// (`restore_for_wallet` completed without error after the
    /// wallet's current registration was installed). A matching
    /// registration alone does NOT imply hydration: the first bind
    /// registers before restoring, and a transient persister
    /// load/restore failure leaves the store unhydrated — without
    /// this flag a later re-bind would see matching keys, take the
    /// idempotent fast path, and silently skip the restore that could
    /// now succeed, leaving notes and the watermark absent until a
    /// full rescan or restart. Cleared on unregister / clear, and
    /// whenever a re-bind replaces the registration with a different
    /// account set.
    hydrated: RwLock<std::collections::BTreeSet<WalletId>>,

    /// Wallets registered since the last Clear, whatever that Clear's
    /// outcome ([`is_wallet_registered`](Self::is_wallet_registered)).
    ///
    /// Not the `persisters` map: a Clear whose store reset failed keeps the
    /// registries, so sync goes on for wallets the host still holds rows
    /// for, yet it may have reset the tree under their notes. A payment
    /// needs a bind made after it, as after a Clear that succeeded.
    bound_since_clear: RwLock<BTreeSet<WalletId>>,

    /// The identity accounts each wallet has had registered, as the store
    /// keeps them durably ([`FileBackedShieldedStore::keep_identity_accounts`]):
    /// the copy a bind reads, so it takes no store lock for it.
    ///
    /// A bind adds them to the accounts it registers
    /// ([`kept_identity_accounts`](Self::kept_identity_accounts)). The
    /// host's viewing key rows record the same accounts until a Clear wipes
    /// them; this record is what then keeps the account of an identity
    /// removed from the device scanning, in this process or the next. A
    /// Clear keeps it, and a removal of the wallet drops it.
    identity_accounts: RwLock<BTreeMap<WalletId, BTreeSet<u32>>>,

    /// The wallets removed from this coordinator in this process and not
    /// registered again since.
    ///
    /// A removal drops the wallet's kept identity accounts here, and the
    /// host deletes the wallet's rows only after the removal has returned.
    /// A Clear that reads the host in between still finds the viewing key
    /// rows, and would keep the removed wallet's accounts again
    /// ([`host_identity_accounts`](Self::host_identity_accounts)), so it
    /// leaves these wallets out. In memory only: the next process finds the
    /// rows gone.
    removed_wallets: std::sync::Mutex<BTreeSet<WalletId>>,

    /// The shielded admission: the one shared/exclusive lock every durable
    /// shielded mutation and a [Clear](Self::clear_admitted) agree on. See
    /// [`admit`](Self::admit) for the protocol.
    ///
    /// Shared ([`ShieldedAdmission`]): a bind (host snapshot load,
    /// viewing-key persistence, install, private payment restoration), an
    /// account add, a spend from its note selection to its last store and
    /// host write, a sync pass, an identity-debit abandonment, a private
    /// payment restoration from its journal read to its last write.
    /// Shared, never refused ([`admit_removal`](Self::admit_removal)): a
    /// wallet removal, across its detach and unregister.
    /// Exclusive: Clear, across the Rust reset, the host wipe and the epoch
    /// bump. So a Clear cannot land inside any of those spans, and none can
    /// start until Clear, host wipe included, has finished: no snapshot
    /// loaded before a Clear and no viewing-key write begun before it
    /// completes after the wipe. A Clear waits here, within its budget, only
    /// for the spans that are not a caller's operation; one of those refuses
    /// the Clear before it gets here (see `operation_admission`).
    ///
    /// The guarded value is the Clear state: how many Clears completed (the
    /// epoch) and whether the last one reset Rust but could not wipe the host.
    ///
    /// Lock order: the wallet generation's lifecycle gate → wallet
    /// `shield_guard` → `operation_admission` → `admission` → wallet
    /// `shielded_config_lock` → `lifecycle` → `store`. Wallet removal takes
    /// the gate, `shield_guard` and the admission in that order too.
    /// `shield_guard` comes before the admission so an operation
    /// queued behind a long shield-class operation (a funding's ChainLock
    /// wait) holds no admission that would refuse a Clear. tokio's `RwLock`
    /// is write-preferring, so a holder must never take it again (a queued
    /// Clear would deadlock the nested read); an operation that dropped its
    /// admission re-admits with [`admit_since`](Self::admit_since).
    admission: RwLock<ClearState>,

    /// Generations a sync pass re-checks before every store write;
    /// lifecycle mutations that conflict with a pass's commit bump them
    /// under their store write guard, and [`sync`](Self::sync) retries a
    /// superseded pass from a fresh registry snapshot. See [`StoreEpoch`].
    store_epoch: StoreEpoch,

    /// Serializes [`sync`](Self::sync) passes on this coordinator. The
    /// manager already runs one pass at a time, but a pass no longer
    /// holds the store lock for its duration, so this is what keeps the
    /// pass the shared tree's only appender (a second concurrent pass
    /// would otherwise only be caught, and abandoned, by the leaf-count
    /// check). Clear ([`clear_admitted`](Self::clear_admitted)) holds it too, so no pass can start
    /// between its reset and its registry clear and write into the emptied
    /// store. Taken after `lifecycle` (by Clear) and before `fan_out` and
    /// any store lock; nothing takes them the other way round.
    sync_pass: tokio::sync::Mutex<()>,

    /// Makes a sync pass's changeset fan-out atomic with the lifecycle
    /// operations that purge store state (unregister, a re-bind that drops
    /// or re-keys accounts, Clear): either the purge, its persister change
    /// and its [`StoreEpoch::bump_purged`] land before the fan-out checks
    /// them, or after its last delivery. Not the `lifecycle` mutex itself,
    /// so store-free lifecycle reads such as
    /// [`local_balance_snapshot`](Self::local_balance_snapshot) never wait
    /// out a host write. Lock order is `lifecycle` → `sync_pass` →
    /// `fan_out` → `store`.
    fan_out: tokio::sync::Mutex<()>,
    /// The balance change signal, shared with the store
    /// ([`FileBackedShieldedStore::balance_change_signal`]). The store raises
    /// it on every change to its per-subwallet state; the coordinator raises
    /// it when the account registry or a wallet's hydration changes, the
    /// other two inputs of [`local_balance_snapshot`](Self::local_balance_snapshot).
    /// Watched by the balance emitter
    /// ([`super::balance_emitter::run_balance_emitter`]).
    balance_change: BalanceChangeSignal,
}

/// Whether `kind` is a token pool spend paid from the credit pool whose token
/// bundle carries tokens out of the wallet (a shielded token transfer or a
/// token unshield).
fn is_token_pool_spend(kind: &super::activity::ShieldedActivityKind) -> bool {
    matches!(
        kind,
        super::activity::ShieldedActivityKind::TokenShieldedTransfer
            | super::activity::ShieldedActivityKind::TokenUnshield { .. }
    )
}

/// Fail the activity row `entry_id` of a spend whose reservation the anchor
/// expiry release just cleared, under the store guard that cleared it, and
/// return the failed row for the host. `None`, with nothing written, for:
///
/// - a token pool spend: its fee bundle no longer landing does not settle
///   it, as below the protocol version that binds the two bundles its token
///   bundle can land with another fee bundle. Its row is settled from its
///   token notes once a token pool scan has read them
///   (`release_orphaned_token_reservations`);
/// - a row the scan confirmed with a height, which is chain truth;
/// - a row that is gone or does not read.
fn fail_released_spend_row<S: ShieldedStore>(
    store: &mut S,
    id: SubwalletId,
    entry_id: &[u8; 32],
) -> Option<super::activity::ShieldedActivityEntry> {
    let entry = match store.get_activity_by_entry_id(id, entry_id) {
        Ok(entry) => entry?,
        Err(e) => {
            tracing::warn!(
                entry_id = %hex::encode(entry_id),
                error = %e,
                "shielded reservation release: the spend's row was not read; it is not failed"
            );
            return None;
        }
    };
    if is_token_pool_spend(&entry.kind)
        || (entry.status == ShieldedActivityStatus::Confirmed && entry.block_height.is_some())
    {
        return None;
    }
    let failed = with_status(&entry, ShieldedActivityStatus::Failed, None);
    if let Err(e) = store.save_activity(id, &failed) {
        tracing::warn!(
            entry_id = %hex::encode(entry_id),
            error = %e,
            "shielded reservation release: the failed row was not saved; the host is still told"
        );
    }
    Some(failed)
}

/// What the token note sweep does with an orphaned hold: whether to mark its
/// spend's pending row failed, and whether to release its notes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct OrphanedHoldSettlement {
    fail_row: bool,
    release: bool,
}

/// Settle an orphaned token hold, `orphan`: its spend is not in flight here
/// and its saved record, if it had one, is gone.
///
/// - Never saved: the spend was never sent, so it failed; release.
/// - Some of its notes spent and some not: its bundle spends them all at
///   once, so another spend used some. It did not land and can no longer, at
///   any version: it failed; release.
/// - Signed bound (its token bundle cannot land without its fee bundle, from
///   protocol 15): its record went because its fee anchor was pruned (it can
///   never execute) or its fee notes were seen spent (it landed, or another
///   spend used them). The token scan reached the credit scan's height, so a
///   landing shows its token notes spent: with none spent, or its fee anchor
///   pruned, it failed. Release either way; a landed spend's row is left to
///   the scan that confirms it from its fee change.
/// - Signed unbound (protocol 14): its token bundle can land with any fee
///   bundle, before or after its own fee side went. With a note it holds
///   spent, it may have been delivered that way, so nothing is concluded and
///   the notes, spent, are released. With none spent, it failed only once the
///   pool's own scan is at a binding version, after which it can no longer
///   land and, unspent at that scan, never did; until then the notes stay
///   held.
fn settle_orphaned_token_hold(
    orphan: &super::token_pool::OrphanedReservation,
) -> OrphanedHoldSettlement {
    let partly_spent = orphan.any_spent && !orphan.all_spent;
    let (fail_row, release) = if !orphan.record_saved || partly_spent {
        (true, true)
    } else if orphan.signed_bound {
        (orphan.fee_anchor_pruned || !orphan.any_spent, true)
    } else if orphan.any_spent {
        (false, true)
    } else {
        let binds = scan_binds_token_fee_bundles(orphan);
        (binds, binds)
    };
    OrphanedHoldSettlement { fail_row, release }
}

/// Whether the token pool scan that found `orphan` orphaned was proven at a
/// protocol version that binds a token bundle to its fee bundle (from
/// version 15). That pool's own scan decides, not the highest version the SDK
/// has seen: a scan proven at a binding version saw every block in which the
/// spend's token bundle could still have landed with another fee bundle. A
/// scan with no version recorded binds nothing.
fn scan_binds_token_fee_bundles(orphan: &super::token_pool::OrphanedReservation) -> bool {
    orphan
        .scanned_protocol_version
        .and_then(|version| PlatformVersion::get(version).ok())
        .is_some_and(|version| version.dpp.methods.token_pool_paid_fee_binding.is_some())
}

/// What the [admission](NetworkShieldedCoordinator::admit) lock guards.
#[derive(Debug, Default, Clone, Copy)]
struct ClearState {
    /// Completed Clears on this coordinator, successful or not: each one
    /// reset Rust state the store had before it.
    epoch: u64,
    /// A Clear reset (or was about to reset) the Rust store but the host
    /// wipe has not succeeded since, so the host may still hold the rows the
    /// reset dropped. Seeded from the store's durable marker, so it survives
    /// a restart. No admission is granted while it is set: restoring those
    /// rows, or writing new state next to them, is exactly what Clear exists
    /// to prevent.
    host_wipe_pending: bool,
}

/// The refusal every admission returns while a Clear's host wipe is pending.
fn host_wipe_pending_error() -> PlatformWalletError {
    PlatformWalletError::ShieldedClearIncomplete
}

/// Shared admission to durable shielded state, from
/// [`NetworkShieldedCoordinator::admit`]. While one is alive, no Clear runs,
/// and none exists while a Clear's host wipe is pending.
///
/// Hold it across the whole span whose writes must not outlive a Clear, and
/// never take a second one while holding it (see the `admission` field doc).
pub(crate) struct ShieldedAdmission<'a> {
    coordinator: &'a NetworkShieldedCoordinator,
    _state: tokio::sync::RwLockReadGuard<'a, ClearState>,
    /// Held when the admission is an operation's
    /// ([`NetworkShieldedCoordinator::admit_operation`]): a Clear requested
    /// while it lives is refused.
    _operation: Option<tokio::sync::RwLockReadGuard<'a, ()>>,
}

impl ShieldedAdmission<'_> {
    /// Whether this admission was granted by `coordinator`.
    pub(crate) fn admits(&self, coordinator: &NetworkShieldedCoordinator) -> bool {
        std::ptr::eq(self.coordinator, coordinator)
    }

    /// The Clear epoch this admission was granted under. No Clear completes
    /// while the admission is held, so it stays current until it drops; an
    /// operation that drops it and writes again later re-admits with
    /// [`admit_since`](NetworkShieldedCoordinator::admit_since).
    pub(crate) fn epoch(&self) -> u64 {
        self._state.epoch
    }

    /// Open an install transaction for `wallet_id`, taking the coordinator's
    /// lifecycle mutex for the returned guard's lifetime.
    ///
    /// A bind's steps — compare the incoming registration, replace it,
    /// restore the host snapshot, commit hydration — only compose into the
    /// intended "replace this wallet's shielded state" operation if nothing
    /// else mutates the registries in between; see the `lifecycle` field
    /// doc for the interleavings this forbids. Reached only through an
    /// admission, so an install transaction always runs inside one.
    ///
    /// Every other lifecycle entry point — the single-step methods
    /// ([`register_wallet`](NetworkShieldedCoordinator::register_wallet),
    /// [`is_hydrated`](NetworkShieldedCoordinator::is_hydrated),
    /// [`mark_hydrated`](NetworkShieldedCoordinator::mark_hydrated),
    /// [`wallet_registration_matches`](NetworkShieldedCoordinator::wallet_registration_matches),
    /// [`restore_for_wallet`](NetworkShieldedCoordinator::restore_for_wallet)),
    /// [`unregister_wallet`](NetworkShieldedCoordinator::unregister_wallet)
    /// and Clear — takes this same non-reentrant mutex, so a caller holding a
    /// guard must go through the guard instead of calling any of them.
    pub(crate) async fn begin_install(&self, wallet_id: WalletId) -> ShieldedInstall<'_> {
        ShieldedInstall {
            coordinator: self.coordinator,
            wallet_id,
            _lifecycle: self.coordinator.lifecycle.lock().await,
        }
    }
}

/// Shared admission for a wallet removal, from
/// [`NetworkShieldedCoordinator::admit_removal`].
pub(crate) struct ShieldedRemovalAdmission<'a> {
    _state: tokio::sync::RwLockReadGuard<'a, ClearState>,
}

/// A Clear admitted on a coordinator, from
/// [`NetworkShieldedCoordinator::try_admit_clear`]: no shielded operation a
/// caller started is in flight, and none starts until this is spent or
/// dropped. Dropped without [`clear`](Self::clear), nothing was changed.
pub(crate) struct ShieldedClearAdmission<'a> {
    coordinator: &'a NetworkShieldedCoordinator,
    // Declared before the guard, so the mark is reset before the admission
    // is released: nothing reads a Clear as admitted once it is not.
    _held: ClearAdmissionMark<'a>,
    _operations: tokio::sync::RwLockWriteGuard<'a, ()>,
}

/// Marks a Clear as admitted for as long as it lives
/// ([`NetworkShieldedCoordinator::clear_in_progress`]).
struct ClearAdmissionMark<'a>(&'a AtomicBool);

impl<'a> ClearAdmissionMark<'a> {
    fn set(held: &'a AtomicBool) -> Self {
        held.store(true, AtomicOrdering::Release);
        Self(held)
    }
}

impl Drop for ClearAdmissionMark<'_> {
    fn drop(&mut self) {
        self.0.store(false, AtomicOrdering::Release);
    }
}

impl ShieldedClearAdmission<'_> {
    /// Run the Clear this admits.
    pub(crate) async fn clear(
        self,
        host: &dyn PlatformWalletPersistence,
    ) -> Result<(), PlatformWalletError> {
        self.coordinator.clear_admitted(host).await
    }
}

/// Times [`NetworkShieldedCoordinator::sync`] re-runs a note scan that a
/// concurrent lifecycle change superseded before giving up on the pass.
/// Each retry re-snapshots the registry, so it scans for exactly the
/// wallets bound by then; supersession needs a lifecycle mutation landing
/// mid-download, so more than one retry in a row is already unusual.
const MAX_SUPERSEDED_SYNC_RETRIES: usize = 2;

/// Exclusive handle on one wallet's shielded install transaction,
/// returned by
/// [`begin_install`](ShieldedAdmission::begin_install).
///
/// Holds the coordinator's lifecycle mutex for as long as it lives, so
/// every step taken through it — registration comparison, registration
/// replacement, snapshot restore, hydration commit — observes the same
/// registration, and no `register` / `unregister_wallet` / `clear` from
/// another task can slip between two of them. Callers that need only a
/// single step can use the equivalent method on the coordinator, which
/// wraps it in a one-step transaction.
///
/// Drop it as soon as the install commits: it blocks wallet removal and
/// Clear for the whole scope.
///
/// Crate-internal: holding one across a call to any other lifecycle
/// entry point self-deadlocks on the non-reentrant mutex, and Rust's
/// temporary scopes make that easy to write by accident (both operands
/// of an `&&` share one scope, so a guard built in the left operand is
/// still alive while the right one runs). Keeping the type and
/// [`begin_install`](ShieldedAdmission::begin_install) inside
/// the crate confines that hazard to code reviewed alongside the
/// coordinator.
pub(crate) struct ShieldedInstall<'a> {
    coordinator: &'a NetworkShieldedCoordinator,
    wallet_id: WalletId,
    _lifecycle: tokio::sync::MutexGuard<'a, ()>,
}

impl ShieldedInstall<'_> {
    /// See
    /// [`wallet_registration_matches`](NetworkShieldedCoordinator::wallet_registration_matches).
    pub async fn registration_matches(
        &self,
        account_views: &BTreeMap<u32, AccountViewingKeys>,
    ) -> bool {
        self.coordinator
            .registration_matches_locked(self.wallet_id, account_views)
            .await
    }

    /// The first account of `account_views` that is already registered
    /// on this wallet under a DIFFERENT full viewing key, if any.
    ///
    /// Per-subwallet durable state (notes, activity, watermark) is keyed
    /// by `(wallet_id, account_index)` alone — nothing records which key
    /// decrypted it — so a re-key of a bound account cannot be applied
    /// coherently: the surviving durable rows belong to the old key
    /// while the registration claims the new one. Bind paths use this to
    /// refuse the change instead of silently mixing the two.
    pub async fn conflicting_account(
        &self,
        account_views: &BTreeMap<u32, AccountViewingKeys>,
    ) -> Option<u32> {
        let accounts = self.coordinator.accounts.read().await;
        account_views.iter().find_map(|(account, views)| {
            let id = SubwalletId::new(self.wallet_id, *account);
            accounts
                .get(&id)
                .filter(|registered| registered.to_fvk_bytes() != views.to_fvk_bytes())
                .map(|_| *account)
        })
    }

    /// See [`register_wallet`](NetworkShieldedCoordinator::register_wallet).
    pub async fn register(
        &self,
        account_views: BTreeMap<u32, AccountViewingKeys>,
        persister: WalletPersister,
    ) -> Result<(), PlatformWalletError> {
        self.coordinator
            .register_locked(self.wallet_id, account_views, persister)
            .await
    }

    /// See [`restore_for_wallet`](NetworkShieldedCoordinator::restore_for_wallet).
    pub async fn restore(
        &self,
        snapshot: &crate::changeset::ShieldedSyncStartState,
    ) -> Result<(), crate::error::PlatformWalletError> {
        self.coordinator
            .restore_locked(self.wallet_id, snapshot)
            .await
    }

    /// See [`is_hydrated`](NetworkShieldedCoordinator::is_hydrated).
    pub async fn is_hydrated(&self) -> bool {
        self.coordinator.is_hydrated_locked(self.wallet_id).await
    }

    /// See [`mark_hydrated`](NetworkShieldedCoordinator::mark_hydrated).
    pub async fn mark_hydrated(&self, hydrated: bool) {
        self.coordinator
            .mark_hydrated_locked(self.wallet_id, hydrated)
            .await
    }
}

impl NetworkShieldedCoordinator {
    /// Build a new coordinator. Called by
    /// `PlatformWalletManager::configure_shielded` (Phase 1) on
    /// the first shielded use on this network manager. The
    /// `db_path` is opened immediately; subsequent
    /// `configure_shielded` calls on the same manager verify the
    /// path matches and error otherwise (open question (a) from
    /// the design doc).
    pub fn new(
        sdk: Arc<dash_sdk::Sdk>,
        network: dashcore::Network,
        db_path: PathBuf,
        store: FileBackedShieldedStore,
    ) -> Self {
        let clear_state = ClearState {
            epoch: 0,
            host_wipe_pending: store.host_wipe_pending(),
        };
        let anchor_cache = RecordedAnchorCache::new();
        let _ = anchor_cache.for_sdk(&sdk);
        let balance_change = store.balance_change_signal();
        let identity_accounts = store.kept_identity_accounts().clone();
        Self {
            sdk,
            network,
            db_path,
            store: Arc::new(RwLock::new(store)),
            anchor_cache,
            accounts: Arc::new(RwLock::new(BTreeMap::new())),
            persisters: Arc::new(RwLock::new(BTreeMap::new())),
            last_caught_up_at: std::sync::Mutex::new(None),
            landed_private_payments: std::sync::Mutex::new(BTreeSet::new()),
            progress_handler: std::sync::Mutex::new(None),
            tree_progress_handler: std::sync::Mutex::new(None),
            lifecycle: tokio::sync::Mutex::new(()),
            operation_admission: RwLock::new(()),
            clear_admission_held: AtomicBool::new(false),
            hydrated: RwLock::new(std::collections::BTreeSet::new()),
            bound_since_clear: RwLock::new(BTreeSet::new()),
            identity_accounts: RwLock::new(identity_accounts),
            removed_wallets: std::sync::Mutex::new(BTreeSet::new()),
            admission: RwLock::new(clear_state),
            balance_change,
            store_epoch: StoreEpoch::default(),
            sync_pass: tokio::sync::Mutex::new(()),
            fan_out: tokio::sync::Mutex::new(()),
        }
    }

    /// A receiver of the balance change signal (see the `balance_change`
    /// field). Subscribing takes no lock.
    pub(crate) fn subscribe_balance_changes(&self) -> watch::Receiver<u64> {
        self.balance_change.subscribe()
    }

    /// Raise the balance change signal after a change to the account
    /// registry or to a wallet's hydration.
    fn signal_balance_change(&self) {
        raise_balance_change(&self.balance_change);
    }

    /// The wallets with at least one registered account (snapshot). Takes
    /// only the registry read lock.
    pub(crate) async fn registered_wallets(&self) -> BTreeSet<WalletId> {
        self.accounts
            .read()
            .await
            .keys()
            .map(|id| id.wallet_id)
            .collect()
    }

    /// Shared admission to durable shielded state: the one protocol every
    /// durable shielded mutation follows against a [Clear](Self::clear_admitted).
    ///
    /// An operation whose durable writes derive from state it read earlier —
    /// a bind's host snapshot and viewing keys, a spend's selected notes, a
    /// sync pass's scan — holds the returned admission from before that read
    /// until its last write. Clear takes the same lock exclusively for the
    /// Rust reset, the host wipe and the epoch bump, so such an operation
    /// either completes before Clear starts, or starts after Clear (host wipe
    /// included) has finished and sees only post-Clear state.
    ///
    /// Refused while a Clear's host wipe is pending (the store's durable
    /// marker, set before the native reset and cleared only once the host
    /// wiped): until a Clear completes both halves, no shielded operation
    /// runs against the reset store or the host's surviving rows.
    ///
    /// Not reentrant: never call it, or any entry point that takes it, while
    /// holding one.
    pub(crate) async fn admit(&self) -> Result<ShieldedAdmission<'_>, PlatformWalletError> {
        Self::admission_from(self, self.admission.read().await)
    }

    /// [`admit`](Self::admit) for a shielded operation a caller started: a
    /// bind, an account add, a spend from the pool, a shield, a tip address
    /// preparation. A Clear requested while the returned admission lives is
    /// refused at once with
    /// [`PlatformWalletError::ShieldedOperationInProgress`] instead of
    /// waiting for it ([`try_admit_clear`](Self::try_admit_clear)), and an
    /// operation that arrives while a Clear runs waits here until that Clear
    /// has returned.
    ///
    /// Taken after the wallet's `shield_guard`, like the admission, so an
    /// operation queued behind a long shield refuses no Clear.
    pub(crate) async fn admit_operation(
        &self,
    ) -> Result<ShieldedAdmission<'_>, PlatformWalletError> {
        let operation = self.operation_admission.read().await;
        let mut admission = self.admit().await?;
        admission._operation = Some(operation);
        Ok(admission)
    }

    /// [`admit_since`](Self::admit_since) for the later half of an operation
    /// a caller started ([`admit_operation`](Self::admit_operation)).
    pub(crate) async fn admit_operation_since(
        &self,
        epoch: u64,
    ) -> Result<Option<ShieldedAdmission<'_>>, PlatformWalletError> {
        let admission = self.admit_operation().await?;
        Ok((admission.epoch() == epoch).then_some(admission))
    }

    /// Admit a Clear, or refuse it at once with
    /// [`PlatformWalletError::ShieldedOperationInProgress`] while a shielded
    /// operation holds [`admit_operation`](Self::admit_operation) (or another
    /// Clear is admitted). Never waits and changes nothing, so a caller with
    /// work to do before the wipe (the manager stops the sync loop first) asks
    /// here before starting it. The admission is spent by
    /// [`ShieldedClearAdmission::clear`]; while it is held, every new
    /// operation waits.
    pub(crate) fn try_admit_clear(
        &self,
    ) -> Result<ShieldedClearAdmission<'_>, PlatformWalletError> {
        self.operation_admission
            .try_write()
            .map(|operations| ShieldedClearAdmission {
                coordinator: self,
                _held: ClearAdmissionMark::set(&self.clear_admission_held),
                _operations: operations,
            })
            .map_err(|_| PlatformWalletError::ShieldedOperationInProgress)
    }

    /// A Clear in one call, for a test with no sync loop to stop: admitted
    /// ([`try_admit_clear`](Self::try_admit_clear)), then run.
    #[cfg(test)]
    pub(crate) async fn clear(
        &self,
        host: &dyn PlatformWalletPersistence,
    ) -> Result<(), PlatformWalletError> {
        self.try_admit_clear()?.clear(host).await
    }

    /// [`admit`](Self::admit) without waiting: `Ok(None)` while a Clear holds
    /// the admission or is queued for it. Never blocks, so it is safe where
    /// the caller may already hold an admission.
    pub(crate) fn try_admit(&self) -> Result<Option<ShieldedAdmission<'_>>, PlatformWalletError> {
        match self.admission.try_read() {
            Ok(state) => Self::admission_from(self, state).map(Some),
            Err(_) => Ok(None),
        }
    }

    /// [`admit`](Self::admit) for the later half of an operation that held an
    /// admission granted under `epoch` and dropped it (a funding, across its
    /// broadcast and ChainLock wait): `Ok(None)` once a Clear has run since,
    /// so nothing the first half derived is written into post-Clear state.
    ///
    /// The one way to re-admit within a logical operation. Never call it
    /// while holding an admission.
    pub(crate) async fn admit_since(
        &self,
        epoch: u64,
    ) -> Result<Option<ShieldedAdmission<'_>>, PlatformWalletError> {
        let admission = self.admit().await?;
        Ok((admission.epoch() == epoch).then_some(admission))
    }

    /// The current Clear epoch without waiting, or `None` while a Clear holds
    /// the admission or is queued for it. For a synchronous check of state
    /// recorded under an earlier admission's [`epoch`](ShieldedAdmission::epoch).
    pub(crate) fn settled_epoch(&self) -> Option<u64> {
        self.admission.try_read().ok().map(|state| state.epoch)
    }

    /// The admission held shared for wallet removal, granted even while a
    /// host wipe is pending: removal deletes the wallet's state rather than
    /// restoring or writing it, which is what a pending wipe refuses, and a
    /// user must be able to delete a wallet while a failed Clear awaits its
    /// retry. It still excludes a Clear for its span. The lock order and
    /// non-reentrancy of [`admit`](Self::admit) apply.
    pub(crate) async fn admit_removal(&self) -> ShieldedRemovalAdmission<'_> {
        ShieldedRemovalAdmission {
            _state: self.admission.read().await,
        }
    }

    fn admission_from<'a>(
        &'a self,
        state: tokio::sync::RwLockReadGuard<'a, ClearState>,
    ) -> Result<ShieldedAdmission<'a>, PlatformWalletError> {
        if state.host_wipe_pending {
            return Err(host_wipe_pending_error());
        }
        Ok(ShieldedAdmission {
            coordinator: self,
            _state: state,
            _operation: None,
        })
    }

    /// Whether a Clear holds the admission or is queued for it: either way
    /// no new admission is granted until it finishes.
    #[cfg(test)]
    pub(crate) fn admission_is_closed(&self) -> bool {
        self.admission.try_read().is_err()
    }

    /// Bumped by every Clear that reached the native reset, whether or not
    /// the reset succeeded.
    pub async fn clear_epoch(&self) -> u64 {
        self.admission.read().await.epoch
    }

    /// Network this coordinator is pinned to. Used by hosts that
    /// need to assert their `PlatformWalletManager` and the
    /// coordinator agree on the network.
    pub fn network(&self) -> dashcore::Network {
        self.network
    }

    /// Refuse a wallet of another network. A bind derives the wallet's
    /// viewing keys for the wallet's network: registered on this coordinator
    /// they would be scanned for on another network's chain, so the bind
    /// would succeed and the wallet would never see a note.
    ///
    /// Both the network this coordinator is labelled with and the network of
    /// the SDK it scans through must be the wallet's. `new` takes the two
    /// separately, so a label alone does not say which chain is scanned.
    pub(crate) fn ensure_network(
        &self,
        wallet_network: dashcore::Network,
    ) -> Result<(), PlatformWalletError> {
        if self.network != wallet_network || self.sdk.network != wallet_network {
            return Err(PlatformWalletError::InvalidParameter(format!(
                "the shielded coordinator is for {:?} (its SDK for {:?}), this wallet for {:?}",
                self.network, self.sdk.network, wallet_network
            )));
        }
        Ok(())
    }

    /// Install (or replace) the per-chunk progress handler. The
    /// callback runs from inside `sync_shielded_notes`'s chunk loop
    /// — once per ~2048 notes processed — so keep it cheap. Used by
    /// `PlatformWalletManager` to bridge sync-internal progress into
    /// `PlatformEventHandler::on_shielded_sync_progress` events.
    /// Passing `None` removes any installed handler.
    pub fn install_progress_handler(&self, handler: Option<ShieldedProgressCallback>) {
        if let Ok(mut slot) = self.progress_handler.lock() {
            *slot = handler;
        }
    }

    /// Snapshot of the currently installed progress handler.
    pub(super) fn progress_handler(&self) -> Option<ShieldedProgressCallback> {
        self.progress_handler.lock().ok().and_then(|g| g.clone())
    }

    /// Install (or replace) the tree-progress handler — the "checked /
    /// committed-to-tree" signal fired as commitments are appended to
    /// the local Merkle tree during the interleaved sync. Fired once per
    /// appended batch (~8192-note batches), so it's already coarse;
    /// still keep the callback cheap. Used by `PlatformWalletManager`
    /// to bridge tree progress into a second progress bar, distinct
    /// from the download progress handler. Passing `None` removes any
    /// installed handler.
    pub fn install_tree_progress_handler(&self, handler: Option<ShieldedTreeProgressCallback>) {
        if let Ok(mut slot) = self.tree_progress_handler.lock() {
            *slot = handler;
        }
    }

    /// Snapshot of the currently installed tree-progress handler.
    pub(super) fn tree_progress_handler(&self) -> Option<ShieldedTreeProgressCallback> {
        self.tree_progress_handler
            .lock()
            .ok()
            .and_then(|g| g.clone())
    }

    /// The on-disk SQLite path the coordinator opened. Used by
    /// `PlatformWalletManager::configure_shielded` to verify
    /// subsequent calls pass the same path.
    pub fn db_path(&self) -> &std::path::Path {
        &self.db_path
    }

    /// Whether the store's private payment journal may keep a record of
    /// `wallet_id`'s: it does, it does not read, or the store is busy, as this
    /// waits on nothing. A wallet created or loaded under an id another process
    /// journaled payments under has them unresolved, which only the journal
    /// shows (`PlatformWalletManager::restore_private_contact_payment_holds`).
    pub(crate) fn may_journal_private_payments_of(&self, wallet_id: WalletId) -> bool {
        self.store.try_read().map_or(true, |store| {
            store
                .private_payment_journal(wallet_id)
                .map_or(true, |records| !records.is_empty())
        })
    }

    /// Reference to the shared store. The full sync / spend
    /// surfaces land on the coordinator itself; this accessor
    /// exists for tests and for migration scaffolding in Phase 1.
    pub fn store(&self) -> &Arc<RwLock<FileBackedShieldedStore>> {
        &self.store
    }

    /// The recorded-anchor cache the spend operations take alongside
    /// [`store`](Self::store).
    pub fn anchor_cache(&self) -> &RecordedAnchorCache {
        &self.anchor_cache
    }

    /// Register every account of a newly-bound shielded wallet so
    /// future [`sync`](Self::sync) passes iterate it, and attach
    /// the wallet's [`WalletPersister`] so the coordinator can
    /// queue per-wallet slices of the consolidated changeset.
    /// Called by [`PlatformWallet::bind_shielded`] after the
    /// per-wallet [`ShieldedWallet`] has been constructed.
    ///
    /// Privilege boundary: only the viewing-key subset
    /// ([`AccountViewingKeys`]) is handed to the coordinator. The
    /// `SpendAuthorizingKey` stays on the per-wallet side
    /// (`OrchardKeySet`) and is re-attached at spend-call time.
    ///
    /// Idempotent: a second call with the same `wallet_id`
    /// replaces every previously-registered account and the
    /// persister handle for that wallet (so a re-bind after a
    /// clear is consistent). A re-bind never removes the persister
    /// (it only ever replaces it), so a sync pass finishing during a
    /// re-bind always finds a persister for its changeset. Store
    /// state is purged ONLY for subwallets the new registration
    /// drops or re-keys: an account that was registered before but
    /// is absent from `account_views`, or whose full viewing key
    /// changed (its stored notes were decrypted under — and belong
    /// to — the old key). Accounts that remain bound with the same
    /// key keep their in-memory notes and watermark across the
    /// re-bind, so a registration replacement racing an in-flight
    /// sync pass can no longer wipe the pass's results.
    ///
    /// The re-key half of that purge is a floor, not a supported
    /// operation: the bind paths refuse a viewing-key change for a bound
    /// account outright, because the durable rows behind it carry no
    /// record of which key produced them. It covers state left by builds
    /// that predated the refusal.
    ///
    /// Registration fails before replacing keys or purging notes if it would
    /// remove or re-key an account with an unresolved identity-funded debit.
    /// Rebind that original account and let sync reconcile the payment first.
    ///
    /// [`ShieldedWallet`]: super::ShieldedWallet
    /// [`PlatformWallet::bind_shielded`]: crate::wallet::PlatformWallet::bind_shielded
    pub async fn register_wallet(
        &self,
        wallet_id: WalletId,
        account_views: BTreeMap<u32, AccountViewingKeys>,
        persister: WalletPersister,
    ) -> Result<(), PlatformWalletError> {
        let admission = self.admit().await?;
        let result = admission
            .begin_install(wallet_id)
            .await
            .register(account_views, persister)
            .await;
        result
    }

    /// List active and explicitly abandoned identity debits, including those
    /// whose original account cannot currently be bound. Malformed transition
    /// bytes leave descriptive fields absent but retain the exact recovery key.
    pub async fn identity_debit_recovery_records(
        &self,
        wallet_id: WalletId,
    ) -> Result<Vec<IdentityDebitRecoveryRecord>, PlatformWalletError> {
        let store = self.store.read().await;
        Ok(store
            .pending_redrives_for_wallet(wallet_id)
            .map_err(PlatformWalletError::from)?
            .into_iter()
            .filter(|(_, record)| record.nullifiers.is_empty())
            .map(|(id, record)| {
                let transition =
                    match StateTransition::deserialize_from_bytes_trusted(&record.st_bytes) {
                        Ok(StateTransition::ShieldFromIdentity(transition)) => Some(transition),
                        _ => None,
                    };
                IdentityDebitRecoveryRecord {
                    account_index: id.account_index,
                    activity_id: record.activity_id,
                    identity_id: transition.as_ref().map(|st| st.identity_id().to_buffer()),
                    nonce: transition.as_ref().map(|st| st.nonce()),
                    amount: transition.as_ref().map(|st| st.amount()),
                    status: if record.identity_user_abandoned {
                        IdentityDebitRecoveryStatus::Unknown
                    } else if record.identity_nonce_finalized {
                        IdentityDebitRecoveryStatus::Parked
                    } else {
                        IdentityDebitRecoveryStatus::Retrying
                    },
                }
            })
            .collect())
    }

    /// Explicitly stop automatic retries and release the selected debit's guard.
    /// This does NOT cancel the signed transaction: it may already have executed
    /// or may execute later (including a request already in flight). The host must
    /// obtain the user's acknowledgement before passing `true`. A separately
    /// authorized new payment can therefore debit the identity again.
    ///
    /// Retains the exact durable record as Unknown until its outputs are seen.
    /// Normal wallet callers should use `PlatformWallet::abandon_shielded_identity_debit`
    /// to serialize this decision with new payments through that wallet.
    pub async fn abandon_identity_debit(
        &self,
        wallet_id: WalletId,
        account_index: u32,
        activity_id: [u8; 32],
        acknowledge_possible_execution: bool,
    ) -> Result<(), PlatformWalletError> {
        let admission = self.admit().await?;
        self.abandon_identity_debit_admitted(
            &admission,
            wallet_id,
            account_index,
            activity_id,
            acknowledge_possible_execution,
        )
        .await
    }

    /// [`abandon_identity_debit`](Self::abandon_identity_debit) inside an
    /// admission the caller already holds, for a caller that must take its
    /// own locks between the admission and this call.
    pub(crate) async fn abandon_identity_debit_admitted(
        &self,
        admission: &ShieldedAdmission<'_>,
        wallet_id: WalletId,
        account_index: u32,
        activity_id: [u8; 32],
        acknowledge_possible_execution: bool,
    ) -> Result<(), PlatformWalletError> {
        if !acknowledge_possible_execution {
            return Err(PlatformWalletError::InvalidParameter(
                "recovery requires acknowledgement that the original payment may already have executed or could still execute".to_owned()));
        }
        let _install = admission.begin_install(wallet_id).await;
        let persister = self.persisters.read().await.get(&wallet_id).cloned();
        let id = SubwalletId::new(wallet_id, account_index);
        let mut store = self.store.write().await;
        let mut record = store.pending_redrives(id).map_err(PlatformWalletError::from)?
            .into_iter().find(|record| record.activity_id == activity_id && record.nullifiers.is_empty())
            .ok_or_else(|| PlatformWalletError::InvalidParameter("identity debit recovery record not found for this wallet, account, and activity".to_owned()))?;
        if !record.identity_user_abandoned {
            record.identity_user_abandoned = true;
            // Persist first. A write error must leave the active guard intact.
            store
                .arm_redrive(id, record)
                .map_err(PlatformWalletError::from)?;
        }
        if let Some(mut entry) = store
            .get_activity_by_entry_id(id, &activity_id)
            .map_err(PlatformWalletError::from)?
        {
            if entry.status != ShieldedActivityStatus::Confirmed {
                entry.status = ShieldedActivityStatus::Unknown;
                store
                    .save_activity(id, &entry)
                    .map_err(PlatformWalletError::from)?;
                super::operations::queue_shielded_changeset(
                    persister.as_ref(),
                    wallet_id,
                    super::activity_recorder::changeset_for_entry(id, entry),
                );
            }
        }
        Ok(())
    }

    /// Whether any operation holds its admission
    /// ([`Self::admit_operation`]) right now.
    #[cfg(test)]
    pub(crate) fn has_admitted_operation(&self) -> bool {
        self.operation_admission.try_write().is_err()
    }

    /// Whether a Clear is admitted right now ([`Self::try_admit_clear`]):
    /// from before it stops the sync loop until it has wiped the state and
    /// advanced the epoch, or gave up without wiping anything.
    ///
    /// Asks without touching the admission, so asking never refuses a
    /// Clear: a local read that must not use rows a Clear is purging checks
    /// this after it read them, instead of taking
    /// [`admit_operation`](Self::admit_operation) for the read.
    pub(crate) fn clear_in_progress(&self) -> bool {
        self.clear_admission_held.load(AtomicOrdering::Acquire)
    }

    /// [`register_wallet`](Self::register_wallet)'s body, with the
    /// lifecycle mutex already held by the caller's transaction.
    async fn register_locked(
        &self,
        wallet_id: WalletId,
        account_views: BTreeMap<u32, AccountViewingKeys>,
        persister: WalletPersister,
    ) -> Result<(), PlatformWalletError> {
        // Subwallets the new registration drops or re-keys. Their
        // store state must go: a dropped account would otherwise
        // keep unspendable notes and a stale watermark alive, and a
        // re-keyed account's stored notes belong to the OLD viewing
        // key. Computed before the maps mutate.
        let stale: Vec<(SubwalletId, AccountViewingKeys)> = {
            let accounts = self.accounts.read().await;
            accounts
                .iter()
                .filter(|(id, _)| id.wallet_id == wallet_id)
                .filter(|(id, views)| {
                    account_views
                        .get(&id.account_index)
                        .map(|new_views| new_views.to_fvk_bytes() != views.to_fvk_bytes())
                        .unwrap_or(true)
                })
                .map(|(id, views)| (*id, views.clone()))
                .collect()
        };
        // Whether the registration shape changed AT ALL — a dropped or
        // re-keyed subwallet (`stale`), or an ADDED account (present in
        // `account_views` but not registered before). An added account
        // needs its own hydration (the host may hold persisted notes /
        // a watermark for it from an earlier session), so any shape
        // change invalidates the wallet's hydrated flag even when
        // nothing is purged.
        let registered_count = self
            .accounts
            .read()
            .await
            .keys()
            .filter(|id| id.wallet_id == wallet_id)
            .count();
        let shape_changed = !stale.is_empty() || registered_count != account_views.len();

        // Do not change the owner/key of an unresolved payment. Inspect durable
        // wallet-wide guards as well as `stale`: after restart the old account
        // may not yet be in the registry. An initial registration must cover
        // those durable owners. Later binds that only retain/add accounts cannot
        // displace an owner, so they keep their store-lock-free fast path.
        if !stale.is_empty() || registered_count == 0 {
            let store = self.store.read().await;
            // A damaged note-spend record of the wallet was retained without
            // being loaded: which account paid it is not known here, and the
            // purge of a dropped or re-keyed account would delete it with
            // the account. Its transition may still execute, and the record
            // is what makes a second payment to its recipient fail closed.
            if !stale.is_empty() && store.has_unloaded_note_spends(wallet_id) {
                return Err(PlatformWalletError::ShieldedRecoveryCorrupted {
                    account_index: None,
                    reason: "a damaged record of an unresolved shielded spend is kept, and \
                             dropping or re-keying an account could drop it"
                        .to_owned(),
                });
            }
            // A token pool spend an identity paid for goes with its account
            // too, record and held notes, while it may still execute.
            if !stale.is_empty() {
                let spending = store.with_token_pool_conn(|conn| {
                    super::token_pool_identity_spend::accounts_with_open_spends(conn, wallet_id)
                })?;
                if let Some((id, _)) = stale
                    .iter()
                    .find(|(id, _)| spending.contains(&id.account_index))
                {
                    return Err(PlatformWalletError::ShieldedRecoveryKeysRequired {
                        account_index: id.account_index,
                        reason: "an unresolved token pool spend holds its notes, and dropping or \
                                 re-keying the account would drop the spend's record; a shielded \
                                 sync resolves the spend"
                            .to_owned(),
                    });
                }
            }
            let guards = store
                .pending_redrives_for_wallet(wallet_id)
                .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?;
            for (id, redrive) in guards {
                if redrive.identity_user_abandoned {
                    continue;
                }
                if !redrive.nullifiers.is_empty() {
                    // A note spend's record goes with its account when the
                    // registration drops or re-keys it (the purge below).
                    // Its transition may still execute, and the record is
                    // all that says so: what refuses a second payment to
                    // the same recipient (a shielded tip) reads it. So the
                    // account stays as it is until the spend resolves.
                    if stale.iter().any(|(stale_id, _)| *stale_id == id) {
                        return Err(PlatformWalletError::ShieldedRecoveryKeysRequired {
                            account_index: id.account_index,
                            reason: "an unresolved shielded spend was paid from it, and dropping \
                                     or re-keying the account would drop the spend's record; a \
                                     shielded sync resolves the spend"
                                .to_owned(),
                        });
                    }
                    // The first registration after a restart: the record was
                    // restored from the store, and only a scan of the account
                    // that paid resolves it (seen executed, or its anchor
                    // proven pruned). Without that account the spend stays
                    // unresolved, and what reads the record (a tip review)
                    // fails for want of its keys, with the bind having
                    // reported nothing.
                    if registered_count == 0 && !account_views.contains_key(&id.account_index) {
                        return Err(PlatformWalletError::ShieldedRecoveryKeysRequired {
                            account_index: id.account_index,
                            reason: "an unresolved shielded spend was paid from it; bind the \
                                     account so a shielded sync can resolve the spend"
                                .to_owned(),
                        });
                    }
                    continue;
                }
                let Some(views) = account_views.get(&id.account_index) else {
                    return Err(PlatformWalletError::ShieldedRecoveryKeysRequired {
                        account_index: id.account_index,
                        reason: "the account owning an unresolved debit is missing".to_owned(),
                    });
                };
                if stale.iter().any(|(stale_id, _)| *stale_id == id) {
                    return Err(PlatformWalletError::ShieldedRecoveryKeysRequired {
                        account_index: id.account_index,
                        reason: "the proposed viewing keys replace those of an unresolved debit"
                            .to_owned(),
                    });
                }
                if registered_count == 0 {
                    identity_redrive_output_cmxs(&redrive, views).map_err(|error| match error {
                        IdentityRecoveryError::Malformed(reason) => PlatformWalletError::ShieldedRecoveryCorrupted {
                            account_index: Some(id.account_index), reason,
                        },
                        IdentityRecoveryError::OutputsUnrecoverable => PlatformWalletError::ShieldedRecoveryKeysRequired {
                            account_index: id.account_index,
                            reason: "these keys cannot recover the original output set; use the original viewing keys, or restore a backup if ciphertext or output metadata is damaged".to_owned(),
                        },
                    })?;
                }
            }
        }

        // A purge must not land between a pass's fan-out check and its
        // delivery — see the `fan_out` field doc.
        let _fan_out = if stale.is_empty() {
            None
        } else {
            Some(self.fan_out.lock().await)
        };

        // Persister FIRST, accounts second. `sync()` snapshots
        // `accounts` at pass start and looks the persister up only
        // when it queues the pass's changeset — with the reverse
        // order a pass starting between the two inserts would see
        // the subwallets but find no persister and silently drop
        // the whole changeset ("no persister registered", observed
        // on device as a scan pass whose discovered notes never
        // reached the host). Registering the persister before the
        // accounts makes "accounts visible ⇒ persister visible"
        // hold at every interleaving.
        // The stale accounts the registration keeps under another key, as
        // opposed to the ones it drops.
        let rekeyed: BTreeSet<u32> = stale
            .iter()
            .map(|(id, _)| id.account_index)
            .filter(|account_index| account_views.contains_key(account_index))
            .collect();
        // The registration's identity accounts not kept yet go to the store
        // before anything changes, so a failed write registers nothing. A
        // registration that adds none, an identical re-bind among them, does
        // not touch the store.
        let unkept: BTreeSet<u32> = {
            let kept = self.identity_accounts.read().await;
            let kept = kept.get(&wallet_id);
            account_views
                .keys()
                .copied()
                .filter(|account| is_shielded_identity_account(*account))
                .filter(|account| !kept.is_some_and(|kept| kept.contains(account)))
                .collect()
        };
        if !unkept.is_empty() {
            self.store
                .write()
                .await
                .keep_identity_accounts(wallet_id, &unkept)
                .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?;
            self.identity_accounts
                .write()
                .await
                .entry(wallet_id)
                .or_default()
                .extend(unkept);
        }
        // A wallet registered again after a removal is this coordinator's
        // again (see the `removed_wallets` field).
        if let Ok(mut removed) = self.removed_wallets.lock() {
            removed.remove(&wallet_id);
        }
        self.persisters.write().await.insert(wallet_id, persister);
        {
            let mut accounts = self.accounts.write().await;
            // Drop any prior subwallets for this wallet_id before
            // installing the new set so a re-bind with a different
            // account list doesn't leave orphan entries.
            accounts.retain(|id, _| id.wallet_id != wallet_id);
            for (account_index, views) in account_views {
                accounts.insert(SubwalletId::new(wallet_id, account_index), views);
            }
            // The wallet counts as bound, and so may pay, only once its
            // accounts are in the registry a sync pass reads. Under the
            // registry guard, with no wait in between: a bind dropped while
            // it waited for that guard leaves the wallet unbound.
            self.bound_since_clear.write().await.insert(wallet_id);
        }

        // Any shape change invalidates prior hydration — the restore
        // that ran for the old shape doesn't cover the new one (an
        // added account may have host-persisted state waiting).
        if shape_changed {
            self.hydrated.write().await.remove(&wallet_id);
        }
        self.signal_balance_change();

        // Purge ONLY the dropped / re-keyed subwallets' store state.
        // Skipped entirely on the identical-registration path (empty
        // `stale`), which keeps that path free of the store lock and of
        // the sync-supersession bump below (an in-flight pass over this
        // wallet keeps its work). A purge mid-pass followed by the pass's
        // commit was the original wipe-the-pass bug; now the bump makes
        // that pass abandon its commit and retry instead. A changed-set
        // re-bind only ever touches subwallets the caller explicitly
        // dropped; retained accounts are left untouched.
        if !stale.is_empty() {
            let mut store = self.store.write().await;
            let mut purged = Vec::with_capacity(stale.len());
            for (id, _) in stale {
                // The check above ran under a store guard it released. A
                // spend that holds neither the lifecycle mutex nor the
                // account-set lock (a credit pool transfer, unshield or
                // withdrawal) can have saved its record since. Purging the
                // account now would delete that record while the spend may
                // still execute, so a dropped account's state stays: it is
                // no longer registered, and what reads the record fails
                // closed asking for the account until it is bound again.
                //
                // Not for a re-keyed account, which stays registered under
                // the replacement key: the old key's notes and scan
                // watermark would then be read as the new key's. It is
                // purged as it always was.
                let holds_a_spend = !rekeyed.contains(&id.account_index)
                    && store
                        .pending_redrives(id)
                        .map(|records| records.iter().any(|record| !record.nullifiers.is_empty()))
                        .unwrap_or(true);
                if holds_a_spend {
                    tracing::warn!(
                        wallet_id = %hex::encode(id.wallet_id),
                        account = id.account_index,
                        "a shielded spend from a dropped account saved its record while the \
                         account was dropped; its store state is kept"
                    );
                    continue;
                }
                // A dropped account whose purge failed keeps its state, and a
                // pass that committed it still delivers it. A re-keyed one is
                // marked purged either way: what is left is the old key's,
                // and the replacement persister must not receive it.
                let purge = store.purge_subwallet(id);
                if purge.is_ok() || rekeyed.contains(&id.account_index) {
                    purged.push(id);
                }
                if let Err(e) = purge {
                    tracing::warn!(
                        wallet_id = %hex::encode(id.wallet_id),
                        account = id.account_index,
                        error = %e,
                        "Failed to purge dropped subwallet store state on re-register"
                    );
                }
            }
            // Purges first, wallet last: a pass that watched the epoch while
            // this loop ran sees the wallet move and retries, instead of
            // committing against a purge counter it never saw.
            self.store_epoch.bump_purged(&mut store, purged);
            self.store_epoch.bump_wallet(&mut store, wallet_id);
        }
        Ok(())
    }

    /// Whether `wallet_id`'s per-subwallet store state has been
    /// successfully hydrated from the host snapshot this session
    /// (see [`mark_hydrated`](Self::mark_hydrated)).
    /// `false` while a Clear's host wipe is pending.
    pub async fn is_hydrated(&self, wallet_id: WalletId) -> bool {
        let Ok(admission) = self.admit().await else {
            return false;
        };
        let hydrated = admission.begin_install(wallet_id).await.is_hydrated().await;
        hydrated
    }

    async fn is_hydrated_locked(&self, wallet_id: WalletId) -> bool {
        self.hydrated.read().await.contains(&wallet_id)
    }

    /// Record whether `wallet_id`'s hydration
    /// ([`restore_for_wallet`](Self::restore_for_wallet) after the
    /// current registration was installed) succeeded. The bind path
    /// sets `true` only after a successful load + restore; a
    /// transient persistence failure leaves it `false` so the next
    /// re-bind retries the restore instead of taking the idempotent
    /// fast path on top of an unhydrated store. Records nothing while a
    /// Clear's host wipe is pending.
    pub async fn mark_hydrated(&self, wallet_id: WalletId, hydrated: bool) {
        let Ok(admission) = self.admit().await else {
            return;
        };
        admission
            .begin_install(wallet_id)
            .await
            .mark_hydrated(hydrated)
            .await;
    }

    async fn mark_hydrated_locked(&self, wallet_id: WalletId, hydrated: bool) {
        let mut set = self.hydrated.write().await;
        if hydrated {
            set.insert(wallet_id);
        } else {
            set.remove(&wallet_id);
        }
        drop(set);
        self.signal_balance_change();
    }

    /// Whether `wallet_id` is currently registered with exactly
    /// `account_views` — the same account indices, each bound to the
    /// same full viewing key (compared by the canonical 96-byte FVK
    /// encoding; IVK / OVK / default address are pure functions of
    /// the FVK, so FVK equality covers the whole viewing set).
    ///
    /// Used by `PlatformWallet::install_shielded_views` to detect an
    /// idempotent re-bind (same wallet, same accounts, same keys):
    /// together with [`is_hydrated`](Self::is_hydrated) it gates the
    /// fast path that skips reloading and re-applying the persister
    /// snapshot. On a matching-and-hydrated re-bind the in-memory
    /// store is strictly fresher than any snapshot, and skipping the
    /// restore keeps the bind free of the store lock — it must never
    /// queue behind an in-flight sync pass (the pre-fix full-purge
    /// re-bind did exactly that and then wiped the pass's
    /// freshly-saved notes and watermark; observed on iOS as "note
    /// discovered by sync is not spendable until app restart" plus a
    /// full rescan on every subsequent pass).
    pub async fn wallet_registration_matches(
        &self,
        wallet_id: WalletId,
        account_views: &BTreeMap<u32, AccountViewingKeys>,
    ) -> bool {
        let Ok(admission) = self.admit().await else {
            return false;
        };
        let matches = admission
            .begin_install(wallet_id)
            .await
            .registration_matches(account_views)
            .await;
        matches
    }

    async fn registration_matches_locked(
        &self,
        wallet_id: WalletId,
        account_views: &BTreeMap<u32, AccountViewingKeys>,
    ) -> bool {
        let accounts = self.accounts.read().await;
        let registered: BTreeMap<u32, [u8; 96]> = accounts
            .iter()
            .filter(|(id, _)| id.wallet_id == wallet_id)
            .map(|(id, views)| (id.account_index, views.to_fvk_bytes()))
            .collect();
        registered.len() == account_views.len()
            && account_views
                .iter()
                .all(|(account, views)| registered.get(account) == Some(&views.to_fvk_bytes()))
    }

    /// Remove every account belonging to `wallet_id` from the
    /// coordinator's registry, drop the persister handle, and
    /// purge the wallet's per-subwallet store state (decrypted
    /// notes, spent marks, `last_synced_note_index`, nullifier
    /// checkpoints). The shared commitment tree is left intact —
    /// it's a chain-wide structure, not per-wallet. No-op for
    /// parts that weren't present. Called when a wallet is
    /// removed from the manager.
    ///
    /// Purging the store watermark matters: without it, a later
    /// re-bind of the same wallet would resume from the stale
    /// `last_synced_note_index` and silently skip re-emitting its
    /// notes to the host.
    pub async fn unregister_wallet(&self, wallet_id: WalletId) {
        // Same lifecycle serialization as an install transaction —
        // without it a concurrent register could interleave between the
        // two map mutations and end up with visible accounts whose
        // persister this removal just deleted, and an in-flight bind's
        // restore could repopulate (and re-mark hydrated) the state
        // purged below after the purge ran.
        let _lifecycle = self.lifecycle.lock().await;
        let _fan_out = self.fan_out.lock().await;
        let removed: Vec<SubwalletId> = self
            .accounts
            .read()
            .await
            .keys()
            .filter(|id| id.wallet_id == wallet_id)
            .copied()
            .collect();
        self.release_registration(wallet_id).await;
        let mut store = self.store.write().await;
        self.store_epoch.bump_wallet(&mut store, wallet_id);
        self.store_epoch.bump_purged(&mut store, removed);
        if let Err(e) = store.purge_wallet(wallet_id) {
            tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                error = %e,
                "Failed to purge per-subwallet store state on unregister"
            );
        }
        drop(store);
        self.identity_accounts.write().await.remove(&wallet_id);
        if let Ok(mut removed) = self.removed_wallets.lock() {
            removed.insert(wallet_id);
        }
    }

    /// Keep the identity accounts the host holds viewing keys for before a
    /// Clear wipes those rows: those rows are the only durable record of a
    /// removed identity's account for a wallet that has not been registered
    /// since this store began keeping them. Only a wallet the host reports on
    /// another network is skipped; one whose network is unknown has its rows
    /// wiped too.
    ///
    /// A host snapshot that cannot be read keeps nothing and lets the Clear
    /// go on: Clear is how a host recovers from rows it cannot read. One the
    /// host could not read for now (a busy database) is another matter: a
    /// retry may read it, and the wipe would delete rows it never saw. That
    /// failure is returned as the host classified it
    /// ([`PlatformWalletError::PersisterLoad`]), and the Clear stops with
    /// nothing reset.
    fn host_identity_accounts(
        &self,
        host: &dyn PlatformWalletPersistence,
    ) -> Result<BTreeMap<WalletId, BTreeSet<u32>>, PlatformWalletError> {
        let start = match host.load() {
            Ok(start) => start,
            Err(e) if e.is_transient() => return Err(PlatformWalletError::from_load_failure(e)),
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    "the host snapshot could not be read before Clear; its identity accounts \
                     are not kept"
                );
                return Ok(BTreeMap::new());
            }
        };
        // A wallet removed in this process is left out: the host still holds
        // its rows until it deletes them, after the removal returned.
        let removed = self
            .removed_wallets
            .lock()
            .map(|removed| removed.clone())
            .unwrap_or_default();
        let mut found: BTreeMap<WalletId, BTreeSet<u32>> = BTreeMap::new();
        for id in start.shielded.viewing_keys.keys() {
            let other_network = start
                .wallets
                .get(&id.wallet_id)
                .is_some_and(|wallet| wallet.wallet.network != self.network);
            if !other_network
                && !removed.contains(&id.wallet_id)
                && is_shielded_identity_account(id.account_index)
            {
                found
                    .entry(id.wallet_id)
                    .or_default()
                    .insert(id.account_index);
            }
        }
        Ok(found)
    }

    /// Keep `found`, the identity accounts a Clear read from the host
    /// ([`Self::host_identity_accounts`]), before it has the host wipe the
    /// rows that record them. A write that fails aborts the Clear with
    /// nothing reset.
    async fn keep_host_identity_accounts(
        &self,
        found: BTreeMap<WalletId, BTreeSet<u32>>,
    ) -> Result<(), PlatformWalletError> {
        for (wallet_id, accounts) in found {
            let unkept: BTreeSet<u32> = {
                let kept = self.identity_accounts.read().await;
                let kept = kept.get(&wallet_id);
                accounts
                    .into_iter()
                    .filter(|account| !kept.is_some_and(|kept| kept.contains(account)))
                    .collect()
            };
            if unkept.is_empty() {
                continue;
            }
            self.store
                .write()
                .await
                .keep_identity_accounts(wallet_id, &unkept)
                .map_err(|e| {
                    PlatformWalletError::ShieldedStoreError(format!(
                        "the host's identity accounts could not be kept; clear aborted with \
                         nothing reset: {e}"
                    ))
                })?;
            self.identity_accounts
                .write()
                .await
                .entry(wallet_id)
                .or_default()
                .extend(unkept);
        }
        Ok(())
    }

    /// The identity accounts `wallet_id` has had registered on this
    /// coordinator's store, in this process or an earlier one (see the
    /// `identity_accounts` field). Takes no store lock.
    pub(crate) async fn kept_identity_accounts(&self, wallet_id: WalletId) -> BTreeSet<u32> {
        self.identity_accounts
            .read()
            .await
            .get(&wallet_id)
            .cloned()
            .unwrap_or_default()
    }

    /// Drop `wallet_id`'s live registration (its accounts, persister and
    /// hydration) and keep its store state, as a process exit leaves it: for
    /// a wallet a failed load published, whose signed recovery records a
    /// later load still needs.
    pub(crate) async fn release_wallet(&self, wallet_id: WalletId) {
        let _lifecycle = self.lifecycle.lock().await;
        self.release_registration(wallet_id).await;
    }

    async fn release_registration(&self, wallet_id: WalletId) {
        self.accounts
            .write()
            .await
            .retain(|id, _| id.wallet_id != wallet_id);
        self.persisters.write().await.remove(&wallet_id);
        self.hydrated.write().await.remove(&wallet_id);
        self.bound_since_clear.write().await.remove(&wallet_id);
        self.signal_balance_change();
    }

    /// Whether `wallet_id` is registered: bound on this coordinator, with no
    /// Clear or removal since. A Clear that failed counts too, though it
    /// keeps the wallet's accounts and persister for sync (see the
    /// `bound_since_clear` field). A bind replaces a registration without
    /// ever removing it, so under an admission this is stable.
    pub(crate) async fn is_wallet_registered(&self, wallet_id: WalletId) -> bool {
        self.bound_since_clear.read().await.contains(&wallet_id)
    }

    /// Watch the shielded pool of the token at `token_contract_position` of
    /// `data_contract_id` for `wallet_id`: every later sync pass scans it for
    /// the wallet's accounts ([`super::token_pool`]). Refuses a wallet with no
    /// registered account ([`PlatformWalletError::ShieldedNotBound`]) and a
    /// token whose verified configuration has no shielded pool or cannot be
    /// read. Watching a watched pool again changes nothing.
    pub async fn watch_token_pool(
        &self,
        wallet_id: WalletId,
        data_contract_id: Identifier,
        token_contract_position: TokenContractPosition,
    ) -> Result<ShieldedTokenPoolWatch, PlatformWalletError> {
        self.ensure_registered(wallet_id).await?;
        super::operations::ensure_token_has_shielded_pool(
            &self.sdk,
            data_contract_id,
            token_contract_position,
        )
        .await?;
        let watch = ShieldedTokenPoolWatch {
            token_id: Identifier::from(calculate_token_id(
                &data_contract_id.to_buffer(),
                token_contract_position,
            )),
            data_contract_id,
            token_contract_position,
        };
        self.record_token_pool_watch(wallet_id, watch).await?;
        Ok(watch)
    }

    /// Record that `wallet_id` watches `watch`'s pool, with no network read:
    /// for a pool the wallet just bought into, whose configuration the
    /// purchase verified.
    pub(crate) async fn record_token_pool_watch(
        &self,
        wallet_id: WalletId,
        watch: ShieldedTokenPoolWatch,
    ) -> Result<(), PlatformWalletError> {
        let _lifecycle = self.lifecycle.lock().await;
        self.ensure_registered(wallet_id).await?;
        self.store.read().await.with_token_pool_conn(|conn| {
            super::token_pool::insert_watch(conn, wallet_id, &watch)
        })?;
        // A newly watched pool is unscanned: let the next pass run at once.
        if let Ok(mut guard) = self.last_caught_up_at.lock() {
            *guard = None;
        }
        Ok(())
    }

    /// Stop watching `token_id`'s pool for `wallet_id`, dropping the wallet's
    /// notes and scan state there. Unwatching a pool not watched changes
    /// nothing.
    pub async fn unwatch_token_pool(
        &self,
        wallet_id: WalletId,
        token_id: Identifier,
    ) -> Result<(), PlatformWalletError> {
        let _lifecycle = self.lifecycle.lock().await;
        self.store
            .read()
            .await
            .with_token_pool_conn(|conn| super::token_pool::remove_watch(conn, wallet_id, token_id))
    }

    /// `wallet_id`'s tokens in every pool it watches, one row per watched
    /// pool and registered account, from the local scan alone. Refuses a
    /// wallet with no registered account.
    pub async fn token_pool_balances(
        &self,
        wallet_id: WalletId,
    ) -> Result<Vec<ShieldedTokenPoolBalance>, PlatformWalletError> {
        let accounts: Vec<u32> = self
            .accounts
            .read()
            .await
            .keys()
            .filter(|id| id.wallet_id == wallet_id)
            .map(|id| id.account_index)
            .collect();
        if accounts.is_empty() {
            return Err(PlatformWalletError::ShieldedNotBound);
        }
        self.store
            .read()
            .await
            .with_token_pool_conn(|conn| super::token_pool::balances(conn, wallet_id, &accounts))
    }

    /// Settle the token pool spends whose token notes no saved record or
    /// spend in flight holds any more, in the pools `scanned` (the ones this
    /// pass scanned to their end, after the credit pool), once each pool's
    /// scan reached the highest height a credit pool scan has read
    /// (`scanned_from` is this pass's, kept by
    /// [`super::token_pool::raise_sweep_height`] whether or not a pool
    /// completed) ([`super::token_pool::orphaned_reservations`]). When a
    /// record does not read, or the store retained a damaged record of a
    /// wallet it could not load, nothing of that wallet is judged.
    ///
    /// What it is decided by ([`settle_orphaned_token_hold`]): whether its
    /// record was ever saved, whether it was signed at a protocol version
    /// that binds its token bundle to its fee bundle, whether the token scan
    /// has seen any note it holds spent, and the version the pool's own scan
    /// was proven at. A row is marked failed only where nothing can have
    /// delivered the spend, and its notes stay held while its token bundle
    /// can still land.
    ///
    /// Rows go first: an interruption before the release leaves a failed row
    /// with its notes still held, which the next pass releases.
    async fn release_orphaned_token_reservations(
        &self,
        subwallets: &[(SubwalletId, AccountViewingKeys)],
        scanned: &BTreeSet<Identifier>,
        scanned_from: Option<u64>,
    ) {
        let Some(scanned_from) = scanned_from else {
            return;
        };
        // The credit scan's height is kept even when no token pool completed:
        // a record it dropped stays dropped, and a later pass answered from
        // below must not lower the height a token scan has to reach.
        let floor = match self
            .store
            .read()
            .await
            .with_token_pool_conn(|conn| super::token_pool::raise_sweep_height(conn, scanned_from))
        {
            Ok(floor) => floor,
            Err(e) => {
                tracing::warn!(error = %e, "token note reservations kept: the sweep height was not kept");
                return;
            }
        };
        if scanned.is_empty() {
            return;
        }
        let (orphaned, pending_rows) = {
            let store = self.store.read().await;
            let mut owners = BTreeSet::new();
            let mut live = BTreeSet::new();
            for (id, _) in subwallets {
                if store.has_unloaded_note_spends(id.wallet_id) {
                    continue;
                }
                match store.pending_redrives(*id) {
                    Ok(records) => {
                        live.extend(records.into_iter().map(|record| record.activity_id));
                        owners.insert(*id);
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "token note reservations kept: a saved record does not read");
                        return;
                    }
                }
            }
            // A spend an identity paid for has no saved record: what keeps its
            // notes held is its own row, until a sync settles it. The rows are
            // read under the lock the holds are read under: a spend writes its
            // row before it gives up the hold of this process, so a hold that
            // is neither in flight nor recorded there is no spend's.
            let orphaned = match store.with_token_pool_conn(|conn| {
                live.extend(super::token_pool_identity_spend::open_spend_markers(conn)?);
                super::token_pool::orphaned_reservations(conn, &owners, scanned, floor, &live)
            }) {
                Ok(orphaned) => orphaned,
                Err(e) => {
                    tracing::warn!(error = %e, "reading orphaned token note reservations failed");
                    return;
                }
            };
            let pending_rows: Vec<(SubwalletId, [u8; 32])> = orphaned
                .iter()
                .filter(|orphan| settle_orphaned_token_hold(orphan).fail_row)
                .filter(|orphan| {
                    store
                        .get_activity_by_entry_id(orphan.id, &orphan.marker)
                        .ok()
                        .flatten()
                        .is_some_and(|entry| {
                            is_token_pool_spend(&entry.kind)
                                && entry.status == ShieldedActivityStatus::Pending
                        })
                })
                .map(|orphan| (orphan.id, orphan.marker))
                .collect();
            (orphaned, pending_rows)
        };
        if orphaned.is_empty() {
            return;
        }
        // Rows first: a pending row is failed before its notes come back.
        if !pending_rows.is_empty() {
            let persisters = self.persisters.read().await;
            for (id, entry_id) in &pending_rows {
                super::operations::record_activity_status_by_id(
                    &self.store,
                    persisters.get(&id.wallet_id),
                    id.wallet_id,
                    *id,
                    entry_id,
                    ShieldedActivityStatus::Failed,
                )
                .await;
            }
        }
        let releases: Vec<&super::token_pool::OrphanedReservation> = orphaned
            .iter()
            .filter(|orphan| settle_orphaned_token_hold(orphan).release)
            .collect();
        if releases.is_empty() {
            return;
        }
        let released = releases.len();
        match self.store.read().await.with_token_pool_conn(|conn| {
            super::token_pool::release_reservations(conn, releases.iter().copied())
        }) {
            Ok(()) => tracing::info!(
                spends = released,
                "released the token notes of token pool spends that cannot execute"
            ),
            Err(e) => {
                tracing::warn!(error = %e, "releasing orphaned token note reservations failed")
            }
        }
    }

    /// Refuse a wallet with no registered account.
    async fn ensure_registered(&self, wallet_id: WalletId) -> Result<(), PlatformWalletError> {
        if self
            .accounts
            .read()
            .await
            .keys()
            .any(|id| id.wallet_id == wallet_id)
        {
            Ok(())
        } else {
            Err(PlatformWalletError::ShieldedNotBound)
        }
    }

    /// Currently-registered subwallet ids (snapshot, ascending
    /// `(wallet_id, account_index)` order). Exposed for tests and
    /// for the sync coordinator's pass enumeration.
    pub async fn registered_subwallets(&self) -> Vec<SubwalletId> {
        self.accounts.read().await.keys().copied().collect()
    }

    /// Read a wallet's local ledger without networking. Lifecycle serialization
    /// prevents Clear/rebind from changing the account set or hydration halfway
    /// through the read; one store guard keeps balances and coverage coherent
    /// with concurrent syncs and spend reservations. A contended store wait
    /// releases lifecycle, then retries both guards in their original order.
    pub async fn local_balance_snapshot(
        &self,
        wallet_id: WalletId,
    ) -> Result<ShieldedLocalBalanceState, PlatformWalletError> {
        loop {
            let admission = self.admit().await?;
            let install = admission.begin_install(wallet_id).await;
            let account_ids: Vec<SubwalletId> = self
                .accounts
                .read()
                .await
                .keys()
                .filter(|id| id.wallet_id == wallet_id)
                .copied()
                .collect();
            if account_ids.is_empty() {
                return Ok(ShieldedLocalBalanceState::Unbound);
            }
            let Ok(store) = self.store.try_read() else {
                // The store writer may be busy (a sync pass's append slice or
                // final commit, a restore, Clear). Do not make store-free
                // lifecycle operations wait behind this read.
                drop(install);
                drop(admission);
                // Wait only for readiness, then drop the temporary store guard
                // BEFORE reacquiring lifecycle. Keeping it would invert the
                // lifecycle -> store order used by Clear/bind and deadlock.
                drop(self.store.read().await);
                // Registration/hydration may have changed during this wait.
                continue;
            };
            let hydrated = self.is_hydrated_locked(wallet_id).await;
            let mut accounts = BTreeMap::new();
            for id in account_ids {
                let balance = store
                    .local_account_balance(id)
                    .map_err(|error| PlatformWalletError::ShieldedStoreError(error.to_string()))?;
                // A bind racing Clear deliberately skips its stale host snapshot;
                // a failed Clear also invalidates hydration while retaining the
                // registration. A complete scan can establish each live account's
                // ledger independently. Do not mark host hydration complete here:
                // a later bind must still be able to restore host-only metadata.
                // Successful Clear purges the source with the subwallet, a failed
                // one forgets it (it predates the tree that Clear may have reset),
                // and a newly added/unscanned account cannot inherit another's
                // coverage.
                if !hydrated && balance.source != ShieldedBalanceSource::ScannedThisSession {
                    return Ok(ShieldedLocalBalanceState::RestoreIncomplete);
                }
                accounts.insert(id.account_index, balance);
            }
            return Ok(ShieldedLocalBalanceState::Ready(
                ShieldedLocalBalanceSnapshot { accounts },
            ));
        }
    }

    /// Rehydrate per-subwallet state from a host-persisted
    /// snapshot for the wallet identified by `wallet_id`. Should
    /// be called after [`register_wallet`](Self::register_wallet)
    /// and before the first sync pass so the in-memory store
    /// matches what the host already has on disk (notes, spent
    /// marks, sync watermarks, nullifier checkpoints).
    ///
    /// Filters the supplied [`ShieldedSyncStartState`] in three
    /// ways:
    /// - **By `wallet_id`**: only entries whose `SubwalletId`
    ///   belongs to `wallet_id` are restored. The startup
    ///   snapshot is keyed globally by `SubwalletId` but a single
    ///   `restore_for_wallet` call only owns one wallet's slice;
    ///   the host typically loops over registered wallets and
    ///   calls this once per wallet so each per-wallet `bind`
    ///   flow drops in its own state.
    /// - **By registered account**: subwallets whose
    ///   `account_index` isn't currently registered on this
    ///   coordinator are skipped — they'd accumulate state we
    ///   can never spend (no `OrchardKeySet` for them on the
    ///   per-wallet side).
    /// - **By viewing key**: a subwallet whose snapshot carries a
    ///   viewing key that differs from the registered one is skipped.
    ///   Durable notes, activity and watermarks are keyed by
    ///   `(wallet_id, account_index)` only, so nothing else
    ///   distinguishes rows produced under a since-replaced key; they
    ///   describe funds the current key cannot spend, and their
    ///   watermark would make the pass that should find the current
    ///   key's history skip straight past it. Snapshots with no viewing
    ///   key for a subwallet (persistence predating those rows) are
    ///   restored as before. This guards state written by builds that
    ///   predated the bind-time refusal of a key change — the bind paths
    ///   themselves can no longer present a mismatched pair — so it is
    ///   a floor, not the primary defense.
    ///
    /// No-op on empty snapshots.
    pub async fn restore_for_wallet(
        &self,
        wallet_id: WalletId,
        snapshot: &crate::changeset::ShieldedSyncStartState,
    ) -> Result<(), crate::error::PlatformWalletError> {
        let admission = self.admit().await?;
        let result = admission
            .begin_install(wallet_id)
            .await
            .restore(snapshot)
            .await;
        result
    }

    /// [`restore_for_wallet`](Self::restore_for_wallet)'s body, with the
    /// lifecycle mutex already held by the caller's transaction — which
    /// is what makes the registration this reads still be the one in
    /// force when the store write below lands.
    async fn restore_locked(
        &self,
        wallet_id: WalletId,
        snapshot: &crate::changeset::ShieldedSyncStartState,
    ) -> Result<(), crate::error::PlatformWalletError> {
        if snapshot.is_empty() {
            return Ok(());
        }
        // Snapshot of this wallet's registered subwallets and their
        // viewing keys. Cheaper than holding the accounts read lock
        // across the store write below.
        let registered: BTreeMap<SubwalletId, [u8; 96]> = {
            let accounts = self.accounts.read().await;
            accounts
                .iter()
                .filter(|(id, _)| id.wallet_id == wallet_id)
                .map(|(id, views)| (*id, views.to_fvk_bytes()))
                .collect()
        };
        if registered.is_empty() {
            return Ok(());
        }

        let mut store = self.store.write().await;
        for (id, sub) in &snapshot.per_subwallet {
            // Only restore subwallets that are registered on this
            // coordinator — `registered` holds `wallet_id`'s alone, so
            // this covers the by-wallet filter too.
            let Some(registered_fvk) = registered.get(id) else {
                continue;
            };
            // ...and whose snapshot was produced under the key that is
            // registered now. A mismatch means these rows belong to a
            // key this account no longer holds: restoring them would
            // surface unspendable notes and carry over a watermark that
            // hides the current key's own history.
            if let Some(snapshot_fvk) = snapshot.viewing_keys.get(id) {
                if snapshot_fvk.as_slice() != registered_fvk.as_slice() {
                    tracing::warn!(
                        wallet_id = %hex::encode(id.wallet_id),
                        account = id.account_index,
                        "Skipping shielded snapshot restore: it was produced under a \
                         different viewing key than the one registered"
                    );
                    continue;
                }
            }
            // This restore writes state an in-flight pass over the wallet
            // may have snapshotted (or be about to overwrite).
            self.store_epoch.bump_wallet(&mut store, wallet_id);
            // Nullifiers the store already tracks for this subwallet.
            // The in-memory state is always at least as fresh as the
            // host snapshot (the snapshot's rows were produced from
            // it via the persister changesets), so a note the store
            // already knows must NOT be overwritten from the
            // snapshot: `save_note` is overwrite-by-nullifier, and a
            // stale snapshot copy could flip a spent note back to
            // unspent (re-offering it to selection = double-spend
            // attempt) or roll back a fresher block height. Restore
            // is additive-only: it fills in notes the store has never
            // seen (the cold-start case, where this set is empty).
            let known_nullifiers: std::collections::BTreeSet<[u8; 32]> = store
                .get_all_notes(*id)
                .map_err(|e| crate::error::PlatformWalletError::ShieldedStoreError(e.to_string()))?
                .into_iter()
                .map(|n| n.nullifier)
                .collect();
            for note in &sub.notes {
                if known_nullifiers.contains(&note.nullifier) {
                    continue;
                }
                store.save_note(*id, note).map_err(|e| {
                    crate::error::PlatformWalletError::ShieldedStoreError(e.to_string())
                })?;
                if note.is_spent {
                    store.mark_spent(*id, &note.nullifier).map_err(|e| {
                        crate::error::PlatformWalletError::ShieldedStoreError(e.to_string())
                    })?;
                }
            }
            // Rehydrate recovered outgoing (sent) notes so send history
            // survives a cold start without re-OVK-recovering. Idempotent
            // by `cmx`, so a later re-scan that re-recovers the same note
            // is a no-op.
            for out in &sub.outgoing_notes {
                store.record_outgoing_note(*id, out).map_err(|e| {
                    crate::error::PlatformWalletError::ShieldedStoreError(e.to_string())
                })?;
            }
            // Rehydrate persisted activity entries so the scan deriver's
            // dedupe set (`existing_ids`) includes them this session — a
            // rich live entry restored here is never clobbered by a
            // coarser re-derivation. Idempotent (upsert by `entry.id`).
            let abandoned: HashSet<_> = store
                .pending_redrives(*id)
                .map_err(PlatformWalletError::from)?
                .into_iter()
                .filter(|record| record.identity_user_abandoned)
                .map(|record| record.activity_id)
                .collect();
            for entry in &sub.activity {
                let mut entry = entry.clone();
                if abandoned.contains(&entry.id)
                    && entry.status != ShieldedActivityStatus::Confirmed
                {
                    entry.status = ShieldedActivityStatus::Unknown;
                }
                store.save_activity(*id, &entry).map_err(|e| {
                    crate::error::PlatformWalletError::ShieldedStoreError(e.to_string())
                })?;
            }
            // Watermark restore is advance-only. A snapshot loaded
            // before a sync pass committed (a mid-session re-bind that
            // loaded the host snapshot while the pass was in flight)
            // carries the PRE-pass watermark; applying it unconditionally rewinds
            // the store below what the pass just scanned and forces a
            // full rescan on every subsequent pass until restart.
            // The store's own value only ever comes from a completed
            // scan or a prior restore, so taking the max is always
            // safe; genuine rewinds (chain rollback handling, Clear)
            // write the store directly rather than through restore.
            store.restore_balance_metadata(
                *id,
                sub.last_synced_index,
                sub.has_sync_state,
                !sub.notes.is_empty(),
            );
        }
        Ok(())
    }

    /// Clear every wallet's shielded state on this network, Rust and host
    /// together: drop every wallet registration, purge all per-subwallet
    /// store state (notes, spent marks, sync watermarks, nullifier
    /// checkpoints), empty the shared commitment tree, reset the cooldown
    /// stamp, and then have `host` delete its own shielded rows for this
    /// network ([`PlatformWalletPersistence::wipe_shielded_state`]). The
    /// single SQLite handle stays open — Clear semantics are "wipe the
    /// persistence and cold-rebuild from index 0", not "blow away the
    /// SQLite file".
    ///
    /// Purging the in-memory `subwallets` store is what actually
    /// delivers the "re-sync from index 0" contract: the sync
    /// pass derives `already_have` from each subwallet's
    /// `last_synced_note_index`, so leaving stale watermarks
    /// behind would make a same-session re-bind report
    /// caught-up and never re-emit notes to the host.
    ///
    /// Emptying the commitment tree is what keeps the two reset
    /// halves coherent. The watermark rewinds to 0 but the tree's
    /// append gate is `tree_size`, so a tree left at its full
    /// (~1M-leaf) size would gate-skip every re-downloaded position
    /// (`global_pos < tree_size`). Resetting the tree alongside the
    /// watermarks makes Clear+resync a true cold rebuild.
    ///
    /// # Admission
    ///
    /// Refused at once, with nothing changed, while a shielded operation a
    /// caller started is in flight
    /// ([`PlatformWalletError::ShieldedOperationInProgress`], see
    /// [`try_admit_clear`](Self::try_admit_clear)): a bind, an account add,
    /// a spend, a shield, a tip address preparation, or another Clear. Clear
    /// does not wait for one, however long it runs (a spend waiting on a
    /// host signer, say).
    ///
    /// Then runs under the exclusive [admission](Self::admit), taken within
    /// [`COORDINATOR_DRAIN_BUDGET`]: what still holds it shared (a sync pass,
    /// a balance read, a private payment restoration, a wallet removal, a
    /// funding recording its activity) finishes first, and nothing starts
    /// until the host wipe has returned and the epoch is bumped. That is
    /// what makes the host wipe final — no viewing-key write or snapshot
    /// restore begun before it can land after it. A holder that does not
    /// release the admission within the budget fails the Clear with
    /// [`PlatformWalletError::ShutdownIncomplete`], with nothing reset.
    ///
    /// # Failures
    ///
    /// Before anything is reset, the store durably marks the host wipe
    /// pending; only a host wipe that succeeds clears the mark. While it is
    /// set no admission is granted ([`admit`](Self::admit)), in this process
    /// or, if it dies before the wipe, the next one, so the rows the host
    /// kept are never restored or written next to. A mark that cannot be
    /// written aborts the Clear with nothing reset.
    ///
    /// A store reset failure returns its error before the host is called,
    /// so the host keeps its rows while the tree may still be populated,
    /// and the mark goes back to what it was. A host wipe failure after a
    /// successful reset returns [`PlatformWalletError::Persistence`]; the
    /// Rust half stays reset and the mark stays until a later Clear wipes the
    /// host too. Either way the epoch advances.
    ///
    /// Crate-internal, reached through the Clear's admission
    /// ([`ShieldedClearAdmission::clear`]): the manager's
    /// [`clear_shielded`](crate::PlatformWalletManager::clear_shielded)
    /// asks for that admission, quiesces the sync loop and then spends it
    /// with its own persister.
    async fn clear_admitted(
        &self,
        host: &dyn PlatformWalletPersistence,
    ) -> Result<(), PlatformWalletError> {
        let Ok(mut clear_state) =
            tokio::time::timeout(COORDINATOR_DRAIN_BUDGET, self.admission.write()).await
        else {
            return Err(PlatformWalletError::ShutdownIncomplete(
                "the shielded state was still in use after the Clear budget; clear aborted \
                 with nothing reset — retry once it is idle"
                    .to_string(),
            ));
        };
        // Registry atomicity against `unregister_wallet`, which takes this
        // mutex without an admission (see the `lifecycle` field doc).
        let _lifecycle = self.lifecycle.lock().await;
        // See the `sync_pass` field doc. A pass holds the admission shared
        // for as long as it runs, so neither lock waits one out here.
        let _pass = self.sync_pass.lock().await;
        let _fan_out = self.fan_out.lock().await;

        // The host is read here, before anything is reset and under the
        // locks the wipe runs under. The Clear cannot run without the read,
        // on the host it wipes. The caller has drained the sync pass, so no
        // commit of a pass holds the host while this waits for it. And a
        // removal of a wallet, which takes the lifecycle mutex, lands before
        // the read or after the wipe, so the wallets it leaves out are the
        // ones removed by now.
        let host_identity_accounts = self.host_identity_accounts(host)?;
        self.keep_host_identity_accounts(host_identity_accounts)
            .await?;

        let was_pending = clear_state.host_wipe_pending;
        if let Err(e) = self.store.write().await.set_host_wipe_pending(true) {
            return Err(PlatformWalletError::ShieldedStoreError(format!(
                "the pending host wipe could not be recorded; clear aborted with nothing \
                 reset: {e}"
            )));
        }
        clear_state.host_wipe_pending = true;

        // Reset the persistent store FIRST and bail before mutating any
        // coordinator registries or calling the host if it fails: the host
        // must keep its rows while the tree may still be populated. Reset the
        // tree before deleting subwallet state: a tree-reset failure must
        // leave durable unresolved identity-debit guards intact, otherwise
        // the still-bound wallet could build another valid debit after a
        // failed Clear.
        let mut first_err: Option<crate::error::PlatformWalletError> = None;
        {
            let mut store = self.store.write().await;
            // Bumped before either reset so a pass that resumes after this
            // guard drops never appends into (or commits notes against) the
            // emptied tree, whatever the reset outcome.
            self.store_epoch.bump_all(&mut store);
            if let Err(e) = store.reset_commitment_tree() {
                tracing::warn!(error = %e, "Failed to reset commitment tree on clear");
                first_err.get_or_insert_with(|| {
                    crate::error::PlatformWalletError::ShieldedStoreError(format!(
                        "reset_commitment_tree failed: {e}"
                    ))
                });
            }
            // Verify the reset actually landed to 0 leaves under the SAME
            // write guard. `reset_commitment_tree` can theoretically report
            // Ok while leaving the on-disk tree populated (e.g. a checkpoint
            // that didn't take, or a shardtree reopen that re-materialized a
            // cached frontier). Without this check `clear()` would return Ok,
            // the host would wipe its own Room/SwiftData rows, and the next
            // cold resync would gate-skip every re-downloaded position against
            // the still-full tree — the exact "Clear did nothing, tree frozen
            // at N/N, zero notes scanned" symptom. Turning a silent no-op into
            // a hard error makes the host fail closed (keep its rows) and
            // surfaces the failure instead of masking it.
            if first_err.is_none() {
                match store.tree_size() {
                    Ok(0) => {}
                    Ok(n) => {
                        tracing::error!(
                            remaining_leaves = n,
                            "commitment tree still populated after reset_commitment_tree"
                        );
                        first_err = Some(crate::error::PlatformWalletError::ShieldedStoreError(
                            format!("commitment tree still has {n} leaves after reset"),
                        ));
                    }
                    Err(e) => {
                        first_err = Some(crate::error::PlatformWalletError::ShieldedStoreError(
                            format!("tree_size check after reset failed: {e}"),
                        ));
                    }
                }
            }
            // Delete notes, watermarks, and durable redrive rows only after
            // the tree reset is known to have succeeded. This keeps a failed
            // Clear fail-closed for any in-flight identity debit.
            if first_err.is_none() {
                if let Err(e) = store.purge_all_subwallets() {
                    tracing::warn!(error = %e, "Failed to purge subwallet store state on clear");
                    first_err.get_or_insert_with(|| {
                        crate::error::PlatformWalletError::ShieldedStoreError(format!(
                            "purge_all_subwallets failed: {e}"
                        ))
                    });
                }
            }
            // A failed Clear keeps the notes, and may have reset the tree
            // already (always, when it is the purge that failed). An account
            // whose scan completed in this session would otherwise keep its
            // pre-Clear amount reported as known: hydration is dropped below,
            // but a completed scan stands in for it. So the scan evidence
            // goes with the hydration, under the same store guard as the
            // reset it predates.
            if first_err.is_some() {
                store.forget_scan_evidence();
            }
        }
        // Hydration goes regardless of the outcome: either reset may fail
        // after changing part of its persistent state, so the next identical
        // bind must not fast-path over a potentially half-reset store.
        self.hydrated.write().await.clear();
        // So does every wallet's standing as bound, for the same reason: no
        // payment is admitted on a store this may have half reset.
        self.bound_since_clear.write().await.clear();
        self.anchor_cache.invalidate();
        clear_state.epoch = clear_state.epoch.wrapping_add(1);
        self.signal_balance_change();

        if let Some(e) = first_err {
            // The host is not called and keeps its rows, which stay
            // authoritative: the mark goes back to what it was, or stays set
            // when that cannot be written, as the store then still reads it.
            match self.store.write().await.set_host_wipe_pending(was_pending) {
                Ok(()) => clear_state.host_wipe_pending = was_pending,
                Err(marker) => {
                    tracing::warn!(error = %marker, "the host wipe mark was not restored");
                }
            }
            return Err(e);
        }

        // Store reset succeeded — drop the in-memory registries and reset the
        // cooldown so the first post-clear background pass runs immediately.
        // The registries survive a failed store reset: dropping them would
        // make the coordinator forget every bound wallet while the host,
        // told the clear failed, keeps its own state.
        self.accounts.write().await.clear();
        self.persisters.write().await.clear();
        // A pass that watched the epoch after the bump above but read the
        // registry before it was cleared would cold-rebuild the purged
        // store for wallets that are no longer bound (their changesets then
        // dropped for want of a persister). Bump again now that they are
        // gone.
        self.store_epoch.bump_all(&mut self.store.write().await);
        self.signal_balance_change();
        if let Ok(mut g) = self.last_caught_up_at.lock() {
            *g = None;
        }

        // The host half, still under the exclusive admission.
        if let Err(e) = host.wipe_shielded_state(self.network) {
            tracing::error!(error = %e, "host shielded wipe failed after the native reset");
            return Err(PlatformWalletError::Persistence(format!(
                "native shielded state was reset but the host wipe failed: {e}; retry Clear"
            )));
        }
        // Still pending, in memory as on disk, until the mark is cleared.
        self.store
            .write()
            .await
            .set_host_wipe_pending(false)
            .map_err(|e| {
                PlatformWalletError::ShieldedStoreError(format!(
                    "the host wiped its shielded rows but the pending mark was not cleared: \
                     {e}; retry Clear"
                ))
            })?;
        clear_state.host_wipe_pending = false;
        Ok(())
    }

    /// Discharge the private payment journal records of the private contact
    /// requests each registered wallet's private sync read back and recorded
    /// durably (`WalletPersister::note_read_back_private_entries`).
    pub(crate) async fn discharge_read_back_private_payments(&self) {
        let noted: Vec<(WalletId, WalletPersister)> = self
            .persisters
            .read()
            .await
            .iter()
            .filter(|(_, persister)| persister.has_read_back_private_entries())
            .map(|(wallet_id, persister)| (*wallet_id, persister.clone()))
            .collect();
        if noted.is_empty() {
            return;
        }
        let mut store = self.store.write().await;
        for (wallet_id, persister) in &noted {
            super::operations::discharge_read_back_private_payments(
                &mut *store,
                persister,
                *wallet_id,
            );
        }
    }

    /// Run one shielded sync pass for every registered wallet on
    /// this coordinator's network. Returns a per-wallet outcome
    /// summary suitable for emission to UI / persistence layers
    /// via [`PlatformEventManager::on_shielded_sync_completed`].
    ///
    /// `force=false` honors the coordinator-scoped caught-up
    /// cooldown — a sync pass that observed nothing new on any
    /// registered subwallet suppresses subsequent background
    /// passes for [`CAUGHT_UP_COOLDOWN`]. `force=true` (the
    /// user-initiated "Sync Now" path) bypasses the cooldown and
    /// always walks Platform.
    ///
    /// Phase-2b shape: the union of every registered subwallet's
    /// [`AccountViewingKeys`] drives a **single** SDK fetch via
    /// [`sync_notes_across`]; the SDK's `all_notes` is locally
    /// trial-decrypted against every other subwallet's IVK in
    /// the same pass. The consolidated changeset is then split
    /// per-[`WalletId`] and queued through each registered
    /// [`WalletPersister`].
    ///
    /// Cancellation: `cancel` is checked before every network step and
    /// between note batches. A scan cut short keeps the commitments it
    /// appended to the local tree and publishes nothing else (see
    /// [`sync_notes_across`]): the pass then returns the empty summary,
    /// so the manager reports no completion and the host sees no
    /// partial ledger. A stop that lands after the scan completed skips
    /// the remaining network work (spend re-drives, stranded releases,
    /// identity-shield re-drives) but still runs the store-only steps
    /// and flushes the completed scan to the host persisters. The
    /// caught-up cooldown is never stamped by a cancelled pass.
    ///
    /// A scan that stops at a gap between two fetched ranges ends the pass
    /// the same way: its tree progress is kept, nothing else is published,
    /// the empty summary is returned and the caught-up cooldown is cleared,
    /// so the next pass reads the pool again at once.
    ///
    /// A pass cut short either way returns the default summary: no wallet
    /// results and a `sync_unix_seconds` of 0, which means no pass ran.
    /// Every pass that completed, a skipped or failed one included, sets the
    /// timestamp.
    ///
    /// [`sync_notes_across`]: super::sync::sync_notes_across
    /// [`PlatformEventManager::on_shielded_sync_completed`]:
    ///     crate::events::PlatformEventManager::on_shielded_sync_completed
    ///
    /// The whole pass runs under a shared [admission](Self::admit), so a
    /// Clear never lands between its scan and the store and host writes the
    /// scan produces. A pass that is stopped while it waits for the admission
    /// returns the empty summary.
    pub async fn sync(&self, force: bool, cancel: &CancellationToken) -> ShieldedSyncPassSummary {
        // A stop that landed before any work: nothing to finalize, so
        // return the empty summary without touching Platform or the
        // store (the manager then skips the completion event). Checked
        // ahead of the cooldown gate, whose skip summary would otherwise
        // report one caught-up wallet each for a pass that never ran.
        let _admission = match cancel.run_until_cancelled(self.admit()).await {
            Some(Ok(admission)) if !cancel.is_cancelled() => admission,
            Some(Err(error)) => {
                tracing::debug!(%error, "Coordinator sync refused");
                return ShieldedSyncPassSummary::default();
            }
            _ => {
                tracing::debug!("Coordinator sync cancelled before it started");
                return ShieldedSyncPassSummary::default();
            }
        };

        // Every pass, cooldown or not: the private requests a private sync read
        // back discharge their journal records.
        self.discharge_read_back_private_payments().await;

        if self.within_cooldown(force) {
            return Self::cooldown_skip_summary(self).await;
        }

        // One pass at a time — see the `sync_pass` field doc. The wait
        // observes the token: nothing has run yet, so a stop that lands
        // while this pass is queued behind another (or behind Clear) just
        // returns. Re-check the cooldown: the pass this one waited behind
        // may have just caught up.
        let Some(_pass) = cancel.run_until_cancelled(self.sync_pass.lock()).await else {
            tracing::debug!("Coordinator sync cancelled while waiting for the pass in flight");
            return ShieldedSyncPassSummary::default();
        };
        if cancel.is_cancelled() {
            return ShieldedSyncPassSummary::default();
        }
        if self.within_cooldown(force) {
            return Self::cooldown_skip_summary(self).await;
        }

        // Snapshot the flat subwallet registry. This Vec is both
        // the IVK fan-out for sync_notes_across and the
        // identity-map for per-wallet summary demux below. The store
        // epoch is watched FIRST — see `StoreEpoch` for why the order
        // matters.
        let mut epoch = self.store_epoch.watch();
        let mut subwallets = self.subwallet_snapshot().await;

        let mut summary = ShieldedSyncPassSummary::default();
        if subwallets.is_empty() {
            summary.sync_unix_seconds = Self::now_unix();
            return summary;
        }

        // Snapshot armed reservations and prefetch Platform's recorded
        // anchor set BEFORE the note scan. The release pass after the scan
        // may only act on this pre-scan pair: an anchor already absent from
        // a PRE-scan set was pruned before the scan began, so a spend that
        // did execute did so at a height the scan covers — the scan's
        // spent-note reconcile clears its reservation, which the release
        // pass honors via `clear_pending`'s return value. A set fetched
        // AFTER the scan would leave a window (spend executes past the
        // scan's coverage, anchor pruned before the fetch) where a landed
        // spend could be wrongly released. Reservations armed DURING the
        // scan are deliberately absent from the snapshot — their anchors
        // may be newer than this set — and get checked next pass. Skips the
        // network call entirely when nothing is armed (the common case).
        // The prefetch is a read-only RPC, so a stop that lands while it is
        // in flight simply drops it: the release pass is skipped on a
        // cancelled pass anyway, and the scan below bails before locking.
        let stranded_release = cancel
            .run_until_cancelled(self.prefetch_stranded_release(&subwallets))
            .await
            .flatten();

        // ONE SDK call covers every registered IVK on the network.
        // Snapshot the optional progress handler installed by the
        // manager; sync_notes_across feeds it into the SDK's chunk
        // loop so callers see live (cumulative_scanned, block_height)
        // updates during long cold syncs instead of one delayed
        // burst at the end.
        let on_progress = self.progress_handler();
        // Second, distinct signal: commitments committed to the local
        // tree as the interleaved consumer drains the SDK stream.
        let on_tree_progress = self.tree_progress_handler();
        let mut superseded_retries = 0;
        let notes = loop {
            match super::sync::sync_notes_across(
                &self.sdk,
                &self.store,
                &epoch,
                &subwallets,
                on_progress.as_ref(),
                on_tree_progress.as_ref(),
                cancel,
            )
            .await
            {
                Ok(NoteSyncOutcome::Completed(r)) => break r,
                // A scan cut short publishes nothing, whether the stop
                // landed before the store lock or between batches: hand
                // back the empty summary so the manager treats it as "no
                // pass ran" — `build_per_wallet_summary` would otherwise
                // mint an all-zero `Ok` for every registered wallet, and
                // the host would see a completion event for no work. A
                // stop during the prefetch or a superseded retry lands
                // here too: the scan checks the token before it starts.
                Ok(NoteSyncOutcome::Cancelled) => {
                    return self.cut_short_pass_summary("cancelled");
                }
                // A scan that stopped at a gap between two fetched ranges
                // published nothing, and knows the pool holds notes it did
                // not read: it ends the pass as a cancelled one does, so no
                // wallet reads as synced from it, the manager reports no
                // completion, and the next pass walks Platform at once
                // instead of taking the cooldown skip.
                Ok(NoteSyncOutcome::StoppedAtGap) => {
                    return self.cut_short_pass_summary("stopped at a gap between fetched ranges");
                }
                // A stop that lands after a supersession: don't retry, and
                // don't report the exhausted-retries failure either.
                Ok(NoteSyncOutcome::Superseded) if cancel.is_cancelled() => {
                    return self.cut_short_pass_summary("cancelled after a supersession");
                }
                // A lifecycle change (wallet removed, accounts re-keyed,
                // snapshot restored, Clear) landed mid-download and
                // invalidated the scan's snapshot before it committed
                // anything but tree leaves. Re-snapshot the registry so the
                // retry scans exactly the wallets bound now — never one the
                // change just purged. The pre-scan stranded-release snapshot
                // stays valid: the retry's scan still runs after it.
                Ok(NoteSyncOutcome::Superseded)
                    if superseded_retries < MAX_SUPERSEDED_SYNC_RETRIES =>
                {
                    superseded_retries += 1;
                    epoch = self.store_epoch.watch();
                    subwallets = self.subwallet_snapshot().await;
                    if subwallets.is_empty() {
                        summary.sync_unix_seconds = Self::now_unix();
                        return summary;
                    }
                }
                Ok(NoteSyncOutcome::Superseded) => {
                    let e = PlatformWalletError::ShieldedSyncFailed(
                        "shielded sync was repeatedly superseded by concurrent wallet \
                         lifecycle changes; it will run again on the next pass"
                            .to_string(),
                    );
                    return self.fail_all_wallets(&subwallets, &e);
                }
                Err(e) => return self.fail_all_wallets(&subwallets, &e),
            }
        };
        // Everything below that talks to the network is skipped once the
        // pass is cancelled; the store-only steps and the host flush of a
        // COMPLETED scan still run (see the method docs).
        //
        // Snapshotted here on purpose: the cooldown decision below is
        // about whether the scan reached the tip. A stop that lands during
        // the store-only steps after a complete scan does not change that.
        let cancelled = cancel.is_cancelled();
        // Scan-based spend detection now happens INSIDE
        // `sync_notes_across`: every scanned action's nullifier is
        // replayed against each subwallet's store as part of the note
        // scan (no separate nullifier-sync round-trip). The per-subwallet
        // newly-spent counts and the spend records ride the same
        // `notes` result and `notes.changeset` the receipts do.
        let newly_spent_per_sub = notes.per_subwallet_newly_spent.clone();

        // Residual-spend resolution: `sync_notes_across` above marked every
        // landed spend (clearing its reservation and dropping its redrive
        // record via the store hook), and failed every saved spend it read
        // another transition's action spending an input of, freeing its
        // other notes. Two passes over what's left, both judged against the
        // PRE-scan recorded-anchor set:
        //
        // 1. Re-drive — for each armed unconfirmed spend whose anchor is
        //    still recorded, re-broadcast the stored byte-identical
        //    transition (bounded by MAX_REDRIVE_ATTEMPTS) to actively
        //    resolve the ambiguity instead of waiting out the retention
        //    window.
        // 2. Prune backstop — release any still-pending pre-scan
        //    reservation whose anchor was already pruned (the spend can
        //    never execute).
        //
        // Runs before the balance read so freed notes are reflected in
        // this pass's balances. Skipped on a cancelled pass: the re-drive
        // broadcasts, and a skipped release simply waits for the next pass.
        if let Some(PreScanEvidence {
            stale,
            journal,
            recorded,
            recorded_height,
            heightless,
        }) = stranded_release.filter(|_| !cancelled)
        {
            for (id, _) in &subwallets {
                // Network broadcasts: a stop that lands after the scan's
                // snapshot above stops the loop here, and the helper
                // checks the token before each request it starts.
                if cancel.is_cancelled() {
                    break;
                }
                super::operations::redrive_pending_spends(
                    &self.sdk,
                    &self.store,
                    *id,
                    &recorded,
                    cancel,
                )
                .await;
            }
            if !cancel.is_cancelled() {
                let evidence = PrunedAnchorEvidence {
                    recorded: &recorded,
                    height: recorded_height,
                    scan_covered_height: notes.covered_height,
                    heightless: heightless.as_ref(),
                };
                self.release_stranded_spends(stale, evidence).await;
                self.discharge_expired_private_payments(&journal, evidence)
                    .await;
            }
        }

        // The watched token pools, after the credit pool: a pass that stopped
        // reads none, and a token pool failure fails nothing else.
        // A pass that found or spent token notes, or failed on a token pool,
        // counts as activity for the cooldown below, as the credit pool's does:
        // the next pass runs at once instead of waiting it out.
        let token_pool_activity = if cancel.is_cancelled() {
            false
        } else {
            let token_pools =
                super::token_pool::sync_token_pools(&*self.sdk, &self.store, &subwallets, cancel)
                    .await;
            // Before the sweep: a spend an identity paid for that is over gives
            // its record up here, and the sweep then releases its notes.
            // A stopped pass leaves the records it has not judged to the next
            // one: every write of the settlement is whole between its reads.
            cancel
                .run_until_cancelled(
                    super::token_pool_identity_spend::settle_identity_signed_token_spends(
                        &self.sdk,
                        &self.store,
                    ),
                )
                .await;
            self.release_orphaned_token_reservations(
                &subwallets,
                &token_pools.completed,
                notes.covered_height,
            )
            .await;
            token_pools.new_notes > 0
                || token_pools.newly_spent > 0
                || !token_pools.failed.is_empty()
        };

        let balances_per_sub = match super::sync::balances_across(&self.store, &subwallets).await {
            Ok(r) => r,
            Err(e) => return self.fail_all_wallets(&subwallets, &e),
        };

        // Restore-path activity derivation: reconstruct per-operation
        // activity entries best-effort from the notes / outgoing notes
        // this pass (and earlier passes) persisted. Runs every pass so it
        // doubles as the one-time backfill over an already-populated
        // store — `derive_activity_from_scan_data` skips clusters whose
        // id a live entry already owns, and `save_activity` upserts by
        // id, so re-running is idempotent. Failures are logged and
        // swallowed: a derivation miss must never fail a sync pass.
        //
        // Only a completed scan reaches this point (a cut-short one
        // returned above), which matters here: derived entries are
        // immutable clusters keyed by the discovering chunk's proof
        // height, so deriving over a consumed prefix would freeze a
        // cluster that a later note at the same height could only
        // confirm, never extend.
        let mut notes = notes;
        if let Err(e) = self
            .derive_activity_into_changeset(&subwallets, &mut notes.changeset)
            .await
        {
            tracing::warn!(error = %e, "Shielded activity derivation failed; skipping this pass");
        }

        // Identity-funded shields have no input nullifiers and use an
        // outputs-only empty-tree anchor, so the ordinary stale-reservation
        // pass can never schedule them. After activity derivation has first
        // cleared guards for outputs observed by this scan, drive each still-
        // unresolved byte-identical transition once per wallet. Wallet-wide
        // enumeration includes guards rehydrated from the durable store.
        let wallet_ids: HashSet<WalletId> = subwallets.iter().map(|(id, _)| id.wallet_id).collect();
        for wallet_id in wallet_ids {
            // Network requests: stop between wallets once cancelled; the
            // helper also checks the token between records and before
            // each request it starts.
            if cancel.is_cancelled() {
                break;
            }
            super::operations::redrive_pending_identity_shields(
                &self.sdk,
                &self.store,
                wallet_id,
                cancel,
            )
            .await;
        }

        let changeset = std::mem::take(&mut notes.changeset);
        let discarded = self.queue_pass_changeset(&epoch, changeset).await;

        // Cooldown decision based on aggregate activity across
        // every subwallet — any new commitment scanned or
        // newly-spent nullifier anywhere on the network clears
        // the stamp so the next pass runs immediately. Only a NEW stamp
        // needs an uncancelled pass: a stop after a complete scan that
        // found nothing proves nothing about staying caught up, so the
        // next pass walks Platform again right away.
        let any_activity = notes.total_scanned > 0
            || newly_spent_per_sub.values().any(|&n| n > 0)
            || token_pool_activity;
        if let Ok(mut guard) = self.last_caught_up_at.lock() {
            if any_activity {
                *guard = None;
            } else if !cancelled {
                *guard = Some(Instant::now());
            }
        }
        tracing::debug!(
            cancelled,
            total_scanned = notes.total_scanned,
            "Coordinator sync pass finished"
        );

        // Demux multi-subwallet results into the per-wallet
        // `ShieldedSyncSummary` shape that
        // `PlatformEventManager::on_shielded_sync_completed`
        // already speaks. Same emission shape as Phase 2a.
        summary =
            build_per_wallet_summary(&subwallets, &notes, &newly_spent_per_sub, &balances_per_sub);
        skip_discarded_wallets(&mut summary, &discarded);
        summary.sync_unix_seconds = Self::now_unix();
        summary
    }

    /// Queue a completed pass's changeset to each wallet's persister. The
    /// note-side changeset already carries saves, synced indices AND the
    /// scan-detected spends, so it is split per WalletId directly.
    ///
    /// The pass committed before releasing the store guard, so an unregister,
    /// re-bind or Clear may since have purged part of that state and
    /// installed a replacement persister. Drop every subwallet whose state
    /// the pass no longer owns ([`EpochWatch::state_kept`]): the host must
    /// not get back what the store forgot. Restores and store-free re-binds
    /// purge nothing, so their wallets still get the pass's results.
    ///
    /// A send may also have spent one of the pass's notes since, and its own
    /// round may already have reached the host. That round carries the note
    /// itself marked spent, even when the host had no row for it yet, and
    /// hosts keep a spent flag once set
    /// ([`ShieldedChangeSet::notes_saved`](crate::changeset::ShieldedChangeSet::notes_saved)),
    /// so this round's unspent copy can't revert it. As a second line of
    /// defence for a persister that doesn't, every note delivered unspent
    /// that the store has marked spent by the time delivery ends gets a
    /// correction round; a send marking it later queues its own round after
    /// this one. No store guard is held across the host write.
    ///
    /// A wallet with no persister had its registration released while the
    /// pass ran, so the host will never receive what the pass scanned for
    /// it. It keeps its store state, so its scan results are dropped from
    /// the store instead ([`FileBackedShieldedStore::forget_wallet_scan`]):
    /// a later bind hydrates from the host and rescans those notes rather
    /// than resuming past them, and its signed recovery records stay. The
    /// persister map is read-locked across the whole delivery, so a release
    /// or a new registration lands either before a wallet's decision or
    /// after it.
    ///
    /// Returns the wallets the host did not get the whole pass for, which
    /// the caller must not report as synced with the pass's counts and
    /// amounts: a released one, and one any of whose accounts lost its state
    /// since the pass committed (a removal, or a re-bind that dropped or
    /// re-keyed an account), whether or not it has a persister now.
    async fn queue_pass_changeset(
        &self,
        epoch: &EpochWatch<'_>,
        mut changeset: ShieldedChangeSet,
    ) -> BTreeSet<WalletId> {
        let _fan_out = self.fan_out.lock().await;
        // The wallets with an account purged after the pass committed for it.
        let purged = std::sync::Mutex::new(BTreeSet::new());
        changeset.retain_subwallets(|id| {
            let kept = epoch.state_kept(id);
            if !kept {
                if let Ok(mut purged) = purged.lock() {
                    purged.insert(id.wallet_id);
                }
            }
            kept
        });
        let mut discarded: BTreeSet<WalletId> = purged.into_inner().unwrap_or_default();
        if Merge::is_empty(&changeset) {
            return discarded;
        }
        // A note this round already marks spent (the pass's own scan saw
        // its spend) needs no correction.
        let delivered_unspent: Vec<(SubwalletId, [u8; 32])> = changeset
            .notes_saved
            .iter()
            .flat_map(|(id, notes)| {
                let spent_here: HashSet<&[u8; 32]> = changeset
                    .nullifiers_spent
                    .get(id)
                    .into_iter()
                    .flatten()
                    .collect();
                notes
                    .iter()
                    .filter(move |note| !note.is_spent && !spent_here.contains(&note.nullifier))
                    .map(|note| (*id, note.nullifier))
            })
            .collect();
        let persisters = self.persisters.read().await;
        let released = Self::deliver(&persisters, changeset);
        if !released.is_empty() {
            let mut store = self.store.write().await;
            for wallet_id in &released {
                store.forget_wallet_scan(*wallet_id);
            }
        }
        let delivered_unspent: Vec<(SubwalletId, [u8; 32])> = delivered_unspent
            .into_iter()
            .filter(|(id, _)| !released.contains(&id.wallet_id))
            .collect();
        discarded.extend(released);
        if delivered_unspent.is_empty() {
            return discarded;
        }
        let mut correction = ShieldedChangeSet::default();
        {
            let store = self.store.read().await;
            for (id, nullifier) in delivered_unspent {
                let spent = store.is_note_spent(id, &nullifier).unwrap_or_else(|e| {
                    tracing::warn!(
                        wallet_id = %hex::encode(id.wallet_id),
                        account = id.account_index,
                        error = %e,
                        "Could not re-check a synced note's spent flag after queueing it"
                    );
                    false
                });
                if !spent {
                    continue;
                }
                // Also save the note itself, the store's copy (the current
                // one): the host may not have the row for `nullifiers_spent`
                // to flip yet.
                match store.get_note(id, &nullifier) {
                    Ok(Some(note)) => correction.record_note(id, note),
                    Ok(None) => {}
                    Err(e) => tracing::warn!(
                        wallet_id = %hex::encode(id.wallet_id),
                        account = id.account_index,
                        error = %e,
                        "Could not read a synced note to save it spent after queueing it"
                    ),
                }
                correction.record_nullifier_spent(id, nullifier);
            }
        }
        if !correction.is_empty() {
            Self::deliver(&persisters, correction);
        }
        discarded
    }

    /// Split `changeset` per wallet and queue each slice on that wallet's
    /// persister. Returns the wallets that have none, whose slice was
    /// dropped.
    fn deliver(
        persisters: &BTreeMap<WalletId, WalletPersister>,
        changeset: ShieldedChangeSet,
    ) -> BTreeSet<WalletId> {
        let mut without_persister = BTreeSet::new();
        for (wallet_id, cs) in changeset.split_by_wallet_id() {
            let Some(persister) = persisters.get(&wallet_id) else {
                tracing::warn!(
                    wallet_id = %hex::encode(wallet_id),
                    "Shielded sync changeset dropped: the wallet's registration went away during \
                     the pass"
                );
                without_persister.insert(wallet_id);
                continue;
            };
            let full = PlatformWalletChangeSet {
                shielded: Some(cs),
                ..Default::default()
            };
            if let Err(e) = persister.store(full) {
                tracing::warn!(
                    wallet_id = %hex::encode(wallet_id),
                    error = %e,
                    "Failed to queue shielded changeset from coordinator"
                );
            }
        }
        without_persister
    }

    /// The empty summary of a pass whose scan was cut short, for `reason`
    /// (a stop, or a gap between fetched ranges). The scan may have appended
    /// new leaves before it ended, so the chain has moved past whatever the
    /// last completed pass saw: drop the caught-up stamp so the next pass
    /// walks Platform at once instead of taking the cooldown skip.
    fn cut_short_pass_summary(&self, reason: &'static str) -> ShieldedSyncPassSummary {
        if let Ok(mut guard) = self.last_caught_up_at.lock() {
            *guard = None;
        }
        tracing::debug!(
            reason,
            "Coordinator sync cut short; the scan published nothing"
        );
        ShieldedSyncPassSummary::default()
    }

    /// Network-wide cooldown gate: whether a non-forced pass should skip
    /// because the last one caught up less than [`CAUGHT_UP_COOLDOWN`] ago.
    /// Reads the stamp without holding its `std::sync::Mutex` past the
    /// call (it is `!Send` across awaits).
    fn within_cooldown(&self, force: bool) -> bool {
        if force {
            return false;
        }
        let remaining = self
            .last_caught_up_at
            .lock()
            .ok()
            .and_then(|guard| *guard)
            .map(|when| CAUGHT_UP_COOLDOWN.saturating_sub(when.elapsed()))
            .filter(|remaining| !remaining.is_zero());
        if let Some(remaining) = remaining {
            tracing::debug!(
                cooldown_remaining_secs = remaining.as_secs(),
                cooldown_total_secs = CAUGHT_UP_COOLDOWN.as_secs(),
                "Coordinator sync skipped — within caught-up cooldown"
            );
        }
        remaining.is_some()
    }

    /// Snapshot of every registered subwallet and its viewing keys.
    async fn subwallet_snapshot(&self) -> Vec<(SubwalletId, AccountViewingKeys)> {
        let accounts = self.accounts.read().await;
        accounts.iter().map(|(id, v)| (*id, v.clone())).collect()
    }

    /// Build a `ShieldedSyncPassSummary` where every registered
    /// wallet's outcome is the supplied error string. Used when
    /// the network-wide SDK note scan (sync_notes_across) errors
    /// before any per-wallet result can be produced.
    fn fail_all_wallets(
        &self,
        subwallets: &[(SubwalletId, AccountViewingKeys)],
        e: &crate::error::PlatformWalletError,
    ) -> ShieldedSyncPassSummary {
        let mut wallet_ids: Vec<WalletId> = subwallets.iter().map(|(id, _)| id.wallet_id).collect();
        wallet_ids.sort_unstable();
        wallet_ids.dedup();
        let mut summary = ShieldedSyncPassSummary::default();
        for wallet_id in wallet_ids {
            tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                error = %e,
                "Network-wide shielded sync failed"
            );
            summary
                .wallet_results
                .insert(wallet_id, WalletShieldedOutcome::Err(e.to_string()));
        }
        summary.sync_unix_seconds = Self::now_unix();
        summary
    }

    fn now_unix() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }

    /// Pre-scan half of the stranded-reservation release and of the private
    /// payment expiry: snapshot the anchored reservations armed right now and
    /// the wallets' private payment journal records, then fetch Platform's
    /// recorded anchor set with the height of its proof, or `None` when there
    /// is nothing to do.
    ///
    /// MUST run before the pass's note scan — the release's fund-safety
    /// argument ([`Self::release_stranded_spends`]) rests on both the
    /// snapshot and the set predating the scan's spent-note reconcile. The
    /// journal is read before the set: a payment journaled after the fetch
    /// may name a newer anchor than the set holds, so it is no candidate this
    /// pass ([`Self::discharge_expired_private_payments`]). When one of them
    /// names its anchor without the anchor's height and the store bounds the
    /// trees such anchors came from, the pool's proved leaf count is fetched
    /// first, before the set ([`HeightlessAnchorEvidence`]).
    ///
    /// Skips the network round-trip when neither an anchored reservation nor
    /// a journal record exists (the common case), and treats a
    /// recorded-anchor fetch failure as non-fatal: a sync must not fail
    /// because that query hiccupped, and the release simply waits for the
    /// next pass.
    async fn prefetch_stranded_release(
        &self,
        subwallets: &[(SubwalletId, AccountViewingKeys)],
    ) -> Option<PreScanEvidence> {
        // Gather anchored reservations across every synced subwallet, and the
        // journal records of their wallets. The common case is none, and then
        // the network round-trip is skipped.
        let (stale, journal, tree_bounds, tree_size) = {
            let store = self.store.read().await;
            let mut stale: Vec<(SubwalletId, StalePendingSpend)> = Vec::new();
            for (id, _) in subwallets {
                match store.stale_pending_spends(*id) {
                    Ok(entries) => stale.extend(entries.into_iter().map(|entry| (*id, entry))),
                    Err(e) => tracing::warn!(
                        wallet_id = %hex::encode(id.wallet_id),
                        account = id.account_index,
                        error = %e,
                        "shielded reservation release: stale_pending_spends failed; skipping subwallet"
                    ),
                }
            }
            let journal = private_payment_journal_snapshot(
                &*store,
                subwallets.iter().map(|(id, _)| id.wallet_id),
            );
            if stale.is_empty() && journal.is_empty() {
                return None;
            }
            let tree_bounds = heightless_tree_bounds(&*store, &stale, &journal);
            (stale, journal, tree_bounds, store.tree_size().ok())
        };

        use dash_sdk::platform::fetch_current_no_parameters::FetchCurrent;
        // The pool's leaf count, read before the anchor set so that it is
        // proved at or below the set's height whenever both reads reach
        // nodes at the same tip. A count proved above that height shows
        // nothing this pass ([`HeightlessAnchorEvidence::recorded_by`]).
        let heightless = match tree_bounds {
            Some((tree_bound, anchor_floors)) => {
                match dash_sdk::query_types::ShieldedNotesCount::fetch_current_with_metadata(
                    &self.sdk,
                )
                .await
                {
                    Ok((dash_sdk::query_types::ShieldedNotesCount(pool_leaves), metadata)) => {
                        Some(HeightlessAnchorEvidence {
                            tree_bound,
                            pool_leaves,
                            pool_height: metadata.height,
                            anchor_floors,
                        })
                    }
                    Err(e) => {
                        tracing::warn!(
                            error = %e,
                            "shielded reservation release: failed to fetch the pool's leaf \
                             count; records without an anchor height stay this pass"
                        );
                        None
                    }
                }
            }
            None => None,
        };
        let fetch_started = self.anchor_cache.stamp();
        match dash_sdk::query_types::ShieldedAnchors::fetch_current_with_metadata(&self.sdk).await {
            Ok((dash_sdk::query_types::ShieldedAnchors(anchors), metadata)) => {
                let recorded: HashSet<[u8; 32]> = anchors.into_iter().collect();
                if let Some(tree_size) = tree_size {
                    self.anchor_cache.insert(
                        Arc::new(recorded.clone()),
                        fetch_started,
                        tree_size,
                        metadata.height,
                    );
                }
                Some(PreScanEvidence {
                    stale,
                    journal,
                    recorded,
                    recorded_height: metadata.height,
                    heightless,
                })
            }
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    "shielded reservation release: failed to fetch the recorded anchor set; \
                     skipping this pass"
                );
                None
            }
        }
    }

    /// Release any stranded shielded-spend reservation whose recorded
    /// anchor Platform has pruned.
    ///
    /// A spend that returns broadcast-accepted-but-unconfirmed keeps its
    /// note reservation (so a retry can't double-spend a note that may in
    /// fact have landed), released only when the tx lands or the app
    /// restarts. A spend accepted but that never lands would otherwise
    /// strand its notes for the whole session. Here, after the pass's
    /// spent-note reconcile, a reservation from the PRE-scan `snapshot` is
    /// released once `evidence` proves its anchor pruned
    /// ([`PrunedAnchorEvidence::proves_pruned`]): `validate_anchor_exists`
    /// accepts a spend only while its anchor is retained
    /// (`shielded_anchor_retention_blocks = 1000`), so once the anchor is
    /// pruned the transition can never execute. The notes are freed and the
    /// linked activity row flipped to Failed so the UI shows a clear,
    /// retryable failure instead of "Pending" forever. The on-chain
    /// nullifier set stays the authoritative double-spend guard.
    ///
    /// Fund-safe by construction, resting on two facts:
    ///
    /// 1. The evidence is pinned to the anchor set's proved height H: the
    ///    reservation's anchor was in a set proved at or below H, so the set
    ///    at H lacks it only once it was pruned (an anchor absent but read
    ///    above H may be newer than the set), and the pass's note scan,
    ///    covering H, replayed every nullifier spent at or below H. So if
    ///    that spend executed, it did so at or below H, and the reconcile
    ///    already cleared its reservation, which fact 2 catches. Short of
    ///    that, as with a scan whose proofs are a block behind the set's,
    ///    nothing is released this pass.
    /// 2. Each release is a check-and-clear under a single store write
    ///    guard: the reservation is cleared only while the nullifier is
    ///    still armed with the snapshot's exact anchor, height + activity. A
    ///    reservation resolved concurrently (the reconcile above, or the
    ///    spend's own result-wait confirming mid-pass) — or cleared and
    ///    re-armed by a retry with a fresh anchor — is skipped, and its
    ///    activity row is left alone.
    ///    The linked activity row is failed under that same guard
    ///    ([`fail_released_spend_row`]), so a result that settles the spend
    ///    right after the release finds the row failed, not pending.
    ///
    /// A still-recorded (slow-but-landing) spend is never released, and an
    /// anchor-less reservation (reserved but not yet built) is never in the
    /// snapshot (`stale_pending_spends` returns only anchored entries). A
    /// reservation whose anchor height is not known (one restored from a
    /// record saved before heights were kept) gets H once the set at H
    /// holds its anchor ([`ShieldedStore::note_anchor_recorded`]), and is
    /// released only on a later set that lacks it, or on a set that lacks it
    /// with the pool proved, at or below that set's height, to have reached
    /// the tree the anchor is a root of ([`HeightlessAnchorEvidence`]).
    async fn release_stranded_spends(
        &self,
        snapshot: Vec<(SubwalletId, StalePendingSpend)>,
        evidence: PrunedAnchorEvidence<'_>,
    ) {
        // Persister map is only written on wallet register/unregister —
        // one read acquisition covers the whole loop.
        let persisters = self.persisters.read().await;
        // Every note of a multi-note spend carries the same activity id:
        // flip each linked row once, not once per nullifier.
        let mut flipped: HashSet<[u8; 32]> = HashSet::new();
        // Reservations whose anchor height is not known, and whose anchor the
        // set at H holds: given H, a later set lacking it shows it pruned.
        let mut seen_recorded: std::collections::BTreeSet<(SubwalletId, [u8; 32])> =
            std::collections::BTreeSet::new();
        for (id, (nullifier, anchor, activity_id, anchor_height)) in snapshot {
            if anchor_height.is_none() && evidence.recorded.contains(&anchor) {
                seen_recorded.insert((id, anchor));
            }
            // Fund-safety invariant: release ONLY on proof the anchor was
            // pruned with the scan covering it. A still-recorded anchor may
            // yet land; an absent one read above H may be newer than the set.
            if !evidence.proves_pruned(&anchor, anchor_height) {
                continue;
            }
            // Check-and-clear under ONE write acquisition: the snapshot
            // entry is released only while the nullifier is still armed
            // with the SAME anchor + activity. A reservation cleared
            // mid-scan and re-armed by a retry (same note, fresh anchor
            // and activity) must not be judged against the pre-scan set —
            // its anchor may postdate the fetch; it gets checked next pass.
            let failed_row = {
                let mut store = self.store.write().await;
                let still_same = match store.stale_pending_spends(id) {
                    Ok(current) => current.iter().any(|(n, a, act, height)| {
                        *n == nullifier
                            && *a == anchor
                            && *act == activity_id
                            && *height == anchor_height
                    }),
                    Err(e) => {
                        tracing::warn!(
                            wallet_id = %hex::encode(id.wallet_id),
                            account = id.account_index,
                            error = %e,
                            "shielded reservation release: stale_pending_spends failed; skipping entry"
                        );
                        continue;
                    }
                };
                if !still_same {
                    // Resolved (landed and reconciled, result-wait
                    // confirmed) or re-armed by a retry while this pass
                    // was scanning. Nothing to release — leave the
                    // activity row alone.
                    tracing::debug!(
                        wallet_id = %hex::encode(id.wallet_id),
                        account = id.account_index,
                        nullifier = %hex::encode(nullifier),
                        "shielded reservation release: reservation resolved or re-armed; skipping"
                    );
                    continue;
                }
                // A token pool spend's token note hold is marked before its
                // saved record goes, so the token note sweep tells it from a
                // spend never sent (`release_orphaned_token_reservations`).
                // Marked first: an interruption between the two leaves the
                // record, which the next pass judges again.
                if let Some(entry_id) = activity_id {
                    if let Err(e) = store.with_token_pool_conn(|conn| {
                        super::token_pool::mark_fee_anchor_pruned(conn, id, &entry_id)
                    }) {
                        tracing::warn!(
                            wallet_id = %hex::encode(id.wallet_id),
                            account = id.account_index,
                            error = %e,
                            "shielded reservation release: the token note hold was not marked; \
                             the spend's record stays until it is"
                        );
                        continue;
                    }
                }
                match store.clear_pending(id, &nullifier) {
                    // `still_same` held under this same guard, so the clear
                    // removes exactly the snapshot's reservation.
                    Ok(true) => {}
                    Ok(false) => continue,
                    Err(e) => {
                        tracing::warn!(
                            wallet_id = %hex::encode(id.wallet_id),
                            account = id.account_index,
                            error = %e,
                            "shielded reservation release: clear_pending failed"
                        );
                        continue;
                    }
                }
                // The linked row is failed under the guard that released the
                // reservation: a result that settles the spend right after
                // (an affected-state snapshot, `settle_affected_state_spend`)
                // then finds it failed, never pending with its notes already
                // released. Every note of a multi-note spend carries the same
                // activity id: the row is failed once, with the first release.
                activity_id
                    .filter(|entry_id| flipped.insert(*entry_id))
                    .and_then(|entry_id| fail_released_spend_row(&mut *store, id, &entry_id))
            };
            tracing::info!(
                wallet_id = %hex::encode(id.wallet_id),
                account = id.account_index,
                nullifier = %hex::encode(nullifier),
                anchor = %hex::encode(anchor),
                "shielded reservation released: its recorded anchor was pruned, so the stranded \
                 spend can never execute; freeing the notes"
            );
            // The host is told once the store guard is released, through
            // the wallet's own persister.
            if let Some(failed) = failed_row {
                super::operations::queue_shielded_changeset(
                    persisters.get(&id.wallet_id),
                    id.wallet_id,
                    changeset_for_entry(id, failed),
                );
            }
        }
        if !seen_recorded.is_empty() {
            let mut store = self.store.write().await;
            for (id, anchor) in seen_recorded {
                if let Err(e) = store.note_anchor_recorded(id, &anchor, evidence.height) {
                    tracing::warn!(
                        wallet_id = %hex::encode(id.wallet_id),
                        account = id.account_index,
                        error = %e,
                        "shielded reservation release: the anchor's recorded height was not \
                         kept; its reservations stay until it is"
                    );
                }
            }
        }
    }

    /// Discharge the private payment journal records of payments proven
    /// expired, durably, and note them on their wallet's persister so the
    /// wallet releases the pairs they hold
    /// (`WalletPersister::note_discharged_private_entries`).
    ///
    /// The candidates are `journal`, the records the pass read before it
    /// fetched the anchor set `evidence` holds, proved at H. A payment is
    /// proven never to execute when:
    ///
    /// 1. its record still reads in the journal exactly as `journal` has it:
    ///    a payment journaled since, or armed again, may name an anchor newer
    ///    than the set;
    /// 2. `evidence` proves its anchor pruned
    ///    ([`PrunedAnchorEvidence::proves_pruned`], the rule the note release
    ///    judges by): read from a set proved at or below H
    ///    (`anchor_height`), or, for a record without it, recorded at or
    ///    below H as the pool's proved leaf count shows
    ///    ([`HeightlessAnchorEvidence`]), absent from the set at H, and the
    ///    pass's note scan covering H. A pruned root never re-enters the set, so the
    ///    transition cannot execute above H
    ///    (`shielded_anchor_retention_blocks` 1000, pruned every
    ///    `shielded_anchor_pruning_interval` 100 blocks);
    /// 3. its entry is absent from DashPay's private contact request store,
    ///    read raw through its end with every page proved at or above H
    ///    ([`Self::private_contact_requests_held`]): an entry starts with its
    ///    commitment, so none needs opening. The transition appends its entry
    ///    in the block that spends its inputs, so an entry absent at or above
    ///    H, the transition unable to execute above H, shows it never
    ///    executed. Whether its inputs are spent does not matter: a competing
    ///    spend that consumed them does not keep its pair held.
    ///
    /// Anything short of that discharges nothing this pass, and the next pass
    /// retries: a scan or a store read below H, a read that fails, a record
    /// changed since. A relay refusal or a missing redrive record is never
    /// taken as proof. Point 1 is checked again under the store write guard
    /// that discharges the record.
    pub(crate) async fn discharge_expired_private_payments(
        &self,
        journal: &[(WalletId, PrivatePaymentRecord)],
        evidence: PrunedAnchorEvidence<'_>,
    ) {
        let recorded_height = evidence.height;
        // Entries found landed before are no candidates: their payments
        // executed. One whose record is gone was read back and leaves.
        let landed: BTreeSet<(WalletId, [u8; 32])> = {
            let mut landed = self
                .landed_private_payments
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            landed.retain(|(wallet_id, commitment)| {
                journal
                    .iter()
                    .any(|(owner, record)| owner == wallet_id && record.commitment == *commitment)
            });
            landed.clone()
        };
        let pruned: Vec<&(WalletId, PrivatePaymentRecord)> = journal
            .iter()
            .filter(|(wallet_id, record)| !landed.contains(&(*wallet_id, record.commitment)))
            .filter(|(_, record)| evidence.proves_pruned(&record.anchor, record.anchor_height))
            .collect();
        if pruned.is_empty() {
            return;
        }
        let candidates: Vec<(WalletId, PrivatePaymentRecord)> = {
            let store = self.store.read().await;
            pruned
                .into_iter()
                .filter(|(wallet_id, record)| unchanged(&*store, *wallet_id, record))
                .cloned()
                .collect()
        };
        if candidates.is_empty() {
            return;
        }
        let commitments: BTreeMap<[u8; 32], Option<[u8; 32]>> = candidates
            .iter()
            .map(|(_, record)| (record.commitment, record.entry_hash))
            .collect();
        // Each entry is appended at or after its sender's read position when
        // it paid; a record that kept none is read for from the store's start.
        let start = candidates
            .iter()
            .map(|(_, record)| record.store_position)
            .try_fold(u64::MAX, |lowest, position| position.map(|p| lowest.min(p)))
            .unwrap_or(0);
        let held = match self
            .private_contact_requests_held(&commitments, start, recorded_height)
            .await
        {
            Ok(held) => held,
            Err(error) => {
                tracing::warn!(
                    %error,
                    "private payment expiry: the private contact request store was not read at \
                     the anchor set's height; retried next pass"
                );
                return;
            }
        };
        // An entry the store holds at or above H executed: its record waits
        // for a private sync to read it back, and no later pass reads the
        // store again for it.
        self.landed_private_payments
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend(
                candidates
                    .iter()
                    .filter(|(_, record)| held.contains(&record.commitment))
                    .map(|(wallet_id, record)| (*wallet_id, record.commitment)),
            );
        let persisters = self.persisters.read().await;
        let mut store = self.store.write().await;
        for (wallet_id, record) in candidates {
            if held.contains(&record.commitment) || !unchanged(&*store, wallet_id, &record) {
                continue;
            }
            match store.discharge_private_payment(wallet_id, &record.commitment) {
                Ok(_) => {
                    tracing::info!(
                        wallet_id = %hex::encode(wallet_id),
                        commitment = %hex::encode(record.commitment),
                        "a private payment's anchor was pruned and its entry is absent from the \
                         store: it never executed and never can, its pair is freed"
                    );
                    if let Some(persister) = persisters.get(&wallet_id) {
                        persister.note_discharged_private_entries([record.commitment]);
                    }
                }
                Err(error) => tracing::warn!(
                    wallet_id = %hex::encode(wallet_id),
                    %error,
                    "an expired private payment's journal record was not discharged; retried \
                     next pass"
                ),
            }
        }
    }

    /// Which of `candidates` DashPay's private contact request store holds,
    /// read now from `start` through the end its first page shows, raw: an
    /// entry starts with its commitment, and is taken as the candidate's only
    /// when the whole entry hashes to the hash the candidate's journal record
    /// kept (`PrivatePaymentRecord::entry_hash`), as anyone who saw the
    /// commitment can append an entry starting with it; a record saved before
    /// the hash was kept matches on the commitment. Only the matches are kept,
    /// though every entry is read to show the others absent. Every page must
    /// be proved at or above `floor`, the first page's end with it: a page
    /// below fails the read, as the store it shows may predate the floor.
    pub(crate) async fn private_contact_requests_held(
        &self,
        candidates: &BTreeMap<[u8; 32], Option<[u8; 32]>>,
        start: u64,
        floor: u64,
    ) -> Result<HashSet<[u8; 32]>, PlatformWalletError> {
        let contract_id = dashpay_contract()?.id();
        let mut pages = std::pin::pin!(self.sdk.private_document_pages_with_heights(
            contract_id,
            PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
            start,
            MAX_CONCURRENT_PRIVATE_DOCUMENT_PAGE_FETCHES,
        ));
        let mut held = HashSet::new();
        let mut read = false;
        while let Some(page) = pages.next().await {
            let (page, heights) = page?;
            // Every read the page holds, at or above the floor.
            let height = heights.min;
            if height < floor {
                return Err(PlatformWalletError::ShieldedSyncFailed(format!(
                    "the private contact request store's page from position {} is proved at \
                     height {height}, below {floor}",
                    page.start_position
                )));
            }
            read = true;
            for entry in page.entries.entries {
                let Some(commitment) = entry
                    .data
                    .get(..32)
                    .and_then(|commitment| <[u8; 32]>::try_from(commitment).ok())
                else {
                    continue;
                };
                let matches = candidates.get(&commitment).is_some_and(|hash| match hash {
                    Some(hash) => <[u8; 32]>::from(Sha256::digest(&entry.data)) == *hash,
                    None => true,
                });
                if matches {
                    held.insert(commitment);
                }
            }
        }
        if !read {
            return Err(PlatformWalletError::ShieldedSyncFailed(
                "the private contact request store returned no page".to_string(),
            ));
        }
        Ok(held)
    }

    /// Derive best-effort activity entries from each subwallet's
    /// persisted scan data and add the new ones to `changeset`.
    ///
    /// For each subwallet: read all notes + OVK-recovered outgoing notes
    /// from the store, classify the recipient of each outgoing note as
    /// own-vs-external by testing it against the subwallet's IVK (the
    /// `diversifier_index` check — Orchard addresses are diversified, so
    /// a fixed address list can't be used), build the
    /// [`super::activity::ScanDeriveInput`], and run
    /// [`super::activity::derive_activity_from_scan_data`] against the
    /// entry ids already on file (live entries win). Newly derived
    /// entries are saved to the store and recorded on `changeset` so they
    /// reach the host persister on this pass's flush.
    ///
    /// All client-side (Option B): no node / DAPI query, only data the
    /// store already holds.
    async fn derive_activity_into_changeset(
        &self,
        subwallets: &[(SubwalletId, AccountViewingKeys)],
        changeset: &mut crate::changeset::ShieldedChangeSet,
    ) -> Result<(), crate::error::PlatformWalletError> {
        use super::activity::{derive_activity_from_scan_data, ScanDeriveInput};

        for (id, views) in subwallets {
            // The SQLite recovery choice is authoritative even if the host's
            // activity write failed or a stale snapshot still says Pending.
            {
                let mut store = self.store.write().await;
                for record in store
                    .pending_redrives(*id)
                    .map_err(PlatformWalletError::from)?
                {
                    if !record.identity_user_abandoned {
                        continue;
                    }
                    if let Some(mut entry) = store
                        .get_activity_by_entry_id(*id, &record.activity_id)
                        .map_err(PlatformWalletError::from)?
                    {
                        if entry.status != ShieldedActivityStatus::Confirmed {
                            entry.status = ShieldedActivityStatus::Unknown;
                            store
                                .save_activity(*id, &entry)
                                .map_err(PlatformWalletError::from)?;
                            changeset.record_activity_entry(*id, entry);
                        }
                    }
                }
            }
            // Read pass: snapshot the inputs under a shared lock, then
            // release it before the CPU-bound classification — holding
            // the WRITE lock across the whole derivation would serialize
            // every other store consumer for the full window. Anything a
            // live recorder lands between the two passes is caught by the
            // overlap re-check under the write lock below.
            let (input, existing_cmxs, redrives) = {
                let store = self.store.read().await;
                let notes = store.get_all_notes(*id).map_err(|e| {
                    crate::error::PlatformWalletError::ShieldedStoreError(e.to_string())
                })?;
                let outgoing = store.get_outgoing_notes(*id).map_err(|e| {
                    crate::error::PlatformWalletError::ShieldedStoreError(e.to_string())
                })?;
                if notes.is_empty() && outgoing.is_empty() {
                    continue;
                }

                // Own-recipient set: an outgoing note whose recipient the
                // subwallet's IVK recognizes is self-change, not a payment
                // out.
                let own_addresses: Vec<Vec<u8>> = outgoing
                    .iter()
                    .filter(|o| views.is_own_recipient(&o.recipient))
                    .map(|o| o.recipient.clone())
                    .collect();

                // Map every stored entry's visible output cmx to the owning
                // entry id, so the deriver can dedupe by cmx OVERLAP (not
                // exact id): a same-block cluster that merges two live ops
                // hashes to an id matching neither, but its cmxs still
                // overlap both.
                let existing_cmxs: BTreeMap<[u8; 32], [u8; 32]> = store
                    .get_activity(*id, 0, usize::MAX)
                    .map_err(|e| {
                        crate::error::PlatformWalletError::ShieldedStoreError(e.to_string())
                    })?
                    .into_iter()
                    .flat_map(|entry| entry.note_cmxs.into_iter().map(move |c| (c, entry.id)))
                    .collect();

                (
                    ScanDeriveInput {
                        notes,
                        outgoing,
                        own_addresses,
                    },
                    existing_cmxs,
                    store.pending_redrives(*id).map_err(|e| {
                        crate::error::PlatformWalletError::ShieldedStoreError(e.to_string())
                    })?,
                )
            };

            // Lock-free classification.
            let derived = derive_activity_from_scan_data(&input, &existing_cmxs);
            // The host may have lost the live activity row, and one scan batch
            // may merge several payments into a different activity id. Match
            // the signed debit's complete output set against proven scan data
            // independently of activity grouping and status upgrades.
            let observed_cmxs: HashSet<[u8; 32]> = input
                .notes
                .iter()
                .map(|note| note.cmx)
                .chain(input.outgoing.iter().map(|note| note.cmx))
                .collect();
            let confirmed_identity_debits: Vec<[u8; 32]> = redrives
                .iter()
                .filter_map(|redrive| {
                    let cmxs = identity_redrive_output_cmxs(redrive, views).ok()?;
                    cmxs.iter()
                        .all(|cmx| observed_cmxs.contains(cmx))
                        .then_some(redrive.activity_id)
                })
                .collect();
            if derived.new_entries.is_empty()
                && derived.confirmations.is_empty()
                && confirmed_identity_debits.is_empty()
            {
                continue;
            }

            // Write pass: only the upserts hold the write lock.
            let mut store = self.store.write().await;
            // Persist guard removal before any activity upsert. A failed clear
            // remains retryable even when the activity is already Confirmed.
            for activity_id in confirmed_identity_debits {
                store.clear_redrive(*id, &activity_id).map_err(|e| {
                    crate::error::PlatformWalletError::ShieldedStoreError(e.to_string())
                })?;
            }
            // Re-check cmx overlap against the CURRENT activity rows
            // before inserting: a live recorder may have written a richer
            // row (kind / fee / memo / created identity id) for the same
            // cmx set between the read snapshot and here. Saving the
            // scan-derived entry anyway would either clobber that row
            // (id collision) or duplicate it (id mismatch), and scan-only
            // data can never reconstruct the lost live fields. Overlapped
            // clusters degrade to confirmation sightings instead — same
            // treatment the classifier gives overlaps it can see.
            let current_cmxs: BTreeMap<[u8; 32], [u8; 32]> = store
                .get_activity(*id, 0, usize::MAX)
                .map_err(|e| crate::error::PlatformWalletError::ShieldedStoreError(e.to_string()))?
                .into_iter()
                .flat_map(|entry| entry.note_cmxs.into_iter().map(move |c| (c, entry.id)))
                .collect();
            let confirmations = derived.confirmations;
            for entry in derived.new_entries {
                let overlapped: std::collections::BTreeSet<[u8; 32]> = entry
                    .note_cmxs
                    .iter()
                    .filter_map(|c| current_cmxs.get(c))
                    .copied()
                    .collect();
                if !overlapped.is_empty() {
                    // A live recorder raced a richer row in between the
                    // read snapshot and here. Scan-derived entries carry
                    // no height (their batch's proof-anchor height is
                    // not an inclusion height — see
                    // `derive_activity_from_scan_data`), so there is no
                    // sighting to record from this side; the NEXT pass's
                    // deriver sees the same cluster overlap and emits
                    // the `(id, observed_at_height)` sighting that
                    // flips a still-Pending raced row.
                    continue;
                }
                // Retire note-spend redrives linked to the reconstructed row.
                // Identity debits use the complete output-set check above.
                let owners: Vec<SubwalletId> = store
                    .pending_redrives_for_wallet(id.wallet_id)
                    .map_err(|e| {
                        crate::error::PlatformWalletError::ShieldedStoreError(e.to_string())
                    })?
                    .into_iter()
                    .filter_map(|(owner, redrive)| {
                        (!redrive.nullifiers.is_empty() && redrive.activity_id == entry.id)
                            .then_some(owner)
                    })
                    .collect();
                for owner in owners {
                    store.clear_redrive(owner, &entry.id).map_err(|e| {
                        crate::error::PlatformWalletError::ShieldedStoreError(e.to_string())
                    })?;
                }
                store.save_activity(*id, &entry).map_err(|e| {
                    crate::error::PlatformWalletError::ShieldedStoreError(e.to_string())
                })?;
                changeset.record_activity_entry(*id, entry);
            }
            // On-chain sightings of clusters that already have a row:
            // upgrade still-`Pending` (or height-less) rows to Confirmed
            // at the observed height. This is the flip the ambiguous
            // post-broadcast paths (`ShieldedSpendUnconfirmed` /
            // `ShieldedBroadcastUnconfirmed`) leave to the scan. The
            // upgrade rewrites the STORED entry via `with_status`, so the
            // live entry's richer fields (kind / fee / memo /
            // counterparty) survive untouched.
            for (entry_id, height) in confirmations {
                let stored = store
                    .get_activity_by_entry_id(*id, &entry_id)
                    .map_err(|e| {
                        crate::error::PlatformWalletError::ShieldedStoreError(e.to_string())
                    })?;
                let Some(stored) = stored else { continue };
                // Chain truth wins: a row marked Failed by a client-side
                // post-broadcast error whose outputs are later observed
                // on-chain was not actually a failure — upgrade it. (We
                // observed exactly this on devnet: the rc.1 result-proof
                // fetch failure marked an actually-landed identity-create
                // as failed; the cluster's cmxs appearing on-chain is
                // ground truth that the operation executed.) The gate is
                // therefore `Pending || block_height.is_none()`, which
                // also catches those Failed-no-height rows; only a
                // Confirmed-with-height row is final.
                // Scan-derived rows (`created_at_ms == 0`) are
                // permanently height-less BY DESIGN — their inclusion
                // height is unknowable client-side (see the entry's
                // `block_height` doc). Without this exemption, the very
                // next pass's sighting for the row's own cluster would
                // match the height-less gate below and stamp the
                // discovering batch's proof-anchor (scan-tip) height
                // back onto the row — reintroducing the exact artifact
                // the deriver deliberately does not write. Live rows keep both
                // arms: the Pending flip and the height backfill (their
                // sighting arrives near-tip, so the bound is within a
                // few blocks of inclusion).
                let is_scan_derived = stored.created_at_ms == 0;
                let needs_upgrade = stored.status
                    == super::activity::ShieldedActivityStatus::Pending
                    || (stored.block_height.is_none() && !is_scan_derived);
                if !needs_upgrade {
                    continue;
                }
                let upgraded = super::activity_recorder::with_status(
                    &stored,
                    super::activity::ShieldedActivityStatus::Confirmed,
                    Some(height),
                );
                // Retire note-spend redrives before the Confirmed activity
                // suppresses later status upgrades. Identity debits were
                // reconciled separately from their complete output sets above.
                let owners: Vec<SubwalletId> = store
                    .pending_redrives_for_wallet(id.wallet_id)
                    .map_err(|e| {
                        crate::error::PlatformWalletError::ShieldedStoreError(e.to_string())
                    })?
                    .into_iter()
                    .filter_map(|(owner, redrive)| {
                        (!redrive.nullifiers.is_empty() && redrive.activity_id == entry_id)
                            .then_some(owner)
                    })
                    .collect();
                for owner in owners {
                    store.clear_redrive(owner, &entry_id).map_err(|e| {
                        crate::error::PlatformWalletError::ShieldedStoreError(e.to_string())
                    })?;
                }
                store.save_activity(*id, &upgraded).map_err(|e| {
                    crate::error::PlatformWalletError::ShieldedStoreError(e.to_string())
                })?;
                changeset.record_activity_entry(*id, upgraded);
            }
        }
        Ok(())
    }

    /// Build a pass summary in which every registered wallet is
    /// reported as a cooldown skip. Used by [`sync`](Self::sync)
    /// when the network-wide cooldown is in effect.
    async fn cooldown_skip_summary(&self) -> ShieldedSyncPassSummary {
        use super::sync::{ShieldedSyncSummary, SyncNotesResult};

        let registered_wallet_ids: Vec<WalletId> = {
            let accounts = self.accounts.read().await;
            let mut ids: Vec<WalletId> = accounts.keys().map(|id| id.wallet_id).collect();
            ids.sort_unstable();
            ids.dedup();
            ids
        };

        let mut summary = ShieldedSyncPassSummary::default();
        for wallet_id in registered_wallet_ids {
            summary.wallet_results.insert(
                wallet_id,
                WalletShieldedOutcome::Ok(ShieldedSyncSummary {
                    notes_result: SyncNotesResult::default(),
                    newly_spent_per_account: BTreeMap::new(),
                    balances: BTreeMap::new(),
                    is_cooldown_skip: true,
                }),
            );
        }
        summary.sync_unix_seconds = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        summary
    }
}

/// Report each wallet in `discarded` as skipped rather than synced: its
/// registration went away or changed during the pass, so the note counts and
/// balances the pass computed for it were not all kept and handed to its host
/// ([`NetworkShieldedCoordinator::queue_pass_changeset`]).
fn skip_discarded_wallets(summary: &mut ShieldedSyncPassSummary, discarded: &BTreeSet<WalletId>) {
    for wallet_id in discarded {
        summary
            .wallet_results
            .insert(*wallet_id, WalletShieldedOutcome::Skipped);
    }
}

/// Demux the multi-subwallet sync result into the per-wallet
/// [`ShieldedSyncSummary`] shape that
/// [`PlatformEventManager::on_shielded_sync_completed`] already
/// speaks. The coordinator drives sync at SubwalletId-flat
/// granularity but the host event stream is still per-wallet,
/// so this helper folds per-(wallet_id) slices back into the
/// `BTreeMap<u32, _>` per-account shape consumers expect.
///
/// [`PlatformEventManager::on_shielded_sync_completed`]:
///     crate::events::PlatformEventManager::on_shielded_sync_completed
fn build_per_wallet_summary(
    subwallets: &[(SubwalletId, AccountViewingKeys)],
    notes: &super::sync::MultiSyncNotesResult,
    newly_spent_per_sub: &BTreeMap<SubwalletId, usize>,
    balances_per_sub: &BTreeMap<SubwalletId, u64>,
) -> ShieldedSyncPassSummary {
    use super::sync::{ShieldedSyncSummary, SyncNotesResult};

    // Enumerate distinct wallet_ids in ascending order so the
    // BTreeMap iteration in the consumer is deterministic.
    let mut wallet_ids: Vec<WalletId> = subwallets.iter().map(|(id, _)| id.wallet_id).collect();
    wallet_ids.sort_unstable();
    wallet_ids.dedup();

    let mut summary = ShieldedSyncPassSummary::default();
    for wallet_id in wallet_ids {
        let new_notes_per_account: BTreeMap<u32, usize> = notes
            .per_subwallet_new_notes
            .iter()
            .filter(|(id, _)| id.wallet_id == wallet_id)
            .map(|(id, &c)| (id.account_index, c))
            .collect();
        let newly_spent_per_account: BTreeMap<u32, usize> = newly_spent_per_sub
            .iter()
            .filter(|(id, _)| id.wallet_id == wallet_id)
            .map(|(id, &c)| (id.account_index, c))
            .collect();
        let balances: BTreeMap<u32, u64> = balances_per_sub
            .iter()
            .filter(|(id, _)| id.wallet_id == wallet_id)
            .map(|(id, &v)| (id.account_index, v))
            .collect();

        summary.wallet_results.insert(
            wallet_id,
            WalletShieldedOutcome::Ok(ShieldedSyncSummary {
                notes_result: SyncNotesResult {
                    new_notes_per_account,
                    // `total_scanned` is a network property —
                    // every wallet sees the same number of new
                    // positions in the same pass. Surface it on
                    // each per-wallet summary so the host UI can
                    // display it without having to look up the
                    // pass-level value.
                    total_scanned: notes.total_scanned,
                },
                newly_spent_per_account,
                balances,
                is_cooldown_skip: false,
            }),
        );
    }
    summary
}

/// The evidence a sync pass has that an anchor was pruned: Platform's recorded
/// anchor set `recorded`, proved at `height` (H) and read before the pass's
/// note scan, the height that scan covers (`scan_covered_height`,
/// `MultiSyncNotesResult::covered_height`), and, for records that carry no
/// anchor height, what bounds the trees their anchors came from
/// (`heightless`). The one rule the note release
/// ([`NetworkShieldedCoordinator::release_stranded_spends`]) and the private
/// payment expiry
/// ([`NetworkShieldedCoordinator::discharge_expired_private_payments`]) judge
/// an anchor by.
#[derive(Clone, Copy)]
pub(crate) struct PrunedAnchorEvidence<'a> {
    pub(crate) recorded: &'a HashSet<[u8; 32]>,
    pub(crate) height: u64,
    pub(crate) scan_covered_height: Option<u64>,
    /// `None` when the pass gathered none: a record without an anchor height
    /// is then never proven pruned, unless a set is seen holding its anchor
    /// ([`ShieldedStore::note_anchor_recorded`]).
    pub(crate) heightless: Option<&'a HeightlessAnchorEvidence>,
}

impl PrunedAnchorEvidence<'_> {
    /// Whether a spend built on `anchor`, which was in Platform's recorded
    /// set at `anchor_height`, is proven unable to execute above H, with all
    /// it could have done at or below H seen by the note scan:
    ///
    /// 1. the anchor was recorded at or below H: `anchor_height` is known and
    ///    at or below H, or, for one not known, the pool is proved to have
    ///    reached the tree the anchor is a root of at or below H
    ///    ([`HeightlessAnchorEvidence::recorded_by`]). Then the set at H holds
    ///    the anchor unless it was pruned, and the set lacks it: a pruned root
    ///    never re-enters the set, so the spend cannot execute above H. An
    ///    anchor read above H, or at an unknown height without that proof,
    ///    may simply be newer than the set.
    /// 2. the scan covers H: a spend that executed at or below H spent its
    ///    nullifiers where the scan replayed them.
    pub(crate) fn proves_pruned(&self, anchor: &[u8; 32], anchor_height: Option<u64>) -> bool {
        let recorded_by_the_set = match anchor_height {
            Some(read) => read <= self.height,
            None => self
                .heightless
                .is_some_and(|heightless| heightless.recorded_by(anchor, self.height)),
        };
        recorded_by_the_set
            && !self.recorded.contains(anchor)
            && self
                .scan_covered_height
                .is_some_and(|covered| covered >= self.height)
    }
}

/// What shows that an anchor a record names without its height was recorded
/// by a given height.
///
/// Every anchor is the root of the local commitment tree at some size S, and
/// Platform records a root at the end of the first block its pool's tree ends
/// at that size (`record_shielded_pool_anchor_if_changed`), the size never
/// shrinking. So a pool proved to hold S leaves or more at a height has
/// recorded the anchor by then. S is not kept, but two bounds are:
///
/// - S is at most [`Self::tree_bound`], the largest tree the store has held
///   ([`ShieldedStore::legacy_anchor_tree_bound`]): every record this build
///   saves keeps its anchor height, so one without was saved by an earlier
///   build, from a tree no larger than this store held when this build first
///   opened it, and every reset since kept the size it reset first. A reset
///   by an earlier build before that is not seen; the floors below still
///   bound such an anchor's tree. The tree grows only by proved note
///   batches, so the pool reaches that size.
/// - S is more than the position of every note spent on the anchor: a
///   witness to a note proves it in the tree the anchor is a root of
///   ([`Self::anchor_floors`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HeightlessAnchorEvidence {
    /// The largest commitment tree the store has held.
    pub(crate) tree_bound: u64,
    /// The pool's leaf count, proved in this process at [`Self::pool_height`].
    pub(crate) pool_leaves: u64,
    /// The height [`Self::pool_leaves`] was proved at.
    pub(crate) pool_height: u64,
    /// Per anchor of a record without an anchor height, one past the highest
    /// tree position among the notes spent on it that the store holds.
    pub(crate) anchor_floors: BTreeMap<[u8; 32], u64>,
}

impl HeightlessAnchorEvidence {
    /// Whether Platform recorded `anchor`, named without its height, at or
    /// below `height`: the pool was proved at or below `height` to hold at
    /// least [`Self::tree_bound`] leaves, and at least one more than every
    /// note spent on it.
    pub(crate) fn recorded_by(&self, anchor: &[u8; 32], height: u64) -> bool {
        let floor = self.anchor_floors.get(anchor).copied().unwrap_or(0);
        self.pool_height <= height && self.pool_leaves >= self.tree_bound.max(floor)
    }
}

/// The bounds `store` keeps on the trees of the anchors that `stale` and
/// `journal` name without their heights: the largest tree it has held
/// ([`HeightlessAnchorEvidence::tree_bound`]) and the floors of those anchors
/// ([`HeightlessAnchorEvidence::anchor_floors`]). `None` when no anchor is
/// named without its height, or the store keeps no such bound.
pub(crate) fn heightless_tree_bounds<S: ShieldedStore>(
    store: &S,
    stale: &[(SubwalletId, StalePendingSpend)],
    journal: &[(WalletId, PrivatePaymentRecord)],
) -> Option<(u64, BTreeMap<[u8; 32], u64>)> {
    let heightless = stale
        .iter()
        .any(|(_, (_, _, _, anchor_height))| anchor_height.is_none())
        || journal
            .iter()
            .any(|(_, record)| record.anchor_height.is_none());
    if !heightless {
        return None;
    }
    let tree_bound = store.legacy_anchor_tree_bound()?;
    Some((tree_bound, heightless_anchor_floors(store, stale, journal)))
}

/// Per anchor that a reservation in `stale` or a record in `journal` names
/// without its height, one past the highest commitment tree position among
/// the notes spent on it that `store` holds
/// ([`HeightlessAnchorEvidence::anchor_floors`]). A note the store does not
/// hold, or a subwallet whose notes do not read, raises no floor.
fn heightless_anchor_floors<S: ShieldedStore>(
    store: &S,
    stale: &[(SubwalletId, StalePendingSpend)],
    journal: &[(WalletId, PrivatePaymentRecord)],
) -> BTreeMap<[u8; 32], u64> {
    let spends = stale
        .iter()
        .filter(|(_, (_, _, _, anchor_height))| anchor_height.is_none())
        .map(|(id, (nullifier, anchor, _, _))| (*id, *anchor, std::slice::from_ref(nullifier)))
        .chain(
            journal
                .iter()
                .filter(|(_, record)| record.anchor_height.is_none())
                .map(|(wallet_id, record)| {
                    (
                        SubwalletId::new(*wallet_id, record.account_index),
                        record.anchor,
                        record.nullifiers.as_slice(),
                    )
                }),
        );
    let mut positions: BTreeMap<SubwalletId, BTreeMap<[u8; 32], u64>> = BTreeMap::new();
    let mut floors: BTreeMap<[u8; 32], u64> = BTreeMap::new();
    for (id, anchor, nullifiers) in spends {
        let notes = positions
            .entry(id)
            .or_insert_with(|| match store.get_all_notes(id) {
                Ok(notes) => notes
                    .into_iter()
                    .map(|note| (note.nullifier, note.position))
                    .collect(),
                Err(error) => {
                    tracing::warn!(
                        wallet_id = %hex::encode(id.wallet_id),
                        account = id.account_index,
                        %error,
                        "shielded reservation release: the notes do not read; they raise no tree \
                         floor for anchors without a height"
                    );
                    BTreeMap::new()
                }
            });
        for position in nullifiers
            .iter()
            .filter_map(|nullifier| notes.get(nullifier))
        {
            let floor = floors.entry(anchor).or_insert(0);
            *floor = (*floor).max(position.saturating_add(1));
        }
    }
    floors
}

/// What a sync pass reads before its note scan, for the steps after it that
/// may act only on evidence from before the scan
/// ([`NetworkShieldedCoordinator::prefetch_stranded_release`]).
struct PreScanEvidence {
    /// The anchored reservations, for
    /// [`NetworkShieldedCoordinator::release_stranded_spends`].
    stale: Vec<(SubwalletId, StalePendingSpend)>,
    /// The private payment journal records of the synced wallets, read before
    /// the anchor set was fetched, for
    /// [`NetworkShieldedCoordinator::discharge_expired_private_payments`].
    journal: Vec<(WalletId, PrivatePaymentRecord)>,
    /// Platform's recorded anchor set.
    recorded: HashSet<[u8; 32]>,
    /// The height of the proof the anchor set was read from.
    recorded_height: u64,
    /// What bounds the trees of the anchors `stale` and `journal` name
    /// without their heights, read before the anchor set; `None` when none
    /// does, or none was needed.
    heightless: Option<HeightlessAnchorEvidence>,
}

/// The private payment journal records of `wallet_ids`, each wallet once, in
/// order. A wallet whose journal does not read has none here: nothing of it is
/// a candidate for expiry.
pub(crate) fn private_payment_journal_snapshot<S: ShieldedStore>(
    store: &S,
    wallet_ids: impl IntoIterator<Item = WalletId>,
) -> Vec<(WalletId, PrivatePaymentRecord)> {
    let wallets: std::collections::BTreeSet<WalletId> = wallet_ids.into_iter().collect();
    let mut journal = Vec::new();
    for wallet_id in wallets {
        match store.private_payment_journal(wallet_id) {
            Ok(records) => journal.extend(records.into_iter().map(|record| (wallet_id, record))),
            Err(error) => tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                %error,
                "private payment expiry: the journal does not read; no payment of the wallet \
                 is a candidate this pass"
            ),
        }
    }
    journal
}

/// Whether `wallet_id`'s journal still holds `record` exactly as a pass's
/// snapshot read it. A store read that fails says no.
fn unchanged<S: ShieldedStore>(
    store: &S,
    wallet_id: WalletId,
    record: &PrivatePaymentRecord,
) -> bool {
    store
        .private_payment_journal(wallet_id)
        .is_ok_and(|records| records.contains(record))
}

#[cfg(test)]
mod tests;
