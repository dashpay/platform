//! Network-scoped shielded coordinator.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::Arc;

use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::changeset::merge::Merge;

/// Callback fired once per chunk during a coordinator sync pass — the **"downloaded"** progress
/// signal. Arguments: `(cumulative_scanned, latest_block_height)`. Forwarded straight from the SDK
/// stream's per-chunk download completion.
pub type ShieldedProgressCallback = Arc<dyn Fn(u64, u64) + Send + Sync>;

/// Callback fired as commitments are committed to the coordinator's local Merkle tree — the
/// **"checked / committed-to-tree"** progress signal, distinct from [`ShieldedProgressCallback`]
/// (network download). Fired once per appended batch during the interleaved stream consume in
/// [`sync_notes_across`].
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
use crate::wallet::identity::network::{dashpay_contract, PendingBatchStore, StoreBatchNonces};
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::WalletId;
use dash_sdk::platform::dashpay::PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME;
use dash_sdk::platform::private_document_scan::MAX_CONCURRENT_PRIVATE_DOCUMENT_PAGE_FETCHES;
use dash_sdk::platform::transition::batch::PersistedBatchNonceSource;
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
pub struct NetworkShieldedCoordinator {
    sdk: Arc<dash_sdk::Sdk>,

    /// Network this coordinator operates on. Pinned at construction and never mutated — networks
    /// each get their own coordinator instance.
    network: dashcore::Network,

    db_path: PathBuf,

    store: Arc<RwLock<FileBackedShieldedStore>>,

    /// `store` as the SDK reads it for the batches it keeps, before it hands out an
    /// identity-contract nonce. One per store, so registering it again changes nothing.
    batch_nonces: Arc<dyn PersistedBatchNonceSource>,

    anchor_cache: RecordedAnchorCache,

    accounts: Arc<RwLock<BTreeMap<SubwalletId, AccountViewingKeys>>>,

    persisters: Arc<RwLock<BTreeMap<WalletId, WalletPersister>>>,

    last_caught_up_at: std::sync::Mutex<Option<Instant>>,

    landed_private_payments: std::sync::Mutex<BTreeSet<(WalletId, [u8; 32])>>,

    progress_handler: std::sync::Mutex<Option<ShieldedProgressCallback>>,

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
    /// [`clear_in_progress`](Self::clear_in_progress), which must not take the admission to ask: a
    /// shared permit held for an instant would refuse a Clear requested in that instant.
    clear_admission_held: AtomicBool,

    /// Wallets whose per-subwallet store state has been successfully hydrated from the host's
    /// persisted snapshot this session (`restore_for_wallet` completed without error after the
    /// wallet's current registration was installed). A matching registration alone does NOT imply
    /// hydration: the first bind registers before restoring, and a transient persister load/restore
    /// failure leaves the store unhydrated — without this flag a later re-bind would see matching
    /// keys, take the idempotent fast path, and silently skip the restore that could now succeed,
    /// leaving notes and the watermark absent until a full rescan or restart. Cleared on unregister
    /// / clear, and whenever a re-bind replaces the registration with a different account set.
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

    /// Makes a sync pass's changeset fan-out atomic with the lifecycle operations that purge store
    /// state (unregister, a re-bind that drops or re-keys accounts, Clear): either the purge, its
    /// persister change and its [`StoreEpoch::bump_purged`] land before the fan-out checks them, or
    /// after its last delivery. Not the `lifecycle` mutex itself, so store-free lifecycle reads
    /// such as [`local_balance_snapshot`](Self::local_balance_snapshot) never wait out a host
    /// write. Lock order is `lifecycle` → `sync_pass` → `fan_out` → `store`.
    fan_out: tokio::sync::Mutex<()>,
    balance_change: BalanceChangeSignal,
}

fn is_token_pool_spend(kind: &super::activity::ShieldedActivityKind) -> bool {
    matches!(
        kind,
        super::activity::ShieldedActivityKind::TokenShieldedTransfer
            | super::activity::ShieldedActivityKind::TokenUnshield { .. }
    )
}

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
    /// Build a new coordinator. Called by `PlatformWalletManager::configure_shielded` (Phase 1) on
    /// the first shielded use on this network manager. The `db_path` is opened immediately;
    /// subsequent `configure_shielded` calls on the same manager verify the path matches and error
    /// otherwise (open question (a) from the design doc).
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
        let store = Arc::new(RwLock::new(store));
        let batch_store: Arc<dyn PendingBatchStore> = store.clone();
        let batch_nonces: Arc<dyn PersistedBatchNonceSource> =
            Arc::new(StoreBatchNonces::of(&batch_store));
        // A batch the store kept before a restart may still execute: the SDK holds its
        // nonces before it hands out the next one.
        sdk.register_persisted_batch_source(Arc::clone(&batch_nonces));
        Self {
            sdk,
            network,
            db_path,
            store,
            batch_nonces,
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

    /// The store as the SDK reads it for the batches it keeps
    /// ([`dash_sdk::Sdk::register_persisted_batch_source`]).
    pub(crate) fn batch_nonce_source(&self) -> Arc<dyn PersistedBatchNonceSource> {
        Arc::clone(&self.batch_nonces)
    }

    pub(crate) fn subscribe_balance_changes(&self) -> watch::Receiver<u64> {
        self.balance_change.subscribe()
    }

    fn signal_balance_change(&self) {
        raise_balance_change(&self.balance_change);
    }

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

    /// Network this coordinator is pinned to. Used by hosts that need to assert their
    /// `PlatformWalletManager` and the coordinator agree on the network.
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

    /// Install (or replace) the per-chunk progress handler.
    pub fn install_progress_handler(&self, handler: Option<ShieldedProgressCallback>) {
        if let Ok(mut slot) = self.progress_handler.lock() {
            *slot = handler;
        }
    }

    pub(super) fn progress_handler(&self) -> Option<ShieldedProgressCallback> {
        self.progress_handler.lock().ok().and_then(|g| g.clone())
    }

    /// Install (or replace) the tree-progress handler — the "checked / committed-to-tree" signal
    /// fired as commitments are appended to the local Merkle tree during the interleaved sync.
    pub fn install_tree_progress_handler(&self, handler: Option<ShieldedTreeProgressCallback>) {
        if let Ok(mut slot) = self.tree_progress_handler.lock() {
            *slot = handler;
        }
    }

    pub(super) fn tree_progress_handler(&self) -> Option<ShieldedTreeProgressCallback> {
        self.tree_progress_handler
            .lock()
            .ok()
            .and_then(|g| g.clone())
    }

    /// The on-disk SQLite path the coordinator opened. Used by
    /// `PlatformWalletManager::configure_shielded` to verify subsequent calls pass the same path.
    pub fn db_path(&self) -> &std::path::Path {
        &self.db_path
    }

    pub(crate) fn may_journal_private_payments_of(&self, wallet_id: WalletId) -> bool {
        self.store.try_read().map_or(true, |store| {
            store
                .private_payment_journal(wallet_id)
                .map_or(true, |records| !records.is_empty())
        })
    }

    /// Reference to the shared store.
    pub fn store(&self) -> &Arc<RwLock<FileBackedShieldedStore>> {
        &self.store
    }

    /// The recorded-anchor cache the spend operations take alongside
    /// [`store`](Self::store).
    pub fn anchor_cache(&self) -> &RecordedAnchorCache {
        &self.anchor_cache
    }

    /// Register every account of a newly-bound shielded wallet so future [`sync`](Self::sync)
    /// passes iterate it, and attach the wallet's [`WalletPersister`] so the coordinator can queue
    /// per-wallet slices of the consolidated changeset.
    ///
    /// Idempotent: a second call with the same `wallet_id` replaces every previously-registered
    /// account and the persister handle for that wallet (so a re-bind after a clear is consistent).
    /// A re-bind never removes the persister (it only ever replaces it), so a sync pass finishing
    /// during a re-bind always finds a persister for its changeset. Store state is purged ONLY for
    /// subwallets the new registration drops or re-keys: an account that was registered before but
    /// is absent from `account_views`, or whose full viewing key changed (its stored notes were
    /// decrypted under — and belong to — the old key). Accounts that remain bound with the same key
    /// keep their in-memory notes and watermark across the re-bind, so a registration replacement
    /// racing an in-flight sync pass can no longer wipe the pass's results.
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
    /// whose original account cannot currently be bound.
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

    /// Explicitly stop automatic retries and release the selected debit's guard. This does NOT
    /// cancel the signed transaction: it may already have executed or may execute later (including
    /// a request already in flight). The host must obtain the user's acknowledgement before passing
    /// `true`. A separately authorized new payment can therefore debit the identity again.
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

    async fn register_locked(
        &self,
        wallet_id: WalletId,
        account_views: BTreeMap<u32, AccountViewingKeys>,
        persister: WalletPersister,
    ) -> Result<(), PlatformWalletError> {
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
            if !stale.is_empty() && store.has_unloaded_note_spends(wallet_id) {
                return Err(PlatformWalletError::ShieldedRecoveryCorrupted {
                    account_index: None,
                    reason: "a damaged record of an unresolved shielded spend is kept, and \
                             dropping or re-keying an account could drop it"
                        .to_owned(),
                });
            }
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
                    if stale.iter().any(|(stale_id, _)| *stale_id == id) {
                        return Err(PlatformWalletError::ShieldedRecoveryKeysRequired {
                            account_index: id.account_index,
                            reason: "an unresolved shielded spend was paid from it, and dropping \
                                     or re-keying the account would drop the spend's record; a \
                                     shielded sync resolves the spend"
                                .to_owned(),
                        });
                    }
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

        if shape_changed {
            self.hydrated.write().await.remove(&wallet_id);
        }
        self.signal_balance_change();

        if !stale.is_empty() {
            let mut store = self.store.write().await;
            let mut purged = Vec::with_capacity(stale.len());
            for (id, _) in stale {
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

    /// Whether `wallet_id` is currently registered with exactly `account_views` — the same account
    /// indices, each bound to the same full viewing key (compared by the canonical 96-byte FVK
    /// encoding; IVK / OVK / default address are pure functions of the FVK, so FVK equality covers
    /// the whole viewing set).
    ///
    /// Used by `PlatformWallet::install_shielded_views` to detect an idempotent re-bind (same
    /// wallet, same accounts, same keys): together with [`is_hydrated`](Self::is_hydrated) it gates
    /// the fast path that skips reloading and re-applying the persister snapshot. On a
    /// matching-and-hydrated re-bind the in-memory store is strictly fresher than any snapshot, and
    /// skipping the restore keeps the bind free of the store lock — it must never queue behind an
    /// in-flight sync pass (the pre-fix full-purge re-bind did exactly that and then wiped the
    /// pass's freshly-saved notes and watermark; observed on iOS as "note discovered by sync is not
    /// spendable until app restart" plus a full rescan on every subsequent pass).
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

    /// Remove every account belonging to `wallet_id` from the coordinator's registry, drop the
    /// persister handle, and purge the wallet's per-subwallet store state (decrypted notes, spent
    /// marks, `last_synced_note_index`, nullifier checkpoints).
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
    /// the wallet's accounts ([`super::token_pool`]).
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
        if let Ok(mut guard) = self.last_caught_up_at.lock() {
            *guard = None;
        }
        Ok(())
    }

    /// Stop watching `token_id`'s pool for `wallet_id`, dropping the wallet's notes and scan state
    /// there. Unwatching a pool not watched changes nothing.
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
    /// pool and registered account, from the local scan alone.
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

    /// Currently-registered subwallet ids (snapshot, ascending `(wallet_id, account_index)` order).
    /// Exposed for tests and for the sync coordinator's pass enumeration.
    pub async fn registered_subwallets(&self) -> Vec<SubwalletId> {
        self.accounts.read().await.keys().copied().collect()
    }

    /// Read a wallet's local ledger without networking.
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

    /// Rehydrate per-subwallet state from a host-persisted snapshot for the wallet identified by
    /// `wallet_id`. Should be called after [`register_wallet`](Self::register_wallet) and before
    /// the first sync pass so the in-memory store matches what the host already has on disk (notes,
    /// spent marks, sync watermarks, nullifier checkpoints).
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

    async fn restore_locked(
        &self,
        wallet_id: WalletId,
        snapshot: &crate::changeset::ShieldedSyncStartState,
    ) -> Result<(), crate::error::PlatformWalletError> {
        if snapshot.is_empty() {
            return Ok(());
        }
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
            let Some(registered_fvk) = registered.get(id) else {
                continue;
            };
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
            for out in &sub.outgoing_notes {
                store.record_outgoing_note(*id, out).map_err(|e| {
                    crate::error::PlatformWalletError::ShieldedStoreError(e.to_string())
                })?;
            }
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
    /// so the host keeps its rows while the tree may still be populated.
    /// The reset may have changed part of the native state, so the mark
    /// stays. A host wipe failure after a successful reset returns
    /// [`PlatformWalletError::Persistence`]; the Rust half stays reset. Either
    /// way the mark stays until a later Clear completes, and the epoch
    /// advances.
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
            // The host is not called and keeps its rows, and the mark stays
            // set: the reset may have changed part of the native state, so
            // a bind restoring those rows onto it is refused until a Clear
            // completes.
            return Err(e);
        }

        // Store reset succeeded — drop the in-memory registries and reset the
        // cooldown so the first post-clear background pass runs immediately.
        // The registries survive a failed store reset: dropping them would
        // make the coordinator forget every bound wallet while the host,
        // told the clear failed, keeps its own state.
        self.accounts.write().await.clear();
        self.persisters.write().await.clear();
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

        self.discharge_read_back_private_payments().await;

        if self.within_cooldown(force) {
            return Self::cooldown_skip_summary(self).await;
        }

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

        let mut epoch = self.store_epoch.watch();
        let mut subwallets = self.subwallet_snapshot().await;

        let mut summary = ShieldedSyncPassSummary::default();
        if subwallets.is_empty() {
            summary.sync_unix_seconds = Self::now_unix();
            return summary;
        }

        let stranded_release = cancel
            .run_until_cancelled(self.prefetch_stranded_release(&subwallets))
            .await
            .flatten();

        let on_progress = self.progress_handler();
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
                Ok(NoteSyncOutcome::Cancelled) => {
                    return self.cut_short_pass_summary("cancelled");
                }
                Ok(NoteSyncOutcome::StoppedAtGap) => {
                    return self.cut_short_pass_summary("stopped at a gap between fetched ranges");
                }
                Ok(NoteSyncOutcome::Superseded) if cancel.is_cancelled() => {
                    return self.cut_short_pass_summary("cancelled after a supersession");
                }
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
        let cancelled = cancel.is_cancelled();
        let newly_spent_per_sub = notes.per_subwallet_newly_spent.clone();

        if let Some(PreScanEvidence {
            stale,
            journal,
            recorded,
            recorded_height,
            heightless,
        }) = stranded_release.filter(|_| !cancelled)
        {
            for (id, _) in &subwallets {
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

        let token_pool_activity = if cancel.is_cancelled() {
            false
        } else {
            let token_pools =
                super::token_pool::sync_token_pools(&*self.sdk, &self.store, &subwallets, cancel)
                    .await;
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

        let wallet_ids: HashSet<WalletId> = subwallets.iter().map(|(id, _)| id.wallet_id).collect();
        for wallet_id in wallet_ids {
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

    async fn subwallet_snapshot(&self) -> Vec<(SubwalletId, AccountViewingKeys)> {
        let accounts = self.accounts.read().await;
        accounts.iter().map(|(id, v)| (*id, v.clone())).collect()
    }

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

    async fn prefetch_stranded_release(
        &self,
        subwallets: &[(SubwalletId, AccountViewingKeys)],
    ) -> Option<PreScanEvidence> {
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

    async fn release_stranded_spends(
        &self,
        snapshot: Vec<(SubwalletId, StalePendingSpend)>,
        evidence: PrunedAnchorEvidence<'_>,
    ) {
        let persisters = self.persisters.read().await;
        let mut flipped: HashSet<[u8; 32]> = HashSet::new();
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
                    tracing::debug!(
                        wallet_id = %hex::encode(id.wallet_id),
                        account = id.account_index,
                        nullifier = %hex::encode(nullifier),
                        "shielded reservation release: reservation resolved or re-armed; skipping"
                    );
                    continue;
                }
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

    pub(crate) async fn discharge_expired_private_payments(
        &self,
        journal: &[(WalletId, PrivatePaymentRecord)],
        evidence: PrunedAnchorEvidence<'_>,
    ) {
        let recorded_height = evidence.height;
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

    /// Which of `candidates` DashPay's private contact request store holds, read now from `start`
    /// through the end its first page shows, raw: an entry starts with its commitment, and is taken
    /// as the candidate's only when the whole entry hashes to the hash the candidate's journal
    /// record kept (`PrivatePaymentRecord::entry_hash`), as anyone who saw the commitment can
    /// append an entry starting with it; a record saved before the hash was kept matches on the
    /// commitment. Only the matches are kept, though every entry is read to show the others absent.
    /// Every page must be proved at or above `floor`, the first page's end with it: a page below
    /// fails the read, as the store it shows may predate the floor.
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

    async fn derive_activity_into_changeset(
        &self,
        subwallets: &[(SubwalletId, AccountViewingKeys)],
        changeset: &mut crate::changeset::ShieldedChangeSet,
    ) -> Result<(), crate::error::PlatformWalletError> {
        use super::activity::{derive_activity_from_scan_data, ScanDeriveInput};

        for (id, views) in subwallets {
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

                let own_addresses: Vec<Vec<u8>> = outgoing
                    .iter()
                    .filter(|o| views.is_own_recipient(&o.recipient))
                    .map(|o| o.recipient.clone())
                    .collect();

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

            let derived = derive_activity_from_scan_data(&input, &existing_cmxs);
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

            let mut store = self.store.write().await;
            for activity_id in confirmed_identity_debits {
                store.clear_redrive(*id, &activity_id).map_err(|e| {
                    crate::error::PlatformWalletError::ShieldedStoreError(e.to_string())
                })?;
            }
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
                    continue;
                }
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
            for (entry_id, height) in confirmations {
                let stored = store
                    .get_activity_by_entry_id(*id, &entry_id)
                    .map_err(|e| {
                        crate::error::PlatformWalletError::ShieldedStoreError(e.to_string())
                    })?;
                let Some(stored) = stored else { continue };
                // Chain evidence can upgrade a failed live row and supply its missing height.
                // Never stamp a scan-derived row (`created_at_ms == 0`) with the scan tip: its
                // actual inclusion height is unknown.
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

fn build_per_wallet_summary(
    subwallets: &[(SubwalletId, AccountViewingKeys)],
    notes: &super::sync::MultiSyncNotesResult,
    newly_spent_per_sub: &BTreeMap<SubwalletId, usize>,
    balances_per_sub: &BTreeMap<SubwalletId, u64>,
) -> ShieldedSyncPassSummary {
    use super::sync::{ShieldedSyncSummary, SyncNotesResult};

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

/// The evidence a sync pass has that an anchor was pruned: Platform's recorded anchor set
/// `recorded`, proved at `height` (H) and read before the pass's note scan, the height that scan
/// covers (`scan_covered_height`, `MultiSyncNotesResult::covered_height`), and, for records that
/// carry no anchor height, what bounds the trees their anchors came from (`heightless`). The one
/// rule the note release ([`NetworkShieldedCoordinator::release_stranded_spends`]) and the private
/// payment expiry ([`NetworkShieldedCoordinator::discharge_expired_private_payments`]) judge an
/// anchor by.
#[derive(Clone, Copy)]
pub(crate) struct PrunedAnchorEvidence<'a> {
    pub(crate) recorded: &'a HashSet<[u8; 32]>,
    pub(crate) height: u64,
    pub(crate) scan_covered_height: Option<u64>,
    /// `None` when the pass gathered none: a record without an anchor height is then never proven
    /// pruned, unless a set is seen holding its anchor ([`ShieldedStore::note_anchor_recorded`]).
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HeightlessAnchorEvidence {
    pub(crate) tree_bound: u64,
    pub(crate) pool_leaves: u64,
    pub(crate) pool_height: u64,
    pub(crate) anchor_floors: BTreeMap<[u8; 32], u64>,
}

impl HeightlessAnchorEvidence {
    pub(crate) fn recorded_by(&self, anchor: &[u8; 32], height: u64) -> bool {
        let floor = self.anchor_floors.get(anchor).copied().unwrap_or(0);
        self.pool_height <= height && self.pool_leaves >= self.tree_bound.max(floor)
    }
}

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

/// What a sync pass reads before its note scan, for the steps after it that may act only on
/// evidence from before the scan ([`NetworkShieldedCoordinator::prefetch_stranded_release`]).
struct PreScanEvidence {
    stale: Vec<(SubwalletId, StalePendingSpend)>,
    journal: Vec<(WalletId, PrivatePaymentRecord)>,
    recorded: HashSet<[u8; 32]>,
    recorded_height: u64,
    heightless: Option<HeightlessAnchorEvidence>,
}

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
