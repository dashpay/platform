//! Multi-wallet manager with SPV coordination.

use crate::WalletResult;
pub mod accessors;
pub(crate) mod asset_lock_catch_up;
pub mod dashpay_sync;
pub mod dpns_sync;
mod identity_removal;
pub mod identity_sync;
mod load;
pub mod pending_operations;
pub(crate) mod pending_resends;
#[cfg(test)]
pub(crate) use load::pool_validations_on_this_thread;
pub use load::{restore_account_address_pools, AddressPoolRestoreStats};
mod persistence_load;
pub mod platform_address_sync;
#[cfg(feature = "shielded")]
mod shielded_spend;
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

pub(crate) use persistence_load::run_blocking_load;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use dash_async::{ShutdownReport, ThreadRegistry, WorkerConfig, WorkerStatus, DEFAULT_JOIN_BUDGET};
use tokio::sync::{Notify, RwLock};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use dpp::prelude::Identifier;
use key_wallet::wallet::ManagedWalletInfo;
use key_wallet_manager::WalletManager;

use crate::broadcaster::SpvBroadcaster;
#[cfg(test)]
use crate::broadcaster::SpvChannel;
use crate::changeset::{
    persists_backfill_coverage, spawn_wallet_event_adapter_with_durable_cursors, CommitQueue,
    CoreChangeSet, DashPayBackfillRecord, DurableCursor, DurableCursors, PersistenceError,
    PersistenceErrorKind, PlatformWalletChangeSet, PlatformWalletPersistence, Settlement,
    WalletCommits,
};
use crate::error::PlatformWalletError;
use crate::events::{PlatformEventHandler, PlatformEventManager};
use crate::manager::asset_lock_catch_up::AssetLockCatchUpManager;
use crate::manager::dashpay_sync::DashPaySyncManager;
use crate::manager::dpns_sync::DpnsSyncManager;
use crate::manager::identity_sync::IdentitySyncManager;
use crate::manager::identity_sync::TokenReadsOnDemand;
use crate::manager::pending_operations::PendingOperationsManager;
use crate::manager::pending_resends::PendingResendsManager;
use crate::manager::platform_address_sync::PlatformAddressSyncManager;
#[cfg(feature = "shielded")]
use crate::manager::shielded_sync::ShieldedSyncManager;
use crate::manager::state_transition_watch::{StateTransitionWatch, Woken};
use crate::manager::txo_reconcile::TxoReconcileSchedule;
use crate::outbox::store::{InMemoryOutboxStore, OutboxStore};
use crate::outbox::view::PendingOperationInfo;
use crate::outbox::Outbox;
use crate::spv::SpvRuntime;
use crate::wallet::asset_lock::LockNotifyHandler;
use crate::wallet::core::{
    BalanceUpdateHandler, CoreWallet, SpendObservationHandler, WalletGeneration,
};
use crate::wallet::identity::network::DashPayPaymentHandler;
#[cfg(feature = "shielded")]
use crate::wallet::identity::network::{ConfiguredBatchStore, PendingBatchStore};
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
#[cfg(feature = "shielded")]
use crate::wallet::shielded::balance_emitter::run_balance_emitter;
#[cfg(feature = "shielded")]
use crate::wallet::shielded::operations::learn_network_version;
#[cfg(feature = "shielded")]
use crate::wallet::shielded::{NetworkShieldedCoordinator, ShieldedBalanceUpdate};
use crate::wallet::PlatformWallet;

/// Registry key identifying each background worker the manager joins at
/// shutdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum WalletWorker {
    /// Platform-address (BLAST / DIP-17) balance sync coordinator.
    PlatformAddressSync,
    /// Per-identity token-state sync coordinator.
    IdentitySync,
    /// DashPay (contact requests + profiles) sync coordinator.
    DashPaySync,
    /// DPNS username-marketplace sync coordinator.
    DpnsSync,
    /// Shielded (Orchard) note sync coordinator.
    ShieldedSync,
    /// The state transition stream that wakes the platform address and
    /// DashPay coordinators, started with the first of them.
    StateTransitionWatch,
    /// The resume loop, which finds the outcome of operations that were sent
    /// with an unknown outcome. Started by the manager once it holds a
    /// wallet.
    PendingOperations,
    /// The catch-up loop, which finishes the asset locks an earlier process
    /// left without a proof. Started by the manager once it loaded a wallet
    /// with one.
    AssetLockCatchUp,
    /// The resend loop, which hands the sends an earlier process left
    /// unfinished to the network again. Started by the manager once it loaded
    /// a wallet with one.
    PendingResends,
    /// SPV runtime — the network event source feeding every persister- visible wallet event. Not a
    /// registry worker: `SpvRuntime::stop` owns its teardown task and bounds only the wait for it,
    /// and [`shutdown`](PlatformWalletManager::shutdown) folds the stop outcome into the report so
    /// a failed SPV stop can never hide behind a clean coordinator join.
    Spv,
    /// DashPay payment-hook tasks spawned by `DashPayPaymentHandler` in
    /// response to SPV wallet events.
    DashPayPayments,
    /// The wallet-event adapter task — the sink coordinator stores feed into. Not a registry
    /// worker: joined by [`shutdown`](PlatformWalletManager::shutdown) under a bounded budget, with
    /// the live handle re-parked on timeout so a destroy retry can re-join it.
    EventAdapter,
    /// The shielded balance emitter task, which pushes each wallet's local
    /// shielded balance state to the event handlers whenever it changes.
    ShieldedBalanceEmitter,
    /// The last attempt to store what the persister refused for now. Not clean while a store has
    /// not returned or the persister still refuses: another shutdown tries again, and dropping the
    /// manager gives the changes up. Not clean either once the persister refused one of them for
    /// good, which no later shutdown changes.
    StoreSettlement,
}

pub(crate) const COORDINATOR_DRAIN_BUDGET: Duration = Duration::from_secs(10);

pub(crate) const LATCHED_RETRY_INTERVAL: Duration = Duration::from_secs(1);

pub(crate) const PAYMENT_DRAIN_BUDGET: Duration = Duration::from_secs(10);

pub(crate) const PAYMENT_ABORT_GRACE: Duration = Duration::from_secs(1);

const EVENT_ADAPTER_JOIN_BUDGET: Duration = Duration::from_secs(10);

/// How long [`PlatformWalletManager::shutdown`] waits for the store to take what it refused before.
const STORE_SETTLE_BUDGET: Duration = Duration::from_secs(10);

#[cfg(feature = "shielded")]
const SHIELDED_BALANCE_EMITTER_JOIN_BUDGET: Duration = Duration::from_secs(10);

/// RAII holder for a coordinator's `is_syncing` slot: clears the flag on drop, **including panic
/// unwind out of a pass body**. Every pass must hold one of these instead of storing `false`
/// manually — a panicking pass that leaves `is_syncing` latched would wedge `quiesce()`'s drain
/// until its budget lapses on every subsequent teardown.
pub(crate) struct SyncSlotGuard<'a>(pub(crate) &'a AtomicBool);

impl Drop for SyncSlotGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Sync-pass admission gate shared by all coordinators.
#[derive(Default)]
pub(crate) struct QuiesceGate(Mutex<GateBookkeeping>);

#[derive(Default)]
struct GateBookkeeping {
    holds: usize,
    latched: bool,
    sealed: bool,
}

impl GateBookkeeping {
    fn should_close(&self) -> bool {
        self.sealed || self.latched || self.holds > 0
    }
}

impl QuiesceGate {
    fn lock(&self) -> MutexGuard<'_, GateBookkeeping> {
        self.0.lock().expect("quiesce gate mutex poisoned")
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.lock().should_close()
    }

    pub(crate) fn hold(&self) -> QuiesceGuard<'_> {
        self.lock().holds += 1;
        QuiesceGuard(self)
    }

    fn drain_succeeded(&self) {
        self.lock().latched = false;
    }

    pub(crate) fn latch_closed(&self) {
        self.lock().latched = true;
    }

    pub(crate) fn clear_latch_if_drained(&self, is_syncing: &AtomicBool) -> bool {
        let mut state = self.lock();
        if !is_syncing.load(Ordering::Acquire) {
            state.latched = false;
        }
        !state.latched
    }

    fn release(&self) {
        self.lock().holds -= 1;
    }

    pub(crate) fn seal(&self) {
        self.lock().sealed = true;
    }
}

/// RAII hold on a closed [`QuiesceGate`]: keeps new passes barred for as
/// long as the holder is mutating state a pass would touch, and reopens
/// the gate on drop — including `?` early-return and panic unwind.
#[must_use = "dropping the guard immediately reopens sync admission, which defeats the barrier"]
pub(crate) struct QuiesceGuard<'a>(&'a QuiesceGate);

impl Drop for QuiesceGuard<'_> {
    fn drop(&mut self) {
        self.0.release();
    }
}

pub(crate) async fn drain_pass<'a>(
    gate: &'a QuiesceGate,
    is_syncing: &std::sync::atomic::AtomicBool,
    stop: impl FnOnce(),
    budget: Duration,
) -> Option<QuiesceGuard<'a>> {
    let guard = gate.hold();
    stop();
    let deadline = tokio::time::Instant::now() + budget;
    while is_syncing.load(std::sync::atomic::Ordering::Acquire) {
        if tokio::time::Instant::now() >= deadline {
            gate.latch_closed();
            drop(guard);
            return None;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    gate.drain_succeeded();
    Some(guard)
}

pub(crate) fn coordinator_worker_config() -> WorkerConfig {
    WorkerConfig {
        join_budget: DEFAULT_JOIN_BUDGET,
        stack_size: None,
    }
}

/// Multi-wallet coordinator with SPV sync and event handling.
pub struct PlatformWalletManager<P: PlatformWalletPersistence + 'static> {
    pub(super) sdk: Arc<dash_sdk::Sdk>,
    pub(super) wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    pub(super) wallets:
        Arc<arc_swap::ArcSwap<std::collections::BTreeMap<WalletId, Arc<PlatformWallet>>>>,
    pub(super) lock_notify: Arc<Notify>,
    pub(super) spv_manager: Arc<SpvRuntime>,
    pub(super) platform_address_sync_manager: Arc<PlatformAddressSyncManager>,
    pub(super) identity_sync_manager: Arc<IdentitySyncManager>,
    /// Periodic DashPay sync coordinator. Drives `dashpay_sync()` (contact requests + profiles) on
    /// **every** registered wallet each sweep — wallet-driven, not token-registry-driven, so
    /// DashPay-only identities are never skipped. Shares the same `wallets` map as
    /// [`PlatformAddressSyncManager`]. Not auto-started — call `start` after wallets are
    /// registered. See [`DashPaySyncManager`].
    pub(super) dashpay_sync_manager: Arc<DashPaySyncManager>,
    pub(super) state_transition_watch: Arc<StateTransitionWatch>,
    pub(super) dpns_sync_manager: Arc<DpnsSyncManager>,
    /// The resume loop over the pending operations of every wallet.
    pub(super) pending_operations_manager: Arc<PendingOperationsManager>,
    /// Set by a test to give the wallets this manager builds a Core network of its own.
    #[cfg(test)]
    pub(crate) test_spv_channel: std::sync::OnceLock<Arc<dyn SpvChannel>>,
    /// The catch-up loop over the interrupted asset locks of every wallet.
    pub(super) asset_lock_catch_up_manager: Arc<AssetLockCatchUpManager>,
    /// The resend loop over the unfinished sends of every loaded wallet.
    pub(super) pending_resends_manager: Arc<PendingResendsManager>,
    pub(super) dashpay_payment_handler: Arc<DashPayPaymentHandler>,
    #[cfg(feature = "shielded")]
    pub(super) shielded_sync_manager: Arc<ShieldedSyncManager>,
    #[cfg(feature = "shielded")]
    pub(super) shielded_coordinator:
        Arc<RwLock<Option<Arc<crate::wallet::shielded::NetworkShieldedCoordinator>>>>,
    /// The coordinator's store as every wallet of this manager reads it for the batches it signs.
    /// Each wallet [`Self::wallet_session`] builds shares it, which is every wallet this manager
    /// creates or loads, so `configure_shielded` reaches the wallets added before it and after it
    /// alike. It holds the store weakly: the coordinator above owns it.
    #[cfg(feature = "shielded")]
    pub(super) configured_batch_store: Arc<ConfiguredBatchStore>,
    /// Cancellation token + join handle of the shielded balance emitter `configure_shielded` spawns
    /// for the coordinator. The token is never replaced: [`shutdown`](Self::shutdown) cancels it
    /// for good, and `configure_shielded` spawns nothing once it is cancelled. A spawn stores its
    /// handle under the same mutex `shutdown` takes it from after cancelling, so no emitter can
    /// start behind a shutdown.
    #[cfg(feature = "shielded")]
    pub(super) shielded_balance_emitter_cancel: CancellationToken,
    #[cfg(feature = "shielded")]
    pub(super) shielded_balance_emitter_join: tokio::sync::Mutex<Option<JoinHandle<()>>>,
    #[cfg(all(test, feature = "shielded"))]
    pub(crate) shielded_balance_emitter_join_reached: Notify,
    #[cfg(any(test, feature = "shielded"))]
    pub(super) event_manager: Arc<PlatformEventManager>,
    pub(super) persister: Arc<P>,
    /// The one way changes reach `persister`: every write of a wallet goes through it.
    pub(super) commits: Arc<CommitQueue>,
    /// The operations this manager's wallets sent and do not know the
    /// outcome of. A removed wallet's records are purged from it.
    pub(super) outbox: Arc<Outbox>,
    pub(crate) tracked_masternodes:
        std::sync::Arc<crate::masternode::tracked::TrackedMasternodeRegistry>,
    pub(super) event_adapter_cancel: CancellationToken,
    /// Cancelled when this manager is shut down. Every wallet it builds holds it, and an
    /// asset-lock wait without a deadline ends on it, see
    /// [`Self::end_asset_lock_waits_without_deadline`].
    pub(super) closing: CancellationToken,
    pub(super) event_adapter_join: tokio::sync::Mutex<Option<JoinHandle<()>>>,
    pub(super) registry: Arc<ThreadRegistry<WalletWorker>>,
    /// Host-visible hard sync-fault latch. Set (and never cleared for this manager instance's
    /// lifetime) by the wallet-event adapter the first time it freezes a durable watermark after a
    /// persistence `store()` rejection — the one remaining fault trigger; the lossless persistence
    /// channel cannot drop or lag events. Poll via [`Self::sync_fault_detected`] to surface a
    /// "verification failed / rescan pending" state rather than re-freezing silently on the next
    /// launch.
    pub(super) sync_fault: Arc<std::sync::atomic::AtomicBool>,
    pub(super) durable_cursors: DurableCursors,
    pub(super) in_broadcast_fences: std::sync::Mutex<
        std::collections::BTreeMap<WalletId, Arc<crate::wallet::core::InBroadcastFences>>,
    >,
    #[cfg(feature = "spv-context")]
    pub(super) spv_quorum_lease: std::sync::Mutex<Option<dash_context_provider::SpvSourceLease>>,
    /// The host TXO-store reconcile's steady-state edge, runs in flight and per-wallet cadence —
    /// see [`txo_reconcile`]. A `std::sync::Mutex`, never held across an await.
    pub(super) txo_reconcile_schedule: Arc<std::sync::Mutex<TxoReconcileSchedule>>,
}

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

impl<P: PlatformWalletPersistence + 'static> PlatformWalletManager<P> {
    fn wallet_session(
        &self,
        id: WalletId,
        generation: Arc<WalletGeneration>,
        commits: Arc<WalletCommits>,
    ) -> PlatformWallet {
        let broadcaster = Arc::new(SpvBroadcaster::new(Arc::clone(&self.spv_manager)));
        #[cfg(test)]
        let broadcaster = match self.test_spv_channel.get() {
            Some(channel) => Arc::new(SpvBroadcaster::from_channel(Arc::clone(channel))),
            None => broadcaster,
        };
        let core = CoreWallet::new(
            Arc::clone(&self.sdk),
            Arc::clone(&self.wallet_manager),
            id,
            broadcaster,
            generation,
        )
        .with_outbox(Arc::clone(&self.outbox))
        .with_closing(self.closing.clone());
        PlatformWallet::from_core(
            core,
            Arc::clone(&self.lock_notify),
            commits,
            Arc::clone(&self.sync_fault),
            Arc::clone(&self.durable_cursors),
            #[cfg(feature = "shielded")]
            Arc::clone(&self.configured_batch_store),
        )
    }

    /// Create a new PlatformWalletManager.
    pub fn new(
        sdk: Arc<dash_sdk::Sdk>,
        persister: Arc<P>,
        app_handler: Arc<dyn PlatformEventHandler>,
    ) -> Self {
        Self::with_pending_operation_store(
            sdk,
            persister,
            app_handler,
            Arc::new(InMemoryOutboxStore::new()),
        )
    }

    /// [`Self::new`], keeping the operations whose outcome is not known yet
    /// in `pending_operations`.
    ///
    /// They are still known after a restart only if that store keeps them
    /// durably, in the host's own database ([`OutboxStore`]);
    /// [`InMemoryOutboxStore`], which [`Self::new`] uses, does not.
    ///
    /// The store is the manager's from here on: a removed wallet's records
    /// are purged from it, and a removal whose purge fails is refused, with
    /// or without records. So the store has to answer for as long as the
    /// manager lives. The SQLite store answers only while the
    /// `SqlitePersister` it came from does: take it from the persister
    /// passed here (`SqlitePersister::pending_operation_store`), which the
    /// manager keeps, or keep its own persister alive.
    pub fn with_pending_operation_store(
        sdk: Arc<dash_sdk::Sdk>,
        persister: Arc<P>,
        app_handler: Arc<dyn PlatformEventHandler>,
        pending_operations: Arc<dyn OutboxStore>,
    ) -> Self {
        let mut wallet_manager_inner = WalletManager::new(sdk.network);
        let event_receiver = wallet_manager_inner
            .take_persistence_receiver()
            .expect("persistence receiver is available exactly once on a fresh WalletManager");
        let wallet_manager = Arc::new(RwLock::new(wallet_manager_inner));
        let wallets = Arc::new(arc_swap::ArcSwap::from_pointee(
            std::collections::BTreeMap::new(),
        ));
        let lock_notify = Arc::new(Notify::new());
        let registry = ThreadRegistry::<WalletWorker>::new();

        let sync_fault = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let durable_cursors = DurableCursors::default();

        let commits = Arc::new(CommitQueue::new(
            Arc::clone(&persister) as Arc<dyn PlatformWalletPersistence>
        ));

        let event_adapter_cancel = CancellationToken::new();
        let event_adapter_join = spawn_wallet_event_adapter_with_durable_cursors(
            Arc::clone(&wallet_manager),
            Arc::downgrade(&commits),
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
            Arc::clone(&commits),
        ));
        let event_manager = Arc::new(PlatformEventManager::new(vec![
            app_handler,
            lock_handler,
            balance_handler,
            spend_observation_handler,
            Arc::clone(&dashpay_payment_handler) as Arc<dyn PlatformEventHandler>,
        ]));

        let spv = Arc::new(
            SpvRuntime::new(Arc::clone(&wallet_manager), Arc::clone(&event_manager))
                .checking_scan_heights_of(&wallets),
        );
        let platform_address_sync = Arc::new(PlatformAddressSyncManager::new(
            Arc::clone(&wallets),
            Arc::clone(&event_manager),
            Arc::clone(&registry),
        ));
        let identity_sync = Arc::new(IdentitySyncManager::new(
            Arc::clone(&sdk),
            Arc::clone(&commits),
            Arc::clone(&registry),
        ));
        let dashpay_sync = Arc::new(DashPaySyncManager::new(
            Arc::clone(&wallets),
            Arc::clone(&registry),
        ));
        let dpns_sync = Arc::new(DpnsSyncManager::new(
            Arc::clone(&wallets),
            Arc::clone(&registry),
            Arc::clone(&event_manager),
        ));
        let pending_operations_manager = Arc::new(PendingOperationsManager::new(
            Arc::clone(&wallets),
            Arc::clone(&registry),
        ));
        let asset_lock_catch_up_manager = Arc::new(AssetLockCatchUpManager::new(
            Arc::clone(&wallets),
            Arc::clone(&registry),
        ));
        let pending_resends_manager = Arc::new(PendingResendsManager::new(Arc::clone(&registry)));
        // The engine tells the handlers of each operation it closes.
        let closed_events = Arc::clone(&event_manager);
        let outbox = Outbox::new(pending_operations).observed_by(Arc::new(
            move |operation: &PendingOperationInfo| {
                closed_events.on_pending_operation_resolved(operation);
            },
        ));
        #[cfg(feature = "shielded")]
        let shielded_coordinator: Arc<
            RwLock<Option<Arc<crate::wallet::shielded::NetworkShieldedCoordinator>>>,
        > = Arc::new(RwLock::new(None));
        #[cfg(feature = "shielded")]
        let shielded_sync = Arc::new(ShieldedSyncManager::new(
            Arc::clone(&event_manager),
            Arc::clone(&shielded_coordinator),
            Arc::clone(&registry),
        ));
        let state_transition_watch = StateTransitionWatch::new(
            Arc::clone(&sdk),
            Arc::clone(&wallets),
            Woken {
                address_sync: Arc::clone(&platform_address_sync),
                dashpay_sync: Arc::clone(&dashpay_sync),
                token_sync: Arc::clone(&identity_sync) as Arc<dyn TokenReadsOnDemand>,
                dpns_sync: Arc::clone(&dpns_sync),
                #[cfg(feature = "shielded")]
                shielded_sync: Arc::clone(&shielded_sync),
            },
            Arc::clone(&registry),
        );
        Self {
            sdk,
            wallet_manager,
            wallets,
            lock_notify,
            spv_manager: spv,
            platform_address_sync_manager: platform_address_sync,
            identity_sync_manager: identity_sync,
            dashpay_sync_manager: dashpay_sync,
            state_transition_watch,
            dpns_sync_manager: dpns_sync,
            pending_operations_manager,
            asset_lock_catch_up_manager,
            pending_resends_manager,
            #[cfg(test)]
            test_spv_channel: std::sync::OnceLock::new(),
            dashpay_payment_handler,
            #[cfg(feature = "shielded")]
            shielded_sync_manager: shielded_sync,
            #[cfg(feature = "shielded")]
            shielded_coordinator,
            #[cfg(feature = "shielded")]
            configured_batch_store: Arc::default(),
            #[cfg(feature = "shielded")]
            shielded_balance_emitter_cancel: CancellationToken::new(),
            #[cfg(feature = "shielded")]
            shielded_balance_emitter_join: tokio::sync::Mutex::new(None),
            #[cfg(all(test, feature = "shielded"))]
            shielded_balance_emitter_join_reached: Notify::new(),
            #[cfg(any(test, feature = "shielded"))]
            event_manager,
            persister,
            commits,
            outbox: Arc::new(outbox),
            tracked_masternodes: std::sync::Arc::new(Default::default()),
            event_adapter_cancel,
            closing: CancellationToken::new(),
            event_adapter_join: tokio::sync::Mutex::new(Some(event_adapter_join)),
            registry,
            sync_fault,
            durable_cursors,
            in_broadcast_fences: std::sync::Mutex::new(std::collections::BTreeMap::new()),
            #[cfg(feature = "spv-context")]
            spv_quorum_lease: std::sync::Mutex::new(None),
            txo_reconcile_schedule: Arc::default(),
        }
    }

    /// Remove `wallet_id` from the inner manager, keeping its rewind barrier's state under the id
    /// in the shared [`DurableCursors`] for a successor registered under the same id (see
    /// [`Self::inherit_rewind_barrier`]) — and for the adapter, which drops the removed wallet's
    /// advances while nothing holds the id and counts them off this state as it does. Called under
    /// the manager write lock, which is what makes the hand-off atomic against the adapter.
    pub(super) fn remove_from_wallet_manager(
        &self,
        wm: &mut WalletManager<PlatformWalletInfo>,
        wallet_id: &WalletId,
    ) -> Result<(), key_wallet_manager::WalletError> {
        use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
        let (_, info) = wm.remove_wallet(wallet_id)?;
        self.commits.retire(wallet_id);
        self.lock_notify.notify_waiters();
        let retiring = info
            .rewind_barrier
            .retire(WalletInfoInterface::account_generation(&info));
        let mut retired = self.durable_cursors.retired();
        let entry = retired.entry(*wallet_id).or_default();
        entry.in_flight = entry.in_flight.saturating_add(retiring.in_flight);
        entry.epoch = entry.epoch.max(retiring.epoch);
        entry.account_generation = entry.account_generation.max(retiring.account_generation);
        entry.forks_in_flight = entry
            .forks_in_flight
            .saturating_add(retiring.forks_in_flight);
        Ok(())
    }

    /// Refuse, for now, to take in a wallet that was removed before the store had answered a fork it
    /// followed: the store still holds the replaced blocks, and the commits that owe it the fork are
    /// not the ones the wallet would get. Called with the durable cursors held, which nothing that
    /// removes a wallet and lets another take its id can overtake.
    pub(super) fn refuse_a_store_behind_a_fork(&self, wallet_id: &WalletId) -> WalletResult<()> {
        let behind = self
            .durable_cursors
            .retired()
            .get(wallet_id)
            .is_some_and(|retired| retired.forks_in_flight > 0);
        if !behind {
            return Ok(());
        }
        Err(PlatformWalletError::from_load_failure(
            PersistenceError::backend_with_kind(
                PersistenceErrorKind::Transient,
                format!(
                    "the store has yet to follow a chain fork of wallet {}, which was removed \
                     meanwhile",
                    hex::encode(wallet_id)
                ),
            ),
        ))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn settle_published_backfill(
        &self,
        durable_cursors: &mut BTreeMap<WalletId, DurableCursor>,
        wallet_id: WalletId,
        record: DashPayBackfillRecord,
        dropped: bool,
        own_cursor: u32,
        snapshot_cursor: u32,
    ) -> WalletResult<DashPayBackfillRecord> {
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
        // A read-only backend refuses the replacement, and failing here would
        // fail the whole load. The wallet still carries only `record`; the
        // host keeps its stale one until a writable load replaces it.
        if self.persister.refuses_writes() {
            tracing::info!(
                wallet_id = %hex::encode(wallet_id),
                covered = record.covered().len(),
                dropped,
                predecessor,
                durable,
                "the host's DashPay backfill record is left as it is: the backend \
                 is read-only"
            );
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
        self.commits
            .unregistered(wallet_id)
            .commit(changeset)
            .map_err(|error| {
                tracing::error!(
                    wallet_id = %hex::encode(wallet_id),
                    %error,
                    "the replaced DashPay backfill record is not on the host; \
                     the wallet was not published"
                );
                PlatformWalletError::from_store_failure(error)
            })?;
        if let Some(cursor) = cursor {
            durable_cursors.insert(wallet_id, DurableCursor::at(cursor));
        }
        Ok(record)
    }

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

    pub(super) fn in_broadcast_fences_for(
        &self,
        wallet_id: &WalletId,
    ) -> Arc<crate::wallet::core::InBroadcastFences> {
        Arc::clone(
            self.in_broadcast_fences
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .entry(*wallet_id)
                .or_default(),
        )
    }

    /// Whether the wallet-event adapter has frozen a durable sync
    /// watermark this manager's lifetime.
    pub fn sync_fault_detected(&self) -> bool {
        self.sync_fault.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Configure network-scoped shielded support.
    ///
    /// Must be called before any wallet's `bind_shielded` — per-wallet bind looks up the
    /// coordinator from the manager and errors out if it hasn't been configured.
    ///
    /// From here on every wallet of this manager keeps the atomic batches it signs in the store
    /// opened here ([`PlatformWallet::pending_batch_store`]): the wallets it holds now and the
    /// ones created or loaded later, with no `bind_shielded` and no seed. It is the store a later
    /// bind uses too, one per database file, so a batch and the pool deposits it carries stay in
    /// one transaction.
    ///
    /// A wallet handle does not keep that store or its file open by itself. The manager's
    /// coordinator owns the store, and so does any caller that keeps the `Arc` a wallet returned
    /// from `pending_batch_store`: a wallet handle reaches the store until the last of them
    /// releases it, and has no store for its batches after that.
    ///
    /// A wallet has one coordinator, this manager's. Configure before binding: the call is
    /// refused while a wallet of the manager is bound on a coordinator built elsewhere that
    /// still exists, and once it has begun, a bind of such a wallet on any other coordinator is
    /// refused ([`PlatformWallet::bind_shielded`]).
    ///
    /// It also starts to learn the network's protocol version in the background, without waiting
    /// for it: a fee estimate makes no request, so the version has to be known before the first.
    #[cfg(feature = "shielded")]
    pub async fn configure_shielded(
        &self,
        db_path: impl AsRef<std::path::Path>,
    ) -> WalletResult<()> {
        use crate::wallet::shielded::{FileBackedShieldedStore, NetworkShieldedCoordinator};
        let db_path: std::path::PathBuf = db_path.as_ref().to_path_buf();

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

        // A wallet has one coordinator. From the claim on, no wallet of this manager starts a
        // bind on another one; a bind that started before holds its wallet's configuration lock,
        // so reading each wallet's coordinator under that lock finds it. Refused before the
        // store is opened: nothing of this configuration is left behind.
        let claim = self.configured_batch_store.claim();
        for wallet in self.wallets.load_full().values() {
            if wallet.settled_coordinator().await.is_some() {
                return Err(PlatformWalletError::InvalidParameter(format!(
                    "wallet {} is bound on another shielded coordinator, which still exists; a \
                     wallet has one coordinator",
                    hex::encode(wallet.wallet_id()),
                )));
            }
        }

        let store =
            FileBackedShieldedStore::open_path(&db_path, 100).map_err(PlatformWalletError::from)?;

        let coordinator = Arc::new(NetworkShieldedCoordinator::new(
            Arc::clone(&self.sdk),
            self.sdk.network,
            db_path,
            store,
        ));
        let event_manager_for_progress = Arc::clone(&self.event_manager);
        coordinator.install_progress_handler(Some(Arc::new(
            move |cumulative_scanned: u64, block_height: u64| {
                event_manager_for_progress
                    .on_shielded_sync_progress(cumulative_scanned, block_height);
            },
        )));
        let event_manager_for_tree_progress = Arc::clone(&self.event_manager);
        coordinator.install_tree_progress_handler(Some(Arc::new(
            move |leaves_committed: u64, total_target: u64| {
                event_manager_for_tree_progress
                    .on_shielded_tree_progress(leaves_committed, total_target);
            },
        )));
        {
            let mut join = self.shielded_balance_emitter_join.lock().await;
            if self.shielded_balance_emitter_cancel.is_cancelled() {
                tracing::warn!(
                    "shielded configured after shutdown; no balance updates are emitted"
                );
            } else {
                let event_manager_for_balance = Arc::clone(&self.event_manager);
                let cancel = self.shielded_balance_emitter_cancel.clone();
                let emitter = run_balance_emitter(
                    Arc::clone(&coordinator),
                    Arc::new(move |update: &ShieldedBalanceUpdate| {
                        event_manager_for_balance.on_shielded_balance_changed(update);
                    }),
                    cancel.clone(),
                );
                let sdk = Arc::clone(&self.sdk);
                // A task of its own, so that a panic in it (it may call a host's context
                // provider) does not stop the balance updates. The emitter's waits for it, so
                // shutdown's join of the emitter also ends the version read.
                let version_read = tokio::spawn(async move {
                    cancel
                        .run_until_cancelled(learn_network_version(&sdk))
                        .await;
                });
                *join = Some(tokio::spawn(async move {
                    let _ = tokio::join!(emitter, version_read);
                }));
            }
        }
        let batch_store: Arc<dyn PendingBatchStore> = coordinator.store().clone();
        claim.publish(&batch_store);
        *slot = Some(Arc::clone(&coordinator));
        drop(slot);
        // The store was registered with the SDK when the coordinator was built; read it now,
        // before any wallet signs. A failed read is read again before each identity-contract
        // nonce the SDK hands out, which waits for it.
        if let Err(error) = self.sdk.restore_persisted_batch_nonces().await {
            tracing::warn!(
                %error,
                "the batches the shielded store keeps were not read; they are read before the \
                 next identity-contract nonce is handed out"
            );
        }
        self.restore_private_contact_payment_holds(&coordinator)
            .await;
        Ok(())
    }

    #[cfg(feature = "shielded")]
    pub(crate) async fn restore_private_contact_payment_holds(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) {
        for wallet in self.wallets.load_full().values() {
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
        for wallet in self.wallets.load_full().values() {
            if wallet.private_payments_held().await
                || (journaled_too
                    && coordinator.may_journal_private_payments_of(wallet.wallet_id()))
            {
                wallet.restore_private_payments_or_defer(coordinator).await;
            }
        }
    }

    /// Before `wallet` is published: hold its contact requests until its private payments are
    /// restored, or restore them now. The shielded store's journal outlives a wallet's removal and
    /// a process's end, so a wallet created or loaded under an id may have payments that may still
    /// execute, which no marker shows and only the journal does. With a store configured, the
    /// journal is read now, without waiting on the store
    /// ([`PlatformWallet::restore_private_payments_or_defer`]): restored, the pairs are held
    /// through the wallet's journal mirror whether or not their senders are loaded yet; a busy
    /// store or a read that fails holds the wallet until a restoration succeeds. With none, a
    /// wallet whose persister keeps the private scan state is held until `configure_shielded` or a
    /// bind reads the journal: only such a persister lets a private payment be paid, so only its
    /// wallet can have journal records no marker shows. One that does not is never held for want of
    /// a store.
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

    /// Snapshot of the currently-installed shielded coordinator, or `None` if `configure_shielded`
    /// hasn't run yet on this manager. Cloned `Arc` so callers can hold the coordinator past the
    /// read-lock guard's drop.
    #[cfg(feature = "shielded")]
    pub async fn shielded_coordinator(
        &self,
    ) -> Option<Arc<crate::wallet::shielded::NetworkShieldedCoordinator>> {
        self.shielded_coordinator
            .read()
            .await
            .as_ref()
            .map(Arc::clone)
    }

    /// Restart sync for a wallet: its Core filters from the wallet's birth height, its Platform
    /// address balances with a full scan, and the shielded pools from their first note.
    ///
    /// The recovery for a wallet whose synced data is wrong or stuck. Nothing is deleted: saved
    /// positions are rewound and the data held is corrected as the scans read it again, so
    /// history, keys, contacts and unresolved payments stay, and the host removes nothing from its
    /// own store. The shielded pools are scanned once for the whole network, so that scan restarts
    /// for its other wallets too; a shielded note can be spent again once the scan reaches it.
    ///
    /// Identity and DashPay data is not part of this: each session reads it in full.
    ///
    /// Starts no sync loop. A running one carries on from the rewound position on its next pass.
    /// `Ok` means the rewound positions are on disk, also for a shielded account that is not bound.
    /// The shielded commitment tree is rebuilt only when shielded support is configured.
    ///
    /// # Errors
    ///
    /// [`PlatformWalletError::WalletNotFound`] for a wallet that is not registered. Otherwise the
    /// first part that failed; the others are still restarted, and calling again is safe. The next
    /// shielded pass finishes a shielded restart that failed, for the accounts bound by then; only
    /// calling again rewinds one that was not.
    pub async fn resync_wallet(&self, wallet_id: &WalletId) -> WalletResult<()> {
        let not_found = || PlatformWalletError::WalletNotFound(hex::encode(wallet_id));
        let wallet = self.get_wallet(wallet_id).await.ok_or_else(not_found)?;
        // A removal waits, so nothing is stored for a wallet the host is deleting.
        let _lifecycle = wallet.core().generation_payment_guard().await;
        if !wallet.core().is_current_generation().await {
            return Err(not_found());
        }
        let core = wallet.restart_core_scan().await;
        let addresses = wallet.platform().restart_scan().await;
        #[cfg(feature = "shielded")]
        let shielded = self.restart_shielded_scan(&wallet).await;
        #[cfg(not(feature = "shielded"))]
        let shielded = Ok(());
        core.and(addresses).and(shielded)
    }

    #[cfg(feature = "shielded")]
    async fn restart_shielded_scan(&self, wallet: &PlatformWallet) -> WalletResult<()> {
        let Some(coordinator) = self.shielded_coordinator().await else {
            return wallet.store_first_shielded_positions();
        };
        coordinator.mark_restart_due().await?;
        wallet.store_first_shielded_positions()?;
        coordinator.restart_scan().await
    }

    /// Reset the platform-address (BLAST/DIP-17) incremental-sync watermark and drop every cached
    /// balance across **all** registered wallets, forcing a full rescan on the next sync.
    ///
    /// To recover a wallet use [`resync_wallet`](Self::resync_wallet), which deletes nothing. This
    /// is for a host that deletes its own platform address rows. It is manager-level (not
    /// per-wallet) because that delete is global: a per-wallet reset would leave sibling wallets'
    /// in-memory watermarks to re-populate the deleted rows on the next sync.
    ///
    /// Each wallet's store is reset first, whole or not at all
    /// ([`PlatformWalletPersistence::reset_platform_address_state`](crate::changeset::PlatformWalletPersistence::reset_platform_address_state)),
    /// and that wallet's memory is cleared only when it was. So a wallet opened again does not come
    /// back with what the reset dropped. The SQLite store implements it.
    ///
    /// A store that keeps the default does nothing there. The FFI callbacks carry no reset, so for
    /// a host that stores through them this resets what Rust holds and nothing in the host's store:
    /// the host clears its own platform address rows after this returns,
    /// and a process that ends between the two steps reloads those rows at its next start. Carrying
    /// the reset to such a host is a new persistence callback and a host change.
    ///
    /// # Errors
    ///
    /// [`PersisterStore`](crate::error::PlatformWalletError::PersisterStore) when a wallet's store
    /// refused the reset, with the store's own error kind. That wallet and the ones after it are
    /// not reset, in the store or in memory; the ones before it are reset in both; and the call can
    /// be made again.
    ///
    /// Quiesces the platform-address sync manager first so no in-flight pass can call
    /// `update_sync_state` and re-write the watermark (or re-seed balances) *after* the reset. Does
    /// NOT restart the loop — manual "Sync Now" works without it, and leaving it stopped is the
    /// desired UX: data stays cleared until the user explicitly resyncs. `quiesce` leaves the
    /// manager stopped-but-restartable.
    ///
    /// # Errors
    ///
    /// [`PlatformWalletError::ShutdownIncomplete`](crate::error::PlatformWalletError::ShutdownIncomplete),
    /// which is worth a retry, when the reset is incomplete. It has two
    /// causes, and they leave different things done:
    ///
    /// - A sync pass did not drain within the quiesce budget. Returned
    ///   before any wallet is touched: nothing was reset.
    /// - A wallet was being registered under the id of a wallet this call
    ///   was to reset, and its handle was not published yet. Returned
    ///   after the loop: every wallet that could be reached was reset in
    ///   memory, and in its store if the backend implements the reset (see
    ///   above: a host that stores through the FFI callbacks keeps its
    ///   rows). The unreachable wallet was not reset.
    ///
    /// The error does not say which. Either way a host must not treat the state as cleared and must
    /// not go on to clear its own platform address rows: it calls this again, once sync is idle or
    /// the registration has finished. Resetting a wallet twice is harmless.
    ///
    /// [`PlatformAddressStateBusy`](crate::error::PlatformWalletError::PlatformAddressStateBusy),
    /// which is worth a retry too, when a search for a wallet's `P2pqkh` addresses
    /// ([`PlatformAddressSyncManager::discover_p2pqkh_addresses`]) did not end within half a
    /// minute of being told to: that wallet and the ones after it are not reset. A search is
    /// ended by the reset and writes nothing after it.
    pub async fn reset_platform_address_sync_state(&self) -> WalletResult<()> {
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
        // A pass of the resume loop writes proved address balances as it
        // closes a top-up: one in flight would write them back after the
        // reset.
        let Some(_resume_quiesced) = self.pending_operations_manager.quiesce_held().await else {
            return Err(PlatformWalletError::ShutdownIncomplete(
                "a pass over pending operations did not drain within the quiesce budget; \
                 reset aborted — retry once it is idle"
                    .to_string(),
            ));
        };

        let mut unreachable = Vec::new();
        for wallet in self.wallets.load_full().values() {
            match wallet.platform().reset_sync_state().await {
                Err(PlatformWalletError::WalletNotFound(_)) => {
                    let wallet_id = wallet.wallet_id();
                    let current = self
                        .wallets
                        .load()
                        .get(&wallet_id)
                        .cloned()
                        .filter(|current| !Arc::ptr_eq(current, wallet));
                    let reset = match current {
                        Some(current) => match current.platform().reset_sync_state().await {
                            Err(PlatformWalletError::WalletNotFound(_)) => false,
                            other => other.map(|()| true)?,
                        },
                        None => false,
                    };
                    // Nothing was reset for the id, in memory or in the
                    // store. That is right when no wallet is registered
                    // under it. When the manager holds one all the same, it
                    // is being registered and its handle is not published
                    // yet: it has read, or will read, the stored rows this
                    // call was to reset, and there is no handle to reset it
                    // through. The call must not report that as done.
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

    /// End every asset-lock wait of this manager's wallets that has no deadline, now and from here
    /// on. For closing only: it cannot be undone for this manager. [`Self::shutdown`] calls it
    /// first. Dropping the manager without a shutdown does not: SPV may still run then, and a
    /// wallet handle that outlives the manager can still get its ChainLock.
    ///
    /// The one wait without a deadline is the ChainLock fallback of a funding call (an identity
    /// registration or top-up, a Platform-address or shielded funding): after the InstantSend
    /// window it waits for the lock's ChainLock for as long as that takes, so that a slow lock is
    /// never reported as failed. A lock whose ChainLock never comes would keep that call, and a
    /// host waiting for it, for good.
    ///
    /// - The wait looks for the proof once more and then ends with
    ///   [`PlatformWalletError::FinalityWaitCancelled`], whatever lock events arrive meanwhile.
    ///   That last look is bounded (about half a minute at most, when its lookups stall). A
    ///   wallet read that waits for a writer is not ended, it takes as long as that writer.
    /// - A ChainLock that last look finds completes the call.
    /// - Ending the wait writes nothing, releases no reservation and removes no lock. A manager
    ///   built afterwards finishes the lock, by itself or when the host resumes it.
    /// - How the call that was waiting reports it is the call's own: read its
    ///   [`payment_delivery`](PlatformWalletError::payment_delivery). The error names the lock as
    ///   held, as the timeout of that wait does. A call that had already submitted to Platform
    ///   with an InstantSend proof before it waited reports `MaybeSent` and names no lock.
    /// - A wait that has a deadline is not ended: it runs to it, as before. That is the
    ///   InstantSend window of a funding call (300 s) and every wait of a resume (180 s unless
    ///   the caller chose another). Closing during one of those still takes up to that long.
    pub fn end_asset_lock_waits_without_deadline(&self) {
        self.closing.cancel();
    }

    /// Whether [`Self::end_asset_lock_waits_without_deadline`] has run for this manager.
    #[cfg(any(test, feature = "test-utils"))]
    pub fn asset_lock_waits_without_deadline_ended(&self) -> bool {
        self.closing.is_cancelled()
    }

    /// Stop the manager's workers and report each outcome by [`WalletWorker`]. Idempotent. Check
    /// [`ShutdownReport::all_clean`] before releasing any host callback context. Drop the manager
    /// as well to release its persister before reopening the store.
    ///
    /// 1. End the asset-lock catch-up and the resends, whose broadcasts would hold the SPV client.
    ///    Then stop SPV before the rest so no new events arrive, close payment admission and join
    ///    DashPay payment hooks. Only a clean SPV stop releases outstanding TXO reconciliation
    ///    guards. An in-flight page write can delay teardown.
    /// 2. Seal the coordinators and drain active passes, including persistence and completion
    ///    callbacks. Cancelling the periodic loops alone cannot establish this barrier.
    /// 3. Join the OS threads so they cannot touch a runtime the host is about to drop. A panicked
    ///    worker is not a clean shutdown.
    /// 4. Join the shielded balance emitter when enabled. Drain the wallet-event adapter last,
    ///    after its producers stop.
    /// 5. Store once more what the persister refused for now.
    ///
    /// SPV can wait without a bound for concurrent start/stop and outstanding query locks. Its
    /// teardown wait and the remaining phases are bounded. A timeout or cancellation leaves
    /// unfinished joins available for the next shutdown. Treat any non-clean report as potentially
    /// live work.
    pub async fn shutdown(&self) -> ShutdownReport<WalletWorker> {
        // First, so a funding call parked on a ChainLock that may never come returns while the
        // rest of the teardown runs.
        self.end_asset_lock_waits_without_deadline();

        // Stop serving SPV quorum keys before SPV stops, whether or not the
        // stop is clean: a stopping client must not answer proof lookups.
        #[cfg(feature = "spv-context")]
        self.withdraw_spv_quorums();

        // The catch-up and resend loops before SPV: an attempt may be inside
        // an SPV broadcast, which holds the client for as long as the network
        // takes to accept the transaction, and the stop below waits for the
        // client without a bound. Ending the pass drops the broadcast. They
        // are `_sealed_` drains for the reason given at the others.
        let (al_drained, pr_drained) = tokio::join!(
            self.asset_lock_catch_up_manager
                .quiesce_sealed_within(COORDINATOR_DRAIN_BUDGET),
            self.pending_resends_manager
                .quiesce_sealed_within(COORDINATOR_DRAIN_BUDGET),
        );

        // SPV before the rest: it is the event source feeding everything below. Its
        // `stop` bounds the wait for teardown but never aborts it, so a
        // timeout means SPV work is still live. Its outcome lands in the
        // report — a failed stop must not hide behind a clean coordinator join.
        //
        // A TXO reconcile's engine guard is held across one host store write
        // and released by the host, which may still be writing when this
        // runs. It is released here only AFTER SPV stopped cleanly — SPV is
        // what applies forks, and a fork landing under a revoked guard
        // before the host's write lands is exactly what the guard prevents.
        // Until then an SPV writer simply waits for the host's write, under
        // the stop's own deadline. A failed or timed-out stop releases
        // nothing (fail closed): the guard stays with the host's handle.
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

        // Drain the coordinators concurrently against one shared budget so
        // the drain phase as a whole is bounded (a wedged pass surfaces as
        // `Timeout` in the report instead of hanging destroy forever).
        //
        // `_sealed_` (not plain `quiesce_within`): shutdown is terminal, so
        // sync admission must NOT reopen when the drain returns. The FFI
        // resolves the manager under a shared read guard, so a `sync_now`
        // dispatched on a host thread can still be between its slot CAS and
        // its gate check while `destroy` runs; a reopened gate would let it
        // run a full pass — and fire persister / completion callbacks —
        // after `destroy` returned and the host freed those contexts.
        #[cfg(feature = "shielded")]
        let (pa_drained, id_drained, dp_drained, dpns_drained, po_drained, sh_drained) = tokio::join!(
            self.platform_address_sync_manager
                .quiesce_sealed_within(COORDINATOR_DRAIN_BUDGET),
            self.identity_sync_manager
                .quiesce_sealed_within(COORDINATOR_DRAIN_BUDGET),
            self.dashpay_sync_manager
                .quiesce_sealed_within(COORDINATOR_DRAIN_BUDGET),
            self.dpns_sync_manager
                .quiesce_sealed_within(COORDINATOR_DRAIN_BUDGET),
            self.pending_operations_manager
                .quiesce_sealed_within(COORDINATOR_DRAIN_BUDGET),
            self.shielded_sync_manager
                .quiesce_sealed_within(COORDINATOR_DRAIN_BUDGET),
        );
        #[cfg(not(feature = "shielded"))]
        let (pa_drained, id_drained, dp_drained, dpns_drained, po_drained) = tokio::join!(
            self.platform_address_sync_manager
                .quiesce_sealed_within(COORDINATOR_DRAIN_BUDGET),
            self.identity_sync_manager
                .quiesce_sealed_within(COORDINATOR_DRAIN_BUDGET),
            self.dashpay_sync_manager
                .quiesce_sealed_within(COORDINATOR_DRAIN_BUDGET),
            self.dpns_sync_manager
                .quiesce_sealed_within(COORDINATOR_DRAIN_BUDGET),
            self.pending_operations_manager
                .quiesce_sealed_within(COORDINATOR_DRAIN_BUDGET),
        );

        let mut report = self.registry.shutdown().await;

        // Fold drain timeouts in. A timed-out drain means a pass —
        // possibly a *direct* `sync_now` running on a host FFI thread the
        // registry never sees — may still hold `is_syncing` and fire
        // persister callbacks, so a clean registry join must not mask it.
        let drains = [
            (WalletWorker::PlatformAddressSync, pa_drained),
            (WalletWorker::IdentitySync, id_drained),
            (WalletWorker::DashPaySync, dp_drained),
            (WalletWorker::DpnsSync, dpns_drained),
            (WalletWorker::PendingOperations, po_drained),
            (WalletWorker::AssetLockCatchUp, al_drained),
            (WalletWorker::PendingResends, pr_drained),
            #[cfg(feature = "shielded")]
            (WalletWorker::ShieldedSync, sh_drained),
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
            let emitter_status = {
                let mut slot = self.shielded_balance_emitter_join.lock().await;
                #[cfg(test)]
                if slot.is_some() {
                    self.shielded_balance_emitter_join_reached.notify_one();
                }
                join_worker(
                    &mut slot,
                    SHIELDED_BALANCE_EMITTER_JOIN_BUDGET,
                    WalletWorker::ShieldedBalanceEmitter,
                )
                .await
            };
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
        let adapter_status = {
            let mut slot = self.event_adapter_join.lock().await;
            join_worker(
                &mut slot,
                EVENT_ADAPTER_JOIN_BUDGET,
                WalletWorker::EventAdapter,
            )
            .await
        };
        report
            .per_worker
            .insert(WalletWorker::EventAdapter, adapter_status);

        let commits = Arc::clone(&self.commits);
        let settling = tokio::task::spawn_blocking(move || commits.settle_all());
        let settled = match tokio::time::timeout(STORE_SETTLE_BUDGET, settling).await {
            Ok(Ok(Settlement::Stored)) => WorkerStatus::Ok,
            Ok(Ok(Settlement::Owed)) => WorkerStatus::Error(
                "the store still refuses changes, which go with the manager".to_string(),
            ),
            Ok(Ok(Settlement::Lost)) => WorkerStatus::Error(
                "the store refused for good changes it was to take later; they are lost"
                    .to_string(),
            ),
            Ok(Ok(Settlement::Running)) | Err(_) => WorkerStatus::Timeout,
            Ok(Err(error)) => WorkerStatus::Panicked(error.to_string()),
        };
        report
            .per_worker
            .insert(WalletWorker::StoreSettlement, settled);

        report
    }
}

async fn join_worker(
    slot: &mut Option<JoinHandle<()>>,
    budget: Duration,
    worker: WalletWorker,
) -> WorkerStatus {
    let Some(handle) = slot.as_mut() else {
        return WorkerStatus::NotRunning;
    };
    let Ok(joined) = tokio::time::timeout(budget, handle).await else {
        tracing::warn!(
            ?worker,
            ?budget,
            "Wallet worker still running; retained for next shutdown"
        );
        return WorkerStatus::Timeout;
    };
    *slot = None;
    match joined {
        Ok(()) => WorkerStatus::Ok,
        Err(error) if error.is_panic() => WorkerStatus::Panicked(error.to_string()),
        Err(error) => WorkerStatus::Stopped(Some(error.to_string())),
    }
}

impl<P: PlatformWalletPersistence + 'static> Drop for PlatformWalletManager<P> {
    fn drop(&mut self) {
        self.platform_address_sync_manager.stop();
        self.identity_sync_manager.stop();
        self.dashpay_sync_manager.stop();
        self.dpns_sync_manager.stop();
        self.pending_operations_manager.stop();
        self.asset_lock_catch_up_manager.stop();
        self.pending_resends_manager.stop();
        #[cfg(feature = "shielded")]
        self.shielded_sync_manager.stop();
        #[cfg(feature = "spv-context")]
        self.withdraw_spv_quorums();
        self.event_adapter_cancel.cancel();
        #[cfg(feature = "shielded")]
        self.shielded_balance_emitter_cancel.cancel();
        self.registry.cancel(WalletWorker::StateTransitionWatch);
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod saved_scan_height_tests;
