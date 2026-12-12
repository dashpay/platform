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
mod tests {
    use super::*;
    use crate::test_support::WipeCountingPersistence;
    use crate::wallet::persister::NoPlatformPersistence;
    use crate::wallet::shielded::keys::OrchardKeySet;
    use std::time::Duration;

    use crate::changeset::{ClientStartState, PersistenceError, PlatformWalletPersistence};
    use crate::wallet::shielded::activity::{
        compute_activity_id, ShieldedActivityEntry, ShieldedActivityKind, ShieldedDirection,
    };
    use crate::wallet::shielded::note_selection::compute_token_purchase_from_pool_fee;
    use crate::wallet::shielded::operations::{
        record_pending_private_document_create, record_pending_token_purchase,
        settle_affected_state_spend, shielded_actions, PrivateDocumentPurpose,
    };
    use crate::wallet::shielded::prover::CachedOrchardProver;
    use crate::wallet::shielded::store::{
        InMemoryShieldedStore, PendingRedrive, PrivateContactPayment, ShieldedNote,
    };
    use crate::wallet::shielded::sync::{
        sync_notes_from_stream, ShieldedSyncSummary, SyncNotesResult,
    };
    use dash_sdk::platform::shielded::notes_sync::types::{DecryptedNote, ShieldedChunkBatch};
    use dash_sdk::platform::shielded::try_decrypt_note;
    use dpp::address_funds::OrchardAddress;
    use dpp::platform_value::BinaryData;
    use dpp::platform_value::Identifier;
    use dpp::serialization::PlatformSerializable;
    use dpp::shielded::builder::{
        build_private_document_create_from_shielded_pool_transition,
        build_token_purchase_from_shielded_pool_transition, ShieldedFeePayer, SpendableNote,
    };
    use dpp::shielded::{compute_private_document_create_from_shielded_pool_fee, SerializedAction};
    use dpp::state_transition::shield_from_identity_transition::v0::ShieldFromIdentityTransitionV0;
    use dpp::state_transition::shielded_transfer_transition::v0::ShieldedTransferTransitionV0;
    use dpp::state_transition::token_purchase_from_shielded_pool_transition::accessors::TokenPurchaseFromShieldedPoolTransitionAccessorsV0;
    use dpp::state_transition::StateTransition;
    use dpp::tokens::calculate_token_id;
    use dpp::version::PlatformVersion;
    use drive_proof_verifier::types::ShieldedEncryptedNote;
    use grovedb_commitment_tree::{
        DashMemo, Domain, ExtractedNoteCommitment, Note, NoteValue, Nullifier, OrchardDomain,
        RandomSeed, Rho, ValueCommitTrapdoor, ValueCommitment,
    };
    use rand::{rngs::OsRng, RngCore};

    fn encrypted_identity_action(keys: &AccountViewingKeys) -> SerializedAction {
        let recipient = keys.default_address;
        let ovk = keys.outgoing_viewing_key.clone();
        let value_credits = 1_000;
        let memo = [0; 36];
        let mut rng = OsRng;

        let (nf, rho) = loop {
            let mut b = [0u8; 32];
            rng.fill_bytes(&mut b);
            if let (Some(nf), Some(rho)) = (
                Nullifier::from_bytes(&b).into_option(),
                Rho::from_bytes(&b).into_option(),
            ) {
                break (nf, rho);
            }
        };
        let rseed = loop {
            let mut b = [0u8; 32];
            rng.fill_bytes(&mut b);
            if let Some(rseed) = RandomSeed::from_bytes(b, &rho).into_option() {
                break rseed;
            }
        };
        let value = NoteValue::from_raw(value_credits);
        let note = Note::from_parts(recipient, value, rho, rseed)
            .into_option()
            .expect("valid note parts");
        let cmx = ExtractedNoteCommitment::from(note.commitment());

        let rcv = loop {
            let mut b = [0u8; 32];
            rng.fill_bytes(&mut b);
            if let Some(rcv) = ValueCommitTrapdoor::from_bytes(b).into_option() {
                break rcv;
            }
        };
        let cv = ValueCommitment::derive(value - NoteValue::from_raw(0), rcv);

        let ne =
            grovedb_commitment_tree::OrchardNoteEncryption::<DashMemo>::new(Some(ovk), note, memo);
        let epk = OrchardDomain::<DashMemo>::epk_bytes(ne.epk());
        let enc = ne.encrypt_note_plaintext();
        let out = ne.encrypt_outgoing_plaintext(&cv, &cmx, &mut rng);

        let mut encrypted_note = Vec::with_capacity(216);
        encrypted_note.extend_from_slice(&epk.0);
        encrypted_note.extend_from_slice(enc.as_ref());
        encrypted_note.extend_from_slice(&out);
        assert_eq!(encrypted_note.len(), 216, "wire note must be 216 bytes");

        SerializedAction {
            cmx: cmx.to_bytes(),
            nullifier: nf.to_bytes(),
            cv_net: cv.to_bytes(),
            rk: [0; 32],
            spend_auth_sig: [0; 64],
            encrypted_note,
        }
    }

    fn identity_guard(keys: &AccountViewingKeys) -> (PendingRedrive, Vec<[u8; 32]>) {
        // Real IVK/OVK encryption, without an expensive proof: this test exercises
        // recovery of stored wire bytes, not consensus admission.
        let actions = vec![
            encrypted_identity_action(keys),
            encrypted_identity_action(keys),
        ];
        let cmxs: Vec<_> = actions.iter().map(|action| action.cmx).collect();
        let transition: StateTransition = ShieldFromIdentityTransitionV0 {
            identity_id: [0x42; 32].into(),
            amount: 2_000,
            actions,
            anchor: [1; 32],
            proof: vec![],
            binding_signature: [0; 64],
            nonce: 7,
            user_fee_increase: 0,
            signature_public_key_id: 1,
            signature: BinaryData::new(vec![]),
        }
        .into();
        (
            PendingRedrive {
                activity_id: compute_activity_id(&cmxs),
                anchor: [1; 32],
                nullifiers: vec![],
                st_bytes: transition.serialize_to_bytes().unwrap(),
                attempts: 0,
                identity_nonce_finalized: true,
                identity_user_abandoned: false,
                spend_context: None,
                anchor_height: None,
            },
            cmxs,
        )
    }

    #[tokio::test]
    async fn should_require_scoped_acknowledgement_and_preserve_unknown_recovery_across_restart() {
        use super::super::activity::{
            ShieldedActivityEntry, ShieldedActivityKind, ShieldedDirection,
        };
        use crate::changeset::{ShieldedSubwalletStartState, ShieldedSyncStartState};
        let dir = temp_dir("explicit_recovery");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let id = SubwalletId::new([0x11; 32], 0);
        let keys = coordinator.accounts.read().await[&id].clone();
        let (mut guard, cmxs) = identity_guard(&keys);
        guard.identity_nonce_finalized = false; // nonce can still execute
        let entry = ShieldedActivityEntry {
            id: guard.activity_id,
            kind: ShieldedActivityKind::ShieldFromIdentity {
                identity_id: [0x42; 32],
            },
            direction: ShieldedDirection::In,
            amount: 2_000,
            fee: None,
            counterparty: None,
            memo: None,
            block_height: None,
            status: ShieldedActivityStatus::Pending,
            created_at_ms: 1,
            min_note_position: None,
            note_cmxs: cmxs.clone(),
            spent_nullifiers: vec![],
        };
        {
            let mut store = coordinator.store.write().await;
            store.arm_redrive(id, guard.clone()).unwrap();
            store.save_activity(id, &entry).unwrap();
        }
        let listed = coordinator
            .identity_debit_recovery_records(id.wallet_id)
            .await
            .unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(
            (listed[0].identity_id, listed[0].nonce, listed[0].amount),
            (Some([0x42; 32]), Some(7), Some(2_000))
        );
        assert_eq!(listed[0].status, IdentityDebitRecoveryStatus::Retrying);
        for (wallet, account, activity, ack) in [
            (id.wallet_id, 0, guard.activity_id, false),
            ([0x99; 32], 0, guard.activity_id, true),
            (id.wallet_id, 1, guard.activity_id, true),
            (id.wallet_id, 0, [0x99; 32], true),
        ] {
            assert!(matches!(
                coordinator
                    .abandon_identity_debit(wallet, account, activity, ack)
                    .await,
                Err(PlatformWalletError::InvalidParameter(_))
            ));
            assert_eq!(
                coordinator.store.read().await.pending_redrives(id).unwrap(),
                vec![guard.clone()]
            );
        }
        for _ in 0..2 {
            coordinator
                .abandon_identity_debit(id.wallet_id, 0, guard.activity_id, true)
                .await
                .unwrap();
        }
        let archived = coordinator
            .store
            .read()
            .await
            .pending_redrives(id)
            .unwrap()
            .remove(0);
        assert!(archived.identity_user_abandoned);
        assert_eq!(archived.st_bytes, guard.st_bytes);
        assert!(!archived.identity_nonce_finalized);
        assert_eq!(
            coordinator
                .store
                .read()
                .await
                .get_activity_by_entry_id(id, &entry.id)
                .unwrap()
                .unwrap()
                .status,
            ShieldedActivityStatus::Unknown
        );
        // A changed account set may now proceed, but cannot erase the audit record.
        coordinator
            .register_wallet(
                id.wallet_id,
                BTreeMap::new(),
                WalletPersister::new(id.wallet_id, Arc::new(NoPlatformPersistence)),
            )
            .await
            .unwrap();
        assert_eq!(
            coordinator.store.read().await.pending_redrives(id).unwrap(),
            vec![archived.clone()]
        );
        let path = coordinator.db_path.clone();
        drop(coordinator);
        let restarted = NetworkShieldedCoordinator::new(
            Arc::new(dash_sdk::Sdk::new_mock()),
            dashcore::Network::Testnet,
            path.clone(),
            FileBackedShieldedStore::open_path(&path, 100).unwrap(),
        );
        assert_eq!(
            restarted
                .identity_debit_recovery_records(id.wallet_id)
                .await
                .unwrap()[0]
                .status,
            IdentityDebitRecoveryStatus::Unknown
        );
        restarted
            .register_wallet(
                id.wallet_id,
                BTreeMap::from([(0, keys.clone())]),
                WalletPersister::new(id.wallet_id, Arc::new(NoPlatformPersistence)),
            )
            .await
            .unwrap();
        let snapshot = ShieldedSyncStartState {
            per_subwallet: BTreeMap::from([(
                id,
                ShieldedSubwalletStartState {
                    activity: vec![entry.clone()],
                    ..Default::default()
                },
            )]),
            ..Default::default()
        };
        restarted
            .restore_for_wallet(id.wallet_id, &snapshot)
            .await
            .unwrap();
        assert_eq!(
            restarted
                .store
                .read()
                .await
                .get_activity_by_entry_id(id, &entry.id)
                .unwrap()
                .unwrap()
                .status,
            ShieldedActivityStatus::Unknown,
            "stale host Pending cannot undo durable recovery"
        );
        // The original later lands. Unknown must still become Confirmed.
        {
            let mut store = restarted.store.write().await;
            for (position, cmx) in cmxs.into_iter().enumerate() {
                let mut note = test_note([position as u8; 32], position as u64, false);
                note.cmx = cmx;
                store.save_note(id, &note).unwrap();
            }
        }
        restarted
            .derive_activity_into_changeset(&[(id, keys)], &mut ShieldedChangeSet::default())
            .await
            .unwrap();
        assert!(restarted
            .identity_debit_recovery_records(id.wallet_id)
            .await
            .unwrap()
            .is_empty());
        assert_eq!(
            restarted
                .store
                .read()
                .await
                .get_activity_by_entry_id(id, &entry.id)
                .unwrap()
                .unwrap()
                .status,
            ShieldedActivityStatus::Confirmed
        );
        drop(restarted);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn should_reject_identity_debit_disguised_as_note_spend_by_damaged_metadata() {
        let dir = temp_dir("identity_nullifier_corruption");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let id = SubwalletId::new([0x11; 32], 0);
        let keys = coordinator.accounts.read().await[&id].clone();
        let (mut guard, _) = identity_guard(&keys);
        // Both flags are false on an ordinary, still-executable identity debit.
        guard.identity_nonce_finalized = false;
        coordinator
            .store
            .write()
            .await
            .arm_redrive(id, guard.clone())
            .unwrap();
        let path = coordinator.db_path.clone();
        drop(coordinator);
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute(
            "UPDATE shielded_pending_spends SET nullifiers = zeroblob(32)",
            [],
        )
        .unwrap();
        let result = FileBackedShieldedStore::open_path(&path, 100);
        assert!(matches!(result,
            Err(super::super::file_store::FileShieldedStoreError::RecoveryCorrupted {
                account_index: Some(0), ..
            })), "a valid-width nullifier must not turn an identity guard into purgeable note-spend state");
        let persisted: Vec<u8> = conn
            .query_row("SELECT st_bytes FROM shielded_pending_spends", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(
            persisted, guard.st_bytes,
            "retain the signed debit for backup recovery"
        );
        drop(conn);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn should_surface_damaged_signed_recovery_and_allow_explicit_unknown_without_keys() {
        let dir = temp_dir("damaged_signed_recovery");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let id = SubwalletId::new([0x11; 32], 0);
        let keys = coordinator.accounts.read().await[&id].clone();
        let (mut guard, _) = identity_guard(&keys);
        guard.st_bytes = vec![0xff; 5];
        coordinator
            .store
            .write()
            .await
            .arm_redrive(id, guard.clone())
            .unwrap();
        let path = coordinator.db_path.clone();
        drop(coordinator);
        let restarted = NetworkShieldedCoordinator::new(
            Arc::new(dash_sdk::Sdk::new_mock()),
            dashcore::Network::Testnet,
            path.clone(),
            FileBackedShieldedStore::open_path(&path, 100).unwrap(),
        );
        assert!(matches!(
            restarted
                .register_wallet(
                    id.wallet_id,
                    BTreeMap::from([(0, keys)]),
                    WalletPersister::new(id.wallet_id, Arc::new(NoPlatformPersistence))
                )
                .await,
            Err(PlatformWalletError::ShieldedRecoveryCorrupted {
                account_index: Some(0),
                ..
            })
        ));
        let records = restarted
            .identity_debit_recovery_records(id.wallet_id)
            .await
            .unwrap();
        assert_eq!(records[0].identity_id, None);
        assert_eq!(records[0].activity_id, guard.activity_id);
        // Inject failure into the authoritative store: no partial abandonment.
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch("CREATE TRIGGER reject_recovery BEFORE INSERT ON shielded_pending_spends BEGIN SELECT RAISE(FAIL, 'injected failure'); END;").unwrap();
        assert!(restarted
            .abandon_identity_debit(id.wallet_id, 0, guard.activity_id, true)
            .await
            .is_err());
        assert_eq!(
            restarted.store.read().await.pending_redrives(id).unwrap(),
            vec![guard.clone()]
        );
        conn.execute_batch("DROP TRIGGER reject_recovery;").unwrap();
        restarted
            .abandon_identity_debit(id.wallet_id, 0, guard.activity_id, true)
            .await
            .unwrap();
        assert_eq!(
            restarted
                .identity_debit_recovery_records(id.wallet_id)
                .await
                .unwrap()[0]
                .status,
            IdentityDebitRecoveryStatus::Unknown
        );
        drop(conn);
        drop(restarted);
        let reopened = FileBackedShieldedStore::open_path(&path, 100).unwrap();
        let archived = reopened.pending_redrives(id).unwrap().remove(0);
        assert!(archived.identity_user_abandoned);
        assert_eq!(archived.st_bytes, guard.st_bytes);
        drop(reopened);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn should_reject_unobservable_identity_debit_keys_after_restart() {
        let dir = temp_dir("guard_key_restart");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let id = SubwalletId::new([0x11; 32], 0);
        let keys = coordinator.accounts.read().await[&id].clone();
        let (guard, _) = identity_guard(&keys);
        coordinator
            .store()
            .write()
            .await
            .arm_redrive(id, guard.clone())
            .unwrap();
        let path = coordinator.db_path.clone();
        drop(coordinator);
        let store = FileBackedShieldedStore::open_path(&path, 100).unwrap();
        let restarted = NetworkShieldedCoordinator::new(
            Arc::new(dash_sdk::Sdk::new_mock()),
            dashcore::Network::Testnet,
            path,
            store,
        );
        let persister = WalletPersister::new(id.wallet_id, Arc::new(NoPlatformPersistence));
        let wrong_keys = OrchardKeySet::from_seed(&[0x99; 64], dashcore::Network::Testnet, 0)
            .unwrap()
            .viewing_keys();
        assert!(matches!(
            restarted
                .register_wallet(
                    id.wallet_id,
                    BTreeMap::from([(0, wrong_keys)]),
                    persister.clone()
                )
                .await,
            Err(PlatformWalletError::ShieldedRecoveryKeysRequired {
                account_index: 0,
                ..
            })
        ));
        assert!(restarted.registered_subwallets().await.is_empty());
        assert_eq!(
            restarted.store().read().await.pending_redrives(id).unwrap(),
            vec![guard.clone()]
        );
        let mut corrupt_guard = guard.clone();
        corrupt_guard.activity_id = [0; 32];
        assert!(identity_redrive_output_cmxs(&corrupt_guard, &keys).is_err());
        restarted
            .register_wallet(id.wallet_id, BTreeMap::from([(0, keys)]), persister)
            .await
            .expect("original keys must remain usable after restart");
        assert_eq!(restarted.registered_subwallets().await, vec![id]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn should_reconcile_identity_debit_outputs_without_live_activity_in_merged_scan() {
        let dir = temp_dir("guard_merged_scan");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let id = SubwalletId::new([0x11; 32], 0);
        let keys = coordinator.accounts.read().await[&id].clone();
        let (guard, cmxs) = identity_guard(&keys);
        let unrelated = encrypted_identity_action(&keys).cmx;
        let subwallets = vec![(id, keys)];
        {
            let mut store = coordinator.store().write().await;
            store.arm_redrive(id, guard.clone()).unwrap();
            // The live row was lost. A batch includes an unrelated output and
            // only part of the original payment, which cannot yet retire its guard.
            for (position, cmx) in [unrelated, cmxs[0]].into_iter().enumerate() {
                let mut note = test_note([position as u8; 32], position as u64, false);
                note.cmx = cmx;
                store.save_note(id, &note).unwrap();
            }
        }
        let mut changeset = ShieldedChangeSet::default();
        coordinator
            .derive_activity_into_changeset(&subwallets, &mut changeset)
            .await
            .unwrap();
        {
            let mut store = coordinator.store().write().await;
            assert_eq!(store.pending_redrives(id).unwrap(), vec![guard.clone()]);
            let entries = store.get_activity(id, 0, usize::MAX).unwrap();
            assert_eq!(entries.len(), 1);
            assert_ne!(
                entries[0].id, guard.activity_id,
                "scan batch has a different aggregate id"
            );
            let mut note = test_note([2; 32], 2, false);
            note.cmx = cmxs[1];
            store.save_note(id, &note).unwrap();
        }
        // All outputs are now observed, despite the original row still being absent.
        for _ in 0..2 {
            coordinator
                .derive_activity_into_changeset(&subwallets, &mut changeset)
                .await
                .unwrap();
            assert!(coordinator
                .store()
                .read()
                .await
                .pending_redrives(id)
                .unwrap()
                .is_empty());
        }
        let path = coordinator.db_path.clone();
        drop(coordinator);
        let reopened = FileBackedShieldedStore::open_path(&path, 100).unwrap();
        assert!(
            reopened.pending_redrives(id).unwrap().is_empty(),
            "clear must survive restart"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A live token purchase row, pending, that spent the note with
    /// nullifier `spent` and expects its change note `change`.
    fn pending_purchase_row(spent: [u8; 32], change: [u8; 32]) -> ShieldedActivityEntry {
        ShieldedActivityEntry {
            id: compute_activity_id(&[change]),
            kind: ShieldedActivityKind::TokenPurchase,
            direction: ShieldedDirection::Out,
            amount: 1_000,
            fee: Some(100),
            counterparty: Some(vec![0x44; 32]),
            memo: None,
            block_height: None,
            status: ShieldedActivityStatus::Pending,
            created_at_ms: 1,
            min_note_position: None,
            note_cmxs: vec![change],
            spent_nullifiers: vec![spent],
        }
    }

    const PURCHASE_INPUT_NF: [u8; 32] = [0xA1; 32];
    const PURCHASE_CHANGE_CMX: [u8; 32] = [0xC1; 32];

    /// A coordinator whose wallet holds the purchase's input note, unspent,
    /// and the pending purchase row; returns it with the subwallet and keys.
    async fn coordinator_with_pending_purchase(
        dir: &std::path::Path,
    ) -> (
        NetworkShieldedCoordinator,
        SubwalletId,
        AccountViewingKeys,
        ShieldedActivityEntry,
    ) {
        let coordinator = coordinator_with_one_wallet(dir).await;
        let id = SubwalletId::new([0x11; 32], 0);
        let keys = coordinator.accounts.read().await[&id].clone();
        let row = pending_purchase_row(PURCHASE_INPUT_NF, PURCHASE_CHANGE_CMX);
        {
            let mut store = coordinator.store().write().await;
            let mut input = test_note(PURCHASE_INPUT_NF, 0, false);
            input.cmx = [0xA2; 32];
            store.save_note(id, &input).unwrap();
            store.save_activity(id, &row).unwrap();
        }
        (coordinator, id, keys, row)
    }

    async fn row_status(
        coordinator: &NetworkShieldedCoordinator,
        id: SubwalletId,
        entry_id: &[u8; 32],
    ) -> ShieldedActivityStatus {
        coordinator
            .store()
            .read()
            .await
            .get_activity_by_entry_id(id, entry_id)
            .unwrap()
            .expect("the row")
            .status
    }

    /// The purchase's own landing: the scan marks its input spent and finds
    /// its change, so the row is Confirmed.
    #[tokio::test]
    async fn should_confirm_a_pending_spend_whose_own_change_the_scan_found() {
        let dir = temp_dir("own_landing");
        let (coordinator, id, keys, row) = coordinator_with_pending_purchase(&dir).await;
        {
            let mut store = coordinator.store().write().await;
            store.mark_spent(id, &PURCHASE_INPUT_NF).unwrap();
            let mut change = test_note([0xC2; 32], 1, false);
            change.cmx = PURCHASE_CHANGE_CMX;
            change.value = 0;
            store.save_note(id, &change).unwrap();
        }
        coordinator
            .derive_activity_into_changeset(&[(id, keys)], &mut ShieldedChangeSet::default())
            .await
            .unwrap();
        assert_eq!(
            row_status(&coordinator, id, &row.id).await,
            ShieldedActivityStatus::Confirmed
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A landed spend whose change the scan reads a pass after the action
    /// that spends its input (the two sit in different actions of the bundle,
    /// and so can sit in separately proved ranges). The first pass marks the
    /// input spent by the saved transition's own action: the row is not
    /// failed, and stays pending. The second pass reads the change and the
    /// row is Confirmed.
    #[tokio::test]
    async fn should_keep_a_landed_spend_pending_until_a_later_pass_reads_its_change() {
        let dir = temp_dir("change_a_pass_later");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let id = SubwalletId::new([0x11; 32], 0);
        let views = coordinator.accounts.read().await[&id].clone();
        let keys = OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, 0)
            .expect("the coordinator wallet's keys");

        // The change note the spend pays back to the wallet.
        let mut rng = OsRng;
        let (rho, rseed) = loop {
            let mut b = [0u8; 32];
            rng.fill_bytes(&mut b);
            let Some(rho) = Rho::from_bytes(&b).into_option() else {
                continue;
            };
            rng.fill_bytes(&mut b);
            if let Some(rseed) = RandomSeed::from_bytes(b, &rho).into_option() {
                break (rho, rseed);
            }
        };
        let change = Note::from_parts(keys.default_address, NoteValue::from_raw(400), rho, rseed)
            .into_option()
            .expect("a note");
        let change_cmx = ExtractedNoteCommitment::from(change.commitment()).to_bytes();

        // The saved transition: one action spends the wallet's note and
        // creates a note of the recipient's, the other holds the change.
        let mut recipient_cmx = [0u8; 32];
        recipient_cmx[0] = 7;
        let action = |nullifier: [u8; 32], cmx: [u8; 32]| SerializedAction {
            nullifier,
            rk: [2; 32],
            cmx,
            encrypted_note: vec![4; 216],
            cv_net: [5; 32],
            spend_auth_sig: [6; 64],
        };
        let padding_nullifier = [0xD0; 32];
        let transition: StateTransition = ShieldedTransferTransitionV0 {
            actions: vec![
                action(PURCHASE_INPUT_NF, recipient_cmx),
                action(padding_nullifier, change_cmx),
            ],
            value_balance: 0,
            anchor: [0x52; 32],
            proof: vec![],
            binding_signature: [0; 64],
        }
        .into();
        let row = pending_purchase_row(PURCHASE_INPUT_NF, change_cmx);
        {
            let mut store = coordinator.store().write().await;
            let mut input = test_note(PURCHASE_INPUT_NF, 0, false);
            input.cmx = [0xA2; 32];
            store.save_note(id, &input).unwrap();
            store.save_activity(id, &row).unwrap();
            store.mark_pending(id, &PURCHASE_INPUT_NF).unwrap();
            store
                .set_pending_spend(id, &PURCHASE_INPUT_NF, [0x52; 32], row.id, Some(5))
                .unwrap();
            store
                .arm_redrive(
                    id,
                    PendingRedrive {
                        spend_context: None,
                        activity_id: row.id,
                        anchor: [0x52; 32],
                        nullifiers: vec![PURCHASE_INPUT_NF],
                        st_bytes: transition.serialize_to_bytes().unwrap(),
                        attempts: 0,
                        identity_nonce_finalized: false,
                        identity_user_abandoned: false,
                        anchor_height: Some(5),
                    },
                )
                .unwrap();
        }

        let wire = |nullifier: [u8; 32], cmx: [u8; 32]| ShieldedEncryptedNote {
            cmx: cmx.to_vec(),
            nullifier: nullifier.to_vec(),
            cv_net: vec![],
            encrypted_note: vec![],
        };
        let subwallets = [(id, views)];
        let cancel = CancellationToken::new();
        let epoch = StoreEpoch::default();
        let watch = epoch.watch();
        let pass = |batch: ShieldedChunkBatch| {
            sync_notes_from_stream(
                coordinator.store(),
                &watch,
                &subwallets,
                None,
                &cancel,
                move |_, _| futures::stream::iter([Ok(batch)]),
            )
        };

        // Pass 1: a range proved before the change's action was appended.
        pass(ShieldedChunkBatch {
            start_index: 0,
            notes: vec![wire(PURCHASE_INPUT_NF, recipient_cmx)],
            decrypted: vec![],
            block_height: 200,
            is_partial: true,
            total_count: 1,
        })
        .await
        .expect("the first pass");
        coordinator
            .derive_activity_into_changeset(&subwallets, &mut ShieldedChangeSet::default())
            .await
            .unwrap();
        assert_eq!(
            row_status(&coordinator, id, &row.id).await,
            ShieldedActivityStatus::Pending,
            "its own action spent the input: not failed, and not confirmed before its change"
        );
        assert!(
            coordinator
                .store()
                .read()
                .await
                .get_all_notes(id)
                .unwrap()
                .iter()
                .any(|note| note.nullifier == PURCHASE_INPUT_NF && note.is_spent),
            "the input is spent"
        );

        // Pass 2: the range again, now with the change.
        pass(ShieldedChunkBatch {
            start_index: 0,
            notes: vec![
                wire(PURCHASE_INPUT_NF, recipient_cmx),
                wire(padding_nullifier, change_cmx),
            ],
            decrypted: vec![DecryptedNote {
                position: 1,
                note: change,
                address: keys.default_address,
                nullifier: change.nullifier(&keys.full_viewing_key).to_bytes(),
                cmx: change_cmx,
            }],
            block_height: 201,
            is_partial: true,
            total_count: 2,
        })
        .await
        .expect("the second pass");
        coordinator
            .derive_activity_into_changeset(&subwallets, &mut ShieldedChangeSet::default())
            .await
            .unwrap();
        assert_eq!(
            row_status(&coordinator, id, &row.id).await,
            ShieldedActivityStatus::Confirmed
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Offline round trip of a token purchase built by the real builder from
    /// one note holding exactly price plus fee, so its change is zero-valued.
    /// Both bundles carry an output the wallet decrypts (the bought tokens and
    /// the credit change), and the row the live recorder writes is keyed by
    /// the credit change alone. Scanning only the fee bundle, as the wallet's
    /// credit pool scan does, confirms that same row.
    #[tokio::test]
    async fn should_confirm_a_built_token_purchase_from_its_fee_bundle_change() {
        let dir = temp_dir("built_purchase");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let wallet_id: WalletId = [0x11; 32];
        let id = SubwalletId::new(wallet_id, 0);
        let views = coordinator.accounts.read().await[&id].clone();
        let keys = OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, 0)
            .expect("the coordinator wallet's keys");
        let own = OrchardAddress::from_raw_bytes(&keys.default_address.to_raw_address_bytes())
            .expect("the default address");
        let platform_version = PlatformVersion::latest();
        let price = 1_000_000;
        let fee = compute_token_purchase_from_pool_fee(2, platform_version).expect("the fee");

        // The input: one note to the wallet holding exactly price plus fee,
        // in the commitment tree the anchor comes from.
        let mut rng = OsRng;
        let (rho, rseed) = loop {
            let mut b = [0u8; 32];
            rng.fill_bytes(&mut b);
            let Some(rho) = Rho::from_bytes(&b).into_option() else {
                continue;
            };
            rng.fill_bytes(&mut b);
            if let Some(rseed) = RandomSeed::from_bytes(b, &rho).into_option() {
                break (rho, rseed);
            }
        };
        let input = Note::from_parts(
            keys.default_address,
            NoteValue::from_raw(price + fee),
            rho,
            rseed,
        )
        .into_option()
        .expect("a note");
        let input_cmx = ExtractedNoteCommitment::from(input.commitment());
        let input_nf = input.nullifier(&keys.full_viewing_key).to_bytes();
        let input_row = ShieldedNote {
            position: 0,
            cmx: input_cmx.to_bytes(),
            nullifier: input_nf,
            block_height: 100,
            is_spent: false,
            value: price + fee,
            note_data: vec![0u8; 115],
        };
        let merkle_path = {
            let mut store = coordinator.store().write().await;
            store
                .append_commitment(&input_cmx.to_bytes(), true)
                .unwrap();
            store.checkpoint_tree(1).unwrap();
            store.save_note(id, &input_row).unwrap();
            store.witness(0).unwrap().expect("a witness")
        };
        let anchor = merkle_path.root(input_cmx);

        let data_contract_id = Identifier::from([0x44; 32]);
        let token_id = Identifier::from(calculate_token_id(&data_contract_id.to_buffer(), 0));
        let prover = CachedOrchardProver::new();
        let (transition, fee_used) = build_token_purchase_from_shielded_pool_transition(
            token_id,
            data_contract_id,
            0,
            &own,
            &keys.full_viewing_key,
            10,
            price,
            [0u8; 36],
            ShieldedFeePayer {
                spends: vec![SpendableNote {
                    note: input,
                    merkle_path,
                }],
                change_address: &own,
                fvk: &keys.full_viewing_key,
                ask: &keys.spend_auth_key,
                anchor,
            },
            &&prover,
            platform_version,
        )
        .expect("the purchase builds");
        assert_eq!(fee_used, fee);
        let StateTransition::TokenPurchaseFromShieldedPool(purchase) = &transition else {
            panic!("a token purchase");
        };

        let wire = |action: &SerializedAction| ShieldedEncryptedNote {
            cmx: action.cmx.to_vec(),
            nullifier: action.nullifier.to_vec(),
            cv_net: action.cv_net.to_vec(),
            encrypted_note: action.encrypted_note.clone(),
        };
        let decrypted = |actions: &[SerializedAction]| -> Vec<(SerializedAction, Note)> {
            actions
                .iter()
                .filter_map(|action| {
                    try_decrypt_note(&views.prepared_ivk, &wire(action))
                        .map(|(note, _)| (action.clone(), note))
                })
                .collect()
        };
        let token_outputs = decrypted(purchase.token_actions());
        let fee_outputs = decrypted(purchase.fee_actions());
        assert_eq!(token_outputs.len(), 1, "the bought tokens' note");
        assert_eq!(token_outputs[0].1.value().inner(), 10);
        assert_eq!(fee_outputs.len(), 1, "the credit change");
        assert_eq!(
            fee_outputs[0].1.value().inner(),
            0,
            "price plus fee leaves no change"
        );
        let change_cmx = fee_outputs[0].0.cmx;
        assert_ne!(token_outputs[0].0.cmx, change_cmx);

        let row = record_pending_token_purchase(
            coordinator.store(),
            None,
            wallet_id,
            id,
            &views,
            token_id,
            price,
            fee_used,
            &transition,
            std::slice::from_ref(&input_row),
        )
        .await
        .expect("the live row");
        assert_eq!(
            row.note_cmxs,
            vec![change_cmx],
            "keyed by the credit change alone"
        );
        assert_eq!(row.status, ShieldedActivityStatus::Pending);

        // The credit pool scan: it saves the fee bundle's change it decrypts
        // and marks the input spent from the nullifier its action reveals.
        {
            let mut store = coordinator.store().write().await;
            for (position, (action, note)) in (1u64..).zip(fee_outputs.iter()) {
                store
                    .save_note(
                        id,
                        &ShieldedNote {
                            position,
                            cmx: action.cmx,
                            nullifier: note.nullifier(&keys.full_viewing_key).to_bytes(),
                            block_height: 200,
                            is_spent: false,
                            value: note.value().inner(),
                            note_data: vec![0u8; 115],
                        },
                    )
                    .unwrap();
            }
            for action in purchase.fee_actions() {
                store.mark_spent(id, &action.nullifier).unwrap();
            }
            assert!(
                store
                    .get_all_notes(id)
                    .unwrap()
                    .iter()
                    .any(|note| note.nullifier == input_nf && note.is_spent),
                "the scan marks the input spent"
            );
        }
        coordinator
            .derive_activity_into_changeset(&[(id, views)], &mut ShieldedChangeSet::default())
            .await
            .unwrap();
        assert_eq!(
            row_status(&coordinator, id, &row.id).await,
            ShieldedActivityStatus::Confirmed
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Unique temp directory for a test's SQLite tree (no `tempfile` dev-dep).
    /// Offline round trip of a private document create (type 29) built by the
    /// real builder. The row the live recorder writes names the operation
    /// instead of the residual `ShieldedSpend`: a private document entry with
    /// its data contract as the counterparty, or, when the entry is a DashPay
    /// private contact request, a private contact request with the recipient
    /// identity as the counterparty. Nothing but the fee leaves the pool, so
    /// the row's amount is the fee. The credit pool scan then confirms that
    /// same row from the spend's change and derives no second, reconstructed
    /// row for it.
    #[tokio::test]
    async fn should_record_a_private_document_create_under_its_own_kind_with_its_fee() {
        let dir = temp_dir("private_document_activity");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let wallet_id: WalletId = [0x11; 32];
        let id = SubwalletId::new(wallet_id, 0);
        let views = coordinator.accounts.read().await[&id].clone();
        let keys = OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, 0)
            .expect("the coordinator wallet's keys");
        let own = OrchardAddress::from_raw_bytes(&keys.default_address.to_raw_address_bytes())
            .expect("the default address");
        let platform_version = PlatformVersion::latest();
        let entry = BinaryData::new(vec![1; 589]);
        let fee = compute_private_document_create_from_shielded_pool_fee(
            2,
            1,
            entry.len() as u32,
            platform_version,
        )
        .expect("the fee");
        let change = 5_000;

        // The input: one note to the wallet holding the fee and some change,
        // in the commitment tree the anchor comes from.
        let mut rng = OsRng;
        let (rho, rseed) = loop {
            let mut b = [0u8; 32];
            rng.fill_bytes(&mut b);
            let Some(rho) = Rho::from_bytes(&b).into_option() else {
                continue;
            };
            rng.fill_bytes(&mut b);
            if let Some(rseed) = RandomSeed::from_bytes(b, &rho).into_option() {
                break (rho, rseed);
            }
        };
        let input = Note::from_parts(
            keys.default_address,
            NoteValue::from_raw(fee + change),
            rho,
            rseed,
        )
        .into_option()
        .expect("a note");
        let input_cmx = ExtractedNoteCommitment::from(input.commitment());
        let input_nf = input.nullifier(&keys.full_viewing_key).to_bytes();
        let input_row = ShieldedNote {
            position: 0,
            cmx: input_cmx.to_bytes(),
            nullifier: input_nf,
            block_height: 100,
            is_spent: false,
            value: fee + change,
            note_data: vec![0u8; 115],
        };
        let merkle_path = {
            let mut store = coordinator.store().write().await;
            store
                .append_commitment(&input_cmx.to_bytes(), true)
                .unwrap();
            store.checkpoint_tree(1).unwrap();
            store.save_note(id, &input_row).unwrap();
            store.witness(0).unwrap().expect("a witness")
        };
        let anchor = merkle_path.root(input_cmx);

        let data_contract_id = Identifier::from([0x44; 32]);
        let prover = CachedOrchardProver::new();
        let (transition, fee_used) = build_private_document_create_from_shielded_pool_transition(
            vec![SpendableNote {
                note: input,
                merkle_path,
            }],
            data_contract_id,
            "note".to_string(),
            vec![entry],
            &own,
            &keys.full_viewing_key,
            &keys.spend_auth_key,
            anchor,
            &&prover,
            platform_version,
        )
        .expect("the private document create builds");
        assert_eq!(fee_used, fee);

        let wire = |action: &SerializedAction| ShieldedEncryptedNote {
            cmx: action.cmx.to_vec(),
            nullifier: action.nullifier.to_vec(),
            cv_net: action.cv_net.to_vec(),
            encrypted_note: action.encrypted_note.clone(),
        };
        let outputs: Vec<(SerializedAction, Note)> = shielded_actions(&transition)
            .iter()
            .filter_map(|action| {
                try_decrypt_note(&views.prepared_ivk, &wire(action))
                    .map(|(note, _)| (action.clone(), note))
            })
            .collect();
        assert_eq!(outputs.len(), 1, "the change is its only output");
        assert_eq!(outputs[0].1.value().inner(), change);
        let change_cmx = outputs[0].0.cmx;

        // An entry of any private document type: named as one, to its contract.
        let document_row = record_pending_private_document_create(
            coordinator.store(),
            None,
            wallet_id,
            id,
            &views,
            data_contract_id,
            PrivateDocumentPurpose::Entry,
            fee_used,
            &transition,
            std::slice::from_ref(&input_row),
        )
        .await
        .expect("the live row");
        assert_eq!(
            document_row.kind,
            ShieldedActivityKind::PrivateDocumentCreate
        );
        assert_eq!(document_row.direction, ShieldedDirection::Out);
        assert_eq!(
            document_row.amount, fee,
            "the fee is all that left the pool"
        );
        assert_eq!(document_row.fee, Some(fee));
        assert_eq!(
            document_row.counterparty,
            Some(data_contract_id.to_vec()),
            "its data contract"
        );
        assert_eq!(document_row.memo, None);
        assert_eq!(document_row.status, ShieldedActivityStatus::Pending);
        assert_eq!(
            document_row.note_cmxs,
            vec![change_cmx],
            "keyed by its change"
        );
        assert_eq!(document_row.spent_nullifiers, vec![input_nf]);

        // The same spend as a DashPay private contact request: named as one,
        // to its recipient, under the same id (the row is replaced).
        let recipient = Identifier::from([0x77; 32]);
        let row = record_pending_private_document_create(
            coordinator.store(),
            None,
            wallet_id,
            id,
            &views,
            data_contract_id,
            PrivateDocumentPurpose::ContactRequest {
                sender: Identifier::from([0x66; 32]),
                recipient,
                account_reference: Some(3),
            },
            fee_used,
            &transition,
            std::slice::from_ref(&input_row),
        )
        .await
        .expect("the live row");
        assert_eq!(row.kind, ShieldedActivityKind::PrivateContactRequest);
        assert_eq!(row.direction, ShieldedDirection::Out);
        assert_eq!(row.amount, fee);
        assert_eq!(row.fee, Some(fee));
        assert_eq!(row.counterparty, Some(recipient.to_vec()), "its recipient");
        assert_eq!(row.id, document_row.id);

        // The credit pool scan: it saves the change it decrypts and marks the
        // input spent from the nullifier its action reveals.
        {
            let mut store = coordinator.store().write().await;
            for (position, (action, note)) in (1u64..).zip(outputs.iter()) {
                store
                    .save_note(
                        id,
                        &ShieldedNote {
                            position,
                            cmx: action.cmx,
                            nullifier: note.nullifier(&keys.full_viewing_key).to_bytes(),
                            block_height: 200,
                            is_spent: false,
                            value: note.value().inner(),
                            note_data: vec![0u8; 115],
                        },
                    )
                    .unwrap();
            }
            store.mark_spent(id, &input_nf).unwrap();
        }
        coordinator
            .derive_activity_into_changeset(&[(id, views)], &mut ShieldedChangeSet::default())
            .await
            .unwrap();
        let rows = coordinator
            .store()
            .read()
            .await
            .get_activity(id, 0, usize::MAX)
            .unwrap();
        // The input note's own receipt is a row of its own; the spend has one
        // row, the live one, and nothing reconstructed beside it.
        assert!(
            rows.iter()
                .all(|row| row.kind != ShieldedActivityKind::ShieldedSpend),
            "the scan adds no reconstructed row: {rows:?}"
        );
        let spend_rows: Vec<&ShieldedActivityEntry> = rows
            .iter()
            .filter(|row| row.note_cmxs.contains(&change_cmx))
            .collect();
        assert_eq!(spend_rows.len(), 1, "one row for the spend: {rows:?}");
        assert_eq!(spend_rows[0].id, row.id);
        assert_eq!(spend_rows[0].status, ShieldedActivityStatus::Confirmed);
        assert_eq!(
            spend_rows[0].kind,
            ShieldedActivityKind::PrivateContactRequest
        );
        assert_eq!(spend_rows[0].amount, fee);
        assert_eq!(spend_rows[0].fee, Some(fee));
        assert_eq!(spend_rows[0].counterparty, Some(recipient.to_vec()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("shielded_coordinator_test_{tag}_{nanos}"))
    }

    /// Build a coordinator backed by a fresh file store under `dir`, with one
    /// wallet registered so `accounts` / `persisters` are both non-empty.
    async fn coordinator_with_one_wallet(dir: &std::path::Path) -> NetworkShieldedCoordinator {
        coordinator_with_one_wallet_persisting_to(dir, Arc::new(NoPlatformPersistence)).await
    }

    /// [`coordinator_with_one_wallet`], with the wallet's changesets going to
    /// `persistence`.
    async fn coordinator_with_one_wallet_persisting_to(
        dir: &std::path::Path,
        persistence: Arc<dyn PlatformWalletPersistence>,
    ) -> NetworkShieldedCoordinator {
        coordinator_with_one_wallet_built(dir, dash_sdk::Sdk::new_mock(), persistence).await
    }

    /// [`coordinator_with_one_wallet`] scanning through `sdk`.
    async fn coordinator_with_one_wallet_on(
        dir: &std::path::Path,
        sdk: dash_sdk::Sdk,
    ) -> NetworkShieldedCoordinator {
        coordinator_with_one_wallet_built(dir, sdk, Arc::new(NoPlatformPersistence)).await
    }

    /// The fixture behind [`coordinator_with_one_wallet`] and its variants.
    async fn coordinator_with_one_wallet_built(
        dir: &std::path::Path,
        sdk: dash_sdk::Sdk,
        persistence: Arc<dyn PlatformWalletPersistence>,
    ) -> NetworkShieldedCoordinator {
        std::fs::create_dir_all(dir).expect("create temp dir");
        let db_path = dir.join("tree.sqlite");
        let store = FileBackedShieldedStore::open_path(&db_path, 100).expect("open file store");
        let coordinator = NetworkShieldedCoordinator::new(
            Arc::new(sdk),
            dashcore::Network::Testnet,
            db_path,
            store,
        );

        let wallet_id: WalletId = [0x11; 32];
        let views = OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, 0)
            .expect("derive viewing keys")
            .viewing_keys();
        let mut account_views = BTreeMap::new();
        account_views.insert(0u32, views);
        let persister = WalletPersister::new(wallet_id, persistence);
        coordinator
            .register_wallet(wallet_id, account_views, persister)
            .await
            .expect("register wallet");
        coordinator
    }

    /// A host that keeps every changeset it is handed, with the wallet it was
    /// handed for.
    #[derive(Default)]
    struct RecordingPersistence {
        stored: std::sync::Mutex<Vec<(WalletId, PlatformWalletChangeSet)>>,
    }

    impl PlatformWalletPersistence for RecordingPersistence {
        fn store(
            &self,
            wallet_id: WalletId,
            changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            self.stored
                .lock()
                .expect("recording persistence mutex")
                .push((wallet_id, changeset));
            Ok(())
        }

        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
    }

    /// A token pool spend (a shielded token transfer or a token unshield)
    /// whose saved record is gone is settled from
    /// how it was signed, how its record went, whether the token scan saw a
    /// note it holds spent, and the token pool's own scan version, whatever
    /// version the SDK has seen. A row is shown failed only where nothing can
    /// have delivered it, and its notes stay held while it can still land.
    #[tokio::test]
    async fn should_settle_a_token_pool_spend_from_how_it_was_signed_and_its_record_went() {
        use super::super::store::PendingRedrive;
        use super::super::token_pool::{insert_note_for_test, insert_watch, TokenPoolNote};

        #[derive(Debug, Clone, Copy, PartialEq)]
        enum Record {
            NeverSaved,
            FeeAnchorPruned,
            FeeNoteSpent,
        }
        use ShieldedActivityStatus::{Failed, Pending};
        let kinds = [
            ShieldedActivityKind::TokenShieldedTransfer,
            ShieldedActivityKind::TokenUnshield {
                identity_id: Some([0x5E; 32]),
            },
        ];
        // (signed bound, how the record went, how many of its two held token
        // notes are spent, pool scan version, row after, notes still held)
        for ((signed_bound, record, token_spent, network, settled, held), kind) in [
            (false, Record::NeverSaved, 0, 14, Failed, false),
            (false, Record::NeverSaved, 0, 15, Failed, false),
            // Signed at 14: its token bundle can land with another fee bundle.
            (false, Record::FeeAnchorPruned, 0, 14, Pending, true),
            (false, Record::FeeAnchorPruned, 0, 15, Failed, false),
            (false, Record::FeeAnchorPruned, 2, 15, Pending, false),
            (false, Record::FeeNoteSpent, 2, 14, Pending, false),
            (false, Record::FeeNoteSpent, 0, 14, Pending, true),
            (false, Record::FeeNoteSpent, 0, 15, Failed, false),
            // One of its notes spent by another spend: its bundle spends both
            // at once, so it never landed and can no longer, at any version.
            (false, Record::FeeAnchorPruned, 1, 14, Failed, false),
            (false, Record::FeeNoteSpent, 1, 15, Failed, false),
            // Signed at 15: it cannot land without its own fee bundle.
            (true, Record::FeeAnchorPruned, 0, 15, Failed, false),
            (true, Record::FeeAnchorPruned, 2, 15, Failed, false),
            (true, Record::FeeNoteSpent, 2, 15, Pending, false),
            (true, Record::FeeNoteSpent, 1, 15, Failed, false),
            (true, Record::FeeNoteSpent, 0, 15, Failed, false),
        ]
        .into_iter()
        .flat_map(|case| kinds.clone().map(move |kind| (case, kind)))
        {
            let case = format!(
                "kind {}, signed bound {signed_bound}, {record:?}, token notes spent \
                 {token_spent}, scan at {network}",
                kind.tag()
            );
            let dir = temp_dir(&format!(
                "token_spend_settle_{}_{signed_bound}_{record:?}_{token_spent}_{network}",
                kind.tag()
            ));
            let sdk = dash_sdk::Sdk::new_mock();
            sdk.mock_verified_protocol_version(15).expect("a mock SDK");
            let coordinator = coordinator_with_one_wallet_on(&dir, sdk).await;
            let id = SubwalletId::new([0x11; 32], 0);
            let subwallets: Vec<(SubwalletId, AccountViewingKeys)> = coordinator
                .accounts
                .read()
                .await
                .iter()
                .map(|(id, views)| (*id, views.clone()))
                .collect();
            let token = ShieldedTokenPoolWatch {
                token_id: Identifier::from([0x77; 32]),
                data_contract_id: Identifier::from([0x66; 32]),
                token_contract_position: 0,
            };
            let fee_nf = [0xF1u8; 32];
            let pruned_anchor = [0xF2u8; 32];
            let row = ShieldedActivityEntry {
                kind: kind.clone(),
                ..pending_purchase_row(fee_nf, [0xF3; 32])
            };
            {
                let mut store = coordinator.store().write().await;
                store.save_note(id, &test_note(fee_nf, 0, false)).unwrap();
                store.save_activity(id, &row).unwrap();
                store
                    .with_token_pool_conn(|conn| {
                        insert_watch(conn, id.wallet_id, &token)?;
                        conn.execute(
                            "INSERT INTO shielded_token_pool_scans \
                             (token_id, pool_note_count, scanned_height, \
                              scanned_protocol_version) VALUES (?1, 1, 10, ?2)",
                            rusqlite::params![token.token_id.as_slice(), network],
                        )
                        .expect("scan row");
                        for position in 0..2u8 {
                            insert_note_for_test(
                                conn,
                                &TokenPoolNote {
                                    id,
                                    token_id: token.token_id,
                                    position: u64::from(position),
                                    cmx: [1 + position; 32],
                                    nullifier: [2 + position; 32],
                                    value: 5,
                                    note_data: vec![0; 115],
                                    block_height: 1,
                                    is_spent: position < token_spent,
                                    reserved_by: Some(row.id),
                                },
                            )?;
                        }
                        // As the re-key to the record sets it.
                        conn.execute(
                            "UPDATE shielded_token_pool_notes SET signed_bound = ?1",
                            rusqlite::params![signed_bound],
                        )
                        .expect("signing era");
                        Ok(())
                    })
                    .unwrap();
                if record != Record::NeverSaved {
                    // Saved as the spend saves it: the hold is marked saved in
                    // the same transaction.
                    store.mark_pending(id, &fee_nf).unwrap();
                    store
                        .set_pending_spend(id, &fee_nf, pruned_anchor, row.id, Some(10))
                        .unwrap();
                    store
                        .arm_redrive(
                            id,
                            PendingRedrive {
                                spend_context: None,
                                activity_id: row.id,
                                anchor: pruned_anchor,
                                nullifiers: vec![fee_nf],
                                st_bytes: vec![0],
                                attempts: 0,
                                identity_nonce_finalized: false,
                                identity_user_abandoned: false,
                                anchor_height: Some(10),
                            },
                        )
                        .unwrap();
                }
                if record == Record::FeeNoteSpent {
                    store.mark_spent(id, &fee_nf).unwrap();
                }
            }

            if record == Record::FeeAnchorPruned {
                coordinator
                    .release_stranded_spends(
                        vec![(id, (fee_nf, pruned_anchor, Some(row.id), Some(10)))],
                        PrunedAnchorEvidence {
                            recorded: &HashSet::new(),
                            height: 10,
                            scan_covered_height: Some(10),
                            heightless: None,
                        },
                    )
                    .await;
                assert_eq!(
                    row_status(&coordinator, id, &row.id).await,
                    Pending,
                    "{case}: the fee anchor's pruning alone settles nothing"
                );
            }
            assert!(
                coordinator
                    .store()
                    .read()
                    .await
                    .pending_redrives(id)
                    .unwrap()
                    .is_empty(),
                "{case}: no saved record is left"
            );

            coordinator
                .release_orphaned_token_reservations(
                    &subwallets,
                    &BTreeSet::from([token.token_id]),
                    Some(10),
                )
                .await;
            assert_eq!(
                row_status(&coordinator, id, &row.id).await,
                settled,
                "{case}"
            );
            let holds: i64 = coordinator
                .store()
                .read()
                .await
                .with_token_pool_conn(|conn| {
                    Ok(conn
                        .query_row(
                            "SELECT COUNT(*) FROM shielded_token_pool_notes \
                             WHERE reserved_by IS NOT NULL",
                            [],
                            |row| row.get(0),
                        )
                        .expect("count holds"))
                })
                .unwrap();
            assert_eq!(holds > 0, held, "{case}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// The height a credit scan marked a fee note spent at is kept before the
    /// mark drops the spend's saved record, and survives a reopen: a later
    /// pass whose scans are answered one block below cannot settle the
    /// spend from token evidence that does not reach that height.
    #[tokio::test]
    async fn should_keep_the_height_a_fee_note_was_seen_spent_at_before_dropping_its_record() {
        use super::super::store::PendingRedrive;
        use super::super::token_pool::{
            insert_note_for_test, insert_watch, raise_sweep_height, TokenPoolNote,
        };

        let dir = temp_dir("token_spend_floor_before_record_drop");
        let sdk = dash_sdk::Sdk::new_mock();
        sdk.mock_verified_protocol_version(15).expect("a mock SDK");
        let coordinator = coordinator_with_one_wallet_on(&dir, sdk).await;
        let id = SubwalletId::new([0x11; 32], 0);
        let subwallets: Vec<(SubwalletId, AccountViewingKeys)> = coordinator
            .accounts
            .read()
            .await
            .iter()
            .map(|(id, views)| (*id, views.clone()))
            .collect();
        let token = ShieldedTokenPoolWatch {
            token_id: Identifier::from([0x77; 32]),
            data_contract_id: Identifier::from([0x66; 32]),
            token_contract_position: 0,
        };
        let fee_nf = [0xF1u8; 32];
        let row = ShieldedActivityEntry {
            kind: ShieldedActivityKind::TokenShieldedTransfer,
            ..pending_purchase_row(fee_nf, [0xF3; 32])
        };
        let scan_token_pool = |height: i64, spent: bool| {
            move |conn: &mut rusqlite::Connection| {
                conn.execute(
                    "INSERT INTO shielded_token_pool_scans \
                     (token_id, pool_note_count, scanned_height, scanned_protocol_version) \
                     VALUES (?1, 1, ?2, 15) ON CONFLICT(token_id) DO UPDATE SET \
                     scanned_height = excluded.scanned_height",
                    rusqlite::params![token.token_id.as_slice(), height],
                )
                .expect("scan row");
                conn.execute(
                    "UPDATE shielded_token_pool_notes SET spent = ?1",
                    rusqlite::params![spent],
                )
                .expect("spent");
                Ok(())
            }
        };
        {
            let mut store = coordinator.store().write().await;
            store.save_note(id, &test_note(fee_nf, 0, false)).unwrap();
            store.save_activity(id, &row).unwrap();
            store
                .with_token_pool_conn(|conn| {
                    insert_watch(conn, id.wallet_id, &token)?;
                    insert_note_for_test(
                        conn,
                        &TokenPoolNote {
                            id,
                            token_id: token.token_id,
                            position: 0,
                            cmx: [1; 32],
                            nullifier: [2; 32],
                            value: 5,
                            note_data: vec![0; 115],
                            block_height: 1,
                            is_spent: false,
                            reserved_by: Some(row.id),
                        },
                    )?;
                    conn.execute("UPDATE shielded_token_pool_notes SET signed_bound = 1", [])
                        .expect("signing era");
                    scan_token_pool(10, false)(conn)
                })
                .unwrap();
            store.mark_pending(id, &fee_nf).unwrap();
            store
                .arm_redrive(
                    id,
                    PendingRedrive {
                        spend_context: None,
                        activity_id: row.id,
                        anchor: [0xF2; 32],
                        nullifiers: vec![fee_nf],
                        st_bytes: vec![0],
                        attempts: 0,
                        identity_nonce_finalized: false,
                        identity_user_abandoned: false,
                        anchor_height: Some(10),
                    },
                )
                .unwrap();
            // The credit scan at 11 sees the transfer's fee note spent: the
            // height is kept first, then the mark drops the record.
            store.note_spend_scan_height(11).unwrap();
            store.mark_spent(id, &fee_nf).unwrap();
            assert!(store.pending_redrives(id).unwrap().is_empty());
        }
        let holds = || async {
            coordinator
                .store()
                .read()
                .await
                .with_token_pool_conn(|conn| {
                    Ok(conn
                        .query_row(
                            "SELECT COUNT(*) FROM shielded_token_pool_notes \
                             WHERE reserved_by IS NOT NULL",
                            [],
                            |row| row.get::<_, i64>(0),
                        )
                        .expect("count holds"))
                })
                .unwrap()
        };

        // A pass answered one block below: the token scan has not reached the
        // height the fee note was seen spent at, so nothing is concluded.
        coordinator
            .release_orphaned_token_reservations(
                &subwallets,
                &BTreeSet::from([token.token_id]),
                Some(10),
            )
            .await;
        assert_eq!(
            row_status(&coordinator, id, &row.id).await,
            ShieldedActivityStatus::Pending
        );
        assert_eq!(holds().await, 1);

        // The kept height is on disk: a store reopened on the same file reads it.
        let reopened =
            FileBackedShieldedStore::open_file_view(dir.join("tree.sqlite"), 100).expect("reopen");
        assert_eq!(
            reopened
                .with_token_pool_conn(|conn| raise_sweep_height(conn, 0))
                .unwrap(),
            11
        );
        drop(reopened);

        // The token scan catches up and sees the transfer's note spent: it
        // landed, so its hold goes and its row waits for its confirmation.
        coordinator
            .store()
            .read()
            .await
            .with_token_pool_conn(scan_token_pool(11, true))
            .unwrap();
        coordinator
            .release_orphaned_token_reservations(
                &subwallets,
                &BTreeSet::from([token.token_id]),
                Some(10),
            )
            .await;
        assert_eq!(
            row_status(&coordinator, id, &row.id).await,
            ShieldedActivityStatus::Pending
        );
        assert_eq!(holds().await, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A transfer signed at a binding version whose held token note another
    /// spend used keeps the pool watched while its record lives, and once its
    /// fee anchor is pruned the sweep settles it failed and releases the
    /// hold, after which the pool can be unwatched.
    #[tokio::test]
    async fn should_settle_a_transfer_whose_token_note_another_spend_used() {
        use super::super::store::PendingRedrive;
        use super::super::token_pool::{insert_note_for_test, insert_watch, TokenPoolNote};

        let dir = temp_dir("token_transfer_competing_spend");
        let sdk = dash_sdk::Sdk::new_mock();
        sdk.mock_verified_protocol_version(15).expect("a mock SDK");
        let coordinator = coordinator_with_one_wallet_on(&dir, sdk).await;
        let id = SubwalletId::new([0x11; 32], 0);
        let subwallets: Vec<(SubwalletId, AccountViewingKeys)> = coordinator
            .accounts
            .read()
            .await
            .iter()
            .map(|(id, views)| (*id, views.clone()))
            .collect();
        let token = ShieldedTokenPoolWatch {
            token_id: Identifier::from([0x77; 32]),
            data_contract_id: Identifier::from([0x66; 32]),
            token_contract_position: 0,
        };
        let fee_nf = [0xF1u8; 32];
        let pruned_anchor = [0xF2u8; 32];
        let row = ShieldedActivityEntry {
            kind: ShieldedActivityKind::TokenShieldedTransfer,
            ..pending_purchase_row(fee_nf, [0xF3; 32])
        };
        {
            let mut store = coordinator.store().write().await;
            store.save_note(id, &test_note(fee_nf, 0, false)).unwrap();
            store.save_activity(id, &row).unwrap();
            store
                .with_token_pool_conn(|conn| {
                    insert_watch(conn, id.wallet_id, &token)?;
                    conn.execute(
                        "INSERT INTO shielded_token_pool_scans \
                         (token_id, pool_note_count, scanned_height, scanned_protocol_version) \
                         VALUES (?1, 1, 10, 15)",
                        rusqlite::params![token.token_id.as_slice()],
                    )
                    .expect("scan row");
                    // Held by this transfer, and seen spent by another.
                    insert_note_for_test(
                        conn,
                        &TokenPoolNote {
                            id,
                            token_id: token.token_id,
                            position: 0,
                            cmx: [1; 32],
                            nullifier: [2; 32],
                            value: 5,
                            note_data: vec![0; 115],
                            block_height: 1,
                            is_spent: true,
                            reserved_by: Some(row.id),
                        },
                    )?;
                    // Signed at 15: it cannot land without its own fee bundle.
                    conn.execute("UPDATE shielded_token_pool_notes SET signed_bound = 1", [])
                        .expect("signing era");
                    Ok(())
                })
                .unwrap();
            store.mark_pending(id, &fee_nf).unwrap();
            store
                .set_pending_spend(id, &fee_nf, pruned_anchor, row.id, Some(10))
                .unwrap();
            store
                .arm_redrive(
                    id,
                    PendingRedrive {
                        spend_context: None,
                        activity_id: row.id,
                        anchor: pruned_anchor,
                        nullifiers: vec![fee_nf],
                        st_bytes: vec![0],
                        attempts: 0,
                        identity_nonce_finalized: false,
                        identity_user_abandoned: false,
                        anchor_height: Some(10),
                    },
                )
                .unwrap();
        }
        let unwatch = || coordinator.unwatch_token_pool(id.wallet_id, token.token_id);
        assert!(
            matches!(
                unwatch().await,
                Err(PlatformWalletError::TokenShieldedPoolSpendPending { .. })
            ),
            "a hold on a spent note still keeps the pool watched"
        );

        // While its record lives, the sweep leaves it alone.
        coordinator
            .release_orphaned_token_reservations(
                &subwallets,
                &BTreeSet::from([token.token_id]),
                Some(10),
            )
            .await;
        assert_eq!(
            row_status(&coordinator, id, &row.id).await,
            ShieldedActivityStatus::Pending
        );

        coordinator
            .release_stranded_spends(
                vec![(id, (fee_nf, pruned_anchor, Some(row.id), Some(10)))],
                PrunedAnchorEvidence {
                    recorded: &HashSet::new(),
                    height: 10,
                    scan_covered_height: Some(10),
                    heightless: None,
                },
            )
            .await;
        coordinator
            .release_orphaned_token_reservations(
                &subwallets,
                &BTreeSet::from([token.token_id]),
                Some(10),
            )
            .await;
        assert_eq!(
            row_status(&coordinator, id, &row.id).await,
            ShieldedActivityStatus::Failed
        );
        unwatch().await.expect("nothing is held any more");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A credit scan's height is kept even from a pass in which no token
    /// pool completed: a later pass answered from below cannot lower the
    /// height a token pool's scan must reach before its holds are judged.
    #[tokio::test]
    async fn should_keep_the_credit_height_from_a_pass_with_no_token_pool_scanned() {
        use super::super::token_pool::{insert_note_for_test, insert_watch, TokenPoolNote};

        let dir = temp_dir("token_sweep_floor");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let id = SubwalletId::new([0x11; 32], 0);
        let subwallets: Vec<(SubwalletId, AccountViewingKeys)> = coordinator
            .accounts
            .read()
            .await
            .iter()
            .map(|(id, views)| (*id, views.clone()))
            .collect();
        let token = ShieldedTokenPoolWatch {
            token_id: Identifier::from([0x77; 32]),
            data_contract_id: Identifier::from([0x66; 32]),
            token_contract_position: 0,
        };
        let record_scan = |height: i64| {
            move |conn: &mut rusqlite::Connection| {
                conn.execute(
                    "INSERT INTO shielded_token_pool_scans \
                     (token_id, pool_note_count, scanned_height, scanned_protocol_version) \
                     VALUES (?1, 1, ?2, 15) ON CONFLICT(token_id) DO UPDATE SET \
                     scanned_height = excluded.scanned_height",
                    rusqlite::params![token.token_id.as_slice(), height],
                )
                .expect("scan row");
                Ok(())
            }
        };
        coordinator
            .store()
            .read()
            .await
            .with_token_pool_conn(|conn| {
                insert_watch(conn, id.wallet_id, &token)?;
                record_scan(100)(conn)?;
                insert_note_for_test(
                    conn,
                    &TokenPoolNote {
                        id,
                        token_id: token.token_id,
                        position: 0,
                        cmx: [1; 32],
                        nullifier: [2; 32],
                        value: 5,
                        note_data: vec![0; 115],
                        block_height: 1,
                        is_spent: false,
                        reserved_by: Some([0xD5; 32]),
                    },
                )
            })
            .unwrap();
        let reserved = || async {
            coordinator
                .token_pool_balances(id.wallet_id)
                .await
                .expect("balances")[0]
                .reserved_balance
        };

        coordinator
            .release_orphaned_token_reservations(&subwallets, &BTreeSet::new(), Some(101))
            .await;
        coordinator
            .release_orphaned_token_reservations(
                &subwallets,
                &BTreeSet::from([token.token_id]),
                Some(100),
            )
            .await;
        assert_eq!(reserved().await, 5, "the token scan has not reached 101");

        coordinator
            .store()
            .read()
            .await
            .with_token_pool_conn(record_scan(101))
            .unwrap();
        coordinator
            .release_orphaned_token_reservations(
                &subwallets,
                &BTreeSet::from([token.token_id]),
                Some(100),
            )
            .await;
        assert_eq!(reserved().await, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A wallet purge whose token note delete fails keeps the wallet's
    /// damaged-row guard, so the sweep keeps the reservation left behind; the
    /// same reservation is released once nothing guards it.
    #[tokio::test]
    async fn should_keep_a_reservation_a_failed_wallet_purge_left_guarded() {
        use super::super::store::ShieldedStore;
        use super::super::token_pool::{insert_note_for_test, insert_watch, TokenPoolNote};

        let dir = temp_dir("token_sweep_failed_purge");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let id = SubwalletId::new([0x11; 32], 0);
        let subwallets: Vec<(SubwalletId, AccountViewingKeys)> = coordinator
            .accounts
            .read()
            .await
            .iter()
            .map(|(id, views)| (*id, views.clone()))
            .collect();
        let token = ShieldedTokenPoolWatch {
            token_id: Identifier::from([0x77; 32]),
            data_contract_id: Identifier::from([0x66; 32]),
            token_contract_position: 0,
        };
        coordinator
            .store()
            .read()
            .await
            .with_token_pool_conn(|conn| {
                insert_watch(conn, id.wallet_id, &token)?;
                conn.execute(
                    "INSERT INTO shielded_token_pool_scans \
                     (token_id, pool_note_count, scanned_height, scanned_protocol_version) \
                     VALUES (?1, 1, 101, 15)",
                    rusqlite::params![token.token_id.as_slice()],
                )
                .expect("scan row");
                insert_note_for_test(
                    conn,
                    &TokenPoolNote {
                        id,
                        token_id: token.token_id,
                        position: 0,
                        cmx: [1; 32],
                        nullifier: [2; 32],
                        value: 5,
                        note_data: vec![0; 115],
                        block_height: 1,
                        is_spent: false,
                        reserved_by: Some([0xD5; 32]),
                    },
                )?;
                conn.execute_batch(
                    "CREATE TRIGGER keep_token_notes BEFORE DELETE ON shielded_token_pool_notes \
                     BEGIN SELECT RAISE(ABORT, 'token notes kept'); END;",
                )
                .expect("trigger");
                Ok(())
            })
            .unwrap();
        {
            let mut store = coordinator.store().write().await;
            store.set_unloaded_note_spends_for_test(id.wallet_id, true);
            assert!(store.purge_wallet(id.wallet_id).is_err());
            assert!(store.has_unloaded_note_spends(id.wallet_id));
            store
                .with_token_pool_conn(|conn| {
                    conn.execute_batch("DROP TRIGGER keep_token_notes;")
                        .expect("drop trigger");
                    Ok(())
                })
                .unwrap();
        }
        let reserved = || async {
            coordinator
                .token_pool_balances(id.wallet_id)
                .await
                .expect("balances")[0]
                .reserved_balance
        };
        let scanned = BTreeSet::from([token.token_id]);
        let sweep =
            || coordinator.release_orphaned_token_reservations(&subwallets, &scanned, Some(100));

        sweep().await;
        assert_eq!(reserved().await, 5, "the guard keeps the reservation");

        coordinator
            .store()
            .write()
            .await
            .set_unloaded_note_spends_for_test(id.wallet_id, false);
        sweep().await;
        assert_eq!(reserved().await, 0, "unguarded, the same reservation goes");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The network-checked watch refuses a token whose verified configuration
    /// has no shielded pool, and one whose contract does not fetch, and
    /// records nothing for either.
    #[tokio::test]
    async fn should_refuse_to_watch_a_token_without_a_readable_shielded_pool() {
        use dpp::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
        use dpp::data_contract::associated_token::token_configuration::v1::TokenConfigurationV1;
        use dpp::data_contract::config::DataContractConfig;
        use dpp::data_contract::v1::DataContractV1;
        use dpp::data_contract::{DataContract, TokenConfiguration};

        let contract_id = Identifier::from([0x66; 32]);
        let platform_version = PlatformVersion::latest();
        let without_pool = DataContract::V1(DataContractV1 {
            id: contract_id,
            version: 1,
            owner_id: Identifier::from([0x67; 32]),
            document_types: BTreeMap::new(),
            config: DataContractConfig::default_for_version(platform_version)
                .expect("a contract config"),
            schema_defs: None,
            created_at: None,
            updated_at: None,
            created_at_block_height: None,
            updated_at_block_height: None,
            created_at_epoch: None,
            updated_at_epoch: None,
            groups: BTreeMap::new(),
            tokens: BTreeMap::from([(
                0,
                TokenConfiguration::V1(TokenConfigurationV1::from_v0(
                    TokenConfigurationV0::default_most_restrictive(),
                    false,
                )),
            )]),
            keywords: vec![],
            description: None,
        });
        let dir = temp_dir("token_pool_watch_refusals");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let db_path = dir.join("tree.sqlite");
        let store = FileBackedShieldedStore::open_path(&db_path, 100).expect("open file store");
        let mut sdk = dash_sdk::Sdk::new_mock();
        sdk.mock()
            .expect_fetch(contract_id, Some(without_pool))
            .await
            .expect("contract expectation");
        sdk.mock()
            .expect_fetch(Identifier::from([0x68; 32]), None::<DataContract>)
            .await
            .expect("missing contract expectation");
        let coordinator = NetworkShieldedCoordinator::new(
            Arc::new(sdk),
            dashcore::Network::Testnet,
            db_path,
            store,
        );
        let wallet_id: WalletId = [0x11; 32];
        let views = OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, 0)
            .expect("derive viewing keys")
            .viewing_keys();
        coordinator
            .register_wallet(
                wallet_id,
                BTreeMap::from([(0u32, views)]),
                WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence)),
            )
            .await
            .expect("register wallet");

        let err = coordinator
            .watch_token_pool(wallet_id, contract_id, 0)
            .await
            .expect_err("no shielded pool");
        assert!(
            matches!(err, PlatformWalletError::TokenShieldedPoolDisabled { .. }),
            "got {err:?}"
        );
        let err = coordinator
            .watch_token_pool(wallet_id, Identifier::from([0x68; 32]), 0)
            .await
            .expect_err("the contract is not on Platform");
        assert!(
            matches!(
                err,
                PlatformWalletError::TokenConfigurationUnavailable { .. }
            ),
            "got {err:?}"
        );
        assert!(coordinator
            .token_pool_balances(wallet_id)
            .await
            .expect("balances")
            .is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A watch needs a bound wallet; a bound wallet's watched pool lists one
    /// row per account, unscanned; removing the wallet and Clear drop it.
    #[tokio::test]
    async fn should_list_a_watched_token_pool_until_the_wallet_goes() {
        let dir = temp_dir("token_pool_watch");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let wallet_id: WalletId = [0x11; 32];
        let watch = ShieldedTokenPoolWatch {
            token_id: Identifier::from(calculate_token_id(&[0x66; 32], 1)),
            data_contract_id: Identifier::from([0x66; 32]),
            token_contract_position: 1,
        };

        assert!(matches!(
            coordinator.record_token_pool_watch([0x99; 32], watch).await,
            Err(PlatformWalletError::ShieldedNotBound)
        ));
        coordinator
            .record_token_pool_watch(wallet_id, watch)
            .await
            .expect("watch");
        let rows = coordinator
            .token_pool_balances(wallet_id)
            .await
            .expect("balances");
        assert_eq!(rows.len(), 1);
        assert_eq!(
            (rows[0].watch, rows[0].account_index, rows[0].balance),
            (watch, 0, 0)
        );
        assert_eq!(rows[0].scanned_note_count, None);

        coordinator
            .unwatch_token_pool(wallet_id, watch.token_id)
            .await
            .expect("unwatch");
        assert!(coordinator
            .token_pool_balances(wallet_id)
            .await
            .expect("balances")
            .is_empty());

        coordinator
            .record_token_pool_watch(wallet_id, watch)
            .await
            .expect("watch again");
        coordinator.unregister_wallet(wallet_id).await;
        let left = coordinator
            .store()
            .read()
            .await
            .with_token_pool_conn(|conn| super::super::token_pool::watches(conn))
            .expect("watches");
        assert!(left.is_empty(), "a removed wallet watches nothing");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Success path: a healthy `clear()` empties the shared commitment tree
    /// AND drops the in-memory account / persister registries, returning `Ok`.
    #[tokio::test]
    async fn clear_success_empties_tree_and_registries() {
        let dir = temp_dir("clear_ok");
        let coordinator = coordinator_with_one_wallet(&dir).await;

        // Put a leaf in the tree so the reset is observable.
        {
            let mut store = coordinator.store().write().await;
            store.append_commitment(&[7u8; 32], true).unwrap();
            assert_eq!(store.tree_size().unwrap(), 1);
        }
        assert!(!coordinator.accounts.read().await.is_empty());
        assert!(!coordinator.persisters.read().await.is_empty());

        let host = WipeCountingPersistence::default();
        coordinator
            .clear(&host)
            .await
            .expect("clear should succeed");

        assert_eq!(
            host.wipe_count(),
            1,
            "a successful clear wipes the host once"
        );
        assert_eq!(
            coordinator.store().read().await.tree_size().unwrap(),
            0,
            "tree must be empty after a successful clear"
        );
        assert!(coordinator.accounts.read().await.is_empty());
        assert!(coordinator.persisters.read().await.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A Clear requested while a shielded operation is admitted does not
    /// wait for it. It is refused at once and changes nothing: the tree, the
    /// notes, the registrations and the Clear epoch stay as they were, and
    /// the host is not asked to wipe. Once the operation has returned, the
    /// same Clear goes through.
    #[tokio::test]
    async fn should_refuse_a_clear_at_once_and_change_nothing_while_an_operation_is_admitted() {
        let dir = temp_dir("clear_refused");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let host = WipeCountingPersistence::default();
        let id = SubwalletId::new([0x11; 32], 0);
        {
            let mut store = coordinator.store().write().await;
            store.append_commitment(&[7u8; 32], true).unwrap();
            store
                .save_note(id, &test_note([0xF0; 32], 3, false))
                .unwrap();
        }
        let epoch = coordinator.clear_epoch().await;

        let operation = coordinator.admit_operation().await.expect("admitted");
        // Polled once with the operation still admitted: a refusal is
        // decided without waiting, so a Clear that parks here has gone back
        // to waiting for the operation.
        let refused = futures::poll!(std::pin::pin!(coordinator.clear(&host)));
        assert!(
            matches!(
                refused,
                std::task::Poll::Ready(Err(PlatformWalletError::ShieldedOperationInProgress))
            ),
            "{refused:?}"
        );
        assert_eq!(host.wipe_count(), 0, "the host is not asked to wipe");
        {
            let store = coordinator.store().read().await;
            assert_eq!(store.tree_size().unwrap(), 1, "the tree is not reset");
            assert_eq!(
                store.get_all_notes(id).unwrap().len(),
                1,
                "the notes are not purged"
            );
            assert!(!store.host_wipe_pending(), "no host wipe is left pending");
        }
        assert_eq!(coordinator.registered_subwallets().await, vec![id]);
        assert!(!coordinator.persisters.read().await.is_empty());
        drop(operation);
        assert_eq!(
            coordinator.clear_epoch().await,
            epoch,
            "a refused Clear is no Clear to an operation admitted before it"
        );

        coordinator
            .clear(&host)
            .await
            .expect("clear succeeds once the operation has returned");
        assert_eq!(host.wipe_count(), 1);
        assert_eq!(coordinator.store().read().await.tree_size().unwrap(), 0);
        assert!(coordinator.registered_subwallets().await.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The other direction is unchanged: an operation that arrives while a
    /// Clear is admitted waits for it, and a second Clear requested
    /// meanwhile is refused like any Clear behind an admitted operation.
    #[tokio::test]
    async fn should_make_an_operation_wait_for_an_admitted_clear() {
        let dir = temp_dir("operation_behind_clear");
        let coordinator = coordinator_with_one_wallet(&dir).await;

        let admission = coordinator
            .try_admit_clear()
            .expect("no operation admitted");
        let mut operation = std::pin::pin!(coordinator.admit_operation());
        assert!(
            futures::poll!(operation.as_mut()).is_pending(),
            "an operation waits for the Clear that was admitted first"
        );
        assert!(
            matches!(
                coordinator.try_admit_clear(),
                Err(PlatformWalletError::ShieldedOperationInProgress)
            ),
            "a second Clear is refused while the first is admitted"
        );

        admission
            .clear(&WipeCountingPersistence::default())
            .await
            .expect("clear succeeds");
        operation.await.expect("admitted once the Clear returned");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What a Clear waits out is not refused: a sync pass, a balance read or
    /// a restoration holds the admission without being an operation, so a
    /// Clear requested meanwhile is admitted and waits for it.
    #[tokio::test]
    async fn should_admit_a_clear_while_only_a_plain_admission_is_held() {
        let dir = temp_dir("clear_behind_plain_admission");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let host = WipeCountingPersistence::default();

        let pass = coordinator.admit().await.expect("admitted");
        let mut clear = std::pin::pin!(coordinator.clear(&host));
        assert!(
            futures::poll!(clear.as_mut()).is_pending(),
            "the Clear is admitted and waits for the admission"
        );
        assert_eq!(host.wipe_count(), 0);

        drop(pass);
        clear.await.expect("clear runs once the admission is free");
        assert_eq!(host.wipe_count(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// ON-DISK durability of `clear()` — the regression guard for the
    /// "Clear resets the in-memory tree but not the persisted SQLite" bug.
    ///
    /// The prior test asserts `tree_size() == 0` on the SAME store handle,
    /// which passes even if `clear()` only reset an in-memory shardtree /
    /// frontier and left the on-disk `commitment_tree_*` rows intact. This
    /// test instead reopens the persisted file through a COMPLETELY FRESH
    /// `FileBackedShieldedStore` (independent connection, cold frontier) after
    /// `clear()` and asserts both the tree AND the per-subwallet watermark
    /// read back empty — proving the reset reached disk. Without the on-disk
    /// reset + WAL checkpoint, this fresh handle would reload the full tree
    /// (the on-device "tap Clear, relaunch, still 867/867" symptom).
    #[tokio::test]
    async fn clear_resets_the_persisted_on_disk_store_not_just_memory() {
        let dir = temp_dir("clear_ondisk");
        let db_path = dir.join("tree.sqlite");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let wallet_id: WalletId = [0x11; 32];
        let id = SubwalletId::new(wallet_id, 0);

        // Build a non-trivial tree AND advance the watermark, then checkpoint
        // — the exact durable state a real sync leaves behind.
        {
            let mut store = coordinator.store().write().await;
            for i in 0..8u8 {
                store.append_commitment(&[i + 1; 32], true).unwrap();
            }
            store.checkpoint_tree(8).unwrap();
            store.set_last_synced_note_index(id, 8).unwrap();
            assert_eq!(store.tree_size().unwrap(), 8);
            assert_eq!(store.last_synced_note_index(id).unwrap(), 8);
        }

        coordinator
            .clear(&WipeCountingPersistence::default())
            .await
            .expect("clear should succeed");

        // Reopen the persisted file with a FRESH handle: this reads the
        // on-disk tables cold (no shared in-memory frontier), so a non-zero
        // size here would mean clear() never wrote the disk.
        let reopened = FileBackedShieldedStore::open_file_view(&db_path, 100)
            .expect("reopen persisted store after clear");
        assert_eq!(
            reopened.tree_size().unwrap(),
            0,
            "on-disk commitment tree must read 0 through a fresh handle after clear — \
             a non-zero size means clear() only reset the in-memory tree"
        );
        // The watermark is in-memory per store handle (rebuilt from the host's
        // Room/SwiftData on bind, which Clear has the host wipe), so a fresh
        // handle starts it at 0 by construction; assert it to pin the contract
        // that a cold reopen is caught up to nothing.
        assert_eq!(
            reopened.last_synced_note_index(id).unwrap(),
            0,
            "a freshly reopened store must have no per-subwallet watermark"
        );
        drop(reopened);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Failure path — regression guard for the partial-clear bug: when the
    /// store reset fails, `clear()` must return `Err` and leave the account /
    /// persister registries populated, so the coordinator does not silently
    /// forget every bound wallet (turning future syncs into no-ops) while the
    /// host is told to keep its own persisted state.
    ///
    /// Unix-only: the failure injection relies on POSIX unlink-while-open
    /// semantics — removing the directory orphans the inode the store's open
    /// SQLite handle keeps using, but a fresh `Connection::open` at the now
    /// missing path fails, which is what drives `reset_commitment_tree` to
    /// error. Windows refuses to remove a directory with open files, so the
    /// injection wouldn't model a reset failure there.
    #[cfg(unix)]
    #[tokio::test]
    async fn clear_failure_preserves_registries() {
        let dir = temp_dir("clear_err");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let guard_id = SubwalletId::new([0x11; 32], 0);
        let identity_guard = super::super::store::PendingRedrive {
            activity_id: [0x31; 32],
            anchor: [0x32; 32],
            nullifiers: vec![],
            st_bytes: vec![0x33; 64],
            attempts: 0,
            identity_nonce_finalized: false,
            identity_user_abandoned: false,
            spend_context: None,
            anchor_height: None,
        };
        coordinator
            .store()
            .write()
            .await
            .arm_redrive(guard_id, identity_guard.clone())
            .expect("arm identity guard");
        assert!(!coordinator.accounts.read().await.is_empty());
        assert!(!coordinator.persisters.read().await.is_empty());
        assert!(coordinator.is_wallet_registered(guard_id.wallet_id).await);

        // Force `reset_commitment_tree` to fail: remove the directory holding
        // the SQLite file so the reset's `Connection::open(path)` can't reopen
        // it. The store's already-open handle keeps working on the unlinked
        // inode, but a fresh open at the now-missing path errors.
        std::fs::remove_dir_all(&dir).expect("remove temp dir to break reopen");

        let host = WipeCountingPersistence::default();
        let result = coordinator.clear(&host).await;
        assert!(
            result.is_err(),
            "clear must surface the store-reset failure rather than swallow it"
        );
        assert_eq!(
            host.wipe_count(),
            0,
            "the host keeps its rows when the native reset failed"
        );
        assert!(
            !coordinator.accounts.read().await.is_empty(),
            "accounts must survive a failed clear so sync does not become a no-op"
        );
        assert!(
            !coordinator.persisters.read().await.is_empty(),
            "persisters must survive a failed clear"
        );
        assert!(
            !coordinator.is_wallet_registered(guard_id.wallet_id).await,
            "the wallet is scanned on, and pays again only once it is bound again"
        );
        assert_eq!(
            coordinator
                .store()
                .read()
                .await
                .pending_redrives(guard_id)
                .expect("identity guard after failed clear"),
            vec![identity_guard],
            "a failed Clear must not reopen the wallet to a second identity debit"
        );
    }

    /// Even a failed tree reset may have changed persistent tree state before
    /// reporting the error. Hydration and snapshots must therefore be
    /// invalidated so the next bind cannot trust a pre-Clear view. Subwallet
    /// state is purged only after a verified tree reset, which also preserves
    /// unresolved identity-debit guards on this failure path.
    ///
    /// Unix-only for the same reason as `clear_failure_preserves_registries`:
    /// the failure injection relies on POSIX unlink-while-open.
    #[cfg(unix)]
    #[tokio::test]
    async fn clear_failure_still_invalidates_hydration_and_snapshots() {
        let dir = temp_dir("clear_err_hydration");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let wallet_id: WalletId = [0x11; 32];

        coordinator.mark_hydrated(wallet_id, true).await;
        // A scan completed in this session, so the account's ledger would
        // stand without hydration.
        coordinator
            .store()
            .write()
            .await
            .set_last_synced_note_index(SubwalletId::new(wallet_id, 0), 0)
            .unwrap();
        let epoch_before = coordinator.clear_epoch().await;

        // Break the tree reset's reopen. The subwallet purge must not run
        // after this failure.
        std::fs::remove_dir_all(&dir).expect("remove temp dir to break reopen");

        let result = coordinator.clear(&WipeCountingPersistence::default()).await;
        assert!(result.is_err(), "the store-reset failure must surface");
        assert_eq!(
            coordinator.local_balance_snapshot(wallet_id).await.unwrap(),
            ShieldedLocalBalanceState::RestoreIncomplete,
            "a reset that failed may have changed the tree, so evidence of a scan of the \
             tree as it was must not keep the balance reported as known"
        );
        assert!(
            !coordinator.is_hydrated(wallet_id).await,
            "a failed clear still purged the subwallet state, so hydration must not survive — \
             the next re-bind would otherwise fast-path over an emptied store"
        );
        assert_ne!(
            coordinator.clear_epoch().await,
            epoch_before,
            "admissions taken before a partial clear must see a new epoch"
        );
    }

    /// Common case: with no anchored reservation in the store, the pre-scan
    /// prefetch short-circuits before any network round-trip — it never
    /// touches the mock SDK (which has no anchor-query expectation), so this
    /// both pins the fast-path skip and proves the pass is wired without
    /// panic (sync() skips the release entirely on `None`).
    #[tokio::test]
    async fn release_stranded_spends_no_op_without_anchored_reservation() {
        let dir = temp_dir("release_noop");
        let coordinator = coordinator_with_one_wallet(&dir).await;

        let subwallets = vec![(
            SubwalletId::new([0x11; 32], 0),
            OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, 0)
                .expect("derive viewing keys")
                .viewing_keys(),
        )];

        // No reservation was armed, so `stale_pending_spends` is empty and
        // the prefetch returns None before fetching the recorded anchor set.
        let prefetched = coordinator.prefetch_stranded_release(&subwallets).await;
        assert!(
            prefetched.is_none(),
            "nothing armed ⇒ no anchor fetch, no release pass"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Build a minimal unspent [`super::super::store::ShieldedNote`]
    /// carrying `nullifier` at `position`.
    fn test_note(
        nullifier: [u8; 32],
        position: u64,
        is_spent: bool,
    ) -> crate::wallet::shielded::ShieldedNote {
        crate::wallet::shielded::ShieldedNote {
            position,
            cmx: [0x2A; 32],
            nullifier,
            block_height: 100,
            is_spent,
            value: 1_000,
            note_data: vec![0u8; 115],
        }
    }

    /// A sync pass's scan results for one wallet, with a saved recovery
    /// record beside them: the notes and watermark the pass saved, the
    /// changeset it would hand off, and the record.
    async fn scanned_by_a_pass(
        coordinator: &NetworkShieldedCoordinator,
        id: SubwalletId,
    ) -> ShieldedChangeSet {
        let note = test_note([0x31; 32], 4, false);
        let mut store = coordinator.store().write().await;
        store
            .arm_redrive(
                id,
                PendingRedrive {
                    activity_id: [0x32; 32],
                    anchor: [0x33; 32],
                    nullifiers: vec![[0x34; 32]],
                    st_bytes: vec![0xAB; 96],
                    attempts: 0,
                    identity_nonce_finalized: false,
                    identity_user_abandoned: false,
                    anchor_height: None,
                    spend_context: None,
                },
            )
            .unwrap();
        store.save_note(id, &note).unwrap();
        store.set_last_synced_note_index(id, 5).unwrap();
        let mut changeset = ShieldedChangeSet::default();
        changeset.record_note(id, note);
        changeset.record_synced_index(id, 5);
        changeset
    }

    /// A pass whose wallet was released before its handoff drops what it
    /// scanned for that wallet and keeps its saved recovery record, so a
    /// later bind hydrates from the host and rescans the notes the host
    /// never received instead of resuming past them.
    #[tokio::test]
    async fn should_drop_the_scan_results_of_a_wallet_released_before_the_handoff() {
        let dir = temp_dir("handoff_released");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let id = SubwalletId::new([0x11; 32], 0);
        let changeset = scanned_by_a_pass(&coordinator, id).await;

        coordinator.release_wallet(id.wallet_id).await;
        let watch = coordinator.store_epoch.watch();
        let discarded = coordinator.queue_pass_changeset(&watch, changeset).await;

        assert_eq!(discarded, BTreeSet::from([id.wallet_id]));
        let store = coordinator.store().read().await;
        assert_eq!(store.last_synced_note_index(id).unwrap(), 0);
        assert!(store.get_all_notes(id).unwrap().is_empty());
        assert_eq!(store.pending_redrives(id).unwrap().len(), 1);
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A pass whose wallet was removed before its handoff hands the host
    /// nothing of what the removal purged, and reports the wallet as one
    /// whose results it discarded.
    #[tokio::test]
    async fn should_discard_the_scan_results_of_a_wallet_removed_before_the_handoff() {
        let dir = temp_dir("handoff_removed");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let id = SubwalletId::new([0x11; 32], 0);
        let watch = coordinator.store_epoch.watch();
        let changeset = scanned_by_a_pass(&coordinator, id).await;

        coordinator.unregister_wallet(id.wallet_id).await;
        let discarded = coordinator.queue_pass_changeset(&watch, changeset).await;

        assert_eq!(discarded, BTreeSet::from([id.wallet_id]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A pass whose wallet dropped an account in a re-bind before the handoff
    /// hands the replacement persister only the accounts that kept their
    /// state, and reports the wallet as one it did not hand the whole pass
    /// for: the counts and amounts it computed include the dropped account.
    #[tokio::test]
    async fn should_discard_a_wallet_that_dropped_an_account_before_the_handoff() {
        let dir = temp_dir("handoff_dropped_account");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let wallet_id: WalletId = [0x11; 32];
        let account = |index| SubwalletId::new(wallet_id, index);
        let register = |accounts: &'static [u32], host: Arc<RoundRecordingPersistence>| {
            let account_views: BTreeMap<u32, AccountViewingKeys> = accounts
                .iter()
                .map(|account| {
                    let views = OrchardKeySet::from_seed(
                        &[0x42u8; 64],
                        dashcore::Network::Testnet,
                        *account,
                    )
                    .expect("derive viewing keys")
                    .viewing_keys();
                    (*account, views)
                })
                .collect();
            coordinator.register_wallet(
                wallet_id,
                account_views,
                WalletPersister::new(wallet_id, host),
            )
        };
        register(&[0, 1], Arc::new(RoundRecordingPersistence::default()))
            .await
            .unwrap();
        let watch = coordinator.store_epoch.watch();
        let received = test_note([0xB7; 32], 3, false);
        let mut pass = ShieldedChangeSet::default();
        {
            let mut store = coordinator.store().write().await;
            store.save_note(account(1), &received).unwrap();
            for index in [0, 1] {
                store
                    .set_last_synced_note_index(account(index), 4096)
                    .unwrap();
                pass.record_synced_index(account(index), 4096);
            }
            pass.record_note(account(1), received);
        }

        let replacement = Arc::new(RoundRecordingPersistence::default());
        register(&[0], Arc::clone(&replacement)).await.unwrap();
        let discarded = coordinator.queue_pass_changeset(&watch, pass).await;

        assert_eq!(discarded, BTreeSet::from([wallet_id]));
        let rounds = replacement.0.lock().unwrap();
        let [round] = rounds.as_slice() else {
            panic!(
                "the replacement host receives one round, got {}",
                rounds.len()
            );
        };
        assert_eq!(round.synced_indices.get(&account(0)), Some(&4096));
        assert!(!round.synced_indices.contains_key(&account(1)));
        assert!(round.notes_saved.is_empty());
        drop(rounds);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A note the dropped scan results proved spent is not offered again when
    /// a later bind restores the host's copy of it, still unspent because the
    /// host never received that spend: it stays out of selection until a
    /// scan marks it spent again.
    #[tokio::test]
    async fn should_withhold_a_note_the_dropped_scan_proved_spent_until_it_is_marked_spent_again() {
        let dir = temp_dir("handoff_spent");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let id = SubwalletId::new([0x11; 32], 0);
        let note = test_note([0x41; 32], 7, false);
        let mut store = coordinator.store().write().await;
        store.save_note(id, &note).unwrap();
        assert!(store.mark_spent(id, &note.nullifier).unwrap());

        store.forget_wallet_scan(id.wallet_id);
        // The rebind's restore: the host's copy, unspent.
        store.save_note(id, &note).unwrap();

        assert!(store.get_unspent_notes(id).unwrap().is_empty());
        assert!(
            store.mark_spent(id, &note.nullifier).unwrap(),
            "the next scan marks the restored copy spent, for the host this time"
        );
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A wallet still registered at the handoff has the pass's notes and
    /// watermark handed to its host in one changeset, and keeps its scan
    /// results.
    #[tokio::test]
    async fn should_hand_the_scan_results_of_a_registered_wallet_to_its_host() {
        let dir = temp_dir("handoff_registered");
        let host = Arc::new(RecordingPersistence::default());
        let coordinator = coordinator_with_one_wallet_persisting_to(
            &dir,
            Arc::clone(&host) as Arc<dyn PlatformWalletPersistence>,
        )
        .await;
        let id = SubwalletId::new([0x11; 32], 0);
        let changeset = scanned_by_a_pass(&coordinator, id).await;

        let watch = coordinator.store_epoch.watch();
        let discarded = coordinator.queue_pass_changeset(&watch, changeset).await;

        assert!(discarded.is_empty());
        {
            let stored = host.stored.lock().expect("recording persistence mutex");
            let [(wallet_id, handed)] = stored.as_slice() else {
                panic!("the host receives one changeset, got {}", stored.len());
            };
            assert_eq!(*wallet_id, id.wallet_id);
            let shielded = handed.shielded.as_ref().expect("a shielded changeset");
            let notes = shielded.notes_saved.get(&id).expect("the scanned note");
            assert_eq!(notes.len(), 1);
            assert_eq!(notes[0].nullifier, [0x31; 32]);
            assert_eq!(shielded.synced_indices.get(&id), Some(&5));
        }
        let store = coordinator.store().read().await;
        assert_eq!(store.last_synced_note_index(id).unwrap(), 5);
        assert_eq!(store.get_all_notes(id).unwrap().len(), 1);
        assert_eq!(store.pending_redrives(id).unwrap().len(), 1);
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A pass reports a wallet whose scan results it discarded as skipped,
    /// and leaves the other wallets' results as they were.
    #[test]
    fn should_report_a_wallet_whose_scan_results_were_discarded_as_skipped() {
        let synced = || {
            WalletShieldedOutcome::Ok(ShieldedSyncSummary {
                notes_result: SyncNotesResult::default(),
                newly_spent_per_account: BTreeMap::new(),
                balances: BTreeMap::from([(0, 1_000)]),
                is_cooldown_skip: false,
            })
        };
        let (released, kept): (WalletId, WalletId) = ([0x11; 32], [0x22; 32]);
        let mut summary = ShieldedSyncPassSummary::default();
        summary.wallet_results.insert(released, synced());
        summary.wallet_results.insert(kept, synced());

        skip_discarded_wallets(&mut summary, &BTreeSet::from([released]));

        assert!(summary.wallet_results[&released].is_skipped());
        assert!(summary.wallet_results[&kept].is_ok());
    }

    /// Regression guard for the mid-session re-bind stomp: a
    /// `restore_for_wallet` call whose snapshot predates a completed
    /// sync pass (the exact state a re-bind that loaded its snapshot
    /// while the pass was in flight applies) must not rewind the watermark and
    /// must not overwrite notes the store already tracks.
    ///
    /// Observed on iOS (rc.2, testnet): pass discovers a note and
    /// advances the watermark 0 → 2248; a second launch-time bind then
    /// applies its pre-pass snapshot, wiping the note from selection
    /// ("No unspent shielded notes available" until app restart) and
    /// rewinding the watermark so every subsequent pass rescanned the
    /// full tree.
    #[tokio::test]
    async fn restore_with_stale_snapshot_does_not_rewind_watermark_or_clobber_notes() {
        use crate::changeset::{ShieldedSubwalletStartState, ShieldedSyncStartState};

        let dir = temp_dir("stale_restore");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let wallet_id: WalletId = [0x11; 32];
        let id = SubwalletId::new(wallet_id, 0);

        // State a completed sync pass left behind: one fresh unspent
        // note, watermark advanced to 2248.
        let fresh_nf = [0xF1; 32];
        {
            let mut store = coordinator.store().write().await;
            store
                .save_note(id, &test_note(fresh_nf, 2246, false))
                .unwrap();
            store.set_last_synced_note_index(id, 2248).unwrap();
        }

        // A stale snapshot loaded BEFORE that pass: no notes yet,
        // watermark still at the pre-pass value.
        let mut snapshot = ShieldedSyncStartState::default();
        snapshot.per_subwallet.insert(
            id,
            ShieldedSubwalletStartState {
                last_synced_index: 2046,
                ..Default::default()
            },
        );

        coordinator
            .restore_for_wallet(wallet_id, &snapshot)
            .await
            .expect("restore should succeed");

        let store = coordinator.store().read().await;
        assert_eq!(
            store.last_synced_note_index(id).unwrap(),
            2248,
            "a stale snapshot must not rewind the watermark below a completed pass"
        );
        let unspent = store.get_unspent_notes(id).unwrap();
        assert_eq!(unspent.len(), 1, "the pass's note must survive the restore");
        assert_eq!(unspent[0].nullifier, fresh_nf);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A snapshot may never resurrect a note the store already marked
    /// spent: `save_note` is overwrite-by-nullifier, so an
    /// unconditional restore of a stale `is_spent = false` row would
    /// re-offer a spent note to selection (a double-spend attempt at
    /// broadcast). Restore must be additive-only over nullifiers.
    #[tokio::test]
    async fn restore_does_not_resurrect_a_spent_note() {
        use crate::changeset::{ShieldedSubwalletStartState, ShieldedSyncStartState};

        let dir = temp_dir("no_resurrect");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let wallet_id: WalletId = [0x11; 32];
        let id = SubwalletId::new(wallet_id, 0);

        let nf = [0xD0; 32];
        {
            let mut store = coordinator.store().write().await;
            store.save_note(id, &test_note(nf, 5, false)).unwrap();
            assert!(store.mark_spent(id, &nf).unwrap());
        }

        // Stale snapshot still carries the note as unspent, plus one
        // genuinely new note the store has never seen.
        let new_nf = [0xD1; 32];
        let mut snapshot = ShieldedSyncStartState::default();
        snapshot.per_subwallet.insert(
            id,
            ShieldedSubwalletStartState {
                notes: vec![test_note(nf, 5, false), test_note(new_nf, 6, false)],
                ..Default::default()
            },
        );

        coordinator
            .restore_for_wallet(wallet_id, &snapshot)
            .await
            .expect("restore should succeed");

        let store = coordinator.store().read().await;
        let unspent = store.get_unspent_notes(id).unwrap();
        assert_eq!(
            unspent.len(),
            1,
            "only the genuinely new note is restored; the spent one stays spent"
        );
        assert_eq!(unspent[0].nullifier, new_nf);
        assert_eq!(store.get_all_notes(id).unwrap().len(), 2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Every lifecycle mutation that would conflict with an in-flight sync
    /// pass's commit invalidates that pass's snapshot (so it is superseded
    /// and retried rather than writing over the change). Store-free
    /// operations — above all the idempotent re-bind fast path — and changes
    /// scoped to a wallet the pass isn't scanning leave it alone.
    #[tokio::test]
    async fn should_invalidate_in_flight_sync_snapshots_on_conflicting_lifecycle_changes() {
        use crate::changeset::{ShieldedSubwalletStartState, ShieldedSyncStartState};

        let dir = temp_dir("store_epoch");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let wallet_id: WalletId = [0x11; 32];
        let other_wallet: WalletId = [0x22; 32];
        let views = |account| {
            OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, account)
                .expect("derive viewing keys")
                .viewing_keys()
        };
        let coordinator = &coordinator;
        let register = |wallet: WalletId, accounts: &[u32]| {
            let account_views: BTreeMap<u32, AccountViewingKeys> =
                accounts.iter().map(|a| (*a, views(*a))).collect();
            coordinator.register_wallet(
                wallet,
                account_views,
                WalletPersister::new(wallet, Arc::new(NoPlatformPersistence)),
            )
        };
        let restore = |wallet: WalletId, account: u32| async move {
            let snapshot = ShieldedSyncStartState {
                per_subwallet: BTreeMap::from([(
                    SubwalletId::new(wallet, account),
                    ShieldedSubwalletStartState {
                        has_sync_state: true,
                        last_synced_index: 4096,
                        ..Default::default()
                    },
                )]),
                ..Default::default()
            };
            coordinator.restore_for_wallet(wallet, &snapshot).await
        };
        // What an in-flight pass over `wallet_id`'s account 0 depends on.
        let pass = vec![(SubwalletId::new(wallet_id, 0), views(0))];

        let watch = coordinator.store_epoch.watch();
        register(wallet_id, &[0]).await.unwrap();
        assert!(
            watch.still_current(&pass),
            "identical re-bind stays store-free"
        );
        register(wallet_id, &[0, 1]).await.unwrap();
        assert!(
            watch.still_current(&pass),
            "adding an account purges nothing"
        );
        restore(wallet_id, 7).await.unwrap();
        assert!(
            watch.still_current(&pass),
            "a restore that writes nothing (unregistered account) changes nothing"
        );
        register(other_wallet, &[0]).await.unwrap();
        restore(other_wallet, 0).await.unwrap();
        coordinator.unregister_wallet(other_wallet).await;
        assert!(
            watch.still_current(&pass),
            "another wallet's restore / removal doesn't touch this pass's state"
        );

        register(wallet_id, &[0]).await.unwrap();
        assert!(
            !watch.still_current(&pass),
            "dropping an account purges its state"
        );

        let watch = coordinator.store_epoch.watch();
        restore(wallet_id, 0).await.unwrap();
        assert!(!watch.still_current(&pass), "a restore writes watermarks");

        let watch = coordinator.store_epoch.watch();
        coordinator.unregister_wallet(wallet_id).await;
        assert!(!watch.still_current(&pass));

        let watch = coordinator.store_epoch.watch();
        coordinator
            .clear(&WipeCountingPersistence::default())
            .await
            .unwrap();
        assert!(
            !watch.still_current(&[]),
            "Clear resets the shared tree under every pass"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Records the shielded part of every changeset queued to it, running
    /// `on_store` (if set) as each one arrives.
    #[derive(Default)]
    struct RoundRecordingPersistence(
        std::sync::Mutex<Vec<ShieldedChangeSet>>,
        std::sync::Mutex<Option<Box<dyn FnMut() + Send>>>,
    );

    /// A host that wipes as [`WipeCountingPersistence`] does and notes, at
    /// each wipe, how many of `rounds`' rounds had landed by then.
    struct WipeAfterRounds {
        rounds: Arc<RoundRecordingPersistence>,
        wiped_at: std::sync::Mutex<Vec<usize>>,
    }

    impl WipeAfterRounds {
        fn wipe_count(&self) -> usize {
            self.wiped_at.lock().unwrap().len()
        }
    }

    impl PlatformWalletPersistence for WipeAfterRounds {
        fn store(
            &self,
            _wallet_id: WalletId,
            _changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(Default::default())
        }

        fn persistence_capabilities(&self) -> crate::changeset::PersistenceCapabilities {
            crate::changeset::PersistenceCapabilities::SHIELDED_STATE_WIPE
        }

        fn wipe_shielded_state(&self, _network: dashcore::Network) -> Result<(), PersistenceError> {
            let landed = self.rounds.0.lock().unwrap().len();
            self.wiped_at.lock().unwrap().push(landed);
            Ok(())
        }
    }

    impl PlatformWalletPersistence for RoundRecordingPersistence {
        fn store(
            &self,
            _wallet_id: WalletId,
            changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            if let Some(on_store) = self.1.lock().unwrap().as_mut() {
                on_store();
            }
            self.0
                .lock()
                .unwrap()
                .push(changeset.shielded.unwrap_or_default());
            Ok(())
        }

        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(Default::default())
        }
    }

    /// A pass's changeset reaches the host only for subwallets whose store
    /// state no lifecycle change purged after the pass committed it: a re-bind
    /// dropping an account, an unregister (even one followed by a same-key
    /// re-bind) or a Clear must not see that state come back through a
    /// replacement persister. A restore purges nothing, so it keeps the slice.
    #[tokio::test]
    async fn should_not_queue_a_completed_pass_to_state_purged_after_its_commit() {
        use crate::changeset::{ShieldedSubwalletStartState, ShieldedSyncStartState};

        let dir = temp_dir("fan_out_after_lifecycle");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let wallet_id: WalletId = [0x11; 32];
        let views = |account| {
            OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, account)
                .expect("derive viewing keys")
                .viewing_keys()
        };
        let account = |index| SubwalletId::new(wallet_id, index);
        let rebind = |accounts: &'static [u32]| {
            let coordinator = &coordinator;
            async move {
                let recorder = Arc::new(RoundRecordingPersistence::default());
                let account_views: BTreeMap<u32, AccountViewingKeys> =
                    accounts.iter().map(|a| (*a, views(*a))).collect();
                coordinator
                    .register_wallet(
                        wallet_id,
                        account_views,
                        WalletPersister::new(wallet_id, recorder.clone()),
                    )
                    .await
                    .unwrap();
                recorder
            }
        };
        // A pass's changeset covers the accounts it scanned.
        let queue_pass = |epoch, scanned: &'static [u32]| {
            let coordinator = &coordinator;
            async move {
                let mut cs = ShieldedChangeSet::default();
                for index in scanned {
                    cs.record_synced_index(account(*index), 4096);
                }
                coordinator.queue_pass_changeset(&epoch, cs).await;
            }
        };
        let delivered = |recorder: &RoundRecordingPersistence| -> Vec<BTreeMap<SubwalletId, u64>> {
            let rounds = recorder.0.lock().unwrap();
            rounds.iter().map(|cs| cs.synced_indices.clone()).collect()
        };

        let old = rebind(&[0, 1]).await;
        let epoch = coordinator.store_epoch.watch();
        let replacement = rebind(&[0]).await;
        queue_pass(epoch, &[0, 1]).await;
        assert!(delivered(&old).is_empty());
        assert_eq!(
            delivered(&replacement),
            vec![BTreeMap::from([(account(0), 4096)])],
            "the dropped account's watermark must not reach the replacement persister"
        );

        let epoch = coordinator.store_epoch.watch();
        let snapshot = ShieldedSyncStartState {
            per_subwallet: BTreeMap::from([(
                account(0),
                ShieldedSubwalletStartState {
                    has_sync_state: true,
                    last_synced_index: 1024,
                    ..Default::default()
                },
            )]),
            ..Default::default()
        };
        coordinator
            .restore_for_wallet(wallet_id, &snapshot)
            .await
            .unwrap();
        queue_pass(epoch, &[0]).await;
        assert_eq!(
            delivered(&replacement).last(),
            Some(&BTreeMap::from([(account(0), 4096)])),
            "a restore keeps the pass's results, so the host still needs them"
        );

        let epoch = coordinator.store_epoch.watch();
        coordinator.unregister_wallet(wallet_id).await;
        let same_keys = rebind(&[0]).await;
        queue_pass(epoch, &[0]).await;
        assert!(
            delivered(&same_keys).is_empty(),
            "an unregister purged the state even though the same keys came back"
        );

        let epoch = coordinator.store_epoch.watch();
        coordinator
            .clear(&WipeCountingPersistence::default())
            .await
            .unwrap();
        let after_clear = rebind(&[0]).await;
        queue_pass(epoch, &[0]).await;
        assert!(
            delivered(&after_clear).is_empty(),
            "nothing from before a Clear reaches the re-bound wallet"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A re-bind that drops an account keeps the account's store state when
    /// a spend saved its record from it after the bind's check (the
    /// `holds_a_spend` branch), so it does not mark that state purged: a pass that
    /// committed a receipt for the account before the re-bind and fans out
    /// after it still hands the host the note and its watermark. Otherwise
    /// the store's watermark would move past a note the host never got, and
    /// a later re-bind restoring from the host's rows would never find it.
    #[tokio::test]
    async fn should_queue_a_pass_to_a_dropped_account_kept_for_its_spend() {
        use crate::wallet::shielded::store::PendingRedrive;

        let dir = temp_dir("fan_out_after_kept_drop");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let wallet_id: WalletId = [0x11; 32];
        let views = |account| {
            OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, account)
                .expect("derive viewing keys")
                .viewing_keys()
        };
        let account = |index| SubwalletId::new(wallet_id, index);
        let register = |accounts: &'static [u32], recorder: Arc<RoundRecordingPersistence>| {
            let account_views: BTreeMap<u32, AccountViewingKeys> =
                accounts.iter().map(|a| (*a, views(*a))).collect();
            coordinator.register_wallet(
                wallet_id,
                account_views,
                WalletPersister::new(wallet_id, recorder),
            )
        };
        register(&[0, 1], Arc::new(RoundRecordingPersistence::default()))
            .await
            .unwrap();

        // A pass over both accounts commits a receipt and the watermarks,
        // and has not fanned out yet.
        let epoch = coordinator.store_epoch.watch();
        let received = test_note([0xB1; 32], 3, false);
        let mut pass = ShieldedChangeSet::default();
        {
            let mut store = coordinator.store().write().await;
            store.save_note(account(1), &received).unwrap();
            for index in [0, 1] {
                store
                    .set_last_synced_note_index(account(index), 4096)
                    .unwrap();
                pass.record_synced_index(account(index), 4096);
            }
            pass.record_note(account(1), received.clone());
        }

        // The re-bind dropping account 1 passes its check for unresolved
        // spends, then waits for the fan-out lock. A spend from account 1
        // saves its record meanwhile.
        let fan_out = coordinator.fan_out.lock().await;
        let replacement = Arc::new(RoundRecordingPersistence::default());
        let rebind = register(&[0], replacement.clone());
        futures::pin_mut!(rebind);
        assert!(
            futures::poll!(rebind.as_mut()).is_pending(),
            "the re-bind passed its check and waits for the fan-out lock"
        );
        coordinator
            .store()
            .try_write()
            .expect("the re-bind must release the store before waiting for fan-out")
            .arm_redrive(
                account(1),
                PendingRedrive {
                    activity_id: [0xA1; 32],
                    anchor: [0xA2; 32],
                    nullifiers: vec![[0xC1; 32]],
                    st_bytes: vec![0],
                    attempts: 0,
                    identity_nonce_finalized: false,
                    identity_user_abandoned: false,
                    anchor_height: Some(1),
                    // An unresolved spend keeps the dropped account; no
                    // fee-bound recovery attempt is needed for that.
                    spend_context: None,
                },
            )
            .unwrap();
        drop(fan_out);
        rebind.await.unwrap();
        assert_eq!(
            coordinator
                .store()
                .read()
                .await
                .last_synced_note_index(account(1))
                .unwrap(),
            4096,
            "the dropped account holding a spend keeps its store state"
        );
        coordinator.queue_pass_changeset(&epoch, pass).await;

        let rounds = replacement.0.lock().unwrap();
        assert!(
            rounds.iter().any(
                |round| round.notes_saved.get(&account(1)).is_some_and(|notes| notes
                    .iter()
                    .any(|note| note.nullifier == received.nullifier))
            ),
            "the kept account's receipt reaches the host: {rounds:?}"
        );
        assert!(
            rounds
                .iter()
                .any(|round| round.synced_indices.get(&account(1)) == Some(&4096)),
            "the kept account's watermark reaches the host: {rounds:?}"
        );
        drop(rounds);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A re-bind whose purge of a dropped account fails leaves that account's
    /// store state in place, so it must not mark it purged: a pass that
    /// committed a receipt for the account before the re-bind still hands the
    /// host the note together with the watermark the store kept.
    #[tokio::test]
    async fn should_queue_a_pass_to_a_dropped_account_whose_purge_failed() {
        let dir = temp_dir("fan_out_after_failed_purge");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let wallet_id: WalletId = [0x11; 32];
        let views = |account| {
            OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, account)
                .expect("derive viewing keys")
                .viewing_keys()
        };
        let account = |index| SubwalletId::new(wallet_id, index);
        let register = |accounts: &'static [u32], recorder: Arc<RoundRecordingPersistence>| {
            let account_views: BTreeMap<u32, AccountViewingKeys> =
                accounts.iter().map(|a| (*a, views(*a))).collect();
            coordinator.register_wallet(
                wallet_id,
                account_views,
                WalletPersister::new(wallet_id, recorder),
            )
        };
        register(&[0, 1], Arc::new(RoundRecordingPersistence::default()))
            .await
            .unwrap();

        let epoch = coordinator.store_epoch.watch();
        let received = test_note([0xB2; 32], 3, false);
        let mut pass = ShieldedChangeSet::default();
        {
            let mut store = coordinator.store().write().await;
            store.save_note(account(1), &received).unwrap();
            for index in [0, 1] {
                store
                    .set_last_synced_note_index(account(index), 4096)
                    .unwrap();
                pass.record_synced_index(account(index), 4096);
            }
            pass.record_note(account(1), received.clone());
        }

        let conn = rusqlite::Connection::open(dir.join("tree.sqlite")).expect("open db");
        conn.execute_batch(
            "ALTER TABLE shielded_pending_spends RENAME TO unavailable_pending_spends;",
        )
        .expect("break schema");
        let replacement = Arc::new(RoundRecordingPersistence::default());
        let rebound = register(&[0], replacement.clone()).await;
        conn.execute_batch(
            "ALTER TABLE unavailable_pending_spends RENAME TO shielded_pending_spends;",
        )
        .expect("restore schema");
        rebound.unwrap();
        assert_eq!(
            coordinator
                .store()
                .read()
                .await
                .last_synced_note_index(account(1))
                .unwrap(),
            4096,
            "the failed purge left the dropped account's store state"
        );
        coordinator.queue_pass_changeset(&epoch, pass).await;

        let rounds = replacement.0.lock().unwrap();
        assert!(
            rounds.iter().any(
                |round| round.notes_saved.get(&account(1)).is_some_and(|notes| notes
                    .iter()
                    .any(|note| note.nullifier == received.nullifier))
            ),
            "the unpurged account's receipt reaches the host: {rounds:?}"
        );
        assert!(
            rounds
                .iter()
                .any(|round| round.synced_indices.get(&account(1)) == Some(&4096)),
            "the unpurged account's watermark reaches the host: {rounds:?}"
        );
        drop(rounds);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A re-bind that replaces an account's viewing key marks the old key's
    /// state purged even when the purge fails, so a pass that committed under
    /// the old key never hands its receipts to the replacement persister.
    #[tokio::test]
    async fn should_not_queue_old_key_state_to_a_rekeyed_account_whose_purge_failed() {
        let dir = temp_dir("fan_out_after_failed_rekey_purge");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let wallet_id: WalletId = [0x11; 32];
        let views = |seed: u8, account| {
            OrchardKeySet::from_seed(&[seed; 64], dashcore::Network::Testnet, account)
                .expect("derive viewing keys")
                .viewing_keys()
        };
        let account = |index| SubwalletId::new(wallet_id, index);
        let register = |seed_of_account_1: u8, recorder: Arc<RoundRecordingPersistence>| {
            let account_views: BTreeMap<u32, AccountViewingKeys> =
                [(0, views(0x42, 0)), (1, views(seed_of_account_1, 1))]
                    .into_iter()
                    .collect();
            coordinator.register_wallet(
                wallet_id,
                account_views,
                WalletPersister::new(wallet_id, recorder),
            )
        };
        register(0x42, Arc::new(RoundRecordingPersistence::default()))
            .await
            .unwrap();

        let epoch = coordinator.store_epoch.watch();
        let received = test_note([0xB3; 32], 3, false);
        let mut pass = ShieldedChangeSet::default();
        {
            let mut store = coordinator.store().write().await;
            store.save_note(account(1), &received).unwrap();
            store.set_last_synced_note_index(account(1), 4096).unwrap();
            pass.record_synced_index(account(1), 4096);
            pass.record_note(account(1), received.clone());
        }

        let conn = rusqlite::Connection::open(dir.join("tree.sqlite")).expect("open db");
        conn.execute_batch(
            "ALTER TABLE shielded_pending_spends RENAME TO unavailable_pending_spends;",
        )
        .expect("break schema");
        let replacement = Arc::new(RoundRecordingPersistence::default());
        let rebound = register(0x43, replacement.clone()).await;
        conn.execute_batch(
            "ALTER TABLE unavailable_pending_spends RENAME TO shielded_pending_spends;",
        )
        .expect("restore schema");
        rebound.unwrap();
        assert_eq!(
            coordinator
                .store()
                .read()
                .await
                .last_synced_note_index(account(1))
                .unwrap(),
            4096,
            "the injected purge failure must leave the old watermark in the store"
        );
        coordinator.queue_pass_changeset(&epoch, pass).await;

        let rounds = replacement.0.lock().unwrap();
        assert!(
            !rounds.iter().any(|round| round.notes_saved.contains_key(&account(1))
                || round.synced_indices.contains_key(&account(1))),
            "the old key's receipt and watermark must not reach the replacement persister: {rounds:?}"
        );
        drop(rounds);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A send that spends one of a pass's notes after the pass's commit must
    /// not have that spend reverted on the host by the pass's stale unspent
    /// copy, whether it finalizes before the fan-out or during the host write.
    #[tokio::test]
    async fn should_not_let_a_pass_revert_a_spend_finalized_after_its_commit() {
        let dir = temp_dir("fan_out_after_spend");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let wallet_id: WalletId = [0x11; 32];
        let id = SubwalletId::new(wallet_id, 0);
        let recorder = Arc::new(RoundRecordingPersistence::default());
        let views = OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, 0)
            .expect("derive viewing keys")
            .viewing_keys();
        coordinator
            .register_wallet(
                wallet_id,
                BTreeMap::from([(0, views)]),
                WalletPersister::new(wallet_id, recorder.clone()),
            )
            .await
            .unwrap();
        // The pass commits both notes unspent.
        let (before, during) = (
            test_note([0xA1; 32], 7, false),
            test_note([0xA2; 32], 8, false),
        );
        let epoch = coordinator.store_epoch.watch();
        let mut pass = ShieldedChangeSet::default();
        for note in [&before, &during] {
            coordinator
                .store()
                .write()
                .await
                .save_note(id, note)
                .unwrap();
            pass.record_note(id, note.clone());
        }

        // One send finalizes before the fan-out, the other during its host
        // write (the store is free then: no guard spans host I/O).
        coordinator
            .store()
            .write()
            .await
            .mark_spent(id, &before.nullifier)
            .unwrap();
        let store = Arc::clone(coordinator.store());
        let nullifier = during.nullifier;
        *recorder.1.lock().unwrap() = Some(Box::new(move || {
            if let Ok(mut store) = store.try_write() {
                store.mark_spent(id, &nullifier).unwrap();
            }
        }));
        coordinator.queue_pass_changeset(&epoch, pass).await;

        let rounds = recorder.0.lock().unwrap();
        let spent = |nullifier: &[u8; 32]| {
            rounds.iter().rev().find_map(|round| {
                round
                    .nullifiers_spent
                    .get(&id)
                    .is_some_and(|spent| spent.contains(nullifier))
                    .then_some(true)
                    .or_else(|| {
                        round.notes_saved.get(&id)?.iter().find_map(|note| {
                            (note.nullifier == *nullifier).then_some(note.is_spent)
                        })
                    })
            })
        };
        assert_eq!(
            spent(&before.nullifier),
            Some(true),
            "spent before the fan-out"
        );
        assert_eq!(
            spent(&during.nullifier),
            Some(true),
            "spent during the host write: a correction round must follow"
        );
        drop(rounds);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A send can confirm a note a pass found before the pass's receipt
    /// round reaches the host, which then has no row for `nullifiers_spent`
    /// to flip. The spend's round carries the note itself, so a host that
    /// keeps a spent flag ([`ShieldedChangeSet::notes_saved`]) ends with it
    /// spent even when the pass's correction round never lands.
    #[tokio::test]
    async fn should_keep_a_note_spent_when_its_spend_reaches_the_host_before_its_receipt() {
        let dir = temp_dir("spend_before_receipt");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let wallet_id: WalletId = [0x11; 32];
        let id = SubwalletId::new(wallet_id, 0);
        let recorder = Arc::new(RoundRecordingPersistence::default());
        let views = OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, 0)
            .expect("derive viewing keys")
            .viewing_keys();
        coordinator
            .register_wallet(
                wallet_id,
                BTreeMap::from([(0, views)]),
                WalletPersister::new(wallet_id, recorder.clone()),
            )
            .await
            .unwrap();

        // The pass commits a new note; its receipt round is still pending.
        let note = test_note([0xA3; 32], 9, false);
        let epoch = coordinator.store_epoch.watch();
        coordinator
            .store()
            .write()
            .await
            .save_note(id, &note)
            .unwrap();
        let mut pass = ShieldedChangeSet::default();
        pass.record_note(id, note.clone());

        // A send confirms it first, then the pass delivers its receipt.
        super::super::operations::mark_notes_spent(
            coordinator.store(),
            Some(&WalletPersister::new(wallet_id, recorder.clone())),
            wallet_id,
            id,
            std::slice::from_ref(&note),
        )
        .await
        .unwrap();
        coordinator.queue_pass_changeset(&epoch, pass).await;

        // Replay the spend and receipt rounds onto a host that keeps spent
        // flags, dropping the correction round as if it had failed.
        let rounds = recorder.0.lock().unwrap();
        assert!(rounds.len() >= 2, "a spend round, then the receipt round");
        let mut host: BTreeMap<[u8; 32], bool> = BTreeMap::new();
        for round in &rounds[..2] {
            for saved in round.notes_saved.get(&id).into_iter().flatten() {
                *host.entry(saved.nullifier).or_default() |= saved.is_spent;
            }
            for nullifier in round.nullifiers_spent.get(&id).into_iter().flatten() {
                if let Some(spent) = host.get_mut(nullifier) {
                    *spent = true;
                }
            }
        }
        assert_eq!(
            host.get(&note.nullifier),
            Some(&true),
            "the receipt landing after the spend must not leave the note selectable"
        );
        drop(rounds);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A spend's round saves the store's copy of the note, not the one taken
    /// when it was selected: a sync pass that re-saved the note with newer
    /// metadata in between must not have it rolled back on the host.
    #[tokio::test]
    async fn should_save_the_current_note_not_the_selection_copy_when_a_spend_confirms() {
        let dir = temp_dir("spend_saves_current_note");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let wallet_id: WalletId = [0x11; 32];
        let id = SubwalletId::new(wallet_id, 0);
        let recorder = Arc::new(RoundRecordingPersistence::default());

        let selected = test_note([0xA4; 32], 10, false);
        let rescanned = ShieldedNote {
            block_height: selected.block_height + 50,
            ..selected.clone()
        };
        {
            let mut store = coordinator.store().write().await;
            store.save_note(id, &selected).unwrap();
            // A sync pass re-saves it between selection and confirmation.
            store.save_note(id, &rescanned).unwrap();
        }
        super::super::operations::mark_notes_spent(
            coordinator.store(),
            Some(&WalletPersister::new(wallet_id, recorder.clone())),
            wallet_id,
            id,
            std::slice::from_ref(&selected),
        )
        .await
        .unwrap();

        let rounds = recorder.0.lock().unwrap();
        let saved = rounds[0]
            .notes_saved
            .get(&id)
            .expect("the spend saves the note");
        assert_eq!(saved.len(), 1);
        assert!(saved[0].is_spent);
        assert_eq!(
            saved[0].block_height, rescanned.block_height,
            "the spend must not roll back the re-saved metadata"
        );
        drop(rounds);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A spend's round reaches the host before any sync pass can commit a
    /// newer copy of the note, so a pass's later round can't overtake it with
    /// metadata the spend then rolls back. The guard it holds over the round
    /// is a read guard, so balance reads still go ahead.
    #[tokio::test]
    async fn should_keep_writers_but_not_readers_out_during_a_spend_round() {
        let dir = temp_dir("spend_round_under_read_guard");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let wallet_id: WalletId = [0x11; 32];
        let id = SubwalletId::new(wallet_id, 0);
        let recorder = Arc::new(RoundRecordingPersistence::default());

        let note = test_note([0xA5; 32], 11, false);
        coordinator
            .store()
            .write()
            .await
            .save_note(id, &note)
            .unwrap();
        let store = Arc::clone(coordinator.store());
        let during_round = Arc::new(std::sync::Mutex::new(None));
        let observed = Arc::clone(&during_round);
        *recorder.1.lock().unwrap() = Some(Box::new(move || {
            observed
                .lock()
                .unwrap()
                .get_or_insert((store.try_write().is_ok(), store.try_read().is_ok()));
        }));
        super::super::operations::mark_notes_spent(
            coordinator.store(),
            Some(&WalletPersister::new(wallet_id, recorder.clone())),
            wallet_id,
            id,
            std::slice::from_ref(&note),
        )
        .await
        .unwrap();

        let (writer_got_in, reader_got_in) = during_round
            .lock()
            .unwrap()
            .expect("the spend queues a round");
        assert!(
            !writer_got_in,
            "no pass may commit while the spend's round is being delivered"
        );
        assert!(reader_got_in, "reads must not wait out the spend's round");
        assert_eq!(recorder.0.lock().unwrap().len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Clear must not wipe the host while a spend's round is still on its way
    /// to it. Clear has the host delete its shielded rows before it returns,
    /// and the round carries the whole note, so landing after that deletion
    /// would put the deleted note back. The round here is held up in the host
    /// (as one waiting on the persister's round lock would be) while Clear
    /// runs.
    #[tokio::test]
    async fn should_not_let_a_delayed_spend_round_recreate_a_note_after_clear() {
        let dir = temp_dir("spend_round_vs_clear");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let wallet_id: WalletId = [0x11; 32];
        let id = SubwalletId::new(wallet_id, 0);
        let recorder = Arc::new(RoundRecordingPersistence::default());

        let note = test_note([0xA6; 32], 12, false);
        coordinator
            .store()
            .write()
            .await
            .save_note(id, &note)
            .unwrap();
        let (parked_tx, parked_rx) = tokio::sync::oneshot::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let mut park = Some((parked_tx, release_rx));
        *recorder.1.lock().unwrap() = Some(Box::new(move || {
            if let Some((parked, release)) = park.take() {
                let _ = parked.send(());
                let _ = release.recv();
            }
        }));
        // The host round blocks its thread, so the send runs on its own.
        let spend = {
            let store = Arc::clone(coordinator.store());
            let persister = WalletPersister::new(wallet_id, recorder.clone());
            let note = note.clone();
            std::thread::spawn(move || {
                tokio::runtime::Builder::new_current_thread()
                    .build()
                    .expect("spend runtime")
                    .block_on(super::super::operations::mark_notes_spent(
                        &store,
                        Some(&persister),
                        wallet_id,
                        id,
                        std::slice::from_ref(&note),
                    ))
            })
        };
        tokio::time::timeout(Duration::from_secs(5), parked_rx)
            .await
            .expect("timed out waiting for the spend's host round")
            .expect("the spend's round reaches the host");

        // Clear wipes the host's rows before it returns; the host notes how
        // many rounds had landed when its wipe ran.
        let host = WipeAfterRounds {
            rounds: Arc::clone(&recorder),
            wiped_at: std::sync::Mutex::new(Vec::new()),
        };
        let clear = coordinator.clear(&host);
        tokio::pin!(clear);
        match tokio::time::timeout(Duration::from_millis(200), clear.as_mut()).await {
            Ok(cleared) => {
                cleared.unwrap();
                release_tx.send(()).unwrap();
            }
            Err(_) => {
                // Clear is still waiting, with the round held up in the host:
                // it must not have wiped the host yet, or the round lands on
                // the wiped rows whatever Clear waits for afterwards.
                assert_eq!(
                    host.wipe_count(),
                    0,
                    "the host was wiped while the spend's round was still on its way"
                );
                release_tx.send(()).unwrap();
                clear.await.unwrap();
            }
        }
        assert_eq!(host.wipe_count(), 1);
        let wiped_at = host.wiped_at.lock().unwrap()[0];
        spend.join().expect("spend thread").unwrap();

        {
            let rounds = recorder.0.lock().unwrap();
            assert_eq!(rounds.len(), 1, "the spend's round");
            assert!(
                rounds[0].notes_saved.contains_key(&id),
                "the spend's round saves the note"
            );
            let recreated: Vec<_> = rounds[wiped_at..]
                .iter()
                .filter_map(|round| round.notes_saved.get(&id))
                .flatten()
                .collect();
            assert!(
                recreated.is_empty(),
                "a spend round landing after the host's wipe recreates the deleted note"
            );
        }
        assert!(coordinator
            .store()
            .read()
            .await
            .get_note(id, &note.nullifier)
            .unwrap()
            .is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A changed-set re-register purges ONLY the dropped subwallet's
    /// store state: accounts that remain bound with the same viewing
    /// key keep their in-memory notes and watermark across the
    /// re-bind, and the persister handle survives throughout. This is
    /// the account-set-change analog of the identical-re-bind fast
    /// path — a registration replacement racing an in-flight sync
    /// pass can no longer wipe results for accounts the caller kept.
    #[tokio::test]
    async fn changed_set_reregister_keeps_retained_account_state_and_purges_dropped() {
        let dir = temp_dir("reg_partial_purge");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let wallet_id: WalletId = [0x11; 32];
        let keep = SubwalletId::new(wallet_id, 0);
        let drop_id = SubwalletId::new(wallet_id, 1);

        // Register accounts {0, 1} and give both live store state.
        let views0 = OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, 0)
            .expect("derive viewing keys")
            .viewing_keys();
        let views1 = OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, 1)
            .expect("derive viewing keys")
            .viewing_keys();
        let persister = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));
        let mut both = BTreeMap::new();
        both.insert(0u32, views0.clone());
        both.insert(1u32, views1);
        coordinator
            .register_wallet(wallet_id, both, persister.clone())
            .await
            .expect("register wallet");
        {
            let mut store = coordinator.store().write().await;
            store
                .save_note(keep, &test_note([0xA0; 32], 10, false))
                .unwrap();
            store.set_last_synced_note_index(keep, 500).unwrap();
            store
                .save_note(drop_id, &test_note([0xB0; 32], 11, false))
                .unwrap();
            store.set_last_synced_note_index(drop_id, 500).unwrap();
        }

        // Re-register with only account 0.
        let mut only0 = BTreeMap::new();
        only0.insert(0u32, views0);
        coordinator
            .register_wallet(wallet_id, only0, persister)
            .await
            .expect("register wallet");

        let store = coordinator.store().read().await;
        assert_eq!(
            store.get_unspent_notes(keep).unwrap().len(),
            1,
            "retained account keeps its notes across a changed-set re-bind"
        );
        assert_eq!(
            store.last_synced_note_index(keep).unwrap(),
            500,
            "retained account keeps its watermark across a changed-set re-bind"
        );
        assert!(
            store.get_all_notes(drop_id).unwrap().is_empty(),
            "dropped account's notes are purged"
        );
        assert_eq!(
            store.last_synced_note_index(drop_id).unwrap(),
            0,
            "dropped account's watermark is purged"
        );
        drop(store);
        assert!(
            coordinator.persisters.read().await.contains_key(&wallet_id),
            "the persister handle survives the whole re-bind"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Re-registering the same account index under a DIFFERENT viewing
    /// key purges its store state: the stored notes were decrypted
    /// under — and belong to — the old key, and must not survive into
    /// the new registration.
    #[tokio::test]
    async fn rekeyed_account_state_is_purged_on_reregister() {
        let dir = temp_dir("reg_rekey_purge");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let wallet_id: WalletId = [0x11; 32];
        let id = SubwalletId::new(wallet_id, 0);

        {
            let mut store = coordinator.store().write().await;
            store
                .save_note(id, &test_note([0xC0; 32], 3, false))
                .unwrap();
            store.set_last_synced_note_index(id, 42).unwrap();
        }

        // Same account index, different seed ⇒ different FVK.
        let rekeyed = OrchardKeySet::from_seed(&[0x99u8; 64], dashcore::Network::Testnet, 0)
            .expect("derive viewing keys")
            .viewing_keys();
        let mut views = BTreeMap::new();
        views.insert(0u32, rekeyed);
        let persister = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));
        coordinator
            .register_wallet(wallet_id, views, persister)
            .await
            .expect("register wallet");

        let store = coordinator.store().read().await;
        assert!(
            store.get_all_notes(id).unwrap().is_empty(),
            "a re-keyed account's old-key notes must not survive"
        );
        assert_eq!(store.last_synced_note_index(id).unwrap(), 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn should_reject_rekey_without_replacing_keys_or_purging_guarded_notes() {
        let dir = temp_dir("reg_rekey_identity_guard");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let wallet_id: WalletId = [0x11; 32];
        let id = SubwalletId::new(wallet_id, 0);
        let old_views = coordinator
            .accounts
            .read()
            .await
            .get(&id)
            .expect("old account")
            .clone();
        let identity_guard = super::super::store::PendingRedrive {
            activity_id: [0x71; 32],
            anchor: [0x72; 32],
            nullifiers: vec![],
            st_bytes: vec![0x73; 64],
            attempts: 0,
            identity_nonce_finalized: false,
            identity_user_abandoned: false,
            spend_context: None,
            anchor_height: None,
        };
        coordinator
            .store()
            .write()
            .await
            .arm_redrive(id, identity_guard.clone())
            .expect("arm identity guard");

        let rekeyed = OrchardKeySet::from_seed(&[0x99u8; 64], dashcore::Network::Testnet, 0)
            .expect("derive viewing keys")
            .viewing_keys();
        let mut views = BTreeMap::new();
        views.insert(0u32, rekeyed.clone());
        {
            let mut store = coordinator.store().write().await;
            store
                .save_note(id, &test_note([0xC0; 32], 3, false))
                .unwrap();
            store.set_last_synced_note_index(id, 77).unwrap();
        }
        let persister = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));
        coordinator
            .register_wallet(wallet_id, views, persister)
            .await
            .expect_err("guarded rekey must fail");

        assert_eq!(
            coordinator
                .accounts
                .read()
                .await
                .get(&id)
                .expect("guarded account")
                .to_fvk_bytes(),
            old_views.to_fvk_bytes(),
            "a rejected registration must retain the original key"
        );
        assert_eq!(
            coordinator
                .store()
                .read()
                .await
                .pending_redrives(id)
                .expect("identity guard"),
            vec![identity_guard.clone()]
        );

        assert_eq!(
            coordinator
                .store()
                .read()
                .await
                .last_synced_note_index(id)
                .unwrap(),
            77,
            "a rejected registration must not purge the original notes or watermark"
        );
        coordinator
            .store()
            .write()
            .await
            .clear_redrive(id, &identity_guard.activity_id)
            .unwrap();
        coordinator
            .register_wallet(
                wallet_id,
                BTreeMap::from([(0, rekeyed.clone())]),
                WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence)),
            )
            .await
            .unwrap();
        assert_eq!(
            coordinator
                .accounts
                .read()
                .await
                .get(&id)
                .unwrap()
                .to_fvk_bytes(),
            rekeyed.to_fvk_bytes()
        );
        assert_eq!(
            coordinator
                .store()
                .read()
                .await
                .last_synced_note_index(id)
                .unwrap(),
            0
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn should_reject_omitting_guarded_account_including_after_restart() {
        let dir = temp_dir("reg_omitted_guard");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let wallet_id = [0x11; 32];
        let id = SubwalletId::new(wallet_id, 0);
        coordinator
            .store()
            .write()
            .await
            .arm_redrive(
                id,
                super::super::store::PendingRedrive {
                    activity_id: [0x71; 32],
                    anchor: [0x72; 32],
                    nullifiers: vec![],
                    st_bytes: vec![0x73; 64],
                    attempts: 0,
                    identity_nonce_finalized: true,
                    identity_user_abandoned: false,
                    spend_context: None,
                    anchor_height: None,
                },
            )
            .unwrap();
        let views = OrchardKeySet::from_seed(&[0x42; 64], dashcore::Network::Testnet, 1)
            .unwrap()
            .viewing_keys();
        let registration = BTreeMap::from([(1, views)]);
        let persister = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));
        assert!(coordinator
            .register_wallet(wallet_id, registration.clone(), persister.clone())
            .await
            .is_err());
        assert_eq!(coordinator.registered_subwallets().await, vec![id]);
        // Reopen the durable store with no in-memory accounts, as at startup.
        let path = coordinator.db_path.clone();
        drop(coordinator);
        let store = FileBackedShieldedStore::open_path(&path, 100).unwrap();
        let restarted = NetworkShieldedCoordinator::new(
            Arc::new(dash_sdk::Sdk::new_mock()),
            dashcore::Network::Testnet,
            path,
            store,
        );
        assert!(
            restarted
                .register_wallet(wallet_id, registration, persister)
                .await
                .is_err(),
            "durable guard must prevent omission even before its owner is registered"
        );
        assert!(restarted.registered_subwallets().await.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Hydration-flag mechanics: unset by default, set/cleared via
    /// `mark_hydrated`, cleared by a changed-set re-register (the new
    /// shape hasn't been hydrated) but preserved by an identical
    /// re-register (the fast path's precondition), and cleared by
    /// unregister.
    #[tokio::test]
    async fn hydration_flag_follows_registration_lifecycle() {
        let dir = temp_dir("hydration_flag");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let wallet_id: WalletId = [0x11; 32];

        assert!(!coordinator.is_hydrated(wallet_id).await, "unset initially");
        coordinator.mark_hydrated(wallet_id, true).await;
        assert!(coordinator.is_hydrated(wallet_id).await);

        // Identical re-register preserves the flag.
        let views0 = OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, 0)
            .expect("derive viewing keys")
            .viewing_keys();
        let persister = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));
        let mut same = BTreeMap::new();
        same.insert(0u32, views0.clone());
        coordinator
            .register_wallet(wallet_id, same.clone(), persister.clone())
            .await
            .expect("register wallet");
        assert!(
            coordinator.is_hydrated(wallet_id).await,
            "identical re-register must not clear hydration"
        );

        // Changed-set re-register clears it.
        let views1 = OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, 1)
            .expect("derive viewing keys")
            .viewing_keys();
        let mut expanded = same.clone();
        expanded.insert(1u32, views1);
        coordinator
            .register_wallet(wallet_id, expanded, persister.clone())
            .await
            .expect("register wallet");
        assert!(
            !coordinator.is_hydrated(wallet_id).await,
            "a changed account set invalidates prior hydration"
        );

        // And unregister clears it too.
        coordinator.mark_hydrated(wallet_id, true).await;
        coordinator.unregister_wallet(wallet_id).await;
        assert!(!coordinator.is_hydrated(wallet_id).await);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A snapshot produced under a viewing key the account no longer
    /// holds must not be restored: its notes are unspendable under the
    /// registered key and its watermark would hide that key's own
    /// history from the scan. Durable rows are keyed by
    /// `(wallet_id, account_index)` only, so the snapshot's own viewing
    /// key is the only thing that distinguishes them.
    ///
    /// The second half pins that the filter is key-based, not a blanket
    /// skip: the same snapshot restores once its key matches.
    #[tokio::test]
    async fn restore_skips_a_snapshot_produced_under_a_different_viewing_key() {
        use crate::changeset::{ShieldedSubwalletStartState, ShieldedSyncStartState};

        let dir = temp_dir("restore_rekeyed");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let wallet_id: WalletId = [0x11; 32];
        let id = SubwalletId::new(wallet_id, 0);

        // `coordinator_with_one_wallet` registers account 0 under the
        // 0x42 seed's key; stage a snapshot from a different one.
        let old_key = OrchardKeySet::from_seed(&[0x99u8; 64], dashcore::Network::Testnet, 0)
            .expect("derive viewing keys")
            .viewing_keys();
        let mut snapshot = ShieldedSyncStartState::default();
        snapshot.per_subwallet.insert(
            id,
            ShieldedSubwalletStartState {
                notes: vec![test_note([0xD0; 32], 7, false)],
                last_synced_index: 5_000,
                ..Default::default()
            },
        );
        snapshot
            .viewing_keys
            .insert(id, old_key.to_fvk_bytes().to_vec());

        coordinator
            .restore_for_wallet(wallet_id, &snapshot)
            .await
            .expect("restore reports success, having skipped the stale subwallet");

        {
            let store = coordinator.store().read().await;
            assert!(
                store.get_all_notes(id).unwrap().is_empty(),
                "notes decrypted under a replaced viewing key must not be restored"
            );
            assert_eq!(
                store.last_synced_note_index(id).unwrap(),
                0,
                "the replaced key's watermark must not carry over — it would make the \
                 scan skip the range holding the registered key's own notes"
            );
        }

        // Same snapshot, now carrying the registered key: restored.
        let current_key = OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, 0)
            .expect("derive viewing keys")
            .viewing_keys();
        snapshot
            .viewing_keys
            .insert(id, current_key.to_fvk_bytes().to_vec());
        coordinator
            .restore_for_wallet(wallet_id, &snapshot)
            .await
            .expect("restore");

        let store = coordinator.store().read().await;
        assert_eq!(
            store.get_all_notes(id).unwrap().len(),
            1,
            "a snapshot matching the registered key restores as before"
        );
        assert_eq!(store.last_synced_note_index(id).unwrap(), 5_000);
        drop(store);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An install transaction excludes wallet removal for its whole
    /// scope. Without that, an `unregister_wallet` could purge between a
    /// bind's registration check and its restore, and the restore would
    /// repopulate the state the removal just dropped — then mark the
    /// removed wallet hydrated.
    ///
    /// Paused clock: `sleep` fires only once nothing is runnable, so the
    /// assertion means "the runtime had no work left and the unregister
    /// still had not landed" rather than "200 ms passed".
    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn install_transaction_blocks_unregister_until_it_commits() {
        let dir = temp_dir("install_excludes_unregister");
        let coordinator = Arc::new(coordinator_with_one_wallet(&dir).await);
        let wallet_id: WalletId = [0x11; 32];

        let admission = coordinator.admit().await.unwrap();
        let install = admission.begin_install(wallet_id).await;
        let remover = {
            let coordinator = Arc::clone(&coordinator);
            tokio::spawn(async move { coordinator.unregister_wallet(wallet_id).await })
        };

        // Long enough that an unserialized unregister (a couple of
        // in-memory map writes) would certainly have landed.
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(
            !coordinator.registered_subwallets().await.is_empty(),
            "unregister must wait for the in-flight install transaction to commit"
        );

        drop(install);
        remover.await.expect("unregister task");
        assert!(
            coordinator.registered_subwallets().await.is_empty(),
            "the queued unregister runs as soon as the transaction commits"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The store keeps the number of every identity account a wallet has had
    /// registered: through a Clear, which wipes the host's viewing key rows,
    /// and across a reopen. A removal of the wallet drops them.
    #[tokio::test]
    async fn should_keep_identity_accounts_through_a_clear_and_drop_them_with_the_wallet() {
        let dir = temp_dir("identity_accounts_kept");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let wallet_id: WalletId = [0x11; 32];
        let tip = crate::shielded_identity_account_index(7).expect("a tip account");
        let views = |account: u32| {
            OrchardKeySet::from_seed(&[0u8; 64], dashcore::Network::Testnet, account)
                .expect("derive keys")
                .viewing_keys()
        };
        assert!(coordinator
            .kept_identity_accounts(wallet_id)
            .await
            .is_empty());
        coordinator
            .register_wallet(
                wallet_id,
                BTreeMap::from([(0u32, views(0)), (tip, views(tip))]),
                WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence)),
            )
            .await
            .expect("register with a tip account");
        let kept = BTreeSet::from([tip]);
        assert_eq!(coordinator.kept_identity_accounts(wallet_id).await, kept);

        coordinator
            .clear(&WipeCountingPersistence::default())
            .await
            .expect("clear");
        assert_eq!(coordinator.kept_identity_accounts(wallet_id).await, kept);
        let reopened = || {
            FileBackedShieldedStore::open_file_view(coordinator.db_path(), 100)
                .expect("reopen the store")
                .kept_identity_accounts()
                .clone()
        };
        assert_eq!(
            reopened(),
            BTreeMap::from([(wallet_id, kept)]),
            "the next process reads them from the store"
        );

        coordinator.unregister_wallet(wallet_id).await;
        assert!(coordinator
            .kept_identity_accounts(wallet_id)
            .await
            .is_empty());
        assert!(reopened().is_empty(), "a removed wallet's are dropped");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A bind dropped while its registration waited for the account registry
    /// leaves the wallet unbound: a payment is admitted only for a wallet
    /// whose accounts a sync pass reads, and those were never installed.
    #[tokio::test]
    async fn should_leave_a_wallet_unbound_when_its_registration_is_dropped_midway() {
        let dir = temp_dir("register_dropped");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let wallet_id: WalletId = [0x11; 32];
        coordinator
            .clear(&WipeCountingPersistence::default())
            .await
            .expect("clear");
        assert!(!coordinator.is_wallet_registered(wallet_id).await);

        let views = OrchardKeySet::from_seed(&[0u8; 64], dashcore::Network::Testnet, 0)
            .expect("derive keys")
            .viewing_keys();
        let persister = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));
        {
            // A sync pass reads the registry: the registration waits for it.
            let pass = coordinator.accounts.read().await;
            let mut registration = std::pin::pin!(coordinator.register_wallet(
                wallet_id,
                BTreeMap::from([(0u32, views)]),
                persister,
            ));
            assert!(
                futures::poll!(registration.as_mut()).is_pending(),
                "the registration waits for the account registry"
            );
            drop(pass);
        }

        assert!(coordinator.registered_subwallets().await.is_empty());
        assert!(
            !coordinator.is_wallet_registered(wallet_id).await,
            "no payment is admitted for a wallet whose accounts were never installed"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Clear must wait for an in-flight install transaction, purge and
    /// host wipe included. The admission is taken before the store reset so
    /// the purge cannot land between a bind's registration and its
    /// restore — the bind would then put its snapshot back into the
    /// store Clear had just emptied, which the host reads as "Clear did
    /// nothing".
    ///
    /// Paused clock, same reasoning as the unregister test above.
    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn clear_waits_for_an_in_flight_install_transaction() {
        let dir = temp_dir("clear_vs_install");
        let coordinator = Arc::new(coordinator_with_one_wallet(&dir).await);
        let wallet_id: WalletId = [0x11; 32];
        let id = SubwalletId::new(wallet_id, 0);
        {
            let mut store = coordinator.store().write().await;
            store
                .save_note(id, &test_note([0xF0; 32], 3, false))
                .unwrap();
        }

        let admission = coordinator.admit().await.unwrap();
        let install = admission.begin_install(wallet_id).await;
        let host = Arc::new(WipeCountingPersistence::default());
        let clearer = {
            let coordinator = Arc::clone(&coordinator);
            let host = Arc::clone(&host);
            tokio::spawn(async move { coordinator.clear(&*host).await })
        };

        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(
            !coordinator.registered_subwallets().await.is_empty(),
            "clear must wait for the in-flight install transaction"
        );
        assert_eq!(
            coordinator
                .store()
                .read()
                .await
                .get_all_notes(id)
                .unwrap()
                .len(),
            1,
            "the store purge must be inside the mutex too — a purge landing mid-install \
             is what lets the bind restore its snapshot back over a completed Clear"
        );

        assert_eq!(
            host.wipe_count(),
            0,
            "nor may the host wipe run mid-install"
        );

        drop(install);
        drop(admission);
        clearer.await.expect("clear task").expect("clear succeeds");
        assert_eq!(host.wipe_count(), 1);
        assert!(
            coordinator.registered_subwallets().await.is_empty(),
            "the queued clear runs as soon as the transaction commits"
        );
        assert!(
            coordinator
                .store()
                .read()
                .await
                .get_all_notes(id)
                .unwrap()
                .is_empty(),
            "and it purges the store once it does"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Clear waits out an in-flight sync pass, and no pass starts while it
    /// runs: one starting between Clear's store reset and its registry clear
    /// would snapshot the still-bound accounts and write into the emptied
    /// store, where Clear's later epoch bump can no longer undo it.
    ///
    /// Paused clock, same reasoning as the unregister test above.
    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn should_wait_for_an_in_flight_sync_pass_on_clear() {
        let dir = temp_dir("clear_vs_sync");
        let coordinator = Arc::new(coordinator_with_one_wallet(&dir).await);

        let pass = coordinator.sync_pass.lock().await;
        let clearer = {
            let coordinator = Arc::clone(&coordinator);
            tokio::spawn(
                async move { coordinator.clear(&WipeCountingPersistence::default()).await },
            )
        };

        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(
            !coordinator.registered_subwallets().await.is_empty(),
            "clear must wait for the in-flight sync pass"
        );

        drop(pass);
        clearer.await.expect("clear task").expect("clear succeeds");
        assert!(coordinator.registered_subwallets().await.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A non-forced pass that waited behind another honors the cooldown
    /// that pass just started instead of rescanning.
    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn should_recheck_the_cooldown_after_waiting_for_the_pass_in_flight() {
        let dir = temp_dir("cooldown_after_pass");
        let coordinator = Arc::new(coordinator_with_one_wallet(&dir).await);

        let pass = coordinator.sync_pass.lock().await;
        let waiter = {
            let coordinator = Arc::clone(&coordinator);
            tokio::spawn(async move { coordinator.sync(false, &CancellationToken::new()).await })
        };
        tokio::time::sleep(Duration::from_millis(200)).await;
        // The pass in flight caught up.
        *coordinator.last_caught_up_at.lock().unwrap() = Some(Instant::now());
        drop(pass);

        let summary = waiter.await.expect("sync task");
        assert!(summary.wallet_results.values().all(|outcome| matches!(
            outcome,
            WalletShieldedOutcome::Ok(s) if s.is_cooldown_skip
        )));
        assert!(!summary.wallet_results.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `wallet_registration_matches` — the idempotent-re-bind gate:
    /// true only for the exact same wallet + account → FVK map; false
    /// for an unknown wallet, a different account set, or a different
    /// key on the same account index.
    #[tokio::test]
    async fn wallet_registration_matches_detects_identical_rebind() {
        let dir = temp_dir("reg_match");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let wallet_id: WalletId = [0x11; 32];

        let same_views = OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, 0)
            .expect("derive viewing keys")
            .viewing_keys();
        let mut same = BTreeMap::new();
        same.insert(0u32, same_views.clone());
        assert!(
            coordinator
                .wallet_registration_matches(wallet_id, &same)
                .await,
            "identical wallet + account + FVK must match"
        );

        // Unknown wallet id.
        assert!(
            !coordinator
                .wallet_registration_matches([0x99; 32], &same)
                .await
        );

        // Extra account on the request side.
        let extra_views = OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, 1)
            .expect("derive viewing keys")
            .viewing_keys();
        let mut extra = same.clone();
        extra.insert(1u32, extra_views.clone());
        assert!(
            !coordinator
                .wallet_registration_matches(wallet_id, &extra)
                .await,
            "a changed account set must not match"
        );

        // Same account index, different key material.
        let mut different_key = BTreeMap::new();
        different_key.insert(0u32, extra_views);
        assert!(
            !coordinator
                .wallet_registration_matches(wallet_id, &different_key)
                .await,
            "a different FVK on the same account must not match"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Full release-path coverage through `release_stranded_spends` itself
    /// (not just the store predicate): of two armed reservations, the one
    /// whose anchor is absent from the recorded set is released while the
    /// one whose anchor is still recorded survives untouched.
    #[tokio::test]
    async fn release_stranded_spends_releases_pruned_and_retains_recorded() {
        let dir = temp_dir("release_paths");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let id = SubwalletId::new([0x11; 32], 0);

        let pruned_nf = [0xAAu8; 32];
        let pruned_anchor = [0xABu8; 32];
        let pruned_act = [0xACu8; 32];
        let live_nf = [0xBAu8; 32];
        let live_anchor = [0xBBu8; 32];
        let live_act = [0xBCu8; 32];
        {
            let mut store = coordinator.store.write().await;
            store.mark_pending(id, &pruned_nf).expect("mark pruned");
            store
                .set_pending_spend(id, &pruned_nf, pruned_anchor, pruned_act, Some(10))
                .expect("arm pruned");
            store.mark_pending(id, &live_nf).expect("mark live");
            store
                .set_pending_spend(id, &live_nf, live_anchor, live_act, Some(10))
                .expect("arm live");
        }

        // Snapshot as the pre-scan prefetch would have produced it; the
        // recorded set holds only the live anchor (the other was "pruned").
        let snapshot = vec![
            (id, (pruned_nf, pruned_anchor, Some(pruned_act), Some(10))),
            (id, (live_nf, live_anchor, Some(live_act), Some(10))),
        ];
        let recorded: HashSet<[u8; 32]> = [live_anchor].into_iter().collect();

        coordinator
            .release_stranded_spends(
                snapshot,
                PrunedAnchorEvidence {
                    recorded: &recorded,
                    height: 10,
                    scan_covered_height: Some(10),
                    heightless: None,
                },
            )
            .await;

        let remaining = coordinator
            .store
            .read()
            .await
            .stale_pending_spends(id)
            .expect("stale_pending_spends");
        assert_eq!(
            remaining.len(),
            1,
            "pruned-anchor reservation released; recorded-anchor one retained"
        );
        assert_eq!(
            remaining[0].0, live_nf,
            "the still-recorded reservation must survive"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A pass whose scan stops at a gap between two fetched ranges
    /// (dashpay/platform#6109) reports no completion, as a cut-short pass
    /// does, and clears the caught-up stamp: the pool holds notes it did not
    /// read, so the next pass must not be skipped as caught up.
    #[tokio::test]
    async fn should_report_no_completion_and_clear_the_cooldown_when_the_scan_stops_at_a_gap() {
        use drive_proof_verifier::types::{ShieldedEncryptedNotes, ShieldedEncryptedNotesQuery};

        let mut sdk = dash_sdk::Sdk::new_mock();
        let count = 2048
            * u32::from(
                sdk.version()
                    .drive_abci
                    .query
                    .shielded_queries
                    .max_query_chunks,
            );
        let opaque = |n: u8| {
            let mut cmx = [0u8; 32];
            cmx[0] = n;
            ShieldedEncryptedNote {
                cmx: cmx.to_vec(),
                nullifier: vec![0xAA; 32],
                cv_net: vec![],
                encrypted_note: vec![],
            }
        };
        // The first range comes back short of the second one's start, and
        // the second holds a note: the positions between them are in neither.
        for chunk in 0..16u64 {
            let notes = match chunk {
                0 => vec![opaque(1), opaque(2)],
                1 => vec![opaque(3)],
                _ => Vec::new(),
            };
            sdk.mock()
                .expect_fetch(
                    ShieldedEncryptedNotesQuery {
                        start_index: u64::from(count) * chunk,
                        count,
                    },
                    Some(ShieldedEncryptedNotes {
                        notes,
                        total_count: u64::from(count) + 1,
                    }),
                )
                .await
                .expect("a pool range");
        }
        let dir = temp_dir("gap_pass");
        let coordinator = coordinator_with_one_wallet_on(&dir, sdk).await;
        let id = SubwalletId::new([0x11; 32], 0);
        // A stamp an earlier pass that found nothing new left.
        *coordinator.last_caught_up_at.lock().unwrap() = Some(Instant::now());

        let summary = coordinator.sync(true, &CancellationToken::new()).await;

        assert!(
            summary.wallet_results.is_empty(),
            "a pass that stopped at a gap reports no completion: {summary:?}"
        );
        assert!(
            coordinator.last_caught_up_at.lock().unwrap().is_none(),
            "the next pass is not skipped as caught up"
        );
        let store = coordinator.store.read().await;
        assert_eq!(
            store.tree_size().expect("tree"),
            2,
            "the commitments read before the gap stay appended"
        );
        assert_eq!(store.last_synced_note_index(id).expect("watermark"), 0);
        drop(store);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An expired spend's row is failed under the store guard that releases
    /// its reservation (dashpay/platform#6160). A top-up whose anchor is
    /// proven pruned is released while its result, a snapshot showing its
    /// nullifiers spent, waits for the store right behind the release: the
    /// settlement must find the row already failed, report the top-up as not
    /// executed, and leave the row failed.
    #[tokio::test]
    async fn should_fail_an_expired_spend_s_row_before_a_waiting_result_can_confirm_it() {
        let dir = temp_dir("expiry_handoff");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let wallet_id: WalletId = [0x11; 32];
        let id = SubwalletId::new(wallet_id, 0);
        let anchor = [0xABu8; 32];
        let row = ShieldedActivityEntry {
            id: [0xAC; 32],
            kind: ShieldedActivityKind::IdentityTopUp {
                identity_id: [0x33; 32],
            },
            direction: ShieldedDirection::Out,
            amount: 1_500,
            fee: Some(10),
            counterparty: None,
            memo: None,
            block_height: None,
            status: ShieldedActivityStatus::Pending,
            created_at_ms: 1,
            min_note_position: None,
            note_cmxs: vec![[0x7C; 32]],
            spent_nullifiers: vec![[0xA1; 32], [0xA2; 32]],
        };
        let notes: Vec<ShieldedNote> = (100u64..)
            .zip(&row.spent_nullifiers)
            .map(|(position, nullifier)| ShieldedNote {
                position,
                cmx: [0x2A; 32],
                nullifier: *nullifier,
                block_height: 5,
                is_spent: false,
                value: 1_000,
                note_data: vec![0u8; 115],
            })
            .collect();
        {
            let mut store = coordinator.store.write().await;
            store.save_activity(id, &row).expect("save the row");
            for note in &notes {
                store.save_note(id, note).expect("save the note");
                store
                    .mark_pending(id, &note.nullifier)
                    .expect("reserve the note");
                store
                    .set_pending_spend(id, &note.nullifier, anchor, row.id, Some(10))
                    .expect("arm the reservation");
            }
        }
        let snapshot = notes
            .iter()
            .map(|note| (id, (note.nullifier, anchor, Some(row.id), Some(10))))
            .collect();
        // The set proved at height 20 lacks the anchor, and the scan covers it.
        let recorded: HashSet<[u8; 32]> = HashSet::new();
        let entry = Some(row.clone());

        // Both wait for the store in turn: the release, then the settlement
        // of the top-up's result.
        let held = coordinator.store.read().await;
        let mut release = Box::pin(coordinator.release_stranded_spends(
            snapshot,
            PrunedAnchorEvidence {
                recorded: &recorded,
                height: 20,
                scan_covered_height: Some(20),
                heightless: None,
            },
        ));
        assert!(futures::poll!(&mut release).is_pending());
        let mut settlement = Box::pin(settle_affected_state_spend(
            &coordinator.store,
            None,
            wallet_id,
            id,
            &entry,
            &notes,
            "identity top up from shielded pool",
        ));
        assert!(futures::poll!(&mut settlement).is_pending());
        drop(held);
        let ((), settled) = futures::join!(release, settlement);

        assert!(
            matches!(
                settled,
                Err(PlatformWalletError::ShieldedSpendNotExecuted { .. })
            ),
            "{settled:?}"
        );
        let store = coordinator.store.read().await;
        assert_eq!(
            store
                .get_activity_by_entry_id(id, &row.id)
                .expect("read the row")
                .expect("the row")
                .status,
            ShieldedActivityStatus::Failed
        );
        let stored_notes = store.get_all_notes(id).expect("notes");
        for selected in &notes {
            assert!(
                stored_notes
                    .iter()
                    .any(|note| note.nullifier == selected.nullifier && note.is_spent),
                "the result proves note {} spent",
                hex::encode(selected.nullifier)
            );
        }
        drop(store);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The whole sync pass, its note scan proved a block below the anchor set
    /// (within the SDK's one-block tolerance): a spend built on an anchor the
    /// set lacks may have executed in that block, which the scan has not
    /// shown, so its note stays reserved, its saved record stays and its
    /// activity stays Pending. Once the scan covers the set's height, the
    /// pass releases it. An anchor read above the set's height, absent from
    /// it, may be newer than the set and is never released by it.
    #[tokio::test]
    async fn should_release_a_stranded_spend_only_once_the_scan_covers_the_anchor_set() {
        use super::super::activity::{
            ShieldedActivityEntry, ShieldedActivityKind, ShieldedDirection,
        };
        use crate::wallet::shielded::ShieldedNote;
        use drive_proof_verifier::types::{
            NoParamQuery, ShieldedAnchors, ShieldedEncryptedNotes, ShieldedEncryptedNotesQuery,
        };

        const SET_HEIGHT: u64 = 50;
        let mut sdk = dash_sdk::Sdk::new_mock();
        let count = 2048
            * u32::from(
                sdk.version()
                    .drive_abci
                    .query
                    .shielded_queries
                    .max_query_chunks,
            );
        // The scan's window of 16 chunk fetches, all of an empty pool.
        for chunk in 0..16 {
            sdk.mock()
                .expect_fetch(
                    ShieldedEncryptedNotesQuery {
                        start_index: u64::from(count) * chunk,
                        count,
                    },
                    Some(ShieldedEncryptedNotes {
                        notes: Vec::new(),
                        total_count: 0,
                    }),
                )
                .await
                .expect("an empty chunk");
        }
        sdk.mock()
            .expect_fetch(NoParamQuery {}, Some(ShieldedAnchors(vec![[0xEE; 32]])))
            .await
            .expect("the anchor set");
        sdk.mock()
            .set_response_height_of::<ShieldedAnchors>(SET_HEIGHT)
            .set_response_height_of::<ShieldedEncryptedNotes>(SET_HEIGHT - 1);

        let dir = temp_dir("release_scan_below_set");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let db_path = dir.join("tree.sqlite");
        let coordinator = NetworkShieldedCoordinator::new(
            Arc::new(sdk.clone()),
            dashcore::Network::Testnet,
            db_path.clone(),
            FileBackedShieldedStore::open_path(&db_path, 100).expect("open file store"),
        );
        let wallet_id: WalletId = [0x11; 32];
        let views = OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, 0)
            .expect("derive viewing keys")
            .viewing_keys();
        coordinator
            .register_wallet(
                wallet_id,
                BTreeMap::from([(0u32, views)]),
                WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence)),
            )
            .await
            .expect("register wallet");
        let id = SubwalletId::new(wallet_id, 0);
        // Two broadcast spends whose anchors the set lacks: one read below
        // the set's height, one above it.
        let spends = [
            ([0x21; 32], [0x22; 32], [0x23; 32], SET_HEIGHT - 5),
            ([0x31; 32], [0x32; 32], [0x33; 32], SET_HEIGHT + 1),
        ];
        {
            let mut store = coordinator.store().write().await;
            for (index, (nullifier, anchor, activity, anchor_height)) in spends.iter().enumerate() {
                let note = ShieldedNote {
                    position: index as u64,
                    cmx: [0x40 + index as u8; 32],
                    nullifier: *nullifier,
                    block_height: 1,
                    is_spent: false,
                    value: 1_000,
                    note_data: vec![0u8; 115],
                };
                store.save_note(id, &note).expect("note");
                store.mark_pending(id, nullifier).expect("reserved");
                store
                    .set_pending_spend(id, nullifier, *anchor, *activity, Some(*anchor_height))
                    .expect("anchored");
                store
                    .arm_redrive(
                        id,
                        PendingRedrive {
                            activity_id: *activity,
                            anchor: *anchor,
                            nullifiers: vec![*nullifier],
                            st_bytes: vec![0xDE, 0xAD],
                            attempts: 0,
                            identity_nonce_finalized: false,
                            identity_user_abandoned: false,
                            spend_context: None,
                            anchor_height: Some(*anchor_height),
                        },
                    )
                    .expect("record");
                store
                    .save_activity(
                        id,
                        &ShieldedActivityEntry {
                            id: *activity,
                            kind: ShieldedActivityKind::Unshield,
                            direction: ShieldedDirection::Out,
                            amount: 900,
                            fee: None,
                            counterparty: None,
                            memo: None,
                            block_height: None,
                            status: ShieldedActivityStatus::Pending,
                            created_at_ms: 1,
                            min_note_position: None,
                            note_cmxs: vec![],
                            spent_nullifiers: vec![*nullifier],
                        },
                    )
                    .expect("activity");
            }
        }
        let state = |store: &FileBackedShieldedStore, nullifier: [u8; 32], activity: [u8; 32]| {
            let reserved = !store
                .get_unspent_notes(id)
                .expect("notes")
                .iter()
                .any(|note| note.nullifier == nullifier);
            let saved = store
                .pending_redrives(id)
                .expect("records")
                .iter()
                .any(|record| record.activity_id == activity);
            let status = store
                .get_activity_by_entry_id(id, &activity)
                .expect("activity")
                .map(|entry| entry.status);
            (reserved, saved, status)
        };
        let held = (true, true, Some(ShieldedActivityStatus::Pending));

        coordinator.sync(true, &CancellationToken::new()).await;
        {
            let store = coordinator.store().read().await;
            for (nullifier, _, activity, _) in &spends {
                assert_eq!(
                    state(&store, *nullifier, *activity),
                    held,
                    "a scan a block below the set releases nothing"
                );
            }
        }

        sdk.mock()
            .set_response_height_of::<ShieldedEncryptedNotes>(SET_HEIGHT);
        coordinator.sync(true, &CancellationToken::new()).await;
        let store = coordinator.store().read().await;
        assert_eq!(
            state(&store, spends[0].0, spends[0].2),
            (false, false, Some(ShieldedActivityStatus::Failed)),
            "proven pruned once the scan covers the set"
        );
        assert_eq!(
            state(&store, spends[1].0, spends[1].2),
            held,
            "an anchor read above the set may be newer than it"
        );
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A reservation restored from a record saved before anchor heights were
    /// kept has no known height: its anchor absent from a set may be newer
    /// than it, so it is not released. A set holding the anchor gives it that
    /// set's height, durably, and a later set lacking it, with the scan
    /// covering that set, releases it.
    #[tokio::test]
    async fn should_release_a_heightless_reservation_only_after_a_set_held_its_anchor() {
        let dir = temp_dir("release_heightless");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let id = SubwalletId::new([0x11; 32], 0);
        let nullifier = [0x51; 32];
        let anchor = [0x52; 32];
        let activity = [0x53; 32];
        {
            let mut store = coordinator.store.write().await;
            store.mark_pending(id, &nullifier).expect("reserved");
            store
                .set_pending_spend(id, &nullifier, anchor, activity, None)
                .expect("anchored, no height");
            store
                .arm_redrive(
                    id,
                    PendingRedrive {
                        activity_id: activity,
                        anchor,
                        nullifiers: vec![nullifier],
                        st_bytes: vec![0xDE, 0xAD],
                        attempts: 0,
                        identity_nonce_finalized: false,
                        identity_user_abandoned: false,
                        spend_context: None,
                        anchor_height: None,
                    },
                )
                .expect("record");
        }
        let stale = |coordinator: &NetworkShieldedCoordinator| {
            let store = coordinator.store.clone();
            async move { store.read().await.stale_pending_spends(id).expect("stale") }
        };
        let release = |recorded: HashSet<[u8; 32]>, height: u64| {
            let snapshot_store = coordinator.store.clone();
            let coordinator = &coordinator;
            async move {
                let snapshot: Vec<(SubwalletId, StalePendingSpend)> = snapshot_store
                    .read()
                    .await
                    .stale_pending_spends(id)
                    .expect("stale")
                    .into_iter()
                    .map(|entry| (id, entry))
                    .collect();
                coordinator
                    .release_stranded_spends(
                        snapshot,
                        PrunedAnchorEvidence {
                            recorded: &recorded,
                            height,
                            scan_covered_height: Some(height),
                            heightless: None,
                        },
                    )
                    .await;
            }
        };

        // Absent from the first set seen: perhaps newer than it.
        release(HashSet::new(), 10).await;
        assert_eq!(
            stale(&coordinator).await,
            vec![(nullifier, anchor, Some(activity), None)],
            "not proven pruned"
        );
        // A set holding it gives it the set's height.
        release(HashSet::from([anchor]), 20).await;
        assert_eq!(
            stale(&coordinator).await,
            vec![(nullifier, anchor, Some(activity), Some(20))],
        );
        let reopened = FileBackedShieldedStore::open_file_view(dir.join("tree.sqlite"), 100)
            .expect("reopened");
        assert_eq!(
            reopened.pending_redrives(id).expect("records")[0].anchor_height,
            Some(20),
            "kept durably"
        );
        drop(reopened);
        // A later set lacking it releases it.
        release(HashSet::new(), 30).await;
        assert!(stale(&coordinator).await.is_empty(), "proven pruned");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A note spend an earlier process saved before anchor heights were kept,
    /// from a tree of `TREE` leaves. Reopened, its height stays unknown, and a
    /// set lacking its anchor shows it pruned only with the pool proved, at or
    /// below the set's height, to hold `TREE` leaves or more, and the scan
    /// covering the set. Evidence a block behind the anchor, with every proof
    /// at H - 1 and the pool short of its tree, releases nothing: the anchor
    /// may postdate that set.
    #[tokio::test]
    async fn should_release_a_reopened_heightless_reservation_only_once_the_pool_reached_its_tree()
    {
        const TREE: u64 = 4;
        const H: u64 = 10;
        let dir = temp_dir("release_reopened_heightless");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let db_path = dir.join("tree.sqlite");
        let id = SubwalletId::new([0x11; 32], 0);
        let (nullifier, anchor, activity) = ([0x61; 32], [0x62; 32], [0x63; 32]);
        {
            // An earlier process, before heights were kept.
            let mut store = FileBackedShieldedStore::open_path(&db_path, 100).expect("open");
            for leaf in 0..TREE {
                store
                    .append_commitment(&[leaf as u8 + 1; 32], true)
                    .expect("appended");
            }
            store.mark_pending(id, &nullifier).expect("reserved");
            store
                .arm_redrive(
                    id,
                    PendingRedrive {
                        activity_id: activity,
                        anchor,
                        nullifiers: vec![nullifier],
                        st_bytes: vec![0xDE, 0xAD],
                        attempts: 0,
                        identity_nonce_finalized: false,
                        identity_user_abandoned: false,
                        spend_context: None,
                        anchor_height: None,
                    },
                )
                .expect("record");
        }
        let coordinator = NetworkShieldedCoordinator::new(
            Arc::new(dash_sdk::Sdk::new_mock()),
            dashcore::Network::Testnet,
            db_path.clone(),
            FileBackedShieldedStore::open_path(&db_path, 100).expect("reopened"),
        );
        let stale = || async {
            coordinator
                .store
                .read()
                .await
                .stale_pending_spends(id)
                .expect("stale")
        };
        assert_eq!(
            stale().await,
            vec![(nullifier, anchor, Some(activity), None)],
            "its height stays unknown"
        );
        let recorded = HashSet::new();
        // (set height, scan coverage, pool leaves and their height, released)
        let cases = [
            (
                H - 1,
                H - 1,
                Some((TREE - 1, H - 1)),
                false,
                "a block behind",
            ),
            (H, H, None, false, "no pool count"),
            (
                H,
                H,
                Some((TREE - 1, H)),
                false,
                "the pool short of the tree",
            ),
            (
                H,
                H,
                Some((TREE, H + 1)),
                false,
                "the pool proved above the set",
            ),
            (H, H - 1, Some((TREE, H)), false, "the scan below the set"),
            (H, H, Some((TREE, H - 1)), true, "proven"),
        ];
        for (set_height, covered, pool, released, case) in cases {
            let snapshot: Vec<(SubwalletId, StalePendingSpend)> =
                stale().await.into_iter().map(|entry| (id, entry)).collect();
            let heightless = {
                let store = coordinator.store.read().await;
                let (tree_bound, anchor_floors) =
                    heightless_tree_bounds(&*store, &snapshot, &[]).expect("bounded");
                assert_eq!(tree_bound, TREE, "the tree the earlier process held");
                pool.map(|(pool_leaves, pool_height)| HeightlessAnchorEvidence {
                    tree_bound,
                    pool_leaves,
                    pool_height,
                    anchor_floors,
                })
            };
            coordinator
                .release_stranded_spends(
                    snapshot,
                    PrunedAnchorEvidence {
                        recorded: &recorded,
                        height: set_height,
                        scan_covered_height: Some(covered),
                        heightless: heightless.as_ref(),
                    },
                )
                .await;
            assert_eq!(stale().await.is_empty(), released, "{case}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The floor of an anchor named without its height is one past the
    /// highest position of the notes spent on it that the store holds, over
    /// every reservation and journal record naming it, and a pool count
    /// shows the anchor recorded only once it reaches both that floor and the
    /// tree bound. A note the store does not hold raises no floor.
    #[test]
    fn should_bound_a_heightless_anchor_s_tree_by_the_notes_spent_on_it() {
        let (anchor, other, dated) = ([0x51; 32], [0x52; 32], [0x53; 32]);
        let wallet_id = [0x11; 32];
        let id = SubwalletId::new(wallet_id, 0);
        let note = |position: u64, nullifier: u8| ShieldedNote {
            position,
            cmx: [nullifier; 32],
            nullifier: [nullifier; 32],
            block_height: 1,
            is_spent: false,
            value: 1,
            note_data: vec![],
        };
        let mut store = InMemoryShieldedStore::new();
        for (position, nullifier) in [(3, 0x61), (8, 0x62), (20, 0x63)] {
            store
                .save_note(id, &note(position, nullifier))
                .expect("saved");
        }
        let stale = vec![
            (id, ([0x61; 32], anchor, None, None)),
            (id, ([0x64; 32], other, None, None)),
            // A dated reservation raises no floor.
            (id, ([0x63; 32], dated, None, Some(5))),
        ];
        let journal = vec![(
            wallet_id,
            PrivatePaymentRecord {
                account_index: 0,
                activity_id: [0x71; 32],
                anchor,
                anchor_height: None,
                commitment: [0x72; 32],
                payment: PrivateContactPayment {
                    sender: [1; 32],
                    recipient: [2; 32],
                    account_reference: 0,
                },
                nullifiers: vec![[0x62; 32], [0x65; 32]],
                entry_hash: None,
                store_position: None,
            },
        )];
        let floors = heightless_anchor_floors(&store, &stale, &journal);
        assert_eq!(floors, BTreeMap::from([(anchor, 9)]));
        let evidence = |pool_leaves| HeightlessAnchorEvidence {
            tree_bound: 6,
            pool_leaves,
            pool_height: 10,
            anchor_floors: floors.clone(),
        };
        assert!(!evidence(8).recorded_by(&anchor, 10), "below its floor");
        assert!(evidence(9).recorded_by(&anchor, 10), "at its floor");
        assert!(!evidence(5).recorded_by(&other, 10), "below the bound");
        assert!(evidence(6).recorded_by(&other, 10), "at the bound");
        assert!(!evidence(9).recorded_by(&anchor, 9), "proved above the set");
    }

    /// A token cancelled before the pass starts: no network call (the
    /// mock SDK would otherwise fail every wallet), no store change and
    /// no caught-up cooldown stamp (dashpay/platform#5200).
    #[tokio::test]
    async fn should_skip_network_and_cooldown_when_cancelled_before_scan() {
        let dir = temp_dir("cancel_before_scan");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let cancel = CancellationToken::new();
        cancel.cancel();

        let summary = coordinator.sync(true, &cancel).await;

        assert!(
            summary.is_empty(),
            "a pass cancelled before it started reports nothing"
        );
        assert!(
            coordinator.last_caught_up_at.lock().unwrap().is_none(),
            "a cancelled pass must not stamp the cooldown"
        );
        assert_eq!(coordinator.store().read().await.tree_size().unwrap(), 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A mock SDK that answers the recorded-anchor query with `anchors`.
    async fn sdk_with_recorded_anchors(anchors: &[[u8; 32]]) -> dash_sdk::Sdk {
        let mut sdk = dash_sdk::Sdk::new_mock();
        sdk.mock()
            .expect_fetch(
                dash_sdk::query_types::NoParamQuery {},
                Some(dash_sdk::query_types::ShieldedAnchors(anchors.to_vec())),
            )
            .await
            .expect("set recorded-anchor expectation");
        sdk
    }

    /// Cancelled while inside the caught-up cooldown: the cooldown's
    /// skip summary would report one caught-up wallet, which the
    /// manager would stamp and announce as a completed pass. The
    /// cancellation check runs first, so the pass reports nothing.
    #[tokio::test]
    async fn should_report_nothing_when_cancelled_inside_cooldown() {
        let dir = temp_dir("cancel_inside_cooldown");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        *coordinator.last_caught_up_at.lock().unwrap() = Some(std::time::Instant::now());
        let cancel = CancellationToken::new();
        cancel.cancel();

        let summary = coordinator.sync(false, &cancel).await;

        assert!(
            summary.is_empty(),
            "a cancelled pass must not borrow the cooldown's caught-up summary"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The stranded-reservation release pass already fetches the recorded
    /// set; that fetch also warms the spend path's cache. The release itself
    /// must judge against the set it just fetched, never a cached one: a
    /// fresh cached set that still lists the reservation's (since pruned)
    /// anchor must not keep it alive.
    #[tokio::test]
    async fn should_populate_the_spend_cache_from_the_stranded_release_fetch() {
        let dir = temp_dir("release_populates_cache");
        let anchor = [0x5Bu8; 32];
        let coordinator =
            coordinator_with_one_wallet_on(&dir, sdk_with_recorded_anchors(&[anchor]).await).await;
        let id = SubwalletId::new([0x11; 32], 0);
        {
            let mut store = coordinator.store.write().await;
            store.mark_pending(id, &[0xAA; 32]).expect("mark");
            store
                .set_pending_spend(id, &[0xAA; 32], [0xAB; 32], [0xAC; 32], Some(0))
                .expect("arm");
        }
        let tree_size = coordinator.store.read().await.tree_size().unwrap();
        let subwallets = vec![(
            id,
            OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, 0)
                .expect("derive viewing keys")
                .viewing_keys(),
        )];
        // A fresh cached set from an earlier send still lists the
        // reservation's anchor; Platform's current set (the mock) does not.
        coordinator.anchor_cache().insert(
            Arc::new([[0xAB; 32]].into_iter().collect()),
            coordinator.anchor_cache().stamp(),
            tree_size,
            100,
        );

        let evidence = coordinator
            .prefetch_stranded_release(&subwallets)
            .await
            .expect("an armed reservation triggers the anchor fetch");

        let recorded = &evidence.recorded;
        assert_eq!(evidence.stale.len(), 1);
        assert!(recorded.contains(&anchor));
        assert!(
            !recorded.contains(&[0xAB; 32]),
            "the release judges against the fresh fetch, not the cache"
        );
        let cached = coordinator
            .anchor_cache()
            .get(tree_size)
            .expect("release-pass fetch populated the spend cache");
        assert!(
            *cached.0 == *recorded && cached.1 == evidence.recorded_height,
            "the fresh fetch replaced the cached set"
        );

        coordinator
            .release_stranded_spends(
                evidence.stale,
                PrunedAnchorEvidence {
                    recorded,
                    height: evidence.recorded_height,
                    scan_covered_height: Some(evidence.recorded_height),
                    heightless: evidence.heightless.as_ref(),
                },
            )
            .await;
        assert!(
            coordinator
                .store
                .read()
                .await
                .stale_pending_spends(id)
                .unwrap()
                .is_empty(),
            "the pruned-anchor reservation is released"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Clear drops the cached set along with the tree it was pinned to.
    #[tokio::test]
    async fn should_invalidate_the_recorded_anchor_cache_on_clear() {
        let dir = temp_dir("clear_anchor_cache");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        coordinator.anchor_cache().insert(
            Arc::new([[0x5C; 32]].into_iter().collect()),
            coordinator.anchor_cache().stamp(),
            0,
            100,
        );

        coordinator
            .clear(&WipeCountingPersistence::default())
            .await
            .expect("clear");

        assert!(coordinator.anchor_cache().get(0).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
