//! Multi-wallet manager with SPV coordination.

pub mod accessors;
pub mod dashpay_sync;
pub mod dpns_sync;
mod identity_removal;
pub mod identity_sync;
mod load;
#[cfg(test)]
pub(crate) use load::pool_validations_on_this_thread;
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
mod sync_control;
use sync_control::QuiesceGuard;
#[cfg(test)]
use sync_control::{drain_pass, QuiesceGate, SyncSlotGuard};
pub mod txo_reconcile;
mod wallet_lifecycle;

pub(crate) use persistence_load::run_blocking_load;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use dash_async::{ShutdownReport, ThreadRegistry, WorkerStatus};
use tokio::sync::{Notify, RwLock};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use dpp::prelude::Identifier;
use key_wallet::wallet::ManagedWalletInfo;
use key_wallet_manager::WalletManager;

use crate::broadcaster::SpvBroadcaster;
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
use crate::manager::shielded_sync::ShieldedSyncManager;
use crate::manager::txo_reconcile::TxoReconcileSchedule;
use crate::spv::SpvRuntime;
use crate::wallet::asset_lock::LockNotifyHandler;
use crate::wallet::core::{
    BalanceUpdateHandler, CoreWallet, EventTargets, SpendObservationHandler, WalletGeneration,
};
use crate::wallet::identity::network::DashPayPaymentHandler;
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
#[cfg(feature = "shielded")]
use crate::wallet::shielded::balance_emitter::spawn_balance_emitter;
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
    /// SPV runtime — the network event source feeding every persister-
    /// visible wallet event. Not a registry worker: `SpvRuntime::stop`
    /// owns its teardown task and bounds only the wait for it, and
    /// [`shutdown`](PlatformWalletManager::shutdown) folds the stop
    /// outcome into the report so a failed SPV stop can never hide
    /// behind a clean coordinator join.
    Spv,
    /// DashPay payment-hook tasks spawned by `DashPayPaymentHandler` in
    /// response to SPV wallet events. Not a registry worker: the
    /// handler's own tracker closes admission and joins the admitted
    /// tasks; its drain outcome is folded into the report because those
    /// tasks clone the FFI persister and can fire host callbacks.
    DashPayPayments,
    /// The wallet-event adapter task — the sink coordinator stores feed
    /// into. Not a registry worker: joined by
    /// [`shutdown`](PlatformWalletManager::shutdown) under a bounded
    /// budget, with the live handle re-parked on timeout so a destroy
    /// retry can re-join it.
    EventAdapter,
    /// The shielded balance emitter task, which pushes each wallet's local
    /// shielded balance state to the event handlers whenever it changes. Not
    /// a registry worker: a tokio task spawned by `configure_shielded`,
    /// cancelled and joined by [`shutdown`](PlatformWalletManager::shutdown)
    /// under a bounded budget. Its handle stays owned until a join completes,
    /// so a later `shutdown` on the same manager re-joins a straggler (an FFI
    /// `destroy` removes the handle before it shuts down, so a repeated
    /// destroy cannot; there the host context lives until `release_fn` runs,
    /// after the straggler ends). It fires host callbacks, so a straggler is
    /// reported non-clean.
    ShieldedBalanceEmitter,
}

pub(crate) const COORDINATOR_DRAIN_BUDGET: Duration = Duration::from_secs(10);

pub(crate) const PAYMENT_DRAIN_BUDGET: Duration = Duration::from_secs(10);

pub(crate) const PAYMENT_ABORT_GRACE: Duration = Duration::from_secs(1);

const EVENT_ADAPTER_JOIN_BUDGET: Duration = Duration::from_secs(10);

#[cfg(feature = "shielded")]
const SHIELDED_BALANCE_EMITTER_JOIN_BUDGET: Duration = Duration::from_secs(10);

/// Multi-wallet coordinator with SPV sync and event handling.
///
/// Events are dispatched through [`PlatformEventManager`] to all registered
/// [`PlatformEventHandler`]s by reference (no cloning).
pub struct PlatformWalletManager<P: PlatformWalletPersistence + 'static> {
    pub(super) sdk: Arc<dash_sdk::Sdk>,
    pub(super) wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    /// Map of registered wallets. Held in an `Arc` so the
    /// `BalanceUpdateHandler` can hold a clone and look up wallets to
    /// update their lock-free balance atomics from event-handler
    /// context, without touching the SPV-contended `wallet_manager`
    /// lock.
    pub(super) wallets:
        Arc<arc_swap::ArcSwap<std::collections::BTreeMap<WalletId, Arc<PlatformWallet>>>>,
    event_targets: Arc<EventTargets>,
    pub(super) lock_notify: Arc<Notify>,
    pub(super) spv_manager: Arc<SpvRuntime>,
    pub(super) platform_address_sync_manager: Arc<PlatformAddressSyncManager>,
    pub(super) identity_sync_manager: Arc<IdentitySyncManager<P>>,
    /// Periodic DashPay sync coordinator. Drives `dashpay_sync()`
    /// (contact requests + profiles) on **every** registered wallet
    /// each sweep — wallet-driven, not token-registry-driven, so
    /// DashPay-only identities are never skipped. Shares the same
    /// `wallets` map as [`PlatformAddressSyncManager`]. Not
    /// auto-started — call `start` after wallets are registered. See
    /// [`DashPaySyncManager`].
    pub(super) dashpay_sync_manager: Arc<DashPaySyncManager>,
    pub(super) dpns_sync_manager: Arc<DpnsSyncManager>,
    pub(super) dashpay_payment_handler: Arc<DashPayPaymentHandler>,
    #[cfg(feature = "shielded")]
    pub(super) shielded_sync_manager: Arc<ShieldedSyncManager>,
    #[cfg(feature = "shielded")]
    pub(super) shielded_coordinator:
        Arc<RwLock<Option<Arc<crate::wallet::shielded::NetworkShieldedCoordinator>>>>,
    /// Cancellation token + join handle of the shielded balance emitter
    /// `configure_shielded` spawns for the coordinator. The token is never
    /// replaced: [`shutdown`](Self::shutdown) cancels it for good, and
    /// `configure_shielded` spawns nothing once it is cancelled. A spawn
    /// stores its handle under the same mutex `shutdown` takes it from after
    /// cancelling, so no emitter can start behind a shutdown.
    #[cfg(feature = "shielded")]
    pub(super) shielded_balance_emitter_cancel: CancellationToken,
    #[cfg(feature = "shielded")]
    pub(super) shielded_balance_emitter_join: tokio::sync::Mutex<Option<JoinHandle<()>>>,
    #[cfg(all(test, feature = "shielded"))]
    pub(crate) shielded_balance_emitter_join_reached: Notify,
    #[cfg(any(test, feature = "shielded"))]
    pub(super) event_manager: Arc<PlatformEventManager>,
    pub(super) persister: Arc<P>,
    pub(crate) tracked_masternodes:
        std::sync::Arc<crate::masternode::tracked::TrackedMasternodeRegistry>,
    pub(super) event_adapter_cancel: CancellationToken,
    pub(super) event_adapter_join: tokio::sync::Mutex<Option<JoinHandle<()>>>,
    pub(super) registry: Arc<ThreadRegistry<WalletWorker>>,
    /// Host-visible hard sync-fault latch. Set
    /// (and never cleared for this manager instance's lifetime) by the
    /// wallet-event adapter the first time it freezes a durable watermark
    /// after a persistence `store()` rejection — the one remaining fault
    /// trigger; the lossless persistence channel cannot drop or lag events.
    /// Poll via [`Self::sync_fault_detected`] to surface a "verification
    /// failed / rescan pending" state rather than re-freezing silently on
    /// the next launch.
    pub(super) sync_fault: Arc<std::sync::atomic::AtomicBool>,
    pub(super) durable_cursors: DurableCursors,
    /// Per-WALLET in-broadcast fence maps, handed to every
    /// [`WalletGeneration`](crate::wallet::core::WalletGeneration) registered
    /// under each id.
    pub(super) in_broadcast_fences: std::sync::Mutex<
        std::collections::BTreeMap<WalletId, Arc<crate::wallet::core::InBroadcastFences>>,
    >,
    #[cfg(feature = "spv-context")]
    pub(super) spv_quorum_lease: std::sync::Mutex<Option<dash_context_provider::SpvSourceLease>>,
    /// The host TXO-store reconcile's steady-state edge, runs in flight and
    /// per-wallet cadence — see [`txo_reconcile`]. A `std::sync::Mutex`,
    /// never held across an await.
    pub(super) txo_reconcile_schedule: Arc<std::sync::Mutex<TxoReconcileSchedule>>,
}

/// Keep `record`'s coverage only for the DashPay receival accounts `core`
/// actually holds, and report whether anything was dropped.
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
                key.index,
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
    fn wallet_session(&self, id: WalletId, generation: Arc<WalletGeneration>) -> PlatformWallet {
        let broadcaster = Arc::new(SpvBroadcaster::new(Arc::clone(&self.spv_manager)));
        let core = CoreWallet::new(
            Arc::clone(&self.sdk),
            Arc::clone(&self.wallet_manager),
            id,
            broadcaster,
            generation,
        );
        PlatformWallet::from_core(
            core,
            Arc::clone(&self.lock_notify),
            self.persister.clone(),
            Arc::clone(&self.sync_fault),
            Arc::clone(&self.durable_cursors),
        )
    }

    /// Create a new PlatformWalletManager.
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
        let wallets = Arc::new(arc_swap::ArcSwap::from_pointee(
            std::collections::BTreeMap::new(),
        ));
        let lock_notify = Arc::new(Notify::new());
        let registry = ThreadRegistry::<WalletWorker>::new();

        let sync_fault = Arc::new(std::sync::atomic::AtomicBool::new(false));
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
        let event_targets = EventTargets::new(Arc::clone(&wallets));
        let dashpay_payment_handler = Arc::new(DashPayPaymentHandler::new(
            Arc::clone(&wallet_manager),
            Arc::clone(&persister) as Arc<dyn PlatformWalletPersistence>,
        ));
        let event_manager = Arc::new(PlatformEventManager::new(vec![
            app_handler,
            lock_handler,
            Arc::new(BalanceUpdateHandler {
                targets: Arc::clone(&event_targets),
            }),
            Arc::new(SpendObservationHandler {
                targets: Arc::clone(&event_targets),
            }),
            Arc::clone(&dashpay_payment_handler) as Arc<dyn PlatformEventHandler>,
        ]));

        let spv = Arc::new(SpvRuntime::new(
            Arc::clone(&wallet_manager),
            Arc::clone(&event_manager),
        ));
        let platform_address_sync = Arc::new(PlatformAddressSyncManager::new(
            Arc::clone(&wallets),
            Arc::clone(&event_manager),
            Arc::clone(&registry),
        ));
        let identity_sync = Arc::new(IdentitySyncManager::new(
            Arc::clone(&sdk),
            Arc::clone(&persister),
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
        Self {
            sdk,
            wallet_manager,
            wallets,
            event_targets,
            lock_notify,
            spv_manager: spv,
            platform_address_sync_manager: platform_address_sync,
            identity_sync_manager: identity_sync,
            dashpay_sync_manager: dashpay_sync,
            dpns_sync_manager: dpns_sync,
            dashpay_payment_handler,
            #[cfg(feature = "shielded")]
            shielded_sync_manager: shielded_sync,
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
            tracked_masternodes: std::sync::Arc::new(Default::default()),
            event_adapter_cancel,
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

    /// Remove `wallet_id` from the inner manager, keeping its rewind
    /// barrier's state under the id in the shared [`DurableCursors`] for a
    /// successor registered under the same id (see
    /// [`Self::inherit_rewind_barrier`]) — and for the adapter, which drops
    /// the removed wallet's advances while nothing holds the id and counts
    /// them off this state as it does. Called under the manager write lock,
    /// which is what makes the hand-off atomic against the adapter.
    pub(super) fn remove_from_wallet_manager(
        &self,
        wm: &mut WalletManager<PlatformWalletInfo>,
        wallet_id: &WalletId,
    ) -> Result<(), key_wallet_manager::WalletError> {
        use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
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

    /// Settle the host's DashPay backfill record for a wallet about to be
    /// published under `wallet_id`, holding the durable-cursor lock
    /// (`durable_cursors`), and return the record the wallet carries in
    /// memory.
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
    ///
    /// Returns `true` once — and stays `true` for THIS manager instance's
    /// lifetime (a destroyed-and-recreated manager starts unlatched) —
    /// after a persistence `store()` was rejected, the only fault trigger:
    /// the lossless persistence channel cannot drop or lag events. A latch
    /// means the
    /// persisted `syncedHeight` is deliberately held behind the chain tip
    /// for the affected wallet and a rescan is pending on the next launch.
    /// Integrators poll this to
    /// surface a hard "verification failed / rescan pending" state instead
    /// of the fault being visible only in error logs. It is intentionally
    /// a coarse, latch-once, all-or-nothing signal (the per-wallet vs.
    /// global scoping lives inside the adapter); a host that needs
    /// per-wallet granularity should re-derive it from the persisted
    /// watermark vs. chain tip.
    pub fn sync_fault_detected(&self) -> bool {
        self.sync_fault.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Configure network-scoped shielded support. Opens the
    /// per-network commitment-tree SQLite file at `db_path` and
    /// installs a [`NetworkShieldedCoordinator`] that every
    /// subsequent `PlatformWallet::bind_shielded` will share.
    ///
    /// Must be called before any wallet's `bind_shielded` —
    /// per-wallet bind looks up the coordinator from the manager
    /// and errors out if it hasn't been configured.
    ///
    /// Subsequent calls with the **same** `db_path` are a no-op
    /// (configuration is idempotent at the path level). A second
    /// call with a **different** path returns
    /// `ShieldedNotConfigured` — the SQLite handle is opened
    /// once per manager and can't be repointed at a different
    /// file mid-flight. (Design-doc choice (c): the path is a
    /// manager-level concern, not per-wallet.)
    #[cfg(feature = "shielded")]
    pub async fn configure_shielded(
        &self,
        db_path: impl AsRef<std::path::Path>,
    ) -> Result<(), crate::error::PlatformWalletError> {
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
            return Err(crate::error::PlatformWalletError::ShieldedStoreError(
                format!(
                    "shielded already configured at {} — refusing to repoint at {}",
                    existing.db_path().display(),
                    db_path.display(),
                ),
            ));
        }

        let store = FileBackedShieldedStore::open_path(&db_path, 100)
            .map_err(crate::error::PlatformWalletError::from)?;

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
                *join = Some(spawn_balance_emitter(
                    Arc::clone(&coordinator),
                    Arc::new(move |update: &ShieldedBalanceUpdate| {
                        event_manager_for_balance.on_shielded_balance_changed(update);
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

    /// Before `wallet` is published: hold its contact requests until its
    /// private payments are restored, or restore them now. The shielded
    /// store's journal outlives a wallet's removal and a process's end, so a
    /// wallet created or loaded under an id may have payments that may still
    /// execute, which no marker shows and only the journal does. With a store
    /// configured, the journal is read now, without waiting on the store
    /// ([`PlatformWallet::restore_private_payments_or_defer`]): restored, the
    /// pairs are held through the wallet's journal mirror whether or not their
    /// senders are loaded yet; a busy store or a read that fails holds the
    /// wallet until a restoration succeeds. With none, a wallet whose persister
    /// keeps the private scan state is held until `configure_shielded` or a
    /// bind reads the journal: only such a persister lets a private payment be
    /// paid, so only its wallet can have journal records no marker shows. One
    /// that does not is never held for want of a store.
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

    /// Snapshot of the currently-installed shielded coordinator,
    /// or `None` if `configure_shielded` hasn't run yet on this
    /// manager. Cloned `Arc` so callers can hold the coordinator
    /// past the read-lock guard's drop.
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

    /// Tear down shielded sync state for a Clear / wipe flow.
    ///
    /// Single library entry point so the FFI stays a one-call bridge:
    /// first **quiesce** the sync manager (cancel the loop *and* drain
    /// any in-flight pass, including its persister-callback fan-out, so
    /// nothing can re-persist notes after this returns), then **clear**
    /// the network coordinator's per-subwallet registries AND reset the
    /// on-disk commitment-tree SQLite store. The per-network
    /// commitment-tree SQLite file stays on disk but its contents are
    /// reset to empty so the next bind cold-resyncs from index 0.
    ///
    /// # The missing-coordinator case is an ERROR, not a silent no-op
    ///
    /// Returning `Ok(())` when `shielded_coordinator()` is `None` — treating
    /// "no coordinator" as "nothing to clear" — masks a real on-device
    /// failure: the host taps Clear on a manager whose coordinator is **not
    /// installed on this instance** — e.g. an SDK rebuild handed the host a
    /// fresh `PlatformWalletManager` whose `configure_shielded` never ran (or
    /// ran on a different instance than the one currently syncing). The
    /// quiesce runs (sync loop stops), the call returns `Ok`, and the host
    /// then wipes its own Room/SwiftData rows — while the **on-disk
    /// commitment tree is never touched** (file mtime unchanged on device, no
    /// `reset_commitment_tree` call). The next bind reloads the still-full
    /// tree + its persisted watermark and re-freezes everything.
    ///
    /// The FFI only exposes this call behind a bound, shielded-enabled host
    /// surface (the "Clear" button), so reaching it with no coordinator is a
    /// genuine wiring fault, not a benign "shielded was never used" case.
    /// Returning an error makes the host fail closed (keep its rows) and
    /// surfaces the real problem instead of a phantom success.
    ///
    /// Returns an error if the coordinator is absent, or if the coordinator's
    /// store reset (which resets the on-disk tree to 0 leaves and verifies it)
    /// fails; the host must not commit its own persistence wipe in that case.
    ///
    /// # A shielded operation in flight refuses the Clear
    ///
    /// Clear does not wait for a shielded operation (a bind, an added
    /// account, a token pool transfer or unshield, a profile write, a tip
    /// address preparation, a shielded tip being sent). While one is admitted this returns
    /// [`PlatformWalletError::ShieldedOperationInProgress`] before anything
    /// else: the sync loop is not stopped and nothing is reset, so the host
    /// keeps its rows and offers the Clear again once the operation has
    /// finished. A sync pass is not such an operation: Clear still cancels a
    /// running pass and waits for it to drain, as described above.
    ///
    /// The admission is held while that pass drains, so an operation that
    /// arrives meanwhile waits for the Clear. A sync completion handler must
    /// therefore not wait for a shielded operation of its own: the pass would
    /// wait for the handler, the handler for the Clear, and the Clear for
    /// the pass, until the drain budget ends it with `ShutdownIncomplete`.
    ///
    /// [`PlatformWalletError::ShieldedOperationInProgress`]:
    ///     crate::error::PlatformWalletError::ShieldedOperationInProgress
    #[cfg(feature = "shielded")]
    pub async fn clear_shielded(&self) -> Result<(), crate::error::PlatformWalletError> {
        let coordinator = self.shielded_coordinator().await;
        let admission = coordinator
            .as_deref()
            .map(NetworkShieldedCoordinator::try_admit_clear)
            .transpose()?;
        let _clearing = self.registry.hold_clearing(WalletWorker::ShieldedSync);
        let Some(_quiesced) = self.shielded_sync_manager.quiesce_held().await else {
            // Fail closed: a pass is still holding `is_syncing` after the
            // drain budget, so wiping the store now would race its
            // persister fan-out. The host must NOT commit its own wipe.
            return Err(crate::error::PlatformWalletError::ShutdownIncomplete(
                "shielded sync pass did not drain within the quiesce budget; \
                 clear aborted — retry once sync is idle"
                    .to_string(),
            ));
        };
        let Some(admission) = admission else {
            tracing::error!(
                "clear_shielded: no shielded coordinator installed on this manager — the \
                 on-disk commitment tree cannot be reset. configure_shielded never ran on \
                 THIS manager instance (or ran on a different one)."
            );
            return Err(crate::error::PlatformWalletError::ShieldedStoreError(
                "shielded clear requested but no coordinator is configured on this manager — \
                 on-disk tree not reset"
                    .to_string(),
            ));
        };
        admission.clear().await
    }

    /// Reset the platform-address (BLAST/DIP-17) incremental-sync
    /// watermark and drop every cached balance across **all**
    /// registered wallets, forcing a full rescan on the next sync.
    pub async fn reset_platform_address_sync_state(
        &self,
    ) -> Result<(), crate::error::PlatformWalletError> {
        let _clearing = self
            .registry
            .hold_clearing(WalletWorker::PlatformAddressSync);
        let Some(_quiesced) = self.platform_address_sync_manager.quiesce_held().await else {
            return Err(crate::error::PlatformWalletError::ShutdownIncomplete(
                "platform-address sync pass did not drain within the quiesce budget; \
                 reset aborted — retry once sync is idle"
                    .to_string(),
            ));
        };

        let wallets: Vec<Arc<PlatformWallet>> = self.wallets.load().values().cloned().collect();

        for wallet in wallets {
            wallet.platform().reset_sync_state().await;
        }
        Ok(())
    }

    /// Stop all background tasks, join their threads, and report how each
    /// one ended.
    ///
    /// Stops SPV and **quiesces** the periodic coordinators
    /// (`PlatformAddressSyncManager`, `IdentitySyncManager`,
    /// `DashPaySyncManager`, `ShieldedSyncManager`) — cancelling each loop
    /// *and draining any in-flight pass to completion*, including its
    /// persister / host-callback fan-out — then **joins** their loop OS
    /// threads through the shared [`ThreadRegistry`] and finally drains the
    /// wallet-event adapter task. Idempotent.
    ///
    /// Takes `&self`, so it cannot release the manager's own `Arc<P>`
    /// persister — reopening the same store additionally needs the manager
    /// dropped (see the [`Drop`] impl).
    ///
    /// Ordering matters and is fourfold:
    /// 1. SPV is stopped and joined FIRST so it cannot dispatch more wallet
    ///    events, then payment-task admission is closed and all admitted
    ///    DashPay payment-hook work is joined. TXO-reconcile engine guards a
    ///    host still holds are force-released only after SPV stopped
    ///    cleanly, never before, so no fork can land between a host's read
    ///    and its in-flight store write; a failed stop leaves them held.
    /// 2. `quiesce()` each coordinator. Cancel-only `stop()` would
    ///    let a pass already inside `sync_now` keep running and call
    ///    `persister.store(...)` / fire a host completion callback after
    ///    the FFI's `destroy` returned and the host freed the persister /
    ///    event-handler context — a use-after-free.
    /// 3. `registry.shutdown()` then JOINS the coordinator OS threads.
    ///    `quiesce`'s `is_syncing` barrier only proves no pass is *in
    ///    flight*; the detached thread may still be unwinding out of
    ///    `Handle::block_on`, touching `tokio::time` on a runtime the host
    ///    is about to drop. Joining guarantees it has fully exited, and
    ///    surfaces a panicked loop as a non-clean [`WorkerStatus`] rather
    ///    than silently dropping it.
    /// 4. The event adapter — the sink those stores feed into — drains
    ///    LAST.
    ///
    /// **Every phase but SPV stop's lock waits is bounded.** SPV stop
    /// bounds its wait for the teardown task, which it never aborts: a
    /// teardown still running at the deadline is reported non-clean and
    /// stays owned for a later stop to join. Before that deadline starts,
    /// SPV stop waits without bound for a concurrent start or stop and
    /// for client queries already in flight. The payment-hook drain is
    /// bounded by `PAYMENT_DRAIN_BUDGET`; the coordinator drains run
    /// concurrently under `COORDINATOR_DRAIN_BUDGET`; the registry join
    /// uses each worker's join budget; the adapter join is bounded too
    /// (its live handle is re-parked on timeout so a retry re-joins it).
    /// Past those SPV lock waits, a wedged await therefore surfaces as a
    /// non-clean report instead of hanging the FFI's `destroy` forever.
    /// A host still writing a TXO-reconcile page holds its engine guard
    /// through SPV stop, so SPV teardown (and anything queued on the engine
    /// behind it) waits for that write; a write that never ends turns into a
    /// timed-out SPV stop, not a hang.
    ///
    /// Returns a [`ShutdownReport`] keyed by [`WalletWorker`] — including
    /// the non-registry workers [`WalletWorker::Spv`],
    /// [`WalletWorker::DashPayPayments`], and
    /// [`WalletWorker::EventAdapter`], so no callback-capable background
    /// work is excluded from the verdict. Inspect
    /// [`ShutdownReport::all_clean`] before freeing the host callback
    /// context. A non-clean status flags a still-live worker or orphan.
    ///
    /// [`WorkerStatus`]: dash_async::WorkerStatus
    pub async fn shutdown(&self) -> ShutdownReport<WalletWorker> {
        // Stop serving SPV quorum keys before SPV stops, whether or not the
        // stop is clean: a stopping client must not answer proof lookups.
        #[cfg(feature = "spv-context")]
        self.withdraw_spv_quorums();

        // SPV first: it is the event source feeding everything below. Its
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
        // dispatched on a host thread can still be waiting for admission
        // while `destroy` runs; a reopened gate would let it
        // run a full pass — and fire persister / completion callbacks —
        // after `destroy` returned and the host freed those contexts.
        #[cfg(feature = "shielded")]
        let (pa_drained, id_drained, dp_drained, dpns_drained, sh_drained) = tokio::join!(
            self.platform_address_sync_manager
                .quiesce_sealed_within(COORDINATOR_DRAIN_BUDGET),
            self.identity_sync_manager
                .quiesce_sealed_within(COORDINATOR_DRAIN_BUDGET),
            self.dashpay_sync_manager
                .quiesce_sealed_within(COORDINATOR_DRAIN_BUDGET),
            self.dpns_sync_manager
                .quiesce_sealed_within(COORDINATOR_DRAIN_BUDGET),
            self.shielded_sync_manager
                .quiesce_sealed_within(COORDINATOR_DRAIN_BUDGET),
        );
        #[cfg(not(feature = "shielded"))]
        let (pa_drained, id_drained, dp_drained, dpns_drained) = tokio::join!(
            self.platform_address_sync_manager
                .quiesce_sealed_within(COORDINATOR_DRAIN_BUDGET),
            self.identity_sync_manager
                .quiesce_sealed_within(COORDINATOR_DRAIN_BUDGET),
            self.dashpay_sync_manager
                .quiesce_sealed_within(COORDINATOR_DRAIN_BUDGET),
            self.dpns_sync_manager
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
                match slot.as_mut() {
                    None => WorkerStatus::NotRunning,
                    Some(handle) => {
                        #[cfg(test)]
                        self.shielded_balance_emitter_join_reached.notify_one();
                        match tokio::time::timeout(SHIELDED_BALANCE_EMITTER_JOIN_BUDGET, handle)
                            .await
                        {
                            Ok(joined) => {
                                *slot = None;
                                match joined {
                                    Ok(()) => WorkerStatus::Ok,
                                    Err(e) if e.is_panic() => WorkerStatus::Panicked(e.to_string()),
                                    Err(e) => WorkerStatus::Stopped(Some(e.to_string())),
                                }
                            }
                            Err(_) => {
                                tracing::warn!(
                                    "shielded balance emitter did not join within {:?}; kept for a \
                                     later shutdown",
                                    SHIELDED_BALANCE_EMITTER_JOIN_BUDGET
                                );
                                WorkerStatus::Timeout
                            }
                        }
                    }
                }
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
            match slot.take() {
                None => WorkerStatus::NotRunning,
                Some(mut handle) => {
                    match tokio::time::timeout(EVENT_ADAPTER_JOIN_BUDGET, &mut handle).await {
                        Ok(Ok(())) => WorkerStatus::Ok,
                        Ok(Err(e)) if e.is_panic() => WorkerStatus::Panicked(e.to_string()),
                        Ok(Err(e)) => WorkerStatus::Stopped(Some(e.to_string())),
                        Err(_) => {
                            tracing::warn!(
                                "wallet event adapter did not join within {:?}; re-parking",
                                EVENT_ADAPTER_JOIN_BUDGET
                            );
                            *slot = Some(handle);
                            WorkerStatus::Timeout
                        }
                    }
                }
            }
        };
        report
            .per_worker
            .insert(WalletWorker::EventAdapter, adapter_status);

        report
    }
}

/// Stops the wallet-event adapter task, which a dirty drop would otherwise
/// leave running against a torn-down manager.
impl<P: PlatformWalletPersistence + 'static> Drop for PlatformWalletManager<P> {
    fn drop(&mut self) {
        self.event_targets.detach();
        #[cfg(feature = "spv-context")]
        self.withdraw_spv_quorums();
        self.event_adapter_cancel.cancel();
        #[cfg(feature = "shielded")]
        self.shielded_balance_emitter_cancel.cancel();
    }
}

#[cfg(test)]
mod tests;
