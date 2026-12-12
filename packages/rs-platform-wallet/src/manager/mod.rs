//! Multi-wallet manager with SPV coordination.

pub mod accessors;
pub mod dashpay_sync;
pub mod dpns_sync;
mod identity_removal;
pub mod identity_sync;
mod load;
#[cfg(test)]
pub(crate) use load::pool_validations_on_this_thread;
pub use load::{restore_account_address_pools, AddressPoolRestoreStats};
mod persistence_load;
pub mod platform_address_sync;
#[cfg(feature = "shielded")]
pub mod shielded_sync;
#[cfg(feature = "shielded")]
pub mod shielded_tip;
#[cfg(feature = "shielded")]
pub mod shielded_token_purchase;
#[cfg(feature = "spv-context")]
mod spv_quorums;
#[cfg(feature = "spv-context")]
pub use spv_quorums::claim_spv_quorum_lease;
pub mod startup;
pub mod state_transition_watch;
mod sync_loop;
pub mod txo_reconcile;
mod wallet_lifecycle;
mod wallet_publish;

pub(crate) use persistence_load::run_blocking_load;
pub(crate) use sync_loop::coordinator_worker_config;

use std::collections::BTreeMap;
#[cfg(feature = "shielded")]
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use arc_swap::ArcSwap;
use dash_async::{ShutdownReport, ThreadRegistry, WorkerStatus};
use dpp::prelude::Identifier;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
use key_wallet::wallet::ManagedWalletInfo;
use key_wallet_manager::WalletManager;
use tokio::sync::{Notify, RwLock};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::changeset::{
    persists_backfill_coverage, spawn_wallet_event_adapter_with_durable_cursors, CoreChangeSet,
    DashPayBackfillRecord, DurableCursor, DurableCursors, PlatformWalletChangeSet,
    PlatformWalletPersistence,
};
use crate::error::PlatformWalletError;
use crate::events::{PlatformEventHandler, PlatformEventManager};
use crate::manager::dashpay_sync::DashPaySyncManager;
use crate::manager::dpns_sync::DpnsSyncManager;
use crate::manager::identity_sync::IdentitySyncManager;
use crate::manager::platform_address_sync::PlatformAddressSyncManager;
#[cfg(feature = "shielded")]
use crate::manager::shielded_sync::{ShieldedOpContext, ShieldedSyncManager};
use crate::manager::state_transition_watch::StateTransitionWatch;
use crate::manager::txo_reconcile::TxoReconcileSchedule;
use crate::masternode::tracked::TrackedMasternodeRegistry;
use crate::spv::SpvRuntime;
use crate::util::lock_unpoisoned;
use crate::wallet::asset_lock::LockNotifyHandler;
use crate::wallet::core::{BalanceUpdateHandler, InBroadcastFences, SpendObservationHandler};
use crate::wallet::identity::network::DashPayPaymentHandler;
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
#[cfg(feature = "shielded")]
use crate::wallet::shielded::balance_emitter::spawn_balance_emitter;
#[cfg(feature = "shielded")]
use crate::wallet::shielded::{
    FileBackedShieldedStore, NetworkShieldedCoordinator, ShieldedBalanceUpdate,
};
use crate::wallet::PlatformWallet;

/// Registry key identifying each background worker the manager joins at shutdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum WalletWorker {
    PlatformAddressSync,
    IdentitySync,
    DashPaySync,
    DpnsSync,
    ShieldedSync,
    StateTransitionWatch,
    Spv,
    DashPayPayments,
    EventAdapter,
    ShieldedBalanceEmitter,
}

/// Deadline for coordinator `quiesce()` drains.
pub(crate) const COORDINATOR_DRAIN_BUDGET: Duration = Duration::from_secs(10);

/// Polling cadence while a loop waits behind a latched timeout gate.
pub(crate) const LATCHED_RETRY_INTERVAL: Duration = Duration::from_secs(1);

/// Deadline for draining DashPay payment-hook tasks at shutdown.
pub(crate) const PAYMENT_DRAIN_BUDGET: Duration = Duration::from_secs(10);

/// Post-abort confirmation grace for one payment-hook task.
pub(crate) const PAYMENT_ABORT_GRACE: Duration = Duration::from_secs(1);

/// Deadline for joining the wallet-event adapter task at shutdown.
const EVENT_ADAPTER_JOIN_BUDGET: Duration = Duration::from_secs(10);

/// Deadline for joining the shielded balance emitter at shutdown.
#[cfg(feature = "shielded")]
const SHIELDED_BALANCE_EMITTER_JOIN_BUDGET: Duration = Duration::from_secs(10);

/// Multi-wallet coordinator with SPV sync and event handling.
pub struct PlatformWalletManager<P: PlatformWalletPersistence + 'static> {
    pub(super) sdk: Arc<dash_sdk::Sdk>,
    pub(super) wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    /// Wait-free map of registered wallets (`ArcSwap` so event handlers never
    /// contend on lifecycle writes; writers publish via `rcu`).
    pub(super) wallets: Arc<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>>,
    pub(super) lock_notify: Arc<Notify>,
    pub(super) spv_manager: Arc<SpvRuntime>,
    pub(super) platform_address_sync_manager: Arc<PlatformAddressSyncManager>,
    pub(super) identity_sync_manager: Arc<IdentitySyncManager<P>>,
    pub(super) dashpay_sync_manager: Arc<DashPaySyncManager>,
    pub(super) state_transition_watch: Arc<StateTransitionWatch>,
    pub(super) dpns_sync_manager: Arc<DpnsSyncManager>,
    pub(super) dashpay_payment_handler: Arc<DashPayPaymentHandler>,
    #[cfg(feature = "shielded")]
    pub(super) shielded_sync_manager: Arc<ShieldedSyncManager>,
    #[cfg(feature = "shielded")]
    pub(super) shielded_coordinator: Arc<RwLock<Option<Arc<NetworkShieldedCoordinator>>>>,
    #[cfg(feature = "shielded")]
    pub(super) shielded_balance_emitter_cancel: CancellationToken,
    #[cfg(feature = "shielded")]
    pub(super) shielded_balance_emitter_join: tokio::sync::Mutex<Option<JoinHandle<()>>>,
    #[cfg(all(test, feature = "shielded"))]
    pub(crate) shielded_balance_emitter_join_reached: Notify,
    #[cfg(any(test, feature = "shielded"))]
    pub(super) event_manager: Arc<PlatformEventManager>,
    pub(super) persister: Arc<P>,
    pub(crate) tracked_masternodes: Arc<TrackedMasternodeRegistry>,
    pub(super) event_adapter_cancel: CancellationToken,
    pub(super) event_adapter_join: tokio::sync::Mutex<Option<JoinHandle<()>>>,
    pub(super) registry: Arc<ThreadRegistry<WalletWorker>>,
    pub(super) sync_fault: Arc<AtomicBool>,
    pub(super) durable_cursors: DurableCursors,
    /// Per-wallet in-broadcast fence maps (intentionally retained across
    /// remove/recreate so a replacement generation inherits pending fences).
    pub(super) in_broadcast_fences: Mutex<BTreeMap<WalletId, Arc<InBroadcastFences>>>,
    #[cfg(feature = "spv-context")]
    pub(super) spv_quorum_lease: Mutex<Option<dash_context_provider::SpvSourceLease>>,
    pub(super) txo_reconcile_schedule: Arc<Mutex<TxoReconcileSchedule>>,
}

/// Keep `record`'s coverage only for DashPay receival accounts `core` actually
/// holds; returns whether any coverage entry was dropped.
pub(crate) fn retain_coverage_for_held_accounts(
    record: &mut DashPayBackfillRecord,
    core: &ManagedWalletInfo,
) -> bool {
    let held: Vec<(Identifier, Identifier, u32)> = core
        .accounts
        .dashpay_receival_accounts
        .keys()
        .map(|key| {
            (
                Identifier::from(key.user_identity_id),
                Identifier::from(key.friend_identity_id),
                key.index.get(),
            )
        })
        .collect();
    let dropped = record.retain(|owner, contact, index| held.contains(&(*owner, *contact, index)));
    if dropped && record.is_empty() {
        *record = DashPayBackfillRecord::default();
    }
    dropped
}

/// Join a cancelled tokio task in place under `budget`; on timeout or drop,
/// the live handle remains in `slot` so a later shutdown can re-join it.
async fn join_cancelled_task(
    slot: &tokio::sync::Mutex<Option<JoinHandle<()>>>,
    budget: Duration,
    label: &'static str,
    on_join_start: Option<&Notify>,
) -> WorkerStatus {
    let mut guard = slot.lock().await;
    let Some(handle) = guard.as_mut() else {
        return WorkerStatus::NotRunning;
    };
    if let Some(notify) = on_join_start {
        notify.notify_one();
    }
    match tokio::time::timeout(budget, handle).await {
        Ok(joined) => {
            *guard = None;
            match joined {
                Ok(()) => WorkerStatus::Ok,
                Err(e) if e.is_panic() => WorkerStatus::Panicked(e.to_string()),
                Err(e) => WorkerStatus::Stopped(Some(e.to_string())),
            }
        }
        Err(_) => {
            tracing::warn!("{label} did not join within {budget:?}; kept for a later shutdown");
            WorkerStatus::Timeout
        }
    }
}

impl<P: PlatformWalletPersistence + 'static> PlatformWalletManager<P> {
    /// Create a new `PlatformWalletManager`.
    pub fn new(
        sdk: Arc<dash_sdk::Sdk>,
        persister: Arc<P>,
        app_handler: Arc<dyn PlatformEventHandler>,
    ) -> Self {
        let mut wallet_manager_inner = WalletManager::new(sdk.network);
        let event_receiver = wallet_manager_inner
            .take_persistence_receiver()
            .expect("persistence receiver is available exactly once on a fresh WalletManager");
        let wallet_manager = Arc::new(RwLock::new(wallet_manager_inner));
        let wallets = Arc::new(ArcSwap::from_pointee(BTreeMap::new()));
        let lock_notify = Arc::new(Notify::new());
        let registry = ThreadRegistry::<WalletWorker>::new();
        let sync_fault = Arc::new(AtomicBool::new(false));
        let durable_cursors = DurableCursors::default();

        let event_adapter_cancel = CancellationToken::new();
        let event_adapter_join = spawn_wallet_event_adapter_with_durable_cursors(
            Arc::clone(&wallet_manager),
            Arc::downgrade(&persister),
            event_receiver,
            Arc::clone(&sync_fault),
            Arc::clone(&durable_cursors),
            event_adapter_cancel.clone(),
        );

        let lock_handler = Arc::new(LockNotifyHandler::new(Arc::clone(&lock_notify)));
        let balance_handler = Arc::new(BalanceUpdateHandler::new(&wallets));
        let spend_observation_handler = Arc::new(SpendObservationHandler::new(&wallets));
        let dashpay_payment_handler = Arc::new(DashPayPaymentHandler::new(
            Arc::clone(&wallet_manager),
            Arc::clone(&persister) as Arc<dyn PlatformWalletPersistence>,
        ));
        let event_manager = Arc::new(PlatformEventManager::new(vec![
            app_handler,
            lock_handler,
            balance_handler,
            spend_observation_handler,
            Arc::clone(&dashpay_payment_handler) as Arc<dyn PlatformEventHandler>,
        ]));

        let spv_manager = Arc::new(SpvRuntime::new(
            Arc::clone(&wallet_manager),
            Arc::clone(&event_manager),
        ));
        let platform_address_sync_manager = Arc::new(PlatformAddressSyncManager::new(
            Arc::clone(&wallets),
            Arc::clone(&event_manager),
            Arc::clone(&registry),
        ));
        let identity_sync_manager = Arc::new(IdentitySyncManager::new(
            Arc::clone(&sdk),
            Arc::clone(&persister),
            Arc::clone(&registry),
        ));
        let dashpay_sync_manager = Arc::new(DashPaySyncManager::new(
            Arc::clone(&wallets),
            Arc::clone(&registry),
        ));
        let state_transition_watch = StateTransitionWatch::new(
            Arc::clone(&sdk),
            Arc::clone(&wallets),
            Arc::clone(&platform_address_sync_manager),
            Arc::clone(&dashpay_sync_manager),
            Arc::clone(&registry),
        );
        let dpns_sync_manager = Arc::new(DpnsSyncManager::new(
            Arc::clone(&wallets),
            Arc::clone(&registry),
            Arc::clone(&event_manager),
        ));
        #[cfg(feature = "shielded")]
        let shielded_coordinator = Arc::new(RwLock::new(None));
        #[cfg(feature = "shielded")]
        let shielded_sync_manager = Arc::new(ShieldedSyncManager::new(
            Arc::clone(&event_manager),
            Arc::clone(&shielded_coordinator),
            Arc::clone(&registry),
        ));

        Self {
            sdk,
            wallet_manager,
            wallets,
            lock_notify,
            spv_manager,
            platform_address_sync_manager,
            identity_sync_manager,
            dashpay_sync_manager,
            state_transition_watch,
            dpns_sync_manager,
            dashpay_payment_handler,
            #[cfg(feature = "shielded")]
            shielded_sync_manager,
            #[cfg(feature = "shielded")]
            shielded_coordinator,
            #[cfg(feature = "shielded")]
            shielded_balance_emitter_cancel: CancellationToken::new(),
            #[cfg(feature = "shielded")]
            shielded_balance_emitter_join: tokio::sync::Mutex::new(None),
            #[cfg(all(test, feature = "shielded"))]
            shielded_balance_emitter_join_reached: Notify::new(),
            #[cfg(any(test, feature = "shielded"))]
            event_manager,
            persister,
            tracked_masternodes: Arc::new(Default::default()),
            event_adapter_cancel,
            event_adapter_join: tokio::sync::Mutex::new(Some(event_adapter_join)),
            registry,
            sync_fault,
            durable_cursors,
            in_broadcast_fences: Mutex::new(BTreeMap::new()),
            #[cfg(feature = "spv-context")]
            spv_quorum_lease: Mutex::new(None),
            txo_reconcile_schedule: Arc::default(),
        }
    }

    /// Remove `wallet_id` from `wm` while preserving its retired rewind barrier
    /// state in `durable_cursors` for any same-id successor and the adapter.
    pub(super) fn remove_from_wallet_manager(
        &self,
        wm: &mut WalletManager<PlatformWalletInfo>,
        wallet_id: &WalletId,
    ) -> Result<(), key_wallet_manager::WalletError> {
        let (_, info) = wm.remove_wallet(wallet_id)?;
        let retiring = info
            .rewind_barrier
            .retire(WalletInfoInterface::account_generation(&info));
        let mut retired = self.durable_cursors.retired();
        let entry = retired.entry(*wallet_id).or_default();
        entry.in_flight = entry.in_flight.saturating_add(retiring.in_flight);
        entry.epoch = entry.epoch.max(retiring.epoch);
        entry.account_generation = entry.account_generation.max(retiring.account_generation);
        Ok(())
    }

    /// Settle the host's DashPay backfill record for `wallet_id` under the
    /// `durable_cursors` lock before publication.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn settle_published_backfill(
        &self,
        durable_cursors: &mut BTreeMap<WalletId, DurableCursor>,
        wallet_id: WalletId,
        record: DashPayBackfillRecord,
        dropped: bool,
        own_cursor: u32,
        snapshot_cursor: u32,
    ) -> Result<DashPayBackfillRecord, PlatformWalletError> {
        let durable = persists_backfill_coverage(&*self.persister);
        let predecessor = durable_cursors.contains_key(&wallet_id);
        let held_on_host = !record.is_empty() || dropped;
        let record = if durable {
            record
        } else {
            DashPayBackfillRecord::default()
        };
        let replace = if durable {
            dropped || predecessor
        } else {
            held_on_host
        };
        if !replace {
            return Ok(record);
        }
        let host_cursor = durable_cursors
            .get(&wallet_id)
            .map_or(snapshot_cursor, |entry| entry.height);
        let cursor = (!record.is_empty() && own_cursor < host_cursor).then_some(own_cursor);
        tracing::info!(
            wallet_id = %hex::encode(wallet_id),
            covered = record.covered().len(),
            dropped,
            predecessor,
            durable,
            cursor = ?cursor,
            "the host's DashPay backfill record is replaced with the one this wallet \
             carries before the wallet is published"
        );
        let changeset = PlatformWalletChangeSet {
            core: cursor.map(|cursor| CoreChangeSet {
                synced_height: Some(cursor),
                synced_height_is_rewind: true,
                ..CoreChangeSet::default()
            }),
            dashpay_backfill: Some(record.clone()),
            ..PlatformWalletChangeSet::default()
        };
        let persister = WalletPersister::new(
            wallet_id,
            Arc::clone(&self.persister) as Arc<dyn PlatformWalletPersistence>,
        );
        persister.store_durably(changeset).map_err(|not_durable| {
            tracing::error!(
                wallet_id = %hex::encode(wallet_id),
                error = %not_durable,
                "the replaced DashPay backfill record is not known to be on the host; \
                 the wallet was not published"
            );
            persister.classify_not_durable(not_durable)
        })?;
        if let Some(cursor) = cursor {
            durable_cursors.insert(wallet_id, DurableCursor::at(cursor));
        }
        Ok(record)
    }

    /// Hand a newly published wallet any barrier state a removed same-id
    /// predecessor left behind.
    pub(super) fn inherit_rewind_barrier(
        &self,
        wm: &mut WalletManager<PlatformWalletInfo>,
        wallet_id: &WalletId,
    ) {
        let retired = self.durable_cursors.retired().remove(wallet_id);
        if let (Some(retired), Some(info)) = (retired, wm.get_wallet_info_mut(wallet_id)) {
            info.rewind_barrier.inherit(retired);
        }
    }

    /// Return the per-wallet in-broadcast fence map for `wallet_id`.
    pub(super) fn in_broadcast_fences_for(&self, wallet_id: &WalletId) -> Arc<InBroadcastFences> {
        Arc::clone(
            lock_unpoisoned(&self.in_broadcast_fences)
                .entry(*wallet_id)
                .or_default(),
        )
    }

    /// Whether the wallet-event adapter has frozen a durable sync watermark
    /// during this manager instance's lifetime.
    pub fn sync_fault_detected(&self) -> bool {
        self.sync_fault.load(Ordering::Relaxed)
    }

    /// Build a [`ShieldedOpContext`] for `wallet_id`, failing with
    /// `WalletNotFound` or `ShieldedNotBound`.
    #[cfg(feature = "shielded")]
    pub(in crate::manager) async fn shielded_op_context(
        &self,
        wallet_id: &WalletId,
    ) -> Result<ShieldedOpContext, PlatformWalletError> {
        let wallet = self
            .get_wallet(wallet_id)
            .await
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(wallet_id)))?;
        let coordinator = self
            .shielded_coordinator()
            .await
            .ok_or(PlatformWalletError::ShieldedNotBound)?;
        Ok(ShieldedOpContext {
            wallet,
            coordinator,
            sync: self.shielded_sync_arc(),
        })
    }

    /// Configure network-scoped shielded support at `db_path` (idempotent for
    /// the same path; rejects a different path).
    #[cfg(feature = "shielded")]
    pub async fn configure_shielded(
        &self,
        db_path: impl AsRef<Path>,
    ) -> Result<(), PlatformWalletError> {
        let db_path: PathBuf = db_path.as_ref().to_path_buf();

        let mut slot = self.shielded_coordinator.write().await;
        if let Some(existing) = slot.as_ref() {
            if existing.db_path() == db_path.as_path() {
                let existing = Arc::clone(existing);
                drop(slot);
                self.restore_private_payments_without_waiting(&existing, false)
                    .await;
                return Ok(());
            }
            return Err(PlatformWalletError::ShieldedStoreError(format!(
                "shielded already configured at {} — refusing to repoint at {}",
                existing.db_path().display(),
                db_path.display(),
            )));
        }

        let store =
            FileBackedShieldedStore::open_path(&db_path, 100).map_err(PlatformWalletError::from)?;
        let coordinator = Arc::new(NetworkShieldedCoordinator::new(
            Arc::clone(&self.sdk),
            self.sdk.network,
            db_path,
            store,
        ));

        let em_progress = Arc::clone(&self.event_manager);
        coordinator.install_progress_handler(Some(Arc::new(move |scanned, height| {
            em_progress.on_shielded_sync_progress(scanned, height);
        })));
        let em_tree = Arc::clone(&self.event_manager);
        coordinator.install_tree_progress_handler(Some(Arc::new(move |leaves, target| {
            em_tree.on_shielded_tree_progress(leaves, target);
        })));

        {
            let mut join = self.shielded_balance_emitter_join.lock().await;
            if self.shielded_balance_emitter_cancel.is_cancelled() {
                tracing::warn!(
                    "shielded configured after shutdown; no balance updates are emitted"
                );
            } else {
                let em_balance = Arc::clone(&self.event_manager);
                *join = Some(spawn_balance_emitter(
                    Arc::clone(&coordinator),
                    Arc::new(move |update: &ShieldedBalanceUpdate| {
                        em_balance.on_shielded_balance_changed(update);
                    }),
                    self.shielded_balance_emitter_cancel.clone(),
                ));
            }
        }
        *slot = Some(Arc::clone(&coordinator));
        drop(slot);
        self.restore_private_contact_payment_holds(&coordinator)
            .await;
        Ok(())
    }

    #[cfg(feature = "shielded")]
    pub(crate) async fn restore_private_contact_payment_holds(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) {
        let wallets: Vec<Arc<PlatformWallet>> = self.wallets.load().values().cloned().collect();
        for wallet in wallets {
            if !wallet.private_payments_held().await
                && !coordinator.may_journal_private_payments_of(wallet.wallet_id())
            {
                continue;
            }
            if let Err(error) = wallet.restore_private_contact_payments(coordinator).await {
                tracing::warn!(
                    wallet_id = %hex::encode(wallet.wallet_id()),
                    %error,
                    "unconfirmed private contact request payments not restored; the wallet's \
                     contact requests stay held until a restoration succeeds"
                );
            }
        }
    }

    #[cfg(feature = "shielded")]
    pub(crate) async fn restore_private_payments_without_waiting(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        journaled_too: bool,
    ) {
        let wallets: Vec<Arc<PlatformWallet>> = self.wallets.load().values().cloned().collect();
        for wallet in wallets {
            if wallet.private_payments_held().await
                || (journaled_too
                    && coordinator.may_journal_private_payments_of(wallet.wallet_id()))
            {
                wallet.restore_private_payments_or_defer(coordinator).await;
            }
        }
    }

    #[cfg(feature = "shielded")]
    pub(crate) async fn hold_or_restore_private_payments(&self, wallet: &PlatformWallet) {
        match self.shielded_coordinator().await {
            Some(coordinator) => {
                wallet.restore_private_payments_or_defer(&coordinator).await;
            }
            None if wallet.persister().persists_private_contact_scan_state() => {
                wallet
                    .persister()
                    .hold_until_private_payments_restored()
                    .await;
            }
            None => {}
        }
    }

    #[cfg(feature = "shielded")]
    pub(crate) async fn restore_private_payments_configured_since(&self, wallet: &PlatformWallet) {
        if let Some(coordinator) = self.shielded_coordinator().await {
            if wallet.private_payments_held().await {
                wallet.restore_private_payments_or_defer(&coordinator).await;
            }
        }
    }

    /// Snapshot of the currently installed shielded coordinator, if configured.
    #[cfg(feature = "shielded")]
    pub async fn shielded_coordinator(&self) -> Option<Arc<NetworkShieldedCoordinator>> {
        self.shielded_coordinator.read().await.clone()
    }

    /// Quiesce shielded sync and reset the network coordinator + on-disk
    /// commitment tree. Fails closed if an operation is in progress, sync does
    /// not drain, or no coordinator is installed.
    #[cfg(feature = "shielded")]
    pub async fn clear_shielded(&self) -> Result<(), PlatformWalletError> {
        let coordinator = self.shielded_coordinator().await;
        let admission = coordinator
            .as_deref()
            .map(NetworkShieldedCoordinator::try_admit_clear)
            .transpose()?;
        let _clearing = self.registry.hold_clearing(WalletWorker::ShieldedSync);
        let Some(_quiesced) = self.shielded_sync_manager.quiesce_held().await else {
            return Err(PlatformWalletError::ShutdownIncomplete(
                "shielded sync pass did not drain within the quiesce budget; \
                 clear aborted — retry once sync is idle"
                    .to_string(),
            ));
        };
        let Some(admission) = admission else {
            tracing::error!(
                "clear_shielded: no shielded coordinator installed on this manager — the \
                 on-disk commitment tree cannot be reset."
            );
            return Err(PlatformWalletError::ShieldedStoreError(
                "shielded clear requested but no coordinator is configured on this manager — \
                 on-disk tree not reset"
                    .to_string(),
            ));
        };
        admission.clear().await
    }

    /// Quiesce platform-address sync and reset the sync watermark and cached
    /// balances across all registered wallets.
    pub async fn reset_platform_address_sync_state(&self) -> Result<(), PlatformWalletError> {
        let _clearing = self
            .registry
            .hold_clearing(WalletWorker::PlatformAddressSync);
        let Some(_quiesced) = self.platform_address_sync_manager.quiesce_held().await else {
            return Err(PlatformWalletError::ShutdownIncomplete(
                "platform-address sync pass did not drain within the quiesce budget; \
                 reset aborted — retry once sync is idle"
                    .to_string(),
            ));
        };

        let wallets: Vec<Arc<PlatformWallet>> = self.wallets.load().values().cloned().collect();
        let mut unreachable = Vec::new();
        for wallet in wallets {
            match wallet.platform().reset_sync_state().await {
                Err(PlatformWalletError::WalletNotFound(_)) => {
                    let wallet_id = wallet.wallet_id();
                    let current = self
                        .wallets
                        .load()
                        .get(&wallet_id)
                        .cloned()
                        .filter(|current| !Arc::ptr_eq(current, &wallet));
                    let reset = match current {
                        Some(current) => match current.platform().reset_sync_state().await {
                            Err(PlatformWalletError::WalletNotFound(_)) => false,
                            other => other.map(|()| true)?,
                        },
                        None => false,
                    };
                    if !reset
                        && self
                            .wallet_manager
                            .read()
                            .await
                            .get_wallet_info(&wallet_id)
                            .is_some()
                    {
                        unreachable.push(wallet_id);
                    }
                }
                other => other?,
            }
        }
        if let Some(wallet_id) = unreachable.first() {
            return Err(PlatformWalletError::ShutdownIncomplete(format!(
                "the platform address state of wallet {} was not reset: a wallet is being \
                 registered under that id and cannot be reached yet; reset incomplete, \
                 retry once the registration has finished",
                hex::encode(wallet_id)
            )));
        }
        Ok(())
    }

    /// Stop SPV, drain payment hooks and coordinators (sealing admission), join
    /// coordinator threads, and drain the emitter and wallet-event adapter.
    /// Idempotent.
    pub async fn shutdown(&self) -> ShutdownReport<WalletWorker> {
        #[cfg(feature = "spv-context")]
        self.withdraw_spv_quorums();

        let spv_status = match self.stop_spv_then_release_txo_reconcile_holds().await {
            Ok(()) => WorkerStatus::Ok,
            Err(error) => {
                tracing::warn!(?error, "SPV shutdown failed");
                WorkerStatus::Error(error.to_string())
            }
        };

        let payments_drained = self
            .dashpay_payment_handler
            .quiesce_within(PAYMENT_DRAIN_BUDGET)
            .await;

        let shielded_drain = async {
            #[cfg(feature = "shielded")]
            {
                self.shielded_sync_manager
                    .quiesce_sealed_within(COORDINATOR_DRAIN_BUDGET)
                    .await
            }
            #[cfg(not(feature = "shielded"))]
            {
                true
            }
        };
        let (pa_drained, id_drained, dp_drained, dpns_drained, _sh_drained) = tokio::join!(
            self.platform_address_sync_manager
                .quiesce_sealed_within(COORDINATOR_DRAIN_BUDGET),
            self.identity_sync_manager
                .quiesce_sealed_within(COORDINATOR_DRAIN_BUDGET),
            self.dashpay_sync_manager
                .quiesce_sealed_within(COORDINATOR_DRAIN_BUDGET),
            self.dpns_sync_manager
                .quiesce_sealed_within(COORDINATOR_DRAIN_BUDGET),
            shielded_drain,
        );

        let mut report = self.registry.shutdown().await;

        let drains = [
            (WalletWorker::PlatformAddressSync, pa_drained),
            (WalletWorker::IdentitySync, id_drained),
            (WalletWorker::DashPaySync, dp_drained),
            (WalletWorker::DpnsSync, dpns_drained),
            #[cfg(feature = "shielded")]
            (WalletWorker::ShieldedSync, _sh_drained),
        ];
        for (worker, drained) in drains {
            if !drained {
                let status = report
                    .per_worker
                    .entry(worker)
                    .or_insert(WorkerStatus::Timeout);
                if status.is_clean() {
                    *status = WorkerStatus::Timeout;
                }
            }
        }

        report.per_worker.insert(WalletWorker::Spv, spv_status);

        #[cfg(feature = "shielded")]
        {
            self.shielded_balance_emitter_cancel.cancel();
            #[cfg(test)]
            let on_start = Some(&self.shielded_balance_emitter_join_reached);
            #[cfg(not(test))]
            let on_start = None;
            let emitter_status = join_cancelled_task(
                &self.shielded_balance_emitter_join,
                SHIELDED_BALANCE_EMITTER_JOIN_BUDGET,
                "shielded balance emitter",
                on_start,
            )
            .await;
            report
                .per_worker
                .insert(WalletWorker::ShieldedBalanceEmitter, emitter_status);
        }

        report.per_worker.insert(
            WalletWorker::DashPayPayments,
            if payments_drained {
                WorkerStatus::Ok
            } else {
                WorkerStatus::Timeout
            },
        );

        self.event_adapter_cancel.cancel();
        let adapter_status = join_cancelled_task(
            &self.event_adapter_join,
            EVENT_ADAPTER_JOIN_BUDGET,
            "wallet event adapter",
            None,
        )
        .await;
        report
            .per_worker
            .insert(WalletWorker::EventAdapter, adapter_status);

        report
    }
}

impl<P: PlatformWalletPersistence + 'static> Drop for PlatformWalletManager<P> {
    fn drop(&mut self) {
        #[cfg(feature = "spv-context")]
        self.withdraw_spv_quorums();
        self.event_adapter_cancel.cancel();
        #[cfg(feature = "shielded")]
        self.shielded_balance_emitter_cancel.cancel();
        self.registry.cancel(WalletWorker::StateTransitionWatch);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::OnceLock;

    use dash_async::WorkerStatus;
    use dash_spv::EventHandler;
    use key_wallet::account::StandardAccountType;
    use key_wallet::mnemonic::Mnemonic;
    use key_wallet::wallet::balance::WalletCoreBalance;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::Network;
    use key_wallet_manager::WalletInterface;

    use super::*;
    use crate::broadcaster::SpvBroadcaster;
    use crate::changeset::flush_ledger::FlushLedgers;
    use crate::changeset::{ClientStartState, FlushLedger, PersistenceError, PersistenceErrorKind};
    use crate::events::WalletEvent;
    use crate::test_support::doubles::{mock_testnet_sdk, NoopEventHandler};
    use crate::test_support::persisters::RecordingPersister;
    use crate::test_support::{
        funded_wallet_manager, observed_spend_event, test_platform_wallet_manager,
    };
    #[cfg(feature = "shielded")]
    use crate::wallet::persister::NotDurable;
    #[cfg(feature = "shielded")]
    use crate::wallet::shielded::store::ShieldedStore;

    const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
         abandon abandon abandon abandon abandon about";

    fn make_manager() -> Arc<PlatformWalletManager<RecordingPersister>> {
        Arc::new(PlatformWalletManager::new(
            Arc::new(mock_testnet_sdk()),
            Arc::new(RecordingPersister::new()),
            Arc::new(NoopEventHandler) as Arc<dyn PlatformEventHandler>,
        ))
    }

    fn dummy_block_processed(wallet_id: WalletId, balance: WalletCoreBalance) -> WalletEvent {
        WalletEvent::BlockProcessed {
            wallet_id,
            height: 1_000,
            chain_lock: None,
            inserted: vec![],
            updated: vec![],
            matured: vec![],
            balance,
            account_balances: BTreeMap::new(),
            addresses_derived: vec![],
            locked_outpoints: vec![],
        }
    }

    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_count_its_backfill_flush_in_the_wallet_ids_flush_ledger() {
        let persister = Arc::new(RecordingPersister::new());
        persister.fail_next_write(PersistenceErrorKind::Fatal);
        let mgr = PlatformWalletManager::new(
            Arc::new(mock_testnet_sdk()),
            Arc::clone(&persister),
            Arc::new(NoopEventHandler) as Arc<dyn PlatformEventHandler>,
        );
        let wallet_id: WalletId = [7; 32];
        let earlier = WalletPersister::new(
            wallet_id,
            Arc::clone(&persister) as Arc<dyn PlatformWalletPersistence>,
        );
        assert!(!earlier.buffered_writes_lost());

        let mut cursors = mgr.durable_cursors.lock().await;
        let settled = mgr.settle_published_backfill(
            &mut cursors,
            wallet_id,
            DashPayBackfillRecord::default(),
            true,
            5,
            5,
        );
        assert!(settled.is_err());
        assert!(earlier.buffered_writes_lost());
        assert!(matches!(earlier.flush_durably(), Err(NotDurable::Lost)));

        let later = WalletPersister::new(
            wallet_id,
            Arc::clone(&persister) as Arc<dyn PlatformWalletPersistence>,
        );
        assert!(!later.buffered_writes_lost());
    }

    struct OvertakenPersister {
        ledger: OnceLock<Arc<FlushLedger>>,
        for_good: bool,
    }

    impl PlatformWalletPersistence for OvertakenPersister {
        fn store(
            &self,
            wallet_id: WalletId,
            _changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            if let Some(ledger) = self.ledger.get() {
                let failing = RecordingPersister::new();
                failing.fail_next_write(if self.for_good {
                    PersistenceErrorKind::Fatal
                } else {
                    PersistenceErrorKind::Transient
                });
                assert!(ledger.flush(&failing, wallet_id).is_err());
            }
            Ok(())
        }
        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }
        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
    }

    #[tokio::test]
    async fn should_not_publish_over_a_backfill_record_another_flush_took() {
        for for_good in [true, false] {
            let persister = Arc::new(OvertakenPersister {
                ledger: OnceLock::new(),
                for_good,
            });
            let mgr = PlatformWalletManager::new(
                Arc::new(mock_testnet_sdk()),
                Arc::clone(&persister),
                Arc::new(NoopEventHandler) as Arc<dyn PlatformEventHandler>,
            );
            let wallet_id: WalletId = [7; 32];
            persister
                .ledger
                .set(
                    FlushLedgers::of_backend(
                        &(Arc::clone(&persister) as Arc<dyn PlatformWalletPersistence>),
                    )
                    .of(wallet_id),
                )
                .expect("set once");

            let mut cursors = mgr.durable_cursors.lock().await;
            let settled = mgr.settle_published_backfill(
                &mut cursors,
                wallet_id,
                DashPayBackfillRecord::default(),
                true,
                5,
                5,
            );
            match settled {
                Err(PlatformWalletError::PersisterFlush(error)) => {
                    assert_eq!(error.is_transient(), !for_good);
                }
                other => panic!("expected PersisterFlush, got {other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn constructor_wires_spend_observation_into_the_event_fanout() {
        let mgr = make_manager();
        let (wallet_manager, wallet_id, generation, _signer) =
            funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let spv = Arc::new(SpvRuntime::new(
            Arc::clone(&wallet_manager),
            Arc::new(PlatformEventManager::new(Vec::new())),
        ));
        let wallet = Arc::new(PlatformWallet::new(
            Arc::new(mock_testnet_sdk()),
            wallet_id,
            wallet_manager,
            Arc::clone(&generation),
            Arc::new(Notify::new()),
            Arc::new(RecordingPersister::new()) as Arc<dyn PlatformWalletPersistence>,
            Arc::new(SpvBroadcaster::new(spv)),
            Arc::new(AtomicBool::new(false)),
            DurableCursors::default(),
        ));
        mgr.wallets.rcu(|wallets| {
            let mut next = BTreeMap::clone(wallets);
            next.insert(wallet_id, Arc::clone(&wallet));
            next
        });

        let tx = dashcore::Transaction {
            version: 2,
            lock_time: 0,
            input: vec![dashcore::TxIn {
                previous_output: dashcore::OutPoint {
                    txid: dashcore::Txid::from_slice(&[9u8; 32]).expect("txid"),
                    vout: 0,
                },
                script_sig: dashcore::ScriptBuf::new(),
                sequence: 0xffff_ffff,
                witness: dashcore::Witness::new(),
            }],
            output: Vec::new(),
            special_transaction_payload: None,
        };
        generation.pin_in_broadcast(&tx).settle_pending_spend();
        assert!(generation.in_broadcast_conflict(&tx).is_some());

        mgr.event_manager
            .on_wallet_event(&observed_spend_event(wallet_id, &tx));
        assert!(generation.in_broadcast_conflict(&tx).is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn shutdown_joins_started_coordinators_and_is_idempotent() {
        let mgr = make_manager();
        Arc::clone(&mgr.identity_sync_manager).start();
        Arc::clone(&mgr.platform_address_sync_manager).start();
        Arc::clone(&mgr.dashpay_sync_manager).start();
        Arc::clone(&mgr.dpns_sync_manager).start();
        #[cfg(feature = "shielded")]
        Arc::clone(&mgr.shielded_sync_manager).start();

        let report = mgr.shutdown().await;
        assert!(report.all_clean(), "clean shutdown: {report:?}");
        for worker in [
            WalletWorker::IdentitySync,
            WalletWorker::PlatformAddressSync,
            WalletWorker::DashPaySync,
            WalletWorker::DpnsSync,
            #[cfg(feature = "shielded")]
            WalletWorker::ShieldedSync,
            WalletWorker::StateTransitionWatch,
        ] {
            assert_eq!(report.per_worker.get(&worker), Some(&WorkerStatus::Ok));
        }
        for worker in [
            WalletWorker::Spv,
            WalletWorker::DashPayPayments,
            WalletWorker::EventAdapter,
        ] {
            assert!(report
                .per_worker
                .get(&worker)
                .is_some_and(WorkerStatus::is_clean));
        }

        assert!(mgr.shutdown().await.all_clean());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_joined_shutdown_commits_the_watermarks_a_live_manager_buffered() {
        const TIP: u32 = 64;
        let highest_synced_height = Arc::new(AtomicU32::new(0));
        let highest = Arc::clone(&highest_synced_height);
        let persister = Arc::new(RecordingPersister::new().on_store(move |_wid, cs| {
            if let Some(height) = cs.core.as_ref().and_then(|c| c.synced_height) {
                highest.fetch_max(height, Ordering::SeqCst);
            }
        }));
        let manager = PlatformWalletManager::new(
            Arc::new(mock_testnet_sdk()),
            persister,
            Arc::new(NoopEventHandler) as Arc<dyn PlatformEventHandler>,
        );

        let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
        let wallet_id = manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &seed,
                WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
            .unwrap()
            .wallet_id();

        {
            let mut wm = manager.wallet_manager.write().await;
            for height in 1..=TIP {
                wm.update_wallet_synced_height(&wallet_id, height);
            }
        }

        let report = manager.shutdown().await;
        assert_eq!(
            report.per_worker.get(&WalletWorker::EventAdapter),
            Some(&WorkerStatus::Ok)
        );
        assert_eq!(highest_synced_height.load(Ordering::SeqCst), TIP);
    }

    #[tokio::test(start_paused = true)]
    async fn reset_platform_address_state_fails_closed_on_a_wedged_pass() {
        let mgr = make_manager();
        assert!(mgr.platform_address_sync().wedge_sync_slot_for_test());

        let error = tokio::time::timeout(
            Duration::from_secs(30),
            mgr.reset_platform_address_sync_state(),
        )
        .await
        .expect("bounded")
        .expect_err("wedged pass aborts reset");
        assert!(matches!(error, PlatformWalletError::ShutdownIncomplete(_)));
        assert!(!mgr.registry.is_clearing(WalletWorker::PlatformAddressSync));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn balance_snapshot_survives_wallets_map_write_contention() {
        let (manager, wallet_id) = test_platform_wallet_manager().await;
        let wallet = manager.get_wallet(&wallet_id).await.unwrap();
        let handler = BalanceUpdateHandler::new(&manager.wallets);

        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let wallets_for_writer = Arc::clone(&manager.wallets);
        let writer = std::thread::spawn(move || {
            let mut parked = false;
            wallets_for_writer.rcu(|current| {
                if !parked {
                    parked = true;
                    let _ = entered_tx.send(());
                    let _ = release_rx.recv();
                }
                Arc::clone(current)
            });
        });
        entered_rx.recv().unwrap();

        let corrected = WalletCoreBalance::new(1_234, 0, 0, 0);
        handler.on_wallet_event(&dummy_block_processed(wallet_id, corrected));
        assert_eq!(wallet.balance().confirmed(), corrected.confirmed());

        release_tx.send(()).unwrap();
        writer.join().unwrap();
    }

    #[cfg(feature = "shielded")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_refuse_a_shielded_clear_and_keep_the_sync_loop_while_an_operation_is_admitted()
    {
        let manager = make_manager();
        let dir = tempfile::tempdir().unwrap();
        manager
            .configure_shielded(dir.path().join("tree.sqlite"))
            .await
            .unwrap();
        let coordinator = manager.shielded_coordinator().await.unwrap();
        coordinator
            .store()
            .write()
            .await
            .append_commitment(&[7u8; 32], true)
            .unwrap();
        manager.shielded_sync_arc().start();
        assert!(manager.shielded_sync().is_running());

        let operation = coordinator.operation_guard().await;
        let refused = tokio::time::timeout(Duration::from_secs(10), manager.clear_shielded())
            .await
            .unwrap();
        assert!(matches!(
            refused,
            Err(PlatformWalletError::ShieldedOperationInProgress)
        ));
        assert!(manager.shielded_sync().is_running());
        assert_eq!(coordinator.store().read().await.tree_size().unwrap(), 1);

        drop(operation);
        manager.clear_shielded().await.unwrap();
        assert!(!manager.shielded_sync().is_running());
        assert_eq!(coordinator.store().read().await.tree_size().unwrap(), 0);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_deliver_a_balance_event_through_the_manager_fanout_to_a_live_wallet() {
        let (manager, wallet_id) = test_platform_wallet_manager().await;
        let wallet = manager.get_wallet(&wallet_id).await.unwrap();
        assert_ne!(wallet.balance().confirmed(), 4_321);

        let snapshot = WalletCoreBalance::new(4_321, 0, 0, 0);
        manager
            .event_manager
            .on_wallet_event(&dummy_block_processed(wallet_id, snapshot));
        assert_eq!(wallet.balance().confirmed(), snapshot.confirmed());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dropping_the_manager_does_not_abort_the_adapter_task() {
        let manager = make_manager();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
        let (done_tx, done_rx) = tokio::sync::oneshot::channel::<()>();
        let sentinel = tokio::spawn(async move {
            let _ = release_rx.await;
            let _ = done_tx.send(());
        });
        manager.event_adapter_join.lock().await.replace(sentinel);

        drop(manager);

        release_tx.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), done_rx)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn should_report_an_incomplete_reset_for_a_wallet_whose_registration_is_not_published() {
        let manager = make_manager();
        let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
        let register = || {
            manager.create_wallet_from_seed_bytes(
                Network::Testnet,
                &seed,
                WalletAccountCreationOptions::Default,
                Some(0),
            )
        };
        let publish = |wallet: &Arc<PlatformWallet>| {
            manager.wallets.rcu(|wallets| {
                let mut next = BTreeMap::clone(wallets);
                next.insert(wallet.wallet_id(), Arc::clone(wallet));
                next
            });
        };

        let old = register().await.unwrap();
        let wallet_id = old.wallet_id();
        manager.remove_wallet(&wallet_id).await.unwrap();
        let current = register().await.unwrap();
        assert_eq!(current.wallet_id(), wallet_id);
        current.platform().restore_sync_state(120, 999, 119).await;

        publish(&old);
        let incomplete = manager.reset_platform_address_sync_state().await;
        assert!(matches!(
            &incomplete,
            Err(PlatformWalletError::ShutdownIncomplete(_))
        ));
        assert!(incomplete.unwrap_err().is_retryable());
        assert_eq!(current.platform().sync_watermark().await, Some(119));

        publish(&current);
        manager.reset_platform_address_sync_state().await.unwrap();
        assert_eq!(current.platform().sync_watermark().await, None);

        manager.remove_wallet(&wallet_id).await.unwrap();
        publish(&current);
        manager.reset_platform_address_sync_state().await.unwrap();
    }
}
