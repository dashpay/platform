//! Network-scoped shielded coordinator.
//!
//! Owns everything chain-wide about shielded sync on a single network: the
//! shared SQLite-backed commitment-tree store, the viewing-key registry and
//! per-wallet persisters ([`CoordinatorRegistry`]), the caught-up cooldown
//! stamp, and the sync/lifecycle entry points. Spend authority
//! (`SpendAuthorizingKey`) never crosses to coordinator scope — only
//! [`AccountViewingKeys`] are registered here.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Instant;

use dash_sdk::Sdk;
use dashcore::Network;
use dpp::data_contract::TokenContractPosition;
use dpp::prelude::Identifier;
use dpp::serialization::PlatformDeserializableTrusted;
use dpp::state_transition::shield_from_identity_transition::accessors::ShieldFromIdentityTransitionAccessorsV0;
use dpp::state_transition::StateTransition;
use dpp::tokens::calculate_token_id;
use tokio::sync::{watch, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};
use tokio_util::sync::CancellationToken;

use super::activity::ShieldedActivityStatus;
use super::activity_recorder::{
    changeset_for_entry, derive_activity_into_changeset, identity_redrive_output_cmxs,
    IdentityRecoveryError,
};
use super::anchor_cache::RecordedAnchorCache;
use super::balance::{
    ShieldedBalanceSource, ShieldedLocalBalanceSnapshot, ShieldedLocalBalanceState,
};
use super::file_store::{raise_balance_change, BalanceChangeSignal, FileBackedShieldedStore};
use super::keys::AccountViewingKeys;
use super::operations::{
    discharge_read_back_private_payments as discharge_wallet_private_payments,
    ensure_token_has_shielded_pool, queue_shielded_changeset, redrive_pending_identity_shields,
    redrive_pending_spends,
};
#[cfg(test)]
use super::store::PrivatePaymentRecord;
use super::store::{
    IdentityDebitRecoveryRecord, IdentityDebitRecoveryStatus, ShieldedStore, SubwalletId,
};
use super::stranded_release::{
    discharge_expired_private_payments as discharge_expired_private_payments_in_store,
    prefetch_stranded_release, release_stranded_spends, PreScanEvidence,
};
use super::sync::{
    balances_across, sync_notes_across, EpochWatch, MultiSyncNotesResult, NoteSyncOutcome,
    ShieldedSyncSummary, StoreEpoch, SyncNotesResult,
};
use super::token_pool::{
    balances as token_pool_balances_for_accounts, insert_watch,
    release_orphaned_token_reservations, remove_watch, sync_token_pools, ShieldedTokenPoolBalance,
    ShieldedTokenPoolWatch, TokenPoolConnection,
};
use super::token_pool_identity_spend::{
    accounts_with_open_spends, settle_identity_signed_token_spends,
};
use super::CAUGHT_UP_COOLDOWN;
use crate::changeset::merge::Merge;
use crate::changeset::{PlatformWalletChangeSet, ShieldedChangeSet, ShieldedSyncStartState};
use crate::error::PlatformWalletError;
use crate::manager::shielded_sync::{ShieldedSyncPassSummary, WalletShieldedOutcome};
use crate::util::{lock_unpoisoned, now_secs};
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::WalletId;

pub(crate) use super::stranded_release::PrunedAnchorEvidence;
#[cfg(test)]
pub(crate) use super::stranded_release::{
    heightless_tree_bounds, private_payment_journal_snapshot, HeightlessAnchorEvidence,
};

/// Callback fired once per downloaded chunk during sync: `(cumulative_scanned, block_height)`.
pub type ShieldedProgressCallback = Arc<dyn Fn(u64, u64) + Send + Sync>;

/// Callback fired as commitments are committed to the local Merkle tree:
/// `(cumulative_leaves_committed, total_leaves_target)`.
pub type ShieldedTreeProgressCallback = Arc<dyn Fn(u64, u64) + Send + Sync>;

/// Max retries when a concurrent lifecycle change supersedes an in-flight scan.
const MAX_SUPERSEDED_SYNC_RETRIES: usize = 2;

/// Atomically-updated coordinator registration state for all bound wallets.
#[derive(Default)]
struct CoordinatorRegistry {
    accounts: BTreeMap<SubwalletId, AccountViewingKeys>,
    persisters: BTreeMap<WalletId, WalletPersister>,
    hydrated: BTreeSet<WalletId>,
}

impl CoordinatorRegistry {
    fn wallet_accounts(&self, wallet_id: WalletId) -> Vec<SubwalletId> {
        self.accounts
            .keys()
            .filter(|id| id.wallet_id == wallet_id)
            .copied()
            .collect()
    }

    fn wallet_account_indices(&self, wallet_id: WalletId) -> Vec<u32> {
        self.accounts
            .keys()
            .filter(|id| id.wallet_id == wallet_id)
            .map(|id| id.account_index)
            .collect()
    }

    fn has_wallet(&self, wallet_id: WalletId) -> bool {
        self.accounts.keys().any(|id| id.wallet_id == wallet_id)
    }

    fn wallet_fvks(&self, wallet_id: WalletId) -> BTreeMap<u32, [u8; 96]> {
        self.accounts
            .iter()
            .filter(|(id, _)| id.wallet_id == wallet_id)
            .map(|(id, views)| (id.account_index, views.to_fvk_bytes()))
            .collect()
    }

    fn distinct_wallets(&self) -> BTreeSet<WalletId> {
        self.accounts.keys().map(|id| id.wallet_id).collect()
    }
}

/// Network-scoped shielded coordinator. See module docs.
///
/// Lock order: `operation_admission` → `lifecycle` → `sync_pass` → `fan_out` → `store`.
/// `registry` is a pure leaf lock (never held across awaits or other locks).
pub struct NetworkShieldedCoordinator {
    sdk: Arc<Sdk>,
    network: Network,
    db_path: PathBuf,
    store: Arc<RwLock<FileBackedShieldedStore>>,
    anchor_cache: RecordedAnchorCache,
    registry: RwLock<CoordinatorRegistry>,
    last_caught_up_at: StdMutex<Option<Instant>>,
    landed_private_payments: StdMutex<BTreeSet<(WalletId, [u8; 32])>>,
    progress_handler: StdMutex<Option<ShieldedProgressCallback>>,
    tree_progress_handler: StdMutex<Option<ShieldedTreeProgressCallback>>,
    lifecycle: Mutex<()>,
    operation_admission: RwLock<()>,
    clear_admission_held: AtomicBool,
    clear_generation: AtomicU64,
    store_epoch: StoreEpoch,
    sync_pass: Mutex<()>,
    fan_out: Mutex<()>,
    balance_change: BalanceChangeSignal,
}

/// Exclusive hold on one coordinator's operation admission for a Clear.
pub(crate) struct ShieldedClearAdmission<'a> {
    coordinator: &'a NetworkShieldedCoordinator,
    // Declared before the lock guard so the flag resets before admission releases.
    _held: ClearAdmissionMark<'a>,
    _operations: RwLockWriteGuard<'a, ()>,
}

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
    /// Execute the admitted Clear and release admission on return.
    pub(crate) async fn clear(self) -> Result<(), PlatformWalletError> {
        self.coordinator.clear_admitted().await
    }
}

/// Exclusive handle on one wallet's shielded install transaction, holding the
/// coordinator's `lifecycle` mutex for its entire lifetime.
pub(crate) struct ShieldedInstall<'a> {
    coordinator: &'a NetworkShieldedCoordinator,
    wallet_id: WalletId,
    _lifecycle: MutexGuard<'a, ()>,
}

impl ShieldedInstall<'_> {
    pub async fn registration_matches(
        &self,
        account_views: &BTreeMap<u32, AccountViewingKeys>,
    ) -> bool {
        self.coordinator
            .registration_matches_locked(self.wallet_id, account_views)
            .await
    }

    /// First account in `account_views` already registered under a different FVK, if any.
    pub async fn conflicting_account(
        &self,
        account_views: &BTreeMap<u32, AccountViewingKeys>,
    ) -> Option<u32> {
        let registry = self.coordinator.registry.read().await;
        account_views.iter().find_map(|(account, views)| {
            let id = SubwalletId::new(self.wallet_id, *account);
            registry
                .accounts
                .get(&id)
                .filter(|registered| registered.to_fvk_bytes() != views.to_fvk_bytes())
                .map(|_| *account)
        })
    }

    /// Whether a host snapshot taken at `generation` predates a completed Clear.
    pub fn snapshot_predates_clear(&self, generation: u64) -> bool {
        self.coordinator.clear_generation() != generation
    }

    pub async fn register(
        &self,
        account_views: BTreeMap<u32, AccountViewingKeys>,
        persister: WalletPersister,
    ) -> Result<(), PlatformWalletError> {
        self.coordinator
            .register_locked(self.wallet_id, account_views, persister)
            .await
    }

    pub async fn restore(
        &self,
        snapshot: &ShieldedSyncStartState,
    ) -> Result<(), PlatformWalletError> {
        self.coordinator
            .restore_locked(self.wallet_id, snapshot)
            .await
    }

    pub async fn is_hydrated(&self) -> bool {
        self.coordinator.is_hydrated_locked(self.wallet_id).await
    }

    pub async fn mark_hydrated(&self, hydrated: bool) {
        self.coordinator
            .mark_hydrated_locked(self.wallet_id, hydrated)
            .await
    }
}

impl NetworkShieldedCoordinator {
    /// Construct a coordinator owning `store` at `db_path` for `network`.
    pub fn new(
        sdk: Arc<Sdk>,
        network: Network,
        db_path: PathBuf,
        store: FileBackedShieldedStore,
    ) -> Self {
        let anchor_cache = RecordedAnchorCache::new();
        let _ = anchor_cache.for_sdk(&sdk);
        let balance_change = store.balance_change_signal();
        Self {
            sdk,
            network,
            db_path,
            store: Arc::new(RwLock::new(store)),
            anchor_cache,
            registry: RwLock::new(CoordinatorRegistry::default()),
            last_caught_up_at: StdMutex::new(None),
            landed_private_payments: StdMutex::new(BTreeSet::new()),
            progress_handler: StdMutex::new(None),
            tree_progress_handler: StdMutex::new(None),
            lifecycle: Mutex::new(()),
            operation_admission: RwLock::new(()),
            clear_admission_held: AtomicBool::new(false),
            clear_generation: AtomicU64::new(0),
            store_epoch: StoreEpoch::default(),
            sync_pass: Mutex::new(()),
            fan_out: Mutex::new(()),
            balance_change,
        }
    }

    /// Subscribe to the shared balance change signal (lock-free).
    pub(crate) fn subscribe_balance_changes(&self) -> watch::Receiver<u64> {
        self.balance_change.subscribe()
    }

    fn signal_balance_change(&self) {
        raise_balance_change(&self.balance_change);
    }

    /// Snapshot of wallets with at least one registered account.
    pub(crate) async fn registered_wallets(&self) -> BTreeSet<WalletId> {
        self.registry.read().await.distinct_wallets()
    }

    /// Monotonic counter bumped on every Clear attempt to detect stale bind snapshots.
    pub fn clear_generation(&self) -> u64 {
        self.clear_generation.load(AtomicOrdering::Acquire)
    }

    /// Network this coordinator is pinned to.
    pub fn network(&self) -> Network {
        self.network
    }

    /// Refuse a wallet whose network disagrees with this coordinator or its SDK.
    pub(crate) fn ensure_network(
        &self,
        wallet_network: Network,
    ) -> Result<(), PlatformWalletError> {
        if self.network != wallet_network || self.sdk.network != wallet_network {
            return Err(PlatformWalletError::InvalidParameter(format!(
                "the shielded coordinator is for {:?} (its SDK for {:?}), this wallet for {:?}",
                self.network, self.sdk.network, wallet_network
            )));
        }
        Ok(())
    }

    /// Install or remove the per-chunk download progress callback.
    pub fn install_progress_handler(&self, handler: Option<ShieldedProgressCallback>) {
        *lock_unpoisoned(&self.progress_handler) = handler;
    }

    pub(super) fn progress_handler(&self) -> Option<ShieldedProgressCallback> {
        lock_unpoisoned(&self.progress_handler).clone()
    }

    /// Install or remove the per-batch Merkle tree commit progress callback.
    pub fn install_tree_progress_handler(&self, handler: Option<ShieldedTreeProgressCallback>) {
        *lock_unpoisoned(&self.tree_progress_handler) = handler;
    }

    pub(super) fn tree_progress_handler(&self) -> Option<ShieldedTreeProgressCallback> {
        lock_unpoisoned(&self.tree_progress_handler).clone()
    }

    /// On-disk SQLite path this coordinator owns.
    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    /// Non-blocking check for whether the store's private payment journal may
    /// hold records for `wallet_id` (returns `true` if busy or unreadable).
    pub(crate) fn may_journal_private_payments_of(&self, wallet_id: WalletId) -> bool {
        self.store.try_read().map_or(true, |store| {
            store
                .private_payment_journal(wallet_id)
                .map_or(true, |records| !records.is_empty())
        })
    }

    /// Shared commitment-tree and per-subwallet store.
    pub fn store(&self) -> &Arc<RwLock<FileBackedShieldedStore>> {
        &self.store
    }

    /// Shared short-lived cache of Platform's recorded anchor set.
    pub fn anchor_cache(&self) -> &RecordedAnchorCache {
        &self.anchor_cache
    }

    /// Register viewing keys and persister for `wallet_id`. Idempotent; purges
    /// store state only for dropped or re-keyed accounts, refusing changes that
    /// would displace unresolved spend or identity-debit recovery guards.
    pub async fn register_wallet(
        &self,
        wallet_id: WalletId,
        account_views: BTreeMap<u32, AccountViewingKeys>,
        persister: WalletPersister,
    ) -> Result<(), PlatformWalletError> {
        self.begin_install(wallet_id)
            .await
            .register(account_views, persister)
            .await
    }

    /// List active and user-abandoned identity-debit recovery records for `wallet_id`.
    pub async fn identity_debit_recovery_records(
        &self,
        wallet_id: WalletId,
    ) -> Result<Vec<IdentityDebitRecoveryRecord>, PlatformWalletError> {
        let store = self.store.read().await;
        Ok(store
            .pending_redrives_for_wallet(wallet_id)?
            .into_iter()
            .filter(|(_, record)| record.nullifiers.is_empty())
            .map(|(id, record)| {
                let transition =
                    match StateTransition::deserialize_from_bytes_trusted(&record.st_bytes) {
                        Ok(StateTransition::ShieldFromIdentity(t)) => Some(t),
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

    /// Stop automatic retries for an identity debit and mark its row `Unknown`,
    /// retaining the durable audit record until outputs are observed.
    pub async fn abandon_identity_debit(
        &self,
        wallet_id: WalletId,
        account_index: u32,
        activity_id: [u8; 32],
        acknowledge_possible_execution: bool,
    ) -> Result<(), PlatformWalletError> {
        if !acknowledge_possible_execution {
            return Err(PlatformWalletError::InvalidParameter(
                "recovery requires acknowledgement that the original payment may already have executed or could still execute".to_owned(),
            ));
        }
        let _lifecycle = self.lifecycle.lock().await;
        let persister = self
            .registry
            .read()
            .await
            .persisters
            .get(&wallet_id)
            .cloned();
        let id = SubwalletId::new(wallet_id, account_index);
        let mut store = self.store.write().await;
        let mut record = store
            .pending_redrives(id)?
            .into_iter()
            .find(|r| r.activity_id == activity_id && r.nullifiers.is_empty())
            .ok_or_else(|| {
                PlatformWalletError::InvalidParameter(
                    "identity debit recovery record not found for this wallet, account, and activity"
                        .to_owned(),
                )
            })?;
        if !record.identity_user_abandoned {
            record.identity_user_abandoned = true;
            store.arm_redrive(id, record)?;
        }
        if let Some(mut entry) = store.get_activity_by_entry_id(id, &activity_id)? {
            if entry.status != ShieldedActivityStatus::Confirmed {
                entry.status = ShieldedActivityStatus::Unknown;
                store.save_activity(id, &entry)?;
                queue_shielded_changeset(
                    persister.as_ref(),
                    wallet_id,
                    changeset_for_entry(id, entry),
                );
            }
        }
        Ok(())
    }

    /// Open a serialized install transaction for `wallet_id`.
    pub(crate) async fn begin_install(&self, wallet_id: WalletId) -> ShieldedInstall<'_> {
        ShieldedInstall {
            coordinator: self,
            wallet_id,
            _lifecycle: self.lifecycle.lock().await,
        }
    }

    /// Shared admission guard held across shielded bind/spend operations to
    /// exclude concurrent Clear.
    pub(crate) async fn operation_guard(&self) -> RwLockReadGuard<'_, ()> {
        self.operation_admission.read().await
    }

    /// Whether any operation currently holds [`Self::operation_guard`].
    #[cfg(test)]
    pub(crate) fn has_admitted_operation(&self) -> bool {
        self.operation_admission.try_write().is_err()
    }

    /// Non-blocking exclusive Clear admission; fails immediately with
    /// [`PlatformWalletError::ShieldedOperationInProgress`] while any operation
    /// or Clear is admitted.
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

    /// Lock-free check for whether a Clear currently holds admission.
    pub(crate) fn clear_in_progress(&self) -> bool {
        self.clear_admission_held.load(AtomicOrdering::Acquire)
    }

    async fn validate_registration_guards(
        &self,
        wallet_id: WalletId,
        account_views: &BTreeMap<u32, AccountViewingKeys>,
        stale: &[(SubwalletId, AccountViewingKeys)],
        registered_count: usize,
    ) -> Result<(), PlatformWalletError> {
        let keys_required = |account_index, reason: &str| {
            Err(PlatformWalletError::ShieldedRecoveryKeysRequired {
                account_index,
                reason: reason.to_owned(),
            })
        };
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
            let spending =
                store.with_token_pool_conn(|conn| accounts_with_open_spends(conn, wallet_id))?;
            if let Some((id, _)) = stale
                .iter()
                .find(|(id, _)| spending.contains(&id.account_index))
            {
                return keys_required(
                    id.account_index,
                    "an unresolved token pool spend holds its notes, and dropping or \
                     re-keying the account would drop the spend's record; a shielded \
                     sync resolves the spend",
                );
            }
        }
        let is_stale = |target: SubwalletId| stale.iter().any(|(id, _)| *id == target);
        for (id, redrive) in store.pending_redrives_for_wallet(wallet_id)? {
            if redrive.identity_user_abandoned {
                continue;
            }
            if !redrive.nullifiers.is_empty() {
                if is_stale(id) {
                    return keys_required(
                        id.account_index,
                        "an unresolved shielded spend was paid from it, and dropping \
                         or re-keying the account would drop the spend's record; a \
                         shielded sync resolves the spend",
                    );
                }
                if registered_count == 0 && !account_views.contains_key(&id.account_index) {
                    return keys_required(
                        id.account_index,
                        "an unresolved shielded spend was paid from it; bind the \
                         account so a shielded sync can resolve the spend",
                    );
                }
                continue;
            }
            let Some(views) = account_views.get(&id.account_index) else {
                return keys_required(
                    id.account_index,
                    "the account owning an unresolved debit is missing",
                );
            };
            if is_stale(id) {
                return keys_required(
                    id.account_index,
                    "the proposed viewing keys replace those of an unresolved debit",
                );
            }
            if registered_count == 0 {
                identity_redrive_output_cmxs(&redrive, views).map_err(|error| match error {
                    IdentityRecoveryError::Malformed(reason) => {
                        PlatformWalletError::ShieldedRecoveryCorrupted {
                            account_index: Some(id.account_index),
                            reason,
                        }
                    }
                    IdentityRecoveryError::OutputsUnrecoverable => {
                        PlatformWalletError::ShieldedRecoveryKeysRequired {
                            account_index: id.account_index,
                            reason: "these keys cannot recover the original output set; use the original viewing keys, or restore a backup if ciphertext or output metadata is damaged".to_owned(),
                        }
                    }
                })?;
            }
        }
        Ok(())
    }

    async fn register_locked(
        &self,
        wallet_id: WalletId,
        account_views: BTreeMap<u32, AccountViewingKeys>,
        persister: WalletPersister,
    ) -> Result<(), PlatformWalletError> {
        let (stale, registered_count) = {
            let registry = self.registry.read().await;
            let mut count = 0usize;
            let mut stale = Vec::new();
            for (id, views) in registry
                .accounts
                .iter()
                .filter(|(id, _)| id.wallet_id == wallet_id)
            {
                count += 1;
                let changed = account_views
                    .get(&id.account_index)
                    .map(|new_views| new_views.to_fvk_bytes() != views.to_fvk_bytes())
                    .unwrap_or(true);
                if changed {
                    stale.push((*id, views.clone()));
                }
            }
            (stale, count)
        };
        let shape_changed = !stale.is_empty() || registered_count != account_views.len();

        if !stale.is_empty() || registered_count == 0 {
            self.validate_registration_guards(wallet_id, &account_views, &stale, registered_count)
                .await?;
        }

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

        // Update persisters, accounts, and hydration atomically under one write guard.
        {
            let mut registry = self.registry.write().await;
            registry.persisters.insert(wallet_id, persister);
            registry.accounts.retain(|id, _| id.wallet_id != wallet_id);
            for (account_index, views) in account_views {
                registry
                    .accounts
                    .insert(SubwalletId::new(wallet_id, account_index), views);
            }
            if shape_changed {
                registry.hydrated.remove(&wallet_id);
            }
        }
        self.signal_balance_change();

        if !stale.is_empty() {
            let mut store = self.store.write().await;
            let mut purged = Vec::with_capacity(stale.len());
            for (id, _) in stale {
                let holds_a_spend = !rekeyed.contains(&id.account_index)
                    && store
                        .pending_redrives(id)
                        .map(|records| records.iter().any(|r| !r.nullifiers.is_empty()))
                        .unwrap_or(true);
                if holds_a_spend {
                    tracing::warn!(wallet = %hex::encode(id.wallet_id), account = id.account_index, "spend saved record while account was dropped; store state kept");
                    continue;
                }
                let purge = store.purge_subwallet(id);
                if purge.is_ok() || rekeyed.contains(&id.account_index) {
                    purged.push(id);
                }
                if let Err(error) = purge {
                    tracing::warn!(wallet = %hex::encode(id.wallet_id), account = id.account_index, %error, "failed to purge dropped subwallet on re-register");
                }
            }
            self.store_epoch.bump_purged(&mut store, purged);
            self.store_epoch.bump_wallet(&mut store, wallet_id);
        }
        Ok(())
    }

    /// Whether `wallet_id`'s store state has been hydrated from the host snapshot this session.
    pub async fn is_hydrated(&self, wallet_id: WalletId) -> bool {
        self.begin_install(wallet_id).await.is_hydrated().await
    }

    async fn is_hydrated_locked(&self, wallet_id: WalletId) -> bool {
        self.registry.read().await.hydrated.contains(&wallet_id)
    }

    /// Record whether `wallet_id`'s host snapshot hydration succeeded.
    pub async fn mark_hydrated(&self, wallet_id: WalletId, hydrated: bool) {
        self.begin_install(wallet_id)
            .await
            .mark_hydrated(hydrated)
            .await
    }

    async fn mark_hydrated_locked(&self, wallet_id: WalletId, hydrated: bool) {
        {
            let mut registry = self.registry.write().await;
            if hydrated {
                registry.hydrated.insert(wallet_id);
            } else {
                registry.hydrated.remove(&wallet_id);
            }
        }
        self.signal_balance_change();
    }

    /// Whether `wallet_id` is registered with the exact same account indices and FVKs.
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
        let registered = self.registry.read().await.wallet_fvks(wallet_id);
        registered.len() == account_views.len()
            && account_views
                .iter()
                .all(|(account, views)| registered.get(account) == Some(&views.to_fvk_bytes()))
    }

    /// Remove all registered accounts, persister, hydration flag, and per-subwallet
    /// store state for `wallet_id`. Leaves the shared commitment tree intact.
    pub async fn unregister_wallet(&self, wallet_id: WalletId) {
        let _lifecycle = self.lifecycle.lock().await;
        let _fan_out = self.fan_out.lock().await;
        let removed = {
            let mut registry = self.registry.write().await;
            let removed = registry.wallet_accounts(wallet_id);
            registry.accounts.retain(|id, _| id.wallet_id != wallet_id);
            registry.persisters.remove(&wallet_id);
            registry.hydrated.remove(&wallet_id);
            removed
        };
        self.signal_balance_change();
        let mut store = self.store.write().await;
        self.store_epoch.bump_wallet(&mut store, wallet_id);
        self.store_epoch.bump_purged(&mut store, removed);
        if let Err(error) = store.purge_wallet(wallet_id) {
            tracing::warn!(wallet = %hex::encode(wallet_id), %error, "failed to purge wallet store state on unregister");
        }
    }

    /// Verify a token has a shielded pool on Platform and watch it for `wallet_id`.
    pub async fn watch_token_pool(
        &self,
        wallet_id: WalletId,
        data_contract_id: Identifier,
        token_contract_position: TokenContractPosition,
    ) -> Result<ShieldedTokenPoolWatch, PlatformWalletError> {
        self.ensure_registered(wallet_id).await?;
        ensure_token_has_shielded_pool(&self.sdk, data_contract_id, token_contract_position)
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

    /// Record a token pool watch without a network read (after a verified purchase).
    pub(crate) async fn record_token_pool_watch(
        &self,
        wallet_id: WalletId,
        watch: ShieldedTokenPoolWatch,
    ) -> Result<(), PlatformWalletError> {
        let _lifecycle = self.lifecycle.lock().await;
        self.ensure_registered(wallet_id).await?;
        self.store
            .read()
            .await
            .with_token_pool_conn(|conn| insert_watch(conn, wallet_id, &watch))?;
        *lock_unpoisoned(&self.last_caught_up_at) = None;
        Ok(())
    }

    /// Stop watching `token_id`'s shielded pool for `wallet_id`.
    pub async fn unwatch_token_pool(
        &self,
        wallet_id: WalletId,
        token_id: Identifier,
    ) -> Result<(), PlatformWalletError> {
        let _lifecycle = self.lifecycle.lock().await;
        self.store
            .read()
            .await
            .with_token_pool_conn(|conn| remove_watch(conn, wallet_id, token_id))
    }

    /// Local token balances across all watched pools and registered accounts of `wallet_id`.
    pub async fn token_pool_balances(
        &self,
        wallet_id: WalletId,
    ) -> Result<Vec<ShieldedTokenPoolBalance>, PlatformWalletError> {
        let accounts = self.registry.read().await.wallet_account_indices(wallet_id);
        if accounts.is_empty() {
            return Err(PlatformWalletError::ShieldedNotBound);
        }
        self.store.read().await.with_token_pool_conn(|conn| {
            token_pool_balances_for_accounts(conn, wallet_id, &accounts)
        })
    }

    async fn ensure_registered(&self, wallet_id: WalletId) -> Result<(), PlatformWalletError> {
        if self.registry.read().await.has_wallet(wallet_id) {
            Ok(())
        } else {
            Err(PlatformWalletError::ShieldedNotBound)
        }
    }

    /// Snapshot of registered subwallet ids in ascending order.
    pub async fn registered_subwallets(&self) -> Vec<SubwalletId> {
        self.registry
            .read()
            .await
            .accounts
            .keys()
            .copied()
            .collect()
    }

    /// Read a wallet's local balance ledger without networking, keeping
    /// `lifecycle` → `store` lock order without blocking lifecycle ops behind a
    /// contended store writer.
    pub async fn local_balance_snapshot(
        &self,
        wallet_id: WalletId,
    ) -> Result<ShieldedLocalBalanceState, PlatformWalletError> {
        loop {
            let install = self.begin_install(wallet_id).await;
            let (account_ids, hydrated) = {
                let registry = self.registry.read().await;
                (
                    registry.wallet_accounts(wallet_id),
                    registry.hydrated.contains(&wallet_id),
                )
            };
            if account_ids.is_empty() {
                return Ok(ShieldedLocalBalanceState::Unbound);
            }
            let Ok(store) = self.store.try_read() else {
                drop(install);
                drop(self.store.read().await);
                continue;
            };
            let mut accounts = BTreeMap::new();
            for id in account_ids {
                let balance = store.local_account_balance(id)?;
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

    /// Rehydrate per-subwallet store state for `wallet_id` from a host snapshot.
    /// Additive over nullifiers, advance-only over watermarks, and skips entries
    /// whose viewing key does not match the registered key.
    pub async fn restore_for_wallet(
        &self,
        wallet_id: WalletId,
        snapshot: &ShieldedSyncStartState,
    ) -> Result<(), PlatformWalletError> {
        self.begin_install(wallet_id).await.restore(snapshot).await
    }

    async fn restore_locked(
        &self,
        wallet_id: WalletId,
        snapshot: &ShieldedSyncStartState,
    ) -> Result<(), PlatformWalletError> {
        if snapshot.is_empty() {
            return Ok(());
        }
        let registered = self.registry.read().await.wallet_fvks(wallet_id);
        if registered.is_empty() {
            return Ok(());
        }

        let mut store = self.store.write().await;
        for (id, sub) in &snapshot.per_subwallet {
            if id.wallet_id != wallet_id {
                continue;
            }
            let Some(registered_fvk) = registered.get(&id.account_index) else {
                continue;
            };
            if snapshot
                .viewing_keys
                .get(id)
                .is_some_and(|fvk| fvk.as_slice() != registered_fvk.as_slice())
            {
                tracing::warn!(wallet = %hex::encode(id.wallet_id), account = id.account_index, "skipping shielded snapshot restore: viewing key mismatch");
                continue;
            }
            self.store_epoch.bump_wallet(&mut store, wallet_id);
            let known_nullifiers: BTreeSet<[u8; 32]> = store
                .get_all_notes(*id)?
                .into_iter()
                .map(|n| n.nullifier)
                .collect();
            for note in &sub.notes {
                if known_nullifiers.contains(&note.nullifier) {
                    continue;
                }
                store.save_note(*id, note)?;
                if note.is_spent {
                    store.mark_spent(*id, &note.nullifier)?;
                }
            }
            for out in &sub.outgoing_notes {
                store.record_outgoing_note(*id, out)?;
            }
            let abandoned: HashSet<_> = store
                .pending_redrives(*id)?
                .into_iter()
                .filter(|r| r.identity_user_abandoned)
                .map(|r| r.activity_id)
                .collect();
            for entry in &sub.activity {
                let mut entry = entry.clone();
                if abandoned.contains(&entry.id)
                    && entry.status != ShieldedActivityStatus::Confirmed
                {
                    entry.status = ShieldedActivityStatus::Unknown;
                }
                store.save_activity(*id, &entry)?;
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

    /// Wipe commitment tree, per-subwallet store state, registrations, and
    /// cooldown stamp. Fails immediately with `ShieldedOperationInProgress` if
    /// any operation is admitted; preserves registrations if store reset fails.
    pub async fn clear(&self) -> Result<(), PlatformWalletError> {
        self.try_admit_clear()?.clear().await
    }

    async fn clear_admitted(&self) -> Result<(), PlatformWalletError> {
        let _lifecycle = self.lifecycle.lock().await;
        let _pass = self.sync_pass.lock().await;
        let _fan_out = self.fan_out.lock().await;

        let first_err: Option<PlatformWalletError> = {
            let mut store = self.store.write().await;
            self.store_epoch.bump_all(&mut store);
            let fail = PlatformWalletError::ShieldedStoreError;
            let res: Result<(), PlatformWalletError> = (|| {
                store.reset_commitment_tree().map_err(|e| {
                    tracing::warn!(error = %e, "Failed to reset commitment tree on clear");
                    fail(format!("reset_commitment_tree failed: {e}"))
                })?;
                match store.tree_size() {
                    Ok(0) => {}
                    Ok(n) => {
                        tracing::error!(remaining_leaves = n, "tree still populated after reset");
                        return Err(fail(format!(
                            "commitment tree still has {n} leaves after reset"
                        )));
                    }
                    Err(e) => return Err(fail(format!("tree_size check after reset failed: {e}"))),
                }
                store.purge_all_subwallets().map_err(|e| {
                    tracing::warn!(error = %e, "Failed to purge subwallet store state on clear");
                    fail(format!("purge_all_subwallets failed: {e}"))
                })
            })();
            if res.is_err() {
                store.forget_scan_evidence();
            }
            res.err()
        };
        self.registry.write().await.hydrated.clear();
        self.anchor_cache.invalidate();
        self.clear_generation.fetch_add(1, AtomicOrdering::AcqRel);
        self.signal_balance_change();

        if let Some(e) = first_err {
            return Err(e);
        }

        {
            let mut registry = self.registry.write().await;
            registry.accounts.clear();
            registry.persisters.clear();
        }
        self.store_epoch.bump_all(&mut self.store.write().await);
        self.signal_balance_change();
        *lock_unpoisoned(&self.last_caught_up_at) = None;
        Ok(())
    }

    /// Discharge private payment journal records already read back by private sync.
    pub(crate) async fn discharge_read_back_private_payments(&self) {
        let noted: Vec<(WalletId, WalletPersister)> = self
            .registry
            .read()
            .await
            .persisters
            .iter()
            .filter(|(_, p)| p.has_read_back_private_entries())
            .map(|(w, p)| (*w, p.clone()))
            .collect();
        if noted.is_empty() {
            return;
        }
        let mut store = self.store.write().await;
        for (wallet_id, persister) in &noted {
            discharge_wallet_private_payments(&mut *store, persister, *wallet_id);
        }
    }

    /// Run one network-wide shielded sync pass across all registered wallets.
    pub async fn sync(&self, force: bool, cancel: &CancellationToken) -> ShieldedSyncPassSummary {
        if cancel.is_cancelled() {
            tracing::debug!("Coordinator sync cancelled before it started");
            return ShieldedSyncPassSummary::default();
        }

        self.discharge_read_back_private_payments().await;

        if self.within_cooldown(force) {
            return self.cooldown_skip_summary().await;
        }

        let Some(_pass) = cancel.run_until_cancelled(self.sync_pass.lock()).await else {
            tracing::debug!("Coordinator sync cancelled while waiting for the pass in flight");
            return ShieldedSyncPassSummary::default();
        };
        if cancel.is_cancelled() {
            return ShieldedSyncPassSummary::default();
        }
        if self.within_cooldown(force) {
            return self.cooldown_skip_summary().await;
        }

        let mut epoch = self.store_epoch.watch();
        let mut subwallets = self.subwallet_snapshot().await;
        let mut summary = ShieldedSyncPassSummary::default();
        if subwallets.is_empty() {
            summary.sync_unix_seconds = now_secs();
            return summary;
        }

        let stranded_release = cancel
            .run_until_cancelled(prefetch_stranded_release(
                &self.sdk,
                &self.store,
                &self.anchor_cache,
                &subwallets,
            ))
            .await
            .flatten();

        let on_progress = self.progress_handler();
        let on_tree_progress = self.tree_progress_handler();
        let mut superseded_retries = 0;
        let mut notes = loop {
            match sync_notes_across(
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
                Ok(NoteSyncOutcome::Cancelled) => return self.cut_short_pass_summary("cancelled"),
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
                        summary.sync_unix_seconds = now_secs();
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
                redrive_pending_spends(&self.sdk, &self.store, *id, &recorded, cancel).await;
            }
            if !cancel.is_cancelled() {
                let evidence = PrunedAnchorEvidence {
                    recorded: &recorded,
                    height: recorded_height,
                    scan_covered_height: notes.covered_height,
                    heightless: heightless.as_ref(),
                };
                let persisters = self.persisters_snapshot().await;
                release_stranded_spends(&self.store, &persisters, stale, evidence).await;
                discharge_expired_private_payments_in_store(
                    &self.sdk,
                    &self.store,
                    &persisters,
                    &self.landed_private_payments,
                    &journal,
                    evidence,
                )
                .await;
            }
        }

        let token_pool_activity = if cancel.is_cancelled() {
            false
        } else {
            let token_pools = sync_token_pools(&*self.sdk, &self.store, &subwallets, cancel).await;
            cancel
                .run_until_cancelled(settle_identity_signed_token_spends(&self.sdk, &self.store))
                .await;
            let persisters = self.persisters_snapshot().await;
            release_orphaned_token_reservations(
                &self.store,
                &persisters,
                &subwallets,
                &token_pools.completed,
                notes.covered_height,
            )
            .await;
            token_pools.new_notes > 0
                || token_pools.newly_spent > 0
                || !token_pools.failed.is_empty()
        };

        let balances_per_sub = match balances_across(&self.store, &subwallets).await {
            Ok(r) => r,
            Err(e) => return self.fail_all_wallets(&subwallets, &e),
        };

        if let Err(e) =
            derive_activity_into_changeset(&self.store, &subwallets, &mut notes.changeset).await
        {
            tracing::warn!(error = %e, "Shielded activity derivation failed; skipping this pass");
        }

        let wallet_ids: HashSet<WalletId> = subwallets.iter().map(|(id, _)| id.wallet_id).collect();
        for wallet_id in wallet_ids {
            if cancel.is_cancelled() {
                break;
            }
            redrive_pending_identity_shields(&self.sdk, &self.store, wallet_id, cancel).await;
        }

        let changeset = std::mem::take(&mut notes.changeset);
        self.queue_pass_changeset(&epoch, changeset).await;

        let any_activity = notes.total_scanned > 0
            || newly_spent_per_sub.values().any(|&n| n > 0)
            || token_pool_activity;
        {
            let mut guard = lock_unpoisoned(&self.last_caught_up_at);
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
        summary.sync_unix_seconds = now_secs();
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
        let persisters = self.persisters_snapshot().await;
        Self::deliver(&persisters, changeset);
        if delivered_unspent.is_empty() {
            return;
        }
        let mut correction = ShieldedChangeSet::default();
        {
            let store = self.store.read().await;
            for (id, nullifier) in delivered_unspent {
                let spent = store.is_note_spent(id, &nullifier).unwrap_or_else(|error| {
                    tracing::warn!(wallet = %hex::encode(id.wallet_id), account = id.account_index, %error, "could not re-check synced note spent flag");
                    false
                });
                if !spent {
                    continue;
                }
                match store.get_note(id, &nullifier) {
                    Ok(Some(note)) => correction.record_note(id, note),
                    Ok(None) => {}
                    Err(error) => {
                        tracing::warn!(wallet = %hex::encode(id.wallet_id), account = id.account_index, %error, "could not read synced note to save spent")
                    }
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
                tracing::warn!(wallet = %hex::encode(wallet_id), "shielded sync changeset dropped: no persister");
                continue;
            };
            let full = PlatformWalletChangeSet {
                shielded: Some(cs),
                ..Default::default()
            };
            if let Err(error) = persister.store(full) {
                tracing::warn!(wallet = %hex::encode(wallet_id), %error, "failed to queue shielded changeset");
            }
        }
    }

    fn cut_short_pass_summary(&self, reason: &'static str) -> ShieldedSyncPassSummary {
        *lock_unpoisoned(&self.last_caught_up_at) = None;
        tracing::debug!(reason, "Coordinator sync cut short; scan published nothing");
        ShieldedSyncPassSummary::default()
    }

    fn within_cooldown(&self, force: bool) -> bool {
        if force {
            return false;
        }
        let remaining = (*lock_unpoisoned(&self.last_caught_up_at))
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
        self.registry
            .read()
            .await
            .accounts
            .iter()
            .map(|(id, v)| (*id, v.clone()))
            .collect()
    }

    async fn persisters_snapshot(&self) -> BTreeMap<WalletId, WalletPersister> {
        self.registry.read().await.persisters.clone()
    }

    fn fail_all_wallets(
        &self,
        subwallets: &[(SubwalletId, AccountViewingKeys)],
        error: &PlatformWalletError,
    ) -> ShieldedSyncPassSummary {
        let wallet_ids: BTreeSet<WalletId> =
            subwallets.iter().map(|(id, _)| id.wallet_id).collect();
        let mut summary = ShieldedSyncPassSummary::default();
        for wallet_id in wallet_ids {
            tracing::warn!(wallet = %hex::encode(wallet_id), %error, "network-wide shielded sync failed");
            summary
                .wallet_results
                .insert(wallet_id, WalletShieldedOutcome::Err(error.to_string()));
        }
        summary.sync_unix_seconds = now_secs();
        summary
    }

    /// Discharge private payment journal records proven expired by `evidence`.
    #[cfg(test)]
    pub(crate) async fn discharge_expired_private_payments(
        &self,
        journal: &[(WalletId, PrivatePaymentRecord)],
        evidence: PrunedAnchorEvidence<'_>,
    ) {
        let persisters = self.persisters_snapshot().await;
        discharge_expired_private_payments_in_store(
            &self.sdk,
            &self.store,
            &persisters,
            &self.landed_private_payments,
            journal,
            evidence,
        )
        .await;
    }

    async fn cooldown_skip_summary(&self) -> ShieldedSyncPassSummary {
        let registered_wallet_ids = self.registered_wallets().await;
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
        summary.sync_unix_seconds = now_secs();
        summary
    }
}

fn by_account<T: Copy>(map: &BTreeMap<SubwalletId, T>, wallet_id: WalletId) -> BTreeMap<u32, T> {
    map.iter()
        .filter(|(id, _)| id.wallet_id == wallet_id)
        .map(|(id, &v)| (id.account_index, v))
        .collect()
}

fn build_per_wallet_summary(
    subwallets: &[(SubwalletId, AccountViewingKeys)],
    notes: &MultiSyncNotesResult,
    newly_spent_per_sub: &BTreeMap<SubwalletId, usize>,
    balances_per_sub: &BTreeMap<SubwalletId, u64>,
) -> ShieldedSyncPassSummary {
    let wallet_ids: BTreeSet<WalletId> = subwallets.iter().map(|(id, _)| id.wallet_id).collect();
    let mut summary = ShieldedSyncPassSummary::default();
    for wallet_id in wallet_ids {
        summary.wallet_results.insert(
            wallet_id,
            WalletShieldedOutcome::Ok(ShieldedSyncSummary {
                notes_result: SyncNotesResult {
                    new_notes_per_account: by_account(&notes.per_subwallet_new_notes, wallet_id),
                    total_scanned: notes.total_scanned,
                },
                newly_spent_per_account: by_account(newly_spent_per_sub, wallet_id),
                balances: by_account(balances_per_sub, wallet_id),
                is_cooldown_skip: false,
            }),
        );
    }
    summary
}

#[cfg(test)]
mod tests {
    use std::pin::pin;
    use std::slice::from_ref;
    use std::task::Poll;
    use std::time::Duration;

    use dash_sdk::platform::shielded::{
        notes_sync::types::{DecryptedNote, ShieldedChunkBatch},
        try_decrypt_note,
    };
    use dash_sdk::query_types::{
        NoParamQuery, ShieldedAnchors, ShieldedEncryptedNote, ShieldedEncryptedNotes,
        ShieldedEncryptedNotesQuery,
    };
    use dpp::address_funds::OrchardAddress;
    use dpp::data_contract::{
        associated_token::token_configuration::{
            v0::TokenConfigurationV0, v1::TokenConfigurationV1,
        },
        config::DataContractConfig,
        v1::DataContractV1,
        DataContract, TokenConfiguration,
    };
    use dpp::platform_value::BinaryData;
    use dpp::serialization::PlatformSerializable;
    use dpp::shielded::{
        builder::{
            build_private_document_create_from_shielded_pool_transition as build_priv_doc,
            build_token_purchase_from_shielded_pool_transition as build_tok_buy, ShieldedFeePayer,
            SpendableNote,
        },
        compute_private_document_create_from_shielded_pool_fee as priv_doc_fee, SerializedAction,
    };
    use dpp::state_transition::{
        shield_from_identity_transition::v0::ShieldFromIdentityTransitionV0,
        shielded_transfer_transition::v0::ShieldedTransferTransitionV0,
        token_purchase_from_shielded_pool_transition::accessors::TokenPurchaseFromShieldedPoolTransitionAccessorsV0,
    };
    use dpp::version::PlatformVersion;
    use grovedb_commitment_tree::{
        Anchor, DashMemo, Domain, ExtractedNoteCommitment, MerklePath, Note, NoteValue, Nullifier,
        OrchardDomain, OrchardNoteEncryption, RandomSeed, Rho, ValueCommitTrapdoor,
        ValueCommitment,
    };
    use rand::{rngs::OsRng, RngCore};
    use rusqlite::{params, Connection};
    use tempfile::TempDir;

    use super::*;
    use crate::changeset::ShieldedSubwalletStartState;
    use crate::error::PlatformWalletError as E;
    use crate::wallet::persister::NoPlatformPersistence;
    use crate::wallet::shielded::{
        activity::{
            compute_activity_id, ShieldedActivityEntry, ShieldedActivityKind as K,
            ShieldedActivityStatus as St, ShieldedDirection as Dir,
        },
        file_store::FileShieldedStoreError,
        keys::OrchardKeySet,
        note_selection::compute_token_purchase_from_pool_fee as tok_buy_fee,
        operations::{
            mark_notes_spent, record_pending_private_document_create as rec_priv_doc,
            record_pending_token_purchase as rec_tok_buy, settle_affected_state_spend,
            shielded_actions, PrivateDocumentPurpose,
        },
        prover::CachedOrchardProver,
        store::{IdentityDebitRecoveryStatus as RecSt, PendingRedrive, ShieldedNote},
        sync::sync_notes_from_stream,
        test_kit::{
            activity, note, redrive, GatedPersister, RecordingPersister, TestShieldedEnv, TEST_SEED,
        },
        token_pool::{insert_note_for_test, raise_sweep_height, watches, TokenPoolNote},
    };

    const NF_IN: [u8; 32] = [0xA1; 32];
    const CMX_CHG: [u8; 32] = [0xC1; 32];

    struct TpFx {
        env: TestShieldedEnv,
        tok: Identifier,
        fee_nf: [u8; 32],
        anc: [u8; 32],
        row: ShieldedActivityEntry,
    }

    impl NetworkShieldedCoordinator {
        async fn w_store<T>(&self, f: impl FnOnce(&mut FileBackedShieldedStore) -> T) -> T {
            f(&mut *self.store.write().await)
        }
        async fn r_store<T>(&self, f: impl FnOnce(&FileBackedShieldedStore) -> T) -> T {
            f(&*self.store.read().await)
        }
        async fn tree_sz(&self) -> u64 {
            self.r_store(|s| s.tree_size().unwrap()).await
        }
        async fn reg_seeds(&self, w: WalletId, spec: &[(u32, u8)]) -> Result<(), E> {
            let map = spec.iter().map(|&(a, s)| (a, views_for(s, a))).collect();
            let p = WalletPersister::new(w, Arc::new(NoPlatformPersistence));
            self.register_wallet(w, map, p).await
        }
        async fn reg_rec(&self, w: WalletId, accs: &[u32]) -> Arc<RecordingPersister> {
            let rec = Arc::new(RecordingPersister::new());
            let map = accs.iter().map(|&a| (a, views_for(0x42, a))).collect();
            self.register_wallet(w, map, WalletPersister::new(w, rec.clone()))
                .await
                .unwrap();
            rec
        }
        async fn redrives(&self, id: SubwalletId) -> Vec<PendingRedrive> {
            self.store.read().await.pending_redrives(id).unwrap()
        }
        async fn wm(&self, id: SubwalletId) -> u64 {
            self.store.read().await.last_synced_note_index(id).unwrap()
        }
        async fn notes(&self, id: SubwalletId) -> Vec<ShieldedNote> {
            self.store.read().await.get_all_notes(id).unwrap()
        }
        async fn status(&self, id: SubwalletId, eid: &[u8; 32]) -> St {
            let s = self.store.read().await;
            s.get_activity_by_entry_id(id, eid).unwrap().unwrap().status
        }
        async fn derive(&self, id: SubwalletId, v: AccountViewingKeys) {
            let mut cs = ShieldedChangeSet::default();
            derive_activity_into_changeset(&self.store, &[(id, v)], &mut cs)
                .await
                .unwrap();
        }
        async fn with_tp<T>(&self, f: impl FnOnce(&mut Connection) -> Result<T, E>) -> T {
            self.store.read().await.with_token_pool_conn(f).unwrap()
        }
        async fn sweep(&self, scanned: &[Identifier], from: Option<u64>) {
            let (subs, ps) = (
                self.subwallet_snapshot().await,
                self.persisters_snapshot().await,
            );
            let set: BTreeSet<_> = scanned.iter().copied().collect();
            release_orphaned_token_reservations(&self.store, &ps, &subs, &set, from).await;
        }
        async fn release_at_10(&self, id: SubwalletId, nf: [u8; 32], anc: [u8; 32], act: [u8; 32]) {
            let (ps, rec) = (self.persisters_snapshot().await, HashSet::new());
            let ev = PrunedAnchorEvidence {
                recorded: &rec,
                height: 10,
                scan_covered_height: Some(10),
                heightless: None,
            };
            let snap = vec![(id, (nf, anc, Some(act), Some(10)))];
            release_stranded_spends(&self.store, &ps, snap, ev).await;
        }
        async fn holds(&self) -> i64 {
            let q = "SELECT COUNT(*) FROM shielded_token_pool_notes WHERE reserved_by IS NOT NULL";
            self.with_tp(|c| Ok(c.query_row(q, [], |r| r.get(0)).unwrap()))
                .await
        }
        async fn save_outs(
            &self,
            e: &TestShieldedEnv,
            outs: &[(SerializedAction, Note)],
            nfs: &[[u8; 32]],
        ) {
            let mut s = self.store.write().await;
            for (pos, (a, n)) in (1u64..).zip(outs) {
                let nf = n.nullifier(&e.keys.full_viewing_key).to_bytes();
                let mut r = tnote(nf, pos, false);
                (r.cmx, r.block_height, r.value) = (a.cmx, 200, n.value().inner());
                s.save_note(e.subwallet_id, &r).unwrap();
            }
            for nf in nfs {
                s.mark_spent(e.subwallet_id, nf).unwrap();
            }
        }
        async fn mint(
            &self,
            e: &TestShieldedEnv,
            val: u64,
        ) -> (Note, ShieldedNote, MerklePath, Anchor) {
            let (rho, rseed) = random_rho_rseed();
            let v = NoteValue::from_raw(val);
            let n = Note::from_parts(e.keys.default_address, v, rho, rseed)
                .into_option()
                .unwrap();
            let cmx = ExtractedNoteCommitment::from(n.commitment());
            let mut row = tnote(n.nullifier(&e.keys.full_viewing_key).to_bytes(), 0, false);
            (row.cmx, row.value) = (cmx.to_bytes(), val);
            let path = {
                let mut s = self.store.write().await;
                s.append_commitment(&cmx.to_bytes(), true).unwrap();
                s.checkpoint_tree(1).unwrap();
                s.save_note(e.subwallet_id, &row).unwrap();
                s.witness(0).unwrap().unwrap()
            };
            let anchor = path.root(cmx);
            (n, row, path, anchor)
        }
    }

    async fn new_env() -> TestShieldedEnv {
        env_with(Arc::new(Sdk::new_mock())).await
    }
    async fn env_with(sdk: Arc<Sdk>) -> TestShieldedEnv {
        let env = TestShieldedEnv::with_sdk(sdk, Network::Testnet, &TEST_SEED);
        env.coordinator
            .reg_seeds(env.wallet_id, &[(0, 0x42)])
            .await
            .unwrap();
        env
    }
    fn reopen_env(env: TestShieldedEnv) -> (NetworkShieldedCoordinator, TempDir, PathBuf) {
        let (path, dir) = (env.db_path.clone(), env.dir);
        drop(env.coordinator);
        let s = FileBackedShieldedStore::open_path(&path, 100).unwrap();
        let sdk = Arc::new(Sdk::new_mock());
        let c = NetworkShieldedCoordinator::new(sdk, Network::Testnet, path.clone(), s);
        (c, dir, path)
    }
    fn views_for(seed: u8, acc: u32) -> AccountViewingKeys {
        OrchardKeySet::from_seed(&[seed; 64], Network::Testnet, acc)
            .unwrap()
            .viewing_keys()
    }
    fn tnote(nf: [u8; 32], pos: u64, spent: bool) -> ShieldedNote {
        let mut n = note(pos, 1_000, 0x2A);
        (n.cmx, n.nullifier, n.is_spent) = ([0x2A; 32], nf, spent);
        n
    }
    fn cmx_note(pos: u64, cmx: [u8; 32]) -> ShieldedNote {
        let mut n = tnote([pos as u8; 32], pos, false);
        n.cmx = cmx;
        n
    }
    fn wire(nf: [u8; 32], cmx: [u8; 32]) -> ShieldedEncryptedNote {
        ShieldedEncryptedNote {
            cmx: cmx.to_vec(),
            nullifier: nf.to_vec(),
            cv_net: vec![],
            encrypted_note: vec![],
        }
    }
    fn rounds(rec: &RecordingPersister) -> Vec<ShieldedChangeSet> {
        rec.stored()
            .into_iter()
            .map(|(_, cs)| cs.shielded.unwrap_or_default())
            .collect()
    }
    fn snap_sub(id: SubwalletId, sub: ShieldedSubwalletStartState) -> ShieldedSyncStartState {
        let mut s = ShieldedSyncStartState::default();
        s.per_subwallet.insert(id, sub);
        s
    }
    fn snap_at(id: SubwalletId, idx: u64) -> ShieldedSyncStartState {
        let mut sub = ShieldedSubwalletStartState::default();
        (sub.has_sync_state, sub.last_synced_index) = (true, idx);
        snap_sub(id, sub)
    }
    fn arm_spend(
        s: &mut FileBackedShieldedStore,
        id: SubwalletId,
        sp: ([u8; 32], [u8; 32], [u8; 32], u64),
        st: Vec<u8>,
    ) {
        let (nf, anc, act, h) = sp;
        s.mark_pending(id, &nf).unwrap();
        s.set_pending_spend(id, &nf, anc, act, Some(h)).unwrap();
        let mut r = redrive(act, anc, vec![nf], st);
        r.anchor_height = Some(h);
        s.arm_redrive(id, r).unwrap();
    }
    fn sample<T>(mut f: impl FnMut([u8; 32]) -> Option<T>) -> T {
        let mut b = [0u8; 32];
        loop {
            OsRng.fill_bytes(&mut b);
            if let Some(v) = f(b) {
                return v;
            }
        }
    }
    fn random_rho_rseed() -> (Rho, RandomSeed) {
        let rho = sample(|b| Rho::from_bytes(&b).into_option());
        (
            rho,
            sample(|b| RandomSeed::from_bytes(b, &rho).into_option()),
        )
    }
    fn decrypt_acts(
        v: &AccountViewingKeys,
        acts: &[SerializedAction],
    ) -> Vec<(SerializedAction, Note)> {
        acts.iter()
            .filter_map(|a| {
                let mut w = wire(a.nullifier, a.cmx);
                (w.cv_net, w.encrypted_note) = (a.cv_net.to_vec(), a.encrypted_note.clone());
                try_decrypt_note(&v.prepared_ivk, &w).map(|(n, _)| (a.clone(), n))
            })
            .collect()
    }
    fn enc_id_act(k: &AccountViewingKeys) -> SerializedAction {
        let (nf, rho) = sample(|b| {
            Nullifier::from_bytes(&b)
                .into_option()
                .zip(Rho::from_bytes(&b).into_option())
        });
        let rseed = sample(|b| RandomSeed::from_bytes(b, &rho).into_option());
        let val = NoteValue::from_raw(1_000);
        let n = Note::from_parts(k.default_address, val, rho, rseed)
            .into_option()
            .unwrap();
        let cmx = ExtractedNoteCommitment::from(n.commitment());
        let rcv = sample(|b| ValueCommitTrapdoor::from_bytes(b).into_option());
        let cv = ValueCommitment::derive(val - NoteValue::from_raw(0), rcv);
        let ne = OrchardNoteEncryption::<DashMemo>::new(
            Some(k.outgoing_viewing_key.clone()),
            n,
            [0; 36],
        );
        let mut enc = Vec::with_capacity(216);
        enc.extend_from_slice(&OrchardDomain::<DashMemo>::epk_bytes(ne.epk()).0);
        enc.extend_from_slice(ne.encrypt_note_plaintext().as_ref());
        enc.extend_from_slice(&ne.encrypt_outgoing_plaintext(&cv, &cmx, &mut OsRng));
        assert_eq!(enc.len(), 216);
        SerializedAction {
            cmx: cmx.to_bytes(),
            nullifier: nf.to_bytes(),
            cv_net: cv.to_bytes(),
            rk: [0; 32],
            spend_auth_sig: [0; 64],
            encrypted_note: enc,
        }
    }
    fn id_guard(k: &AccountViewingKeys) -> (PendingRedrive, Vec<[u8; 32]>) {
        let actions = vec![enc_id_act(k), enc_id_act(k)];
        let cmxs: Vec<_> = actions.iter().map(|a| a.cmx).collect();
        let st: StateTransition = ShieldFromIdentityTransitionV0 {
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
        let bytes = st.serialize_to_bytes().unwrap();
        let mut g = redrive(compute_activity_id(&cmxs), [1; 32], vec![], bytes);
        g.identity_nonce_finalized = true;
        (g, cmxs)
    }
    fn purchase_row(spent: [u8; 32], chg: [u8; 32]) -> ShieldedActivityEntry {
        let id = compute_activity_id(&[chg]);
        let mut e = activity(id, Dir::Out, K::TokenPurchase, 1_000, St::Pending);
        (e.fee, e.counterparty, e.created_at_ms) = (Some(100), Some(vec![0x44; 32]), 1);
        (e.note_cmxs, e.spent_nullifiers) = (vec![chg], vec![spent]);
        e
    }
    fn seed_tp_scan(cn: &mut Connection, tok: Identifier, h: i64, ver: u32) {
        let sql = "INSERT INTO shielded_token_pool_scans (token_id, pool_note_count, \
                   scanned_height, scanned_protocol_version) VALUES (?1, 1, ?2, ?3) \
                   ON CONFLICT(token_id) DO UPDATE SET scanned_height = excluded.scanned_height, \
                   scanned_protocol_version = excluded.scanned_protocol_version";
        cn.execute(sql, params![tok.as_slice(), h, ver]).unwrap();
    }
    fn seed_tp_note(
        cn: &mut Connection,
        id: SubwalletId,
        tok: Identifier,
        p: u8,
        spent: bool,
        res: Option<[u8; 32]>,
    ) {
        let n = TokenPoolNote {
            id,
            token_id: tok,
            position: u64::from(p),
            cmx: [1 + p; 32],
            nullifier: [2 + p; 32],
            value: 5,
            note_data: vec![0; 115],
            block_height: 1,
            is_spent: spent,
            reserved_by: res,
        };
        insert_note_for_test(cn, &n).unwrap();
    }
    async fn setup_tp(kind: K, n: u8, spent: u8, ver: u32, bound: bool, arm: bool) -> TpFx {
        let sdk = Sdk::new_mock();
        sdk.mock_verified_protocol_version(15).unwrap();
        let env = env_with(Arc::new(sdk)).await;
        let tok = ShieldedTokenPoolWatch {
            token_id: Identifier::from([0x77; 32]),
            data_contract_id: Identifier::from([0x66; 32]),
            token_contract_position: 0,
        };
        let (id, fee_nf, anc) = (env.subwallet_id, [0xF1; 32], [0xF2; 32]);
        let mut row = purchase_row(fee_nf, [0xF3; 32]);
        row.kind = kind;
        {
            let mut s = env.coordinator.store().write().await;
            s.save_note(id, &tnote(fee_nf, 0, false)).unwrap();
            s.save_activity(id, &row).unwrap();
            s.with_token_pool_conn(|cn| {
                insert_watch(cn, id.wallet_id, &tok)?;
                seed_tp_scan(cn, tok.token_id, 10, ver);
                for p in 0..n {
                    seed_tp_note(cn, id, tok.token_id, p, p < spent, Some(row.id));
                }
                let q = "UPDATE shielded_token_pool_notes SET signed_bound = ?1";
                cn.execute(q, params![bound]).unwrap();
                Ok(())
            })
            .unwrap();
            if arm {
                arm_spend(&mut s, id, (fee_nf, anc, row.id, 10), vec![0]);
            }
        }
        TpFx {
            env,
            tok: tok.token_id,
            fee_nf,
            anc,
            row,
        }
    }
    fn chunk_count(sdk: &Sdk) -> u32 {
        2048 * u32::from(
            sdk.version()
                .drive_abci
                .query
                .shielded_queries
                .max_query_chunks,
        )
    }
    async fn mock_chunks(
        sdk: &mut Sdk,
        total: u64,
        mut f: impl FnMut(u64) -> Vec<ShieldedEncryptedNote>,
    ) {
        let count = chunk_count(sdk);
        for ch in 0..16u64 {
            let q = ShieldedEncryptedNotesQuery {
                start_index: u64::from(count) * ch,
                count,
            };
            let r = ShieldedEncryptedNotes {
                notes: f(ch),
                total_count: total,
            };
            sdk.mock().expect_fetch(q, Some(r)).await.unwrap();
        }
    }

    // ── Identity debit recovery & corruption ──────────────────────

    #[tokio::test]
    async fn should_require_scoped_acknowledgement_and_preserve_unknown_recovery_across_restart() {
        let env = new_env().await;
        let (c, w, id) = (&env.coordinator, env.wallet_id, env.subwallet_id);
        let v = env.keys.viewing_keys();
        let (mut guard, cmxs) = id_guard(&v);
        guard.identity_nonce_finalized = false;
        let kind = K::ShieldFromIdentity {
            identity_id: [0x42; 32],
        };
        let mut entry = activity(guard.activity_id, Dir::In, kind, 2_000, St::Pending);
        (entry.created_at_ms, entry.note_cmxs) = (1, cmxs.clone());
        {
            let mut s = c.store().write().await;
            s.arm_redrive(id, guard.clone()).unwrap();
            s.save_activity(id, &entry).unwrap();
        }
        let ls = c.identity_debit_recovery_records(w).await.unwrap();
        assert!(ls.len() == 1 && ls[0].identity_id == Some([0x42; 32]) && ls[0].nonce == Some(7));
        assert!(ls[0].amount == Some(2_000) && ls[0].status == RecSt::Retrying);

        let bad = [
            (w, 0, guard.activity_id, false),
            ([0x99; 32], 0, guard.activity_id, true),
            (w, 1, guard.activity_id, true),
            (w, 0, [0x99; 32], true),
        ];
        for (ww, acc, act, ack) in bad {
            let r = c.abandon_identity_debit(ww, acc, act, ack).await;
            assert!(matches!(r, Err(E::InvalidParameter(_))));
            assert_eq!(c.redrives(id).await, vec![guard.clone()]);
        }
        for _ in 0..2 {
            c.abandon_identity_debit(w, 0, guard.activity_id, true)
                .await
                .unwrap();
        }
        let arch = c.redrives(id).await.remove(0);
        assert!(arch.identity_user_abandoned && !arch.identity_nonce_finalized);
        assert!(arch.st_bytes == guard.st_bytes && c.status(id, &entry.id).await == St::Unknown);
        c.reg_seeds(w, &[]).await.unwrap();
        assert_eq!(c.redrives(id).await, vec![arch]);

        let (c, _dir, _) = reopen_env(env);
        assert_eq!(
            c.identity_debit_recovery_records(w).await.unwrap()[0].status,
            RecSt::Unknown
        );
        c.reg_seeds(w, &[(0, 0x42)]).await.unwrap();
        let mut sub = ShieldedSubwalletStartState::default();
        sub.activity.push(entry.clone());
        c.restore_for_wallet(w, &snap_sub(id, sub)).await.unwrap();
        assert_eq!(c.status(id, &entry.id).await, St::Unknown);
        {
            let mut s = c.store().write().await;
            for (p, cmx) in cmxs.into_iter().enumerate() {
                s.save_note(id, &cmx_note(p as u64, cmx)).unwrap();
            }
        }
        c.derive(id, v).await;
        assert!(c
            .identity_debit_recovery_records(w)
            .await
            .unwrap()
            .is_empty());
        assert_eq!(c.status(id, &entry.id).await, St::Confirmed);
    }

    #[tokio::test]
    async fn should_handle_corrupted_and_unobservable_identity_debit_recovery_after_restart() {
        let arm_env = |edit: fn(&mut PendingRedrive)| async move {
            let env = new_env().await;
            let (mut g, _) = id_guard(&env.keys.viewing_keys());
            edit(&mut g);
            env.coordinator
                .w_store(|s| s.arm_redrive(env.subwallet_id, g.clone()).unwrap())
                .await;
            (env, g)
        };

        // 1. Disguised as note spend by damaged metadata.
        let (env, g1) = arm_env(|g| g.identity_nonce_finalized = false).await;
        let (p1, _d1) = (env.db_path.clone(), env.dir);
        drop(env.coordinator);
        let conn = Connection::open(&p1).unwrap();
        let upd = "UPDATE shielded_pending_spends SET nullifiers = zeroblob(32)";
        conn.execute(upd, []).unwrap();
        let open = FileBackedShieldedStore::open_path(&p1, 100);
        assert!(matches!(
            open,
            Err(FileShieldedStoreError::RecoveryCorrupted {
                account_index: Some(0),
                ..
            })
        ));
        let sel = "SELECT st_bytes FROM shielded_pending_spends";
        let st: Vec<u8> = conn.query_row(sel, [], |r| r.get(0)).unwrap();
        assert_eq!(st, g1.st_bytes);

        // 2. Damaged signed st_bytes; trigger preserves guard; abandon persists Unknown.
        let (env, g2) = arm_env(|g| g.st_bytes = vec![0xff; 5]).await;
        let (w, id) = (env.wallet_id, env.subwallet_id);
        let (c, _d2, p2) = reopen_env(env);
        let err = c.reg_seeds(w, &[(0, 0x42)]).await;
        assert!(matches!(
            err,
            Err(E::ShieldedRecoveryCorrupted {
                account_index: Some(0),
                ..
            })
        ));
        let recs = c.identity_debit_recovery_records(w).await.unwrap();
        assert!(recs[0].identity_id.is_none() && recs[0].activity_id == g2.activity_id);
        let conn = Connection::open(&p2).unwrap();
        let trg = "CREATE TRIGGER rej BEFORE INSERT ON shielded_pending_spends \
                   BEGIN SELECT RAISE(FAIL, 'x'); END;";
        conn.execute_batch(trg).unwrap();
        assert!(c
            .abandon_identity_debit(w, 0, g2.activity_id, true)
            .await
            .is_err());
        assert_eq!(c.redrives(id).await, vec![g2.clone()]);
        conn.execute_batch("DROP TRIGGER rej;").unwrap();
        c.abandon_identity_debit(w, 0, g2.activity_id, true)
            .await
            .unwrap();
        assert_eq!(
            c.identity_debit_recovery_records(w).await.unwrap()[0].status,
            RecSt::Unknown
        );
        drop((conn, c));
        let s = FileBackedShieldedStore::open_path(&p2, 100).unwrap();
        let arch = s.pending_redrives(id).unwrap().remove(0);
        assert!(arch.identity_user_abandoned && arch.st_bytes == g2.st_bytes);

        // 3. Wrong keys rejected; corrupt activity_id fails; right keys succeed.
        let (env, g3) = arm_env(|_| {}).await;
        let (w, id, keys) = (env.wallet_id, env.subwallet_id, env.keys.viewing_keys());
        let (c, _d3, _) = reopen_env(env);
        let res = c.reg_seeds(w, &[(0, 0x99)]).await;
        assert!(matches!(
            res,
            Err(E::ShieldedRecoveryKeysRequired {
                account_index: 0,
                ..
            })
        ));
        assert!(
            c.registered_subwallets().await.is_empty() && c.redrives(id).await == vec![g3.clone()]
        );
        let bad = PendingRedrive {
            activity_id: [0; 32],
            ..g3
        };
        assert!(identity_redrive_output_cmxs(&bad, &keys).is_err());
        c.reg_seeds(w, &[(0, 0x42)]).await.unwrap();
        assert_eq!(c.registered_subwallets().await, vec![id]);
    }

    #[tokio::test]
    async fn should_reconcile_identity_debit_outputs_without_live_activity_in_merged_scan() {
        let env = new_env().await;
        let (c, id, v) = (&env.coordinator, env.subwallet_id, env.keys.viewing_keys());
        let (guard, cmxs) = id_guard(&v);
        {
            let mut s = c.store().write().await;
            s.arm_redrive(id, guard.clone()).unwrap();
            s.save_note(id, &cmx_note(0, enc_id_act(&v).cmx)).unwrap();
            s.save_note(id, &cmx_note(1, cmxs[0])).unwrap();
        }
        c.derive(id, v.clone()).await;
        {
            let mut s = c.store().write().await;
            assert_eq!(s.pending_redrives(id).unwrap(), vec![guard.clone()]);
            let rows = s.get_activity(id, 0, usize::MAX).unwrap();
            assert!(rows.len() == 1 && rows[0].id != guard.activity_id);
            s.save_note(id, &cmx_note(2, cmxs[1])).unwrap();
        }
        for _ in 0..2 {
            c.derive(id, v.clone()).await;
            assert!(c.redrives(id).await.is_empty());
        }
        let (c, _dir, _) = reopen_env(env);
        assert!(c.redrives(id).await.is_empty());
    }

    // ── Activity confirmation & built-transition round trips ──────

    #[tokio::test]
    async fn should_confirm_pending_spend_only_once_its_change_is_scanned() {
        let env = new_env().await;
        let (c, id, v) = (&env.coordinator, env.subwallet_id, env.keys.viewing_keys());
        let row = purchase_row(NF_IN, CMX_CHG);
        {
            let mut s = c.store().write().await;
            let (mut inp, mut chg) = (tnote(NF_IN, 0, false), tnote([0xC2; 32], 1, false));
            (inp.cmx, chg.cmx, chg.value) = ([0xA2; 32], CMX_CHG, 0);
            s.save_note(id, &inp).unwrap();
            s.save_activity(id, &row).unwrap();
            s.mark_spent(id, &NF_IN).unwrap();
            s.save_note(id, &chg).unwrap();
        }
        c.derive(id, v).await;
        assert_eq!(c.status(id, &row.id).await, St::Confirmed);

        let env = new_env().await;
        let (c, id, v) = (&env.coordinator, env.subwallet_id, env.keys.viewing_keys());
        let (rho, rseed) = random_rho_rseed();
        let addr = env.keys.default_address;
        let chg = Note::from_parts(addr, NoteValue::from_raw(400), rho, rseed)
            .into_option()
            .unwrap();
        let chg_cmx = ExtractedNoteCommitment::from(chg.commitment()).to_bytes();
        let (mut r_cmx, pad_nf) = ([0u8; 32], [0xD0; 32]);
        r_cmx[0] = 7;
        let mk_a = |nullifier, cmx| SerializedAction {
            nullifier,
            rk: [2; 32],
            cmx,
            encrypted_note: vec![4; 216],
            cv_net: [5; 32],
            spend_auth_sig: [6; 64],
        };
        let st: StateTransition = ShieldedTransferTransitionV0 {
            actions: vec![mk_a(NF_IN, r_cmx), mk_a(pad_nf, chg_cmx)],
            value_balance: 0,
            anchor: [0x52; 32],
            proof: vec![],
            binding_signature: [0; 64],
        }
        .into();
        let row = purchase_row(NF_IN, chg_cmx);
        {
            let mut s = c.store().write().await;
            let mut inp = tnote(NF_IN, 0, false);
            inp.cmx = [0xA2; 32];
            s.save_note(id, &inp).unwrap();
            s.save_activity(id, &row).unwrap();
            arm_spend(
                &mut s,
                id,
                (NF_IN, [0x52; 32], row.id, 5),
                st.serialize_to_bytes().unwrap(),
            );
        }
        let (subs, cancel, epoch) = (
            [(id, v.clone())],
            CancellationToken::new(),
            StoreEpoch::default(),
        );
        let watch = epoch.watch();
        let pass = |notes: Vec<_>, dec: Option<DecryptedNote>, h| {
            let b = ShieldedChunkBatch {
                start_index: 0,
                total_count: notes.len() as u64,
                notes,
                decrypted: dec.into_iter().collect(),
                block_height: h,
                is_partial: true,
            };
            sync_notes_from_stream(c.store(), &watch, &subs, None, &cancel, move |_, _| {
                futures::stream::iter([Ok(b)])
            })
        };
        pass(vec![wire(NF_IN, r_cmx)], None, 200).await.unwrap();
        c.derive(id, v.clone()).await;
        assert_eq!(c.status(id, &row.id).await, St::Pending);
        assert!(c
            .notes(id)
            .await
            .iter()
            .any(|n| n.nullifier == NF_IN && n.is_spent));

        let nf = chg.nullifier(&env.keys.full_viewing_key).to_bytes();
        let dec = DecryptedNote {
            position: 1,
            note: chg,
            address: addr,
            cmx: chg_cmx,
            nullifier: nf,
        };
        pass(
            vec![wire(NF_IN, r_cmx), wire(pad_nf, chg_cmx)],
            Some(dec),
            201,
        )
        .await
        .unwrap();
        c.derive(id, v).await;
        assert_eq!(c.status(id, &row.id).await, St::Confirmed);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_confirm_built_token_purchase_and_private_document_create() {
        let pv = PlatformVersion::latest();
        let cid = Identifier::from([0x44; 32]);
        fn own_of(e: &TestShieldedEnv) -> OrchardAddress {
            OrchardAddress::from_raw_bytes(&e.keys.default_address.to_raw_address_bytes()).unwrap()
        }

        // 1. Built token purchase confirmed via fee-bundle change.
        let tok_task = tokio::spawn(async move {
            let prover = CachedOrchardProver::new();
            let env = new_env().await;
            let (c, w, id) = (&env.coordinator, env.wallet_id, env.subwallet_id);
            let (v, own) = (env.keys.viewing_keys(), own_of(&env));
            let (price, fee) = (1_000_000, tok_buy_fee(2, pv).unwrap());
            let (note, in_row, merkle_path, anchor) = c.mint(&env, price + fee).await;
            let tok = Identifier::from(calculate_token_id(&cid.to_buffer(), 0));
            let (fvk, ask) = (&env.keys.full_viewing_key, &env.keys.spend_auth_key);
            let spends = vec![SpendableNote { note, merkle_path }];
            let payer = ShieldedFeePayer {
                spends,
                change_address: &own,
                fvk,
                ask,
                anchor,
            };
            let (st, fee_used) = build_tok_buy(
                tok, cid, 0, &own, fvk, 10, price, [0u8; 36], payer, &&prover, pv,
            )
            .unwrap();
            assert_eq!(fee_used, fee);
            let StateTransition::TokenPurchaseFromShieldedPool(p) = &st else {
                panic!("purchase")
            };
            let (tok_out, fee_out) = (
                decrypt_acts(&v, p.token_actions()),
                decrypt_acts(&v, p.fee_actions()),
            );
            assert!(tok_out.len() == 1 && tok_out[0].1.value().inner() == 10);
            assert!(fee_out.len() == 1 && fee_out[0].1.value().inner() == 0);
            assert_ne!(tok_out[0].0.cmx, fee_out[0].0.cmx);
            let (st_ref, ins) = (c.store(), from_ref(&in_row));
            let row = rec_tok_buy(st_ref, None, w, id, &v, tok, price, fee_used, &st, ins)
                .await
                .unwrap();
            assert!(row.note_cmxs == vec![fee_out[0].0.cmx] && row.status == St::Pending);
            let nfs: Vec<_> = p.fee_actions().iter().map(|a| a.nullifier).collect();
            c.save_outs(&env, &fee_out, &nfs).await;
            assert!(c
                .notes(id)
                .await
                .iter()
                .any(|n| n.nullifier == in_row.nullifier && n.is_spent));
            c.derive(id, v).await;
            assert_eq!(c.status(id, &row.id).await, St::Confirmed);
        });

        // 2. Built private document create under Entry & ContactRequest kinds with fee.
        let doc_task = tokio::spawn(async move {
            let prover = CachedOrchardProver::new();
            let env = new_env().await;
            let (c, w, id) = (&env.coordinator, env.wallet_id, env.subwallet_id);
            let (v, own) = (env.keys.viewing_keys(), own_of(&env));
            let entry = BinaryData::new(vec![1; 589]);
            let fee = priv_doc_fee(2, 1, entry.len() as u32, pv).unwrap();
            let (note, in_row, merkle_path, anchor) = c.mint(&env, fee + 5_000).await;
            let (fvk, ask) = (&env.keys.full_viewing_key, &env.keys.spend_auth_key);
            let spends = vec![SpendableNote { note, merkle_path }];
            let (t, ents) = ("note".into(), vec![entry]);
            let (st, fee_used) =
                build_priv_doc(spends, cid, t, ents, &own, fvk, ask, anchor, &&prover, pv).unwrap();
            assert_eq!(fee_used, fee);
            let outs = decrypt_acts(&v, shielded_actions(&st));
            assert!(outs.len() == 1 && outs[0].1.value().inner() == 5_000);
            let chg = outs[0].0.cmx;
            let (st_ref, ins) = (c.store(), from_ref(&in_row));
            let rec_doc = |p| rec_priv_doc(st_ref, None, w, id, &v, cid, p, fee_used, &st, ins);
            let check = |r: &ShieldedActivityEntry, k: K, st: St, cp: Identifier| {
                assert!(r.kind == k && r.direction == Dir::Out && r.status == st);
                assert!(r.amount == fee && r.fee == Some(fee));
                assert_eq!(r.counterparty.as_deref(), Some(cp.as_slice()));
            };
            let doc = rec_doc(PrivateDocumentPurpose::Entry).await.unwrap();
            check(&doc, K::PrivateDocumentCreate, St::Pending, cid);
            assert!(doc.memo.is_none() && doc.note_cmxs == vec![chg]);
            assert_eq!(doc.spent_nullifiers, vec![in_row.nullifier]);

            let recip = Identifier::from([0x77; 32]);
            let req = PrivateDocumentPurpose::ContactRequest {
                sender: Identifier::from([0x66; 32]),
                recipient: recip,
                account_reference: Some(3),
            };
            let row = rec_doc(req).await.unwrap();
            assert_eq!(row.id, doc.id);
            check(&row, K::PrivateContactRequest, St::Pending, recip);
            c.save_outs(&env, &outs, &[in_row.nullifier]).await;
            c.derive(id, v).await;
            let rows = c
                .r_store(|s| s.get_activity(id, 0, usize::MAX).unwrap())
                .await;
            assert!(rows.iter().all(|r| r.kind != K::ShieldedSpend));
            let ms: Vec<_> = rows.iter().filter(|r| r.note_cmxs.contains(&chg)).collect();
            assert!(ms.len() == 1 && ms[0].id == row.id);
            check(ms[0], K::PrivateContactRequest, St::Confirmed, recip);
        });

        let (tok_res, doc_res) = tokio::join!(tok_task, doc_task);
        tok_res.unwrap();
        doc_res.unwrap();
    }

    // ── Token pool watch & orphaned reservation settlement ────────

    #[tokio::test]
    async fn should_settle_a_token_pool_spend_from_how_it_was_signed_and_its_record_went() {
        #[derive(Debug, Clone, Copy, PartialEq)]
        enum Rec {
            Never,
            Pruned,
            Spent,
        }
        let kinds = [
            K::TokenShieldedTransfer,
            K::TokenUnshield {
                identity_id: Some([0x5E; 32]),
            },
        ];
        let cases = [
            (false, Rec::Never, 0, 14, St::Failed, false),
            (false, Rec::Never, 0, 15, St::Failed, false),
            (false, Rec::Pruned, 0, 14, St::Pending, true),
            (false, Rec::Pruned, 0, 15, St::Failed, false),
            (false, Rec::Pruned, 2, 15, St::Pending, false),
            (false, Rec::Spent, 2, 14, St::Pending, false),
            (false, Rec::Spent, 0, 14, St::Pending, true),
            (false, Rec::Spent, 0, 15, St::Failed, false),
            (false, Rec::Pruned, 1, 14, St::Failed, false),
            (false, Rec::Spent, 1, 15, St::Failed, false),
            (true, Rec::Pruned, 0, 15, St::Failed, false),
            (true, Rec::Pruned, 2, 15, St::Failed, false),
            (true, Rec::Spent, 2, 15, St::Pending, false),
            (true, Rec::Spent, 1, 15, St::Failed, false),
            (true, Rec::Spent, 0, 15, St::Failed, false),
        ];
        for ((bound, rec, spent, ver, settled, held), kind) in cases
            .into_iter()
            .flat_map(|c| kinds.clone().map(move |k| (c, k)))
        {
            let tag = format!("k={} b={bound} {rec:?} s={spent} v={ver}", kind.tag());
            let fx = setup_tp(kind, 2, spent, ver, bound, rec != Rec::Never).await;
            let (c, id) = (&fx.env.coordinator, fx.env.subwallet_id);
            if rec == Rec::Spent {
                c.w_store(|s| s.mark_spent(id, &fx.fee_nf).unwrap()).await;
            }
            if rec == Rec::Pruned {
                c.release_at_10(id, fx.fee_nf, fx.anc, fx.row.id).await;
                assert_eq!(c.status(id, &fx.row.id).await, St::Pending, "{tag}");
            }
            assert!(c.redrives(id).await.is_empty(), "{tag}");
            c.sweep(&[fx.tok], Some(10)).await;
            assert_eq!(c.status(id, &fx.row.id).await, settled, "{tag}");
            assert_eq!(c.holds().await > 0, held, "{tag}");
        }
    }

    #[tokio::test]
    async fn should_track_sweep_height_and_settle_conflicting_token_pool_spends() {
        // 1. Fee-spend height floor persists across reopen until token scan catches up.
        let fx = setup_tp(K::TokenShieldedTransfer, 1, 0, 15, true, true).await;
        let (c, id) = (&fx.env.coordinator, fx.env.subwallet_id);
        {
            let mut s = c.store().write().await;
            s.note_spend_scan_height(11).unwrap();
            s.mark_spent(id, &fx.fee_nf).unwrap();
            assert!(s.pending_redrives(id).unwrap().is_empty());
        }
        c.sweep(&[fx.tok], Some(10)).await;
        assert!(c.status(id, &fx.row.id).await == St::Pending && c.holds().await == 1);
        let ro = FileBackedShieldedStore::open_file_view(&fx.env.db_path, 100).unwrap();
        assert_eq!(
            ro.with_token_pool_conn(|cn| raise_sweep_height(cn, 0))
                .unwrap(),
            11
        );
        drop(ro);
        c.with_tp(|cn| {
            seed_tp_scan(cn, fx.tok, 11, 15);
            cn.execute("UPDATE shielded_token_pool_notes SET spent = 1", [])
                .unwrap();
            Ok(())
        })
        .await;
        c.sweep(&[fx.tok], Some(10)).await;
        assert!(c.status(id, &fx.row.id).await == St::Pending && c.holds().await == 0);

        // 2. Conflicting spend blocks unwatch until fee anchor is pruned and swept.
        let fx = setup_tp(K::TokenShieldedTransfer, 1, 1, 15, true, true).await;
        let (c, w, id) = (&fx.env.coordinator, fx.env.wallet_id, fx.env.subwallet_id);
        let unw = c.unwatch_token_pool(w, fx.tok).await;
        assert!(matches!(unw, Err(E::TokenShieldedPoolSpendPending { .. })));
        c.sweep(&[fx.tok], Some(10)).await;
        assert_eq!(c.status(id, &fx.row.id).await, St::Pending);
        c.release_at_10(id, fx.fee_nf, fx.anc, fx.row.id).await;
        c.sweep(&[fx.tok], Some(10)).await;
        assert_eq!(c.status(id, &fx.row.id).await, St::Failed);
        c.unwatch_token_pool(w, fx.tok).await.unwrap();

        // 3. Credit height from pass with no token pools scanned is retained.
        let env = new_env().await;
        let (c, w, id) = (&env.coordinator, env.wallet_id, env.subwallet_id);
        let watch = ShieldedTokenPoolWatch {
            token_id: Identifier::from([0x77; 32]),
            data_contract_id: Identifier::from([0x66; 32]),
            token_contract_position: 0,
        };
        c.with_tp(|cn| {
            insert_watch(cn, w, &watch)?;
            seed_tp_scan(cn, watch.token_id, 100, 15);
            seed_tp_note(cn, id, watch.token_id, 0, false, Some([0xD5; 32]));
            Ok(())
        })
        .await;
        c.sweep(&[], Some(101)).await;
        c.sweep(&[watch.token_id], Some(100)).await;
        assert_eq!(
            c.token_pool_balances(w).await.unwrap()[0].reserved_balance,
            5
        );
        c.with_tp(|cn| {
            seed_tp_scan(cn, watch.token_id, 101, 15);
            Ok(())
        })
        .await;
        c.sweep(&[watch.token_id], Some(100)).await;
        assert_eq!(
            c.token_pool_balances(w).await.unwrap()[0].reserved_balance,
            0
        );
    }

    #[tokio::test]
    async fn should_manage_token_pool_watches_and_refuse_invalid_pools() {
        let (cid, missing) = (Identifier::from([0x66; 32]), Identifier::from([0x68; 32]));
        let cfg = TokenConfiguration::V1(TokenConfigurationV1::from_v0(
            TokenConfigurationV0::default_most_restrictive(),
            false,
        ));
        let no_pool = DataContract::V1(DataContractV1 {
            id: cid,
            version: 1,
            owner_id: Identifier::from([0x67; 32]),
            document_types: BTreeMap::new(),
            config: DataContractConfig::default_for_version(PlatformVersion::latest()).unwrap(),
            schema_defs: None,
            created_at: None,
            updated_at: None,
            created_at_block_height: None,
            updated_at_block_height: None,
            created_at_epoch: None,
            updated_at_epoch: None,
            groups: BTreeMap::new(),
            tokens: BTreeMap::from([(0, cfg)]),
            keywords: vec![],
            description: None,
        });
        let mut sdk = Sdk::new_mock();
        sdk.mock().expect_fetch(cid, Some(no_pool)).await.unwrap();
        sdk.mock()
            .expect_fetch(missing, None::<DataContract>)
            .await
            .unwrap();
        let env = env_with(Arc::new(sdk)).await;
        let (c, w) = (&env.coordinator, env.wallet_id);

        assert!(matches!(
            c.watch_token_pool(w, cid, 0).await,
            Err(E::TokenShieldedPoolDisabled { .. })
        ));
        let r2 = c.watch_token_pool(w, missing, 0).await;
        assert!(matches!(r2, Err(E::TokenConfigurationUnavailable { .. })));
        assert!(c.token_pool_balances(w).await.unwrap().is_empty());

        let watch = ShieldedTokenPoolWatch {
            token_id: Identifier::from(calculate_token_id(&[0x66; 32], 1)),
            data_contract_id: cid,
            token_contract_position: 1,
        };
        assert!(matches!(
            c.record_token_pool_watch([0x99; 32], watch).await,
            Err(E::ShieldedNotBound)
        ));
        c.record_token_pool_watch(w, watch).await.unwrap();
        let rows = c.token_pool_balances(w).await.unwrap();
        assert!(rows.len() == 1 && rows[0].watch == watch && rows[0].account_index == 0);
        assert!(rows[0].balance == 0 && rows[0].scanned_note_count.is_none());
        c.unwatch_token_pool(w, watch.token_id).await.unwrap();
        assert!(c.token_pool_balances(w).await.unwrap().is_empty());
        c.record_token_pool_watch(w, watch).await.unwrap();
        c.unregister_wallet(w).await;
        assert!(c.with_tp(|conn| watches(conn)).await.is_empty());
    }

    // ── Clear, admission, durability & failure recovery ───────────

    #[tokio::test]
    async fn clear_empties_state_and_excludes_operations_both_ways() {
        let env = new_env().await;
        let (c, id) = (&env.coordinator, env.subwallet_id);
        {
            let mut s = c.store().write().await;
            for i in 0..8u8 {
                s.append_commitment(&[i + 1; 32], true).unwrap();
            }
            s.checkpoint_tree(8).unwrap();
            s.set_last_synced_note_index(id, 8).unwrap();
        }
        let cache = c.anchor_cache();
        cache.insert(Arc::new(HashSet::from([[0x5C; 32]])), cache.stamp(), 8, 100);
        c.clear().await.unwrap();
        {
            let reg = c.registry.read().await;
            assert!(reg.accounts.is_empty() && reg.persisters.is_empty());
        }
        assert!(c.tree_sz().await == 0 && cache.get(0).is_none());
        let ro = FileBackedShieldedStore::open_file_view(&env.db_path, 100).unwrap();
        assert!(ro.tree_size().unwrap() == 0 && ro.last_synced_note_index(id).unwrap() == 0);

        let env = new_env().await;
        let (c, id) = (&env.coordinator, env.subwallet_id);
        {
            let mut s = c.store().write().await;
            s.append_commitment(&[7; 32], true).unwrap();
            s.save_note(id, &tnote([0xF0; 32], 3, false)).unwrap();
        }
        let gen0 = c.clear_generation();
        let op = c.operation_guard().await;
        let r = futures::poll!(pin!(c.clear()));
        assert!(matches!(
            r,
            Poll::Ready(Err(E::ShieldedOperationInProgress))
        ));
        assert!(c.tree_sz().await == 1 && c.notes(id).await.len() == 1);
        assert_eq!(c.registered_subwallets().await, vec![id]);
        assert!(!c.registry.read().await.persisters.is_empty() && c.clear_generation() == gen0);
        drop(op);

        let adm = c.try_admit_clear().unwrap();
        let mut waiting = pin!(c.operation_guard());
        assert!(futures::poll!(waiting.as_mut()).is_pending());
        assert!(matches!(
            c.try_admit_clear(),
            Err(E::ShieldedOperationInProgress)
        ));
        adm.clear().await.unwrap();
        let _op = waiting.await;
        assert!(c.tree_sz().await == 0 && c.registered_subwallets().await.is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn clear_failure_preserves_registries_and_guards_but_invalidates_hydration() {
        let env = new_env().await;
        let (c, w, id) = (&env.coordinator, env.wallet_id, env.subwallet_id);
        let guard = redrive([0x31; 32], [0x32; 32], vec![], vec![0x33; 64]);
        c.mark_hydrated(w, true).await;
        {
            let mut s = c.store().write().await;
            s.arm_redrive(id, guard.clone()).unwrap();
            s.set_last_synced_note_index(id, 0).unwrap();
        }
        let gen0 = c.clear_generation();
        std::fs::remove_dir_all(env.dir.path()).unwrap();
        assert!(c.clear().await.is_err());
        {
            let reg = c.registry.read().await;
            assert!(!reg.accounts.is_empty() && !reg.persisters.is_empty());
        }
        assert_eq!(c.redrives(id).await, vec![guard]);
        let bal = c.local_balance_snapshot(w).await.unwrap();
        assert_eq!(bal, ShieldedLocalBalanceState::RestoreIncomplete);
        assert!(!c.is_hydrated(w).await && c.clear_generation() != gen0);
    }

    // ── Restore, registration, hydration & store epoch ────────────

    #[tokio::test]
    async fn restore_registration_hydration_and_partial_purge_lifecycle() {
        // 1. Additive, advance-only restore with viewing-key verification.
        let env = new_env().await;
        let (c, w, id) = (&env.coordinator, env.wallet_id, env.subwallet_id);
        let (fresh, spent, new_nf) = ([0xF1; 32], [0xD0; 32], [0xD1; 32]);
        {
            let mut s = c.store().write().await;
            s.save_note(id, &tnote(fresh, 2246, false)).unwrap();
            s.save_note(id, &tnote(spent, 5, false)).unwrap();
            assert!(s.mark_spent(id, &spent).unwrap());
            s.set_last_synced_note_index(id, 2248).unwrap();
        }
        let mut sub = ShieldedSubwalletStartState::default();
        (sub.notes, sub.last_synced_index) =
            (vec![tnote(spent, 5, false), tnote(new_nf, 6, false)], 2046);
        let mut snap = snap_sub(id, sub);
        c.restore_for_wallet(w, &snap).await.unwrap();
        {
            let s = c.store().read().await;
            let unsp: BTreeSet<_> = s
                .get_unspent_notes(id)
                .unwrap()
                .into_iter()
                .map(|n| n.nullifier)
                .collect();
            assert!(
                unsp == BTreeSet::from([fresh, new_nf])
                    && s.last_synced_note_index(id).unwrap() == 2248
            );
            assert_eq!(s.get_all_notes(id).unwrap().len(), 3);
        }
        let sub = snap.per_subwallet.get_mut(&id).unwrap();
        (sub.notes, sub.last_synced_index) = (vec![tnote([0xE1; 32], 7, false)], 5_000);
        snap.viewing_keys
            .insert(id, views_for(0x99, 0).to_fvk_bytes().to_vec());
        c.restore_for_wallet(w, &snap).await.unwrap();
        assert_eq!(c.wm(id).await, 2248);
        snap.viewing_keys
            .insert(id, env.keys.viewing_keys().to_fvk_bytes().to_vec());
        c.restore_for_wallet(w, &snap).await.unwrap();
        assert!(c.wm(id).await == 5_000 && c.notes(id).await.len() == 4);

        // 2. Registration match, hydration, partial purge, rekey & unregister.
        let env = new_env().await;
        let (c, w, acc0) = (&env.coordinator, env.wallet_id, env.subwallet_id);
        let (acc1, v0, v1) = (
            SubwalletId::new(w, 1),
            views_for(0x42, 0),
            views_for(0x42, 1),
        );
        assert!(!c.is_hydrated(w).await);
        c.mark_hydrated(w, true).await;
        let same = BTreeMap::from([(0, v0.clone())]);
        let both = BTreeMap::from([(0, v0), (1, v1.clone())]);
        let swap = BTreeMap::from([(0, v1)]);
        assert!(c.wallet_registration_matches(w, &same).await && c.is_hydrated(w).await);
        assert!(!c.wallet_registration_matches([0x99; 32], &same).await);
        assert!(!c.wallet_registration_matches(w, &swap).await);
        assert!(!c.wallet_registration_matches(w, &both).await);
        c.reg_seeds(w, &[(0, 0x42)]).await.unwrap();
        assert!(c.is_hydrated(w).await);
        c.reg_seeds(w, &[(0, 0x42), (1, 0x42)]).await.unwrap();
        assert!(!c.is_hydrated(w).await);
        {
            let mut s = c.store().write().await;
            for (acc, nf, p) in [(acc0, [0xA0; 32], 10), (acc1, [0xB0; 32], 11)] {
                s.save_note(acc, &tnote(nf, p, false)).unwrap();
                s.set_last_synced_note_index(acc, 500).unwrap();
            }
        }
        c.reg_seeds(w, &[(0, 0x42)]).await.unwrap();
        assert_eq!(
            c.r_store(|s| s.get_unspent_notes(acc0).unwrap().len())
                .await,
            1
        );
        assert!(c.wm(acc0).await == 500 && c.wm(acc1).await == 0);
        assert!(
            c.notes(acc1).await.is_empty() && c.registry.read().await.persisters.contains_key(&w)
        );
        c.reg_seeds(w, &[(0, 0x99)]).await.unwrap();
        assert!(c.notes(acc0).await.is_empty() && c.wm(acc0).await == 0);
        c.mark_hydrated(w, true).await;
        c.unregister_wallet(w).await;
        assert!(!c.is_hydrated(w).await);
    }

    #[tokio::test]
    async fn should_enforce_guarded_rekey_rejection_and_store_epoch_invalidation() {
        // 1. Armed guard blocks rekey/omission before and after restart until cleared.
        let env = new_env().await;
        let (c, w, id) = (&env.coordinator, env.wallet_id, env.subwallet_id);
        let old_fvk = env.keys.viewing_keys().to_fvk_bytes();
        let guard = redrive([0x71; 32], [0x72; 32], vec![], vec![0x73; 64]);
        {
            let mut s = c.store().write().await;
            s.arm_redrive(id, guard.clone()).unwrap();
            s.save_note(id, &tnote([0xC0; 32], 3, false)).unwrap();
            s.set_last_synced_note_index(id, 77).unwrap();
        }
        assert!(
            c.reg_seeds(w, &[(0, 0x99)]).await.is_err()
                && c.reg_seeds(w, &[(1, 0x42)]).await.is_err()
        );
        assert_eq!(
            c.registry.read().await.accounts[&id].to_fvk_bytes(),
            old_fvk
        );
        assert!(c.redrives(id).await == vec![guard.clone()] && c.wm(id).await == 77);

        let (c, _dir, _) = reopen_env(env);
        assert!(
            c.reg_seeds(w, &[(1, 0x42)]).await.is_err()
                && c.registered_subwallets().await.is_empty()
        );
        c.store()
            .write()
            .await
            .clear_redrive(id, &guard.activity_id)
            .unwrap();
        c.reg_seeds(w, &[(0, 0x99)]).await.unwrap();
        let new_fvk = c.registry.read().await.accounts[&id].to_fvk_bytes();
        assert!(new_fvk == views_for(0x99, 0).to_fvk_bytes() && c.wm(id).await == 0);

        // 2. StoreEpoch invalidates in-flight snapshots only on conflicting lifecycle ops.
        let env = new_env().await;
        let (c, w, other) = (&env.coordinator, env.wallet_id, [0x22; 32]);
        let pass = vec![(env.subwallet_id, env.keys.viewing_keys())];
        let watch = c.store_epoch.watch();
        c.reg_seeds(w, &[(0, 0x42)]).await.unwrap();
        c.reg_seeds(w, &[(0, 0x42), (1, 0x42)]).await.unwrap();
        c.restore_for_wallet(w, &snap_at(SubwalletId::new(w, 7), 4096))
            .await
            .unwrap();
        c.reg_seeds(other, &[(0, 0x42)]).await.unwrap();
        c.restore_for_wallet(other, &snap_at(SubwalletId::new(other, 0), 4096))
            .await
            .unwrap();
        c.unregister_wallet(other).await;
        assert!(watch.still_current(&pass));

        c.reg_seeds(w, &[(0, 0x42)]).await.unwrap();
        assert!(!watch.still_current(&pass));
        let watch = c.store_epoch.watch();
        c.restore_for_wallet(w, &snap_at(env.subwallet_id, 4096))
            .await
            .unwrap();
        assert!(!watch.still_current(&pass));
        let watch = c.store_epoch.watch();
        c.unregister_wallet(w).await;
        assert!(!watch.still_current(&pass));
        let watch = c.store_epoch.watch();
        c.clear().await.unwrap();
        assert!(!watch.still_current(&[]));
    }

    // ── Fan-out, spend ordering & lock serialization ──────────────

    #[tokio::test]
    async fn should_gate_pass_fan_out_across_purge_guards_and_failed_purge() {
        // 1. Stale passes are never queued to purged/unregistered/cleared state.
        let env = new_env().await;
        let (c, w) = (&env.coordinator, env.wallet_id);
        let acc = |i| SubwalletId::new(w, i);
        let qpass = |ep, scanned: &'static [u32]| async move {
            let mut cs = ShieldedChangeSet::default();
            for &i in scanned {
                cs.record_synced_index(acc(i), 4096);
            }
            c.queue_pass_changeset(&ep, cs).await;
        };
        let idxs = |r: &RecordingPersister| -> Vec<_> {
            rounds(r).into_iter().map(|cs| cs.synced_indices).collect()
        };
        let exp = BTreeMap::from([(acc(0), 4096)]);
        let (old, ep) = (c.reg_rec(w, &[0, 1]).await, c.store_epoch.watch());
        let rep = c.reg_rec(w, &[0]).await;
        qpass(ep, &[0, 1]).await;
        assert!(idxs(&old).is_empty() && idxs(&rep) == vec![exp.clone()]);
        let ep = c.store_epoch.watch();
        c.restore_for_wallet(w, &snap_at(acc(0), 1024))
            .await
            .unwrap();
        qpass(ep, &[0]).await;
        assert_eq!(idxs(&rep).last(), Some(&exp));
        for do_clear in [false, true] {
            let ep = c.store_epoch.watch();
            if do_clear {
                c.clear().await.unwrap();
            } else {
                c.unregister_wallet(w).await;
            }
            let next = c.reg_rec(w, &[0]).await;
            qpass(ep, &[0]).await;
            assert!(idxs(&next).is_empty());
        }

        // 2. Armed spend (0) & failed drop purge (1) keep state; failed rekey (2) drops it.
        for mode in 0..3u8 {
            let env = new_env().await;
            let (c, w) = (&env.coordinator, env.wallet_id);
            let acc1 = SubwalletId::new(w, 1);
            c.reg_rec(w, &[0, 1]).await;
            let ep = c.store_epoch.watch();
            let (rx, mut pass) = (
                tnote([0xB1 + mode; 32], 3, false),
                ShieldedChangeSet::default(),
            );
            {
                let mut s = c.store().write().await;
                s.save_note(acc1, &rx).unwrap();
                for i in [0, 1] {
                    let id = SubwalletId::new(w, i);
                    s.set_last_synced_note_index(id, 4096).unwrap();
                    pass.record_synced_index(id, 4096);
                }
                pass.record_note(acc1, rx.clone());
            }
            let rep = Arc::new(RecordingPersister::new());
            let p1 = WalletPersister::new(w, rep.clone());
            let next = if mode == 2 {
                BTreeMap::from([(0, views_for(0x42, 0)), (1, views_for(0x43, 1))])
            } else {
                BTreeMap::from([(0, views_for(0x42, 0))])
            };
            if mode == 0 {
                let fo = c.fan_out.lock().await;
                let mut rebind = pin!(c.register_wallet(w, next, p1));
                assert!(futures::poll!(rebind.as_mut()).is_pending());
                let mut r = redrive([0xA1; 32], [0xA2; 32], vec![[0xC1; 32]], vec![0]);
                r.anchor_height = Some(1);
                let mut s = c.store().try_write().expect("store free before fan-out");
                s.arm_redrive(acc1, r).unwrap();
                drop((s, fo));
                rebind.await.unwrap();
            } else {
                let conn = Connection::open(&env.db_path).unwrap();
                conn.execute_batch("ALTER TABLE shielded_pending_spends RENAME TO tmp_spends;")
                    .unwrap();
                let res = c.register_wallet(w, next, p1).await;
                conn.execute_batch("ALTER TABLE tmp_spends RENAME TO shielded_pending_spends;")
                    .unwrap();
                res.unwrap();
            }
            assert_eq!(c.wm(acc1).await, 4096);
            c.queue_pass_changeset(&ep, pass).await;
            let got = rounds(&rep).iter().any(|r| {
                r.synced_indices.get(&acc1) == Some(&4096)
                    && r.notes_saved
                        .get(&acc1)
                        .is_some_and(|ns| ns.iter().any(|n| n.nullifier == rx.nullifier))
            });
            assert_eq!(got, mode != 2, "mode={mode}");
        }
    }

    #[tokio::test]
    async fn should_preserve_spend_truth_across_pass_fan_out_and_spend_rounds() {
        let env = new_env().await;
        let (c, w, id) = (&env.coordinator, env.wallet_id, env.subwallet_id);
        let v0 = BTreeMap::from([(0, env.keys.viewing_keys())]);
        let (before, during) = (tnote([0xA1; 32], 7, false), tnote([0xA2; 32], 8, false));
        let (sc, dnf) = (Arc::clone(c.store()), during.nullifier);
        let rec = Arc::new(RecordingPersister::new().on_store(move |_, _| {
            if let Ok(mut s) = sc.try_write() {
                s.mark_spent(id, &dnf).unwrap();
            }
        }));
        c.register_wallet(w, v0.clone(), WalletPersister::new(w, rec.clone()))
            .await
            .unwrap();
        let (ep, mut pass) = (c.store_epoch.watch(), ShieldedChangeSet::default());
        {
            let mut s = c.store().write().await;
            for n in [&before, &during] {
                s.save_note(id, n).unwrap();
                pass.record_note(id, n.clone());
            }
            s.mark_spent(id, &before.nullifier).unwrap();
        }
        c.queue_pass_changeset(&ep, pass).await;
        let rs = rounds(&rec);
        let spent_of = |nf: &[u8; 32]| {
            rs.iter().rev().find_map(|r| {
                if r.nullifiers_spent.get(&id).is_some_and(|s| s.contains(nf)) {
                    return Some(true);
                }
                let ns = r.notes_saved.get(&id)?;
                ns.iter()
                    .find_map(|n| (n.nullifier == *nf).then_some(n.is_spent))
            })
        };
        assert!(
            spent_of(&before.nullifier) == Some(true) && spent_of(&during.nullifier) == Some(true)
        );

        let rec2 = Arc::new(RecordingPersister::new());
        let p2 = WalletPersister::new(w, rec2.clone());
        c.register_wallet(w, v0, p2.clone()).await.unwrap();
        let (n3, ep) = (tnote([0xA3; 32], 9, false), c.store_epoch.watch());
        c.store().write().await.save_note(id, &n3).unwrap();
        let mut pass = ShieldedChangeSet::default();
        pass.record_note(id, n3.clone());
        mark_notes_spent(c.store(), Some(&p2), w, id, from_ref(&n3))
            .await
            .unwrap();
        c.queue_pass_changeset(&ep, pass).await;
        let rs = rounds(&rec2);
        assert!(rs.len() >= 2);
        let mut host = BTreeMap::new();
        for r in &rs[..2] {
            for n in r.notes_saved.get(&id).into_iter().flatten() {
                *host.entry(n.nullifier).or_insert(false) |= n.is_spent;
            }
            for nf in r.nullifiers_spent.get(&id).into_iter().flatten() {
                if let Some(sp) = host.get_mut(nf) {
                    *sp = true;
                }
            }
        }
        assert_eq!(host.get(&n3.nullifier), Some(&true));

        let sel = tnote([0xA4; 32], 10, false);
        let rescan = ShieldedNote {
            block_height: sel.block_height + 50,
            ..sel.clone()
        };
        {
            let mut s = c.store().write().await;
            s.save_note(id, &sel).unwrap();
            s.save_note(id, &rescan).unwrap();
        }
        let (sc, obs) = (Arc::clone(c.store()), Arc::new(StdMutex::new(None)));
        let obs2 = Arc::clone(&obs);
        let rec3 = Arc::new(RecordingPersister::new().on_store(move |_, _| {
            let pair = (sc.try_write().is_ok(), sc.try_read().is_ok());
            obs2.lock().unwrap().get_or_insert(pair);
        }));
        let p3 = WalletPersister::new(w, rec3.clone());
        mark_notes_spent(c.store(), Some(&p3), w, id, from_ref(&sel))
            .await
            .unwrap();
        assert_eq!(obs.lock().unwrap().unwrap(), (false, true));
        let sv = &rounds(&rec3)[0].notes_saved[&id];
        assert!(sv.len() == 1 && sv[0].is_spent && sv[0].block_height == rescan.block_height);
    }

    #[tokio::test]
    async fn should_not_let_a_delayed_spend_round_recreate_a_note_after_clear() {
        let env = new_env().await;
        let (c, w, id) = (&env.coordinator, env.wallet_id, env.subwallet_id);
        let target = tnote([0xA6; 32], 12, false);
        c.store().write().await.save_note(id, &target).unwrap();
        let gated = Arc::new(GatedPersister::new(RecordingPersister::new()));
        let gate = gated.gate();
        gate.close();
        let (store, n) = (Arc::clone(c.store()), target.clone());
        let p = WalletPersister::new(w, gated.clone());
        let spend = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            rt.block_on(mark_notes_spent(&store, Some(&p), w, id, from_ref(&n)))
        });
        let g2 = gate.clone();
        let wait = tokio::task::spawn_blocking(move || g2.wait_for_held(1));
        tokio::time::timeout(Duration::from_secs(5), wait)
            .await
            .unwrap()
            .unwrap();
        let mut clr = pin!(c.clear());
        let wiped = match tokio::time::timeout(Duration::from_millis(200), clr.as_mut()).await {
            Ok(r) => {
                r.unwrap();
                let n = gated.inner().stored().len();
                gate.open();
                n
            }
            Err(_) => {
                gate.open();
                clr.await.unwrap();
                gated.inner().stored().len()
            }
        };
        spend.join().unwrap().unwrap();
        let rs = rounds(gated.inner());
        assert!(rs.len() == 1 && rs[0].notes_saved.contains_key(&id));
        let after = rs[wiped..]
            .iter()
            .filter_map(|r| r.notes_saved.get(&id))
            .flatten()
            .next();
        assert!(after.is_none());
        assert!(c
            .r_store(|s| s.get_note(id, &target.nullifier).unwrap())
            .await
            .is_none());
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn lifecycle_and_sync_pass_mutex_serialization() {
        for mode in 0..3u8 {
            let env = new_env().await;
            let (c, w, id) = (&env.coordinator, env.wallet_id, env.subwallet_id);
            if mode == 1 {
                c.store()
                    .write()
                    .await
                    .save_note(id, &tnote([0xF0; 32], 3, false))
                    .unwrap();
            }
            let c2 = Arc::clone(c);
            let (inst, pass) = if mode < 2 {
                (Some(c.begin_install(w).await), None)
            } else {
                (None, Some(c.sync_pass.lock().await))
            };
            let task = tokio::spawn(async move {
                if mode == 0 {
                    c2.unregister_wallet(w).await;
                } else {
                    c2.clear().await.unwrap();
                }
            });
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert!(!c.registered_subwallets().await.is_empty());
            if mode == 1 {
                assert_eq!(c.notes(id).await.len(), 1);
            }
            drop((inst, pass));
            task.await.unwrap();
            assert!(c.registered_subwallets().await.is_empty());
            if mode == 1 {
                assert!(c.notes(id).await.is_empty());
            }
        }
        let env = new_env().await;
        let (pass, c2) = (
            env.coordinator.sync_pass.lock().await,
            Arc::clone(&env.coordinator),
        );
        let waiter = tokio::spawn(async move { c2.sync(false, &CancellationToken::new()).await });
        tokio::time::sleep(Duration::from_millis(200)).await;
        *lock_unpoisoned(&env.coordinator.last_caught_up_at) = Some(Instant::now());
        drop(pass);
        let sum = waiter.await.unwrap();
        let skipped = sum
            .wallet_results
            .values()
            .all(|o| matches!(o, WalletShieldedOutcome::Ok(s) if s.is_cooldown_skip));
        assert!(!sum.wallet_results.is_empty() && skipped);
    }

    // ── Gap, cancellation & expiry handoff ────────────────────────

    #[tokio::test]
    async fn should_handle_scan_gap_and_cancellation_before_or_during_cooldown() {
        let mut sdk = Sdk::new_mock();
        let total = u64::from(chunk_count(&sdk)) + 1;
        let opq = |b: u8| {
            let mut cmx = [0u8; 32];
            cmx[0] = b;
            wire([0xAA; 32], cmx)
        };
        mock_chunks(&mut sdk, total, |ch| match ch {
            0 => vec![opq(1), opq(2)],
            1 => vec![opq(3)],
            _ => vec![],
        })
        .await;
        let env = env_with(Arc::new(sdk)).await;
        let c = &env.coordinator;
        *lock_unpoisoned(&c.last_caught_up_at) = Some(Instant::now());
        let sum = c.sync(true, &CancellationToken::new()).await;
        assert!(sum.wallet_results.is_empty() && lock_unpoisoned(&c.last_caught_up_at).is_none());
        assert!(c.tree_sz().await == 2 && c.wm(env.subwallet_id).await == 0);

        let env = new_env().await;
        let (c, cancel) = (&env.coordinator, CancellationToken::new());
        cancel.cancel();
        assert!(c.sync(true, &cancel).await.is_empty());
        assert!(lock_unpoisoned(&c.last_caught_up_at).is_none() && c.tree_sz().await == 0);
        *lock_unpoisoned(&c.last_caught_up_at) = Some(Instant::now());
        assert!(c.sync(false, &cancel).await.is_empty());
    }

    #[tokio::test]
    async fn should_fail_an_expired_spend_s_row_before_a_waiting_result_can_confirm_it() {
        let env = new_env().await;
        let (c, w, id) = (&env.coordinator, env.wallet_id, env.subwallet_id);
        let anc = [0xAB; 32];
        let kind = K::IdentityTopUp {
            identity_id: [0x33; 32],
        };
        let mut row = activity([0xAC; 32], Dir::Out, kind, 1_500, St::Pending);
        (row.fee, row.created_at_ms, row.note_cmxs) = (Some(10), 1, vec![[0x7C; 32]]);
        row.spent_nullifiers = vec![[0xA1; 32], [0xA2; 32]];
        let notes: Vec<_> = (100u64..)
            .zip(&row.spent_nullifiers)
            .map(|(p, nf)| tnote(*nf, p, false))
            .collect();
        {
            let mut s = c.store().write().await;
            s.save_activity(id, &row).unwrap();
            for n in &notes {
                s.save_note(id, n).unwrap();
                s.mark_pending(id, &n.nullifier).unwrap();
                s.set_pending_spend(id, &n.nullifier, anc, row.id, Some(10))
                    .unwrap();
            }
        }
        let snap: Vec<_> = notes
            .iter()
            .map(|n| (id, (n.nullifier, anc, Some(row.id), Some(10))))
            .collect();
        let (rec, entry, ps) = (
            HashSet::new(),
            Some(row.clone()),
            c.persisters_snapshot().await,
        );
        let ev = PrunedAnchorEvidence {
            recorded: &rec,
            height: 20,
            scan_covered_height: Some(20),
            heightless: None,
        };
        let held = c.store().read().await;
        let mut rel = pin!(release_stranded_spends(c.store(), &ps, snap, ev));
        assert!(futures::poll!(rel.as_mut()).is_pending());
        let (st, op) = (c.store(), "identity top up");
        let mut set = pin!(settle_affected_state_spend(
            st, None, w, id, &entry, &notes, op
        ));
        assert!(futures::poll!(set.as_mut()).is_pending());
        drop(held);
        let (_, settled) = futures::join!(rel, set);
        assert!(matches!(settled, Err(E::ShieldedSpendNotExecuted { .. })));
        assert_eq!(c.status(id, &row.id).await, St::Failed);
        let stored = c.notes(id).await;
        assert!(notes.iter().all(|sel| stored
            .iter()
            .any(|n| n.nullifier == sel.nullifier && n.is_spent)));
    }

    #[tokio::test]
    async fn should_release_a_stranded_spend_only_once_the_scan_covers_the_anchor_set() {
        const H: u64 = 50;
        let mut sdk = Sdk::new_mock();
        mock_chunks(&mut sdk, 0, |_| vec![]).await;
        let ancs = Some(ShieldedAnchors(vec![[0xEE; 32]]));
        sdk.mock()
            .expect_fetch(NoParamQuery {}, ancs)
            .await
            .unwrap();
        sdk.mock()
            .set_response_height_of::<ShieldedAnchors>(H)
            .set_response_height_of::<ShieldedEncryptedNotes>(H - 1);

        let env = env_with(Arc::new(sdk.clone())).await;
        let (c, id) = (&env.coordinator, env.subwallet_id);
        let spends = [
            ([0x21; 32], [0x22; 32], [0x23; 32], H - 5),
            ([0x31; 32], [0x32; 32], [0x33; 32], H + 1),
        ];
        {
            let mut s = c.store().write().await;
            for (i, &sp) in spends.iter().enumerate() {
                let mut n = tnote(sp.0, i as u64, false);
                n.cmx = [0x40 + i as u8; 32];
                s.save_note(id, &n).unwrap();
                arm_spend(&mut s, id, sp, vec![0xDE, 0xAD]);
                let mut e = activity(sp.2, Dir::Out, K::Unshield, 900, St::Pending);
                (e.created_at_ms, e.spent_nullifiers) = (1, vec![sp.0]);
                s.save_activity(id, &e).unwrap();
            }
        }
        let state = |s: &FileBackedShieldedStore, nf, act| {
            let res = !s
                .get_unspent_notes(id)
                .unwrap()
                .iter()
                .any(|n| n.nullifier == nf);
            let sv = s
                .pending_redrives(id)
                .unwrap()
                .iter()
                .any(|r| r.activity_id == act);
            let st = s
                .get_activity_by_entry_id(id, &act)
                .unwrap()
                .map(|e| e.status);
            (res, sv, st)
        };
        let held = (true, true, Some(St::Pending));
        c.sync(true, &CancellationToken::new()).await;
        {
            let s = c.store().read().await;
            for &sp in &spends {
                assert_eq!(state(&s, sp.0, sp.2), held);
            }
        }
        sdk.mock()
            .set_response_height_of::<ShieldedEncryptedNotes>(H);
        c.sync(true, &CancellationToken::new()).await;
        let s = c.store().read().await;
        assert_eq!(
            state(&s, spends[0].0, spends[0].2),
            (false, false, Some(St::Failed))
        );
        assert_eq!(state(&s, spends[1].0, spends[1].2), held);
    }
}
