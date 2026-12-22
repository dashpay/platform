//! Network-scoped shielded coordinator.

use crate::WalletResult;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::Arc;

use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::changeset::merge::Merge;
use crate::changeset::{PlatformWalletChangeSet, PlatformWalletPersistence, ShieldedChangeSet};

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
use super::token_pool::{
    sync_token_pools, ShieldedTokenPoolBalance, ShieldedTokenPoolWatch, TokenPoolConnection,
};
use super::token_pool_identity_spend::settle_identity_signed_token_spends;
use super::CAUGHT_UP_COOLDOWN;
use crate::error::PlatformWalletError;
use crate::manager::shielded_sync::{ShieldedSyncPassSummary, WalletShieldedOutcome};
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

    lifecycle: tokio::sync::Mutex<()>,

    /// Keeps Clear apart from operations that bind/flush viewing keys or spend from extracted
    /// notes. An operation holds the shared side from its first step to its result
    /// ([`admit_operation`](Self::admit_operation)); Clear takes the exclusive side without waiting
    /// and is refused while any operation holds it ([`try_admit_clear`](Self::try_admit_clear)). An
    /// operation that arrives while a Clear runs waits for that Clear. Separate from `lifecycle`,
    /// which bind takes internally. Lock order: `operation_admission` → `lifecycle` → `store`.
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

    clear_generation: std::sync::atomic::AtomicU64,

    /// Whether the last Clear may have left the host's shielded rows in place: set durably before
    /// a Clear resets anything and cleared once its host wipe succeeded
    /// ([`FileBackedShieldedStore::set_host_wipe_pending`]). While it is set, every shielded
    /// operation but a wallet's removal is refused with
    /// [`PlatformWalletError::ShieldedClearIncomplete`] ([`Self::ensure_host_wiped`]), in this
    /// process and the next, so nothing restores the host's rows onto a reset store.
    host_wipe_pending: AtomicBool,

    /// The identity accounts each wallet has had registered, as the store keeps them durably
    /// ([`FileBackedShieldedStore::keep_identity_accounts`]): the copy a bind reads, so it takes
    /// no store lock for it. The host's viewing key rows record the same accounts until a Clear
    /// wipes them; this record is what then keeps the account of an identity removed from the
    /// device scanning. A Clear keeps it, and a removal of the wallet drops it.
    identity_accounts: RwLock<BTreeMap<WalletId, BTreeSet<u32>>>,

    /// The wallets removed from this coordinator in this process and not registered again since.
    /// The host deletes a removed wallet's rows only after the removal returned, so a Clear that
    /// reads the host in between leaves these wallets out
    /// ([`host_identity_accounts`](Self::host_identity_accounts)). In memory only: the next
    /// process finds the rows gone.
    removed_wallets: std::sync::Mutex<BTreeSet<WalletId>>,

    store_epoch: StoreEpoch,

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

/// A Clear's exclusive hold on one coordinator's operation admission,
/// returned by [`try_admit_clear`](NetworkShieldedCoordinator::try_admit_clear)
/// and spent by [`clear`](Self::clear). No shielded operation is admitted on
/// that coordinator while it lives; one that arrives waits for it to drop.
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
    /// Run the Clear this admission holds, wiping `host`'s shielded rows for the network before
    /// it returns ([`NetworkShieldedCoordinator::clear`]).
    pub(crate) async fn clear(self, host: &dyn PlatformWalletPersistence) -> WalletResult<()> {
        self.coordinator.clear_admitted(host).await
    }
}

const MAX_SUPERSEDED_SYNC_RETRIES: usize = 2;

/// Exclusive handle on one wallet's shielded install transaction, returned by
/// [`begin_install`](NetworkShieldedCoordinator::begin_install).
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

    /// Whether a host snapshot taken at `generation` (from
    /// [`clear_generation`](NetworkShieldedCoordinator::clear_generation),
    /// sampled before the load) predates a completed Clear.
    pub fn snapshot_predates_clear(&self, generation: u64) -> bool {
        self.coordinator.clear_generation() != generation
    }

    /// See [`register_wallet`](NetworkShieldedCoordinator::register_wallet).
    pub async fn register(
        &self,
        account_views: BTreeMap<u32, AccountViewingKeys>,
        persister: WalletPersister,
    ) -> WalletResult<()> {
        self.coordinator
            .register_locked(self.wallet_id, account_views, persister)
            .await
    }

    /// See [`restore_for_wallet`](NetworkShieldedCoordinator::restore_for_wallet).
    pub async fn restore(
        &self,
        snapshot: &crate::changeset::ShieldedSyncStartState,
    ) -> WalletResult<()> {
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
        let anchor_cache = RecordedAnchorCache::new();
        let _ = anchor_cache.for_sdk(&sdk);
        let balance_change = store.balance_change_signal();
        let host_wipe_pending = store.host_wipe_pending();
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
            clear_generation: std::sync::atomic::AtomicU64::new(0),
            host_wipe_pending: AtomicBool::new(host_wipe_pending),
            identity_accounts: RwLock::new(identity_accounts),
            removed_wallets: std::sync::Mutex::new(BTreeSet::new()),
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

    /// Snapshot of the clear counter, to be taken **before** reading the host's persisted state and
    /// handed to [`ShieldedInstall::snapshot_predates_clear`] inside the install transaction.
    pub fn clear_generation(&self) -> u64 {
        self.clear_generation
            .load(std::sync::atomic::Ordering::Acquire)
    }

    /// Refuse with [`PlatformWalletError::ShieldedClearIncomplete`] while the last Clear's host
    /// wipe has not succeeded (see the `host_wipe_pending` field).
    pub(crate) fn ensure_host_wiped(&self) -> WalletResult<()> {
        if self.host_wipe_pending.load(AtomicOrdering::Acquire) {
            return Err(PlatformWalletError::ShieldedClearIncomplete);
        }
        Ok(())
    }

    /// The identity accounts `wallet_id` has had registered on this coordinator's store, in this
    /// process or an earlier one (see the `identity_accounts` field). Takes no store lock.
    pub(crate) async fn kept_identity_accounts(&self, wallet_id: WalletId) -> BTreeSet<u32> {
        self.identity_accounts
            .read()
            .await
            .get(&wallet_id)
            .cloned()
            .unwrap_or_default()
    }

    /// Network this coordinator is pinned to. Used by hosts that need to assert their
    /// `PlatformWalletManager` and the coordinator agree on the network.
    pub fn network(&self) -> dashcore::Network {
        self.network
    }

    /// Refuse a wallet of another network. A bind derives the wallet's viewing keys for the
    /// wallet's network: registered on this coordinator they would be scanned for on another
    /// network's chain, so the bind would succeed and the wallet would never see a note.
    pub(crate) fn ensure_network(&self, wallet_network: dashcore::Network) -> WalletResult<()> {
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
    ) -> WalletResult<()> {
        self.begin_install(wallet_id)
            .await
            .register(account_views, persister)
            .await
    }

    /// List active and explicitly abandoned identity debits, including those
    /// whose original account cannot currently be bound.
    pub async fn identity_debit_recovery_records(
        &self,
        wallet_id: WalletId,
    ) -> WalletResult<Vec<IdentityDebitRecoveryRecord>> {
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
    ) -> WalletResult<()> {
        if !acknowledge_possible_execution {
            return Err(PlatformWalletError::InvalidParameter(
                "recovery requires acknowledgement that the original payment may already have executed or could still execute".to_owned()));
        }
        let _lifecycle = self.lifecycle.lock().await;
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

    pub(crate) async fn begin_install(&self, wallet_id: WalletId) -> ShieldedInstall<'_> {
        ShieldedInstall {
            coordinator: self,
            wallet_id,
            _lifecycle: self.lifecycle.lock().await,
        }
    }

    /// Admit a shielded operation: the shared side of the admission, refused with
    /// [`PlatformWalletError::ShieldedClearIncomplete`] while the last Clear's host wipe is
    /// pending. Checked under the guard: a Clear that held the admission until now has finished,
    /// and none runs while the guard is held.
    pub(crate) async fn admit_operation(
        &self,
    ) -> WalletResult<tokio::sync::RwLockReadGuard<'_, ()>> {
        let operation = self.operation_admission.read().await;
        self.ensure_host_wiped()?;
        Ok(operation)
    }

    #[cfg(test)]
    pub(crate) fn has_admitted_operation(&self) -> bool {
        self.operation_admission.try_write().is_err()
    }

    /// Admit a Clear, or refuse it at once with
    /// [`PlatformWalletError::ShieldedOperationInProgress`] while a shielded operation holds
    /// [`admit_operation`](Self::admit_operation) (or another Clear is admitted). Never waits and
    /// changes nothing, so a caller with work to do before the wipe (the manager stops the sync
    /// loop first) asks here before starting it. The admission is spent by
    /// [`ShieldedClearAdmission::clear`]; while it is held, every new operation waits.
    pub(crate) fn try_admit_clear(&self) -> WalletResult<ShieldedClearAdmission<'_>> {
        self.operation_admission
            .try_write()
            .map(|operations| ShieldedClearAdmission {
                coordinator: self,
                _held: ClearAdmissionMark::set(&self.clear_admission_held),
                _operations: operations,
            })
            .map_err(|_| PlatformWalletError::ShieldedOperationInProgress)
    }

    pub(crate) fn clear_in_progress(&self) -> bool {
        self.clear_admission_held.load(AtomicOrdering::Acquire)
    }

    async fn register_locked(
        &self,
        wallet_id: WalletId,
        account_views: BTreeMap<u32, AccountViewingKeys>,
        persister: WalletPersister,
    ) -> WalletResult<()> {
        self.ensure_host_wiped()?;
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
                .map_err(PlatformWalletError::shielded_store)?;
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
        // The registration's identity accounts not kept yet go to the store before anything
        // changes, so a failed write registers nothing.
        let unkept: BTreeSet<u32> = account_views
            .keys()
            .copied()
            .filter(|account| is_shielded_identity_account(*account))
            .collect();
        self.keep_identity_accounts(wallet_id, unkept).await?;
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

    /// Whether `wallet_id`'s per-subwallet store state has been successfully hydrated from the host
    /// snapshot this session (see [`mark_hydrated`](Self::mark_hydrated)).
    pub async fn is_hydrated(&self, wallet_id: WalletId) -> bool {
        self.begin_install(wallet_id).await.is_hydrated().await
    }

    async fn is_hydrated_locked(&self, wallet_id: WalletId) -> bool {
        self.hydrated.read().await.contains(&wallet_id)
    }

    /// Record whether `wallet_id`'s hydration ([`restore_for_wallet`](Self::restore_for_wallet)
    /// after the current registration was installed) succeeded.
    pub async fn mark_hydrated(&self, wallet_id: WalletId, hydrated: bool) {
        self.begin_install(wallet_id)
            .await
            .mark_hydrated(hydrated)
            .await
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
        self.begin_install(wallet_id)
            .await
            .registration_matches(account_views)
            .await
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
        let removed: Vec<SubwalletId> = {
            let mut accounts = self.accounts.write().await;
            let removed = accounts
                .keys()
                .filter(|id| id.wallet_id == wallet_id)
                .copied()
                .collect();
            accounts.retain(|id, _| id.wallet_id != wallet_id);
            removed
        };
        self.persisters.write().await.remove(&wallet_id);
        self.hydrated.write().await.remove(&wallet_id);
        self.signal_balance_change();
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

    /// Keep `accounts` of `wallet_id` durably, those not kept yet (see the `identity_accounts`
    /// field). Writes nothing when all are kept already.
    async fn keep_identity_accounts(
        &self,
        wallet_id: WalletId,
        accounts: BTreeSet<u32>,
    ) -> WalletResult<()> {
        let unkept: BTreeSet<u32> = {
            let kept = self.identity_accounts.read().await;
            let kept = kept.get(&wallet_id);
            accounts
                .into_iter()
                .filter(|account| !kept.is_some_and(|kept| kept.contains(account)))
                .collect()
        };
        if unkept.is_empty() {
            return Ok(());
        }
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
        Ok(())
    }

    /// The identity accounts the host holds viewing keys for on this network, read before a
    /// Clear wipes those rows: they are the only durable record of a removed identity's account
    /// for a wallet that has not been registered since this store began keeping them. A wallet
    /// removed in this process is left out (see the `removed_wallets` field).
    ///
    /// A host snapshot that cannot be read keeps nothing and lets the Clear go on: Clear is how a
    /// host recovers from rows it cannot read. One the host could not read for now (a busy
    /// database) is returned as the host classified it
    /// ([`PlatformWalletError::PersisterLoad`]), and the Clear stops with nothing reset: a retry
    /// may read it, and the wipe would delete rows it never saw.
    fn host_identity_accounts(
        &self,
        host: &dyn PlatformWalletPersistence,
    ) -> WalletResult<BTreeMap<WalletId, BTreeSet<u32>>> {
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

    /// Watch the shielded pool of the token at `token_contract_position` of
    /// `data_contract_id` for `wallet_id`: every later sync pass scans it for
    /// the wallet's accounts ([`super::token_pool`]).
    pub async fn watch_token_pool(
        &self,
        wallet_id: WalletId,
        data_contract_id: Identifier,
        token_contract_position: TokenContractPosition,
    ) -> WalletResult<ShieldedTokenPoolWatch> {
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
    ) -> WalletResult<()> {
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
    ) -> WalletResult<()> {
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
    ) -> WalletResult<Vec<ShieldedTokenPoolBalance>> {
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

    async fn ensure_registered(&self, wallet_id: WalletId) -> WalletResult<()> {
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
    ) -> WalletResult<ShieldedLocalBalanceState> {
        loop {
            let install = self.begin_install(wallet_id).await;
            self.ensure_host_wiped()?;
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
                    .map_err(PlatformWalletError::shielded_store)?;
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
    ) -> WalletResult<()> {
        self.begin_install(wallet_id).await.restore(snapshot).await
    }

    async fn restore_locked(
        &self,
        wallet_id: WalletId,
        snapshot: &crate::changeset::ShieldedSyncStartState,
    ) -> WalletResult<()> {
        self.ensure_host_wiped()?;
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

    /// Drop every wallet registration, purge all per-subwallet store state (notes, spent marks,
    /// sync watermarks, nullifier checkpoints), empty the shared commitment tree, and reset the
    /// cooldown stamp.
    ///
    /// Purging the in-memory `subwallets` store is what actually delivers the "re-sync from index
    /// 0" contract: the sync pass derives `already_have` from each subwallet's
    /// `last_synced_note_index`, so leaving stale watermarks behind would make a same-session
    /// re-bind report caught-up and never re-emit notes to the host (it would only work after a
    /// process restart that drops the in-memory state). Clearing it here closes that gap.
    ///
    /// After the native reset, and still under the exclusive admission, `host` wipes its shielded
    /// rows for this network ([`PlatformWalletPersistence::wipe_shielded_state`]). From the reset
    /// until that wipe succeeds the store keeps a durable pending mark: binds, restores, spends,
    /// balance reads and sync passes are refused with
    /// [`PlatformWalletError::ShieldedClearIncomplete`] until a retried Clear wipes the host, in
    /// this process or the next. A reset or wipe failure is returned with the mark left set.
    ///
    /// Scan positions handed back at the next bind never start a scan past the tree's end (see
    /// [`sync_notes_across`]), so the tree is rebuilt from its first leaf.
    ///
    /// [`sync_notes_across`]: super::sync::sync_notes_across
    pub async fn clear(&self, host: &dyn PlatformWalletPersistence) -> WalletResult<()> {
        self.try_admit_clear()?.clear(host).await
    }

    async fn clear_admitted(&self, host: &dyn PlatformWalletPersistence) -> WalletResult<()> {
        let _lifecycle = self.lifecycle.lock().await;
        let _pass = self.sync_pass.lock().await;
        let _fan_out = self.fan_out.lock().await;

        // The host is read before anything is reset, under the locks the wipe runs under: the
        // identity accounts its viewing key rows record are kept, as the wipe deletes the rows.
        let host_identity_accounts = self.host_identity_accounts(host)?;
        for (wallet_id, accounts) in host_identity_accounts {
            self.keep_identity_accounts(wallet_id, accounts)
                .await
                .map_err(|e| {
                    PlatformWalletError::ShieldedStoreError(format!(
                        "the host's identity accounts could not be kept; clear aborted with \
                         nothing reset: {e}"
                    ))
                })?;
        }

        // Pending from here until the host wipe succeeded, in this process and the next: a reset
        // that fails part way, a wipe that fails, or a process that ends between the two leaves
        // the host rows that the reset dropped, and nothing may restore them onto the store.
        if let Err(e) = self.store.write().await.set_host_wipe_pending(true) {
            return Err(PlatformWalletError::ShieldedStoreError(format!(
                "the pending host wipe could not be recorded; clear aborted with nothing reset: \
                 {e}"
            )));
        }
        self.host_wipe_pending.store(true, AtomicOrdering::Release);

        // Reset the persistent store FIRST and bail before mutating any
        // coordinator registries if it fails. Clearing `accounts` / `persisters`
        // makes the coordinator forget every bound wallet (no syncs until
        // the host rebinds), so doing that while the store reset failed —
        // and the host therefore keeps its own local state — would leave
        // the two halves inconsistent. Reset the tree before deleting
        // subwallet state: a tree-reset failure must leave durable unresolved
        // identity-debit guards intact, otherwise the still-bound wallet could
        // build another valid debit after a failed Clear.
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
        // Hydration and snapshot validity go regardless of the outcome.
        // Either reset may fail after changing part of its persistent state,
        // so the next identical bind must not fast-path over a potentially
        // half-reset store. The generation bump also prevents an in-flight
        // bind from restoring a pre-Clear snapshot afterward.
        self.hydrated.write().await.clear();
        self.anchor_cache.invalidate();
        self.clear_generation
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        self.signal_balance_change();

        if let Some(e) = first_err {
            return Err(e);
        }

        self.accounts.write().await.clear();
        self.persisters.write().await.clear();
        self.store_epoch.bump_all(&mut self.store.write().await);
        self.signal_balance_change();
        if let Ok(mut g) = self.last_caught_up_at.lock() {
            *g = None;
        }

        // The host half, still under the exclusive admission: no bind, account add, spend or sync
        // pass writes to the host until it returns.
        if let Err(e) = host.wipe_shielded_state(self.network) {
            tracing::error!(error = %e, "host shielded wipe failed after the native reset");
            return Err(PlatformWalletError::Persistence(format!(
                "native shielded state was reset but the host wipe failed: {e}; retry Clear"
            )));
        }
        self.store
            .write()
            .await
            .set_host_wipe_pending(false)
            .map_err(|e| {
                PlatformWalletError::ShieldedStoreError(format!(
                    "the host wiped its shielded rows but the pending mark was not cleared: {e}; \
                     retry Clear"
                ))
            })?;
        self.host_wipe_pending.store(false, AtomicOrdering::Release);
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

    /// Run one shielded sync pass for every registered wallet on this coordinator's network.
    /// Returns a per-wallet outcome summary suitable for emission to UI / persistence layers via
    /// [`PlatformEventManager::on_shielded_sync_completed`].
    ///
    /// `force=false` honors the coordinator-scoped caught-up cooldown — a sync pass that observed
    /// nothing new on any registered subwallet suppresses subsequent background passes for
    /// [`CAUGHT_UP_COOLDOWN`]. `force=true` (the user-initiated "Sync Now" path) bypasses the
    /// cooldown and always walks Platform.
    ///
    /// Phase-2b shape: the union of every registered subwallet's [`AccountViewingKeys`] drives a
    /// **single** SDK fetch via [`sync_notes_across`]; the SDK's `all_notes` is locally
    /// trial-decrypted against every other subwallet's IVK in the same pass. The consolidated
    /// changeset is then split per-[`WalletId`] and queued through each registered
    /// [`WalletPersister`].
    ///
    /// Cancellation: `cancel` is checked before every network step and between note batches. A scan
    /// cut short keeps the commitments it appended to the local tree and publishes nothing else
    /// (see [`sync_notes_across`]): the pass then returns the empty summary, so the manager reports
    /// no completion and the host sees no partial ledger. A stop that lands after the scan
    /// completed skips the remaining network work (spend re-drives, stranded releases,
    /// identity-shield re-drives) but still runs the store-only steps and flushes the completed
    /// scan to the host persisters. The caught-up cooldown is never stamped by a cancelled pass.
    ///
    /// A scan that stops at a gap between two fetched ranges ends the pass the same way: its tree
    /// progress is kept, nothing else is published, the empty summary is returned and the caught-up
    /// cooldown is cleared, so the next pass reads the pool again at once.
    ///
    /// A pass cut short either way returns the default summary: no wallet results and a
    /// `sync_unix_seconds` of 0, which means no pass ran. Every pass that completed, a skipped or
    /// failed one included, sets the timestamp.
    ///
    /// Token pools: every pass that is not cancelled scans the watched token pools, one whose
    /// credit pool scan failed, stopped at a gap or was superseded too often included. The token
    /// pools keep their own scan state in the wallet's store and publish nothing to the host
    /// persisters, so a credit pool read that failed does not hold back a token pool spend.
    ///
    /// [`sync_notes_across`]: super::sync::sync_notes_across
    /// [`PlatformEventManager::on_shielded_sync_completed`]:
    ///     crate::events::PlatformEventManager::on_shielded_sync_completed
    pub async fn sync(&self, force: bool, cancel: &CancellationToken) -> ShieldedSyncPassSummary {
        if cancel.is_cancelled() {
            tracing::debug!("Coordinator sync cancelled before it started");
            return ShieldedSyncPassSummary::default();
        }
        // Checked again under the pass lock below, as a Clear may start meanwhile.
        if self.ensure_host_wiped().is_err() {
            return ShieldedSyncPassSummary::default();
        }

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
        // A store a failed Clear may have reset part way is not scanned, and nothing is delivered
        // to a host that still holds the rows the reset dropped, until a Clear completes.
        if self.ensure_host_wiped().is_err() {
            tracing::warn!("shielded sync skipped: the last Clear's host wipe is pending");
            return ShieldedSyncPassSummary::default();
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
                    self.sync_token_pools_after_incomplete_scan(cancel).await;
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
                    self.sync_token_pools_after_incomplete_scan(cancel).await;
                    return self.fail_all_wallets(&subwallets, &e);
                }
                Err(e) => {
                    self.sync_token_pools_after_incomplete_scan(cancel).await;
                    return self.fail_all_wallets(&subwallets, &e);
                }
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

        let token_pool_activity = self
            .sync_watched_token_pools(&epoch, &subwallets, notes.covered_height, cancel)
            .await;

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
            .derive_activity_into_changeset(
                &subwallets,
                &notes.received_memos,
                &mut notes.changeset,
            )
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
        self.queue_pass_changeset(&epoch, changeset).await;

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
        summary.sync_unix_seconds = Self::now_unix();
        summary
    }

    async fn queue_pass_changeset(&self, epoch: &EpochWatch<'_>, mut changeset: ShieldedChangeSet) {
        let _fan_out = self.fan_out.lock().await;
        changeset.retain_subwallets(|id| epoch.state_kept(id));
        if Merge::is_empty(&changeset) {
            return;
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
        Self::deliver(&persisters, changeset);
        if delivered_unspent.is_empty() {
            return;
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
    }

    fn deliver(persisters: &BTreeMap<WalletId, WalletPersister>, changeset: ShieldedChangeSet) {
        for (wallet_id, cs) in changeset.split_by_wallet_id() {
            let Some(persister) = persisters.get(&wallet_id) else {
                tracing::warn!(
                    wallet_id = %hex::encode(wallet_id),
                    "Shielded sync changeset dropped: no persister registered (host inconsistency)"
                );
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
    }

    /// The token pool step of a pass whose credit pool scan completed: scan the watched token pools
    /// ([`sync_token_pools`]), settle the identity-paid token pool spends, and release the token
    /// note reservations of spends that can no longer execute, once the token scans reach the
    /// height the credit scan covered (`credit_covered_height`). Returns whether the scan found
    /// anything or failed for a pool.
    ///
    /// `epoch` is the watch taken before `subwallets` was read: an account purged or re-keyed
    /// since gets nothing more from the scan.
    async fn sync_watched_token_pools(
        &self,
        epoch: &EpochWatch<'_>,
        subwallets: &[(SubwalletId, AccountViewingKeys)],
        credit_covered_height: Option<u64>,
        cancel: &CancellationToken,
    ) -> bool {
        if cancel.is_cancelled() {
            return false;
        }
        let token_pools = sync_token_pools(
            &*self.sdk,
            &self.store,
            subwallets,
            &|id| epoch.state_kept(&id),
            cancel,
        )
        .await;
        cancel
            .run_until_cancelled(settle_identity_signed_token_spends(&self.sdk, &self.store))
            .await;
        self.release_orphaned_token_reservations(
            subwallets,
            &token_pools.completed,
            credit_covered_height,
        )
        .await;
        token_pools.found_activity()
    }

    /// The token pool step of a pass whose credit pool scan did not complete (a failed read, a gap
    /// between ranges, or repeated supersession). The token pools do not depend on that scan, so
    /// the notes a confirmed token pool spend used leave the reserved balance in this pass rather
    /// than in the first later pass whose credit scan completes.
    ///
    /// It only scans. Settling identity-paid token spends (which reads nonces and may send their
    /// transitions again) and releasing reservations wait for a completed pass, so a pass that
    /// already failed on the network does not spend longer failing. The accounts are read again,
    /// under a new epoch watch: a superseded scan's snapshot is out of date. Activity found here
    /// keeps the next background pass from being skipped as caught up.
    async fn sync_token_pools_after_incomplete_scan(&self, cancel: &CancellationToken) {
        if cancel.is_cancelled() {
            return;
        }
        let epoch = self.store_epoch.watch();
        let subwallets = self.subwallet_snapshot().await;
        let token_pools = sync_token_pools(
            &*self.sdk,
            &self.store,
            &subwallets,
            &|id| epoch.state_kept(&id),
            cancel,
        )
        .await;
        if token_pools.found_activity() {
            if let Ok(mut guard) = self.last_caught_up_at.lock() {
                *guard = None;
            }
        }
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
    ) -> WalletResult<HashSet<[u8; 32]>> {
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
        received_memos: &BTreeMap<SubwalletId, BTreeMap<[u8; 32], Vec<u8>>>,
        changeset: &mut crate::changeset::ShieldedChangeSet,
    ) -> WalletResult<()> {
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
                        received_memos: received_memos.get(id).cloned().unwrap_or_default(),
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
