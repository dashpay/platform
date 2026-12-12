//! Lossless `WalletEvent` persistence loop, fail-closed watermark guard, and batch committer.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
use key_wallet_manager::{WalletEvent, WalletId, WalletManager};
use tokio::sync::mpsc;
use tokio::sync::mpsc::error::TryRecvError;
use tokio::sync::RwLock;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use super::cursor_barrier::{DurableCursor, DurableCursors};
use super::projection::{build_core_changeset, reconstruct_asset_locks_for_event};
use super::sent_payments::sent_payment_verdicts;
use crate::changeset::changeset::{
    merge_payment_overlays, AssetLockChangeSet, CoreChangeSet, PaymentOverlay,
    PlatformWalletChangeSet,
};
use crate::changeset::merge::{merge_max_opt, Merge};
use crate::changeset::persistence_capabilities::PersistenceCapabilities;
use crate::changeset::traits::PlatformWalletPersistence;
use crate::util::lock_unpoisoned;
use crate::wallet::platform_wallet::PlatformWalletInfo;

/// Maximum `WalletEvent`s folded into one `persister.store(..)` round-trip.
///
/// Folding is an ordered left fold in channel-arrival order (associative, not
/// commutative, because sweep-vs-reinstatement ordering matters).
pub(super) const ADAPTER_STORE_BATCH_LIMIT: usize = 512;

/// Per-wallet fail-closed watermark freeze state for the session.
#[derive(Default)]
pub(super) struct AdapterFaultState {
    per_wallet: HashMap<WalletId, bool>,
}

impl AdapterFaultState {
    pub(super) fn is_faulted(&self, wallet_id: &WalletId) -> bool {
        self.per_wallet.get(wallet_id).copied().unwrap_or(false)
    }

    pub(super) fn fault_wallet(&mut self, wallet_id: WalletId, hard_signal: &AtomicBool) {
        self.per_wallet.insert(wallet_id, true);
        hard_signal.store(true, Ordering::Relaxed);
    }
}

/// Per-drain accounting behind the one-line `wallet-event batch:` log.
///
/// Tracks `persisted` (accepted by `store()`), `frozen` (stripped before
/// `store()` by the fail-closed guard or missing sweep capability), and
/// `rejected` (offered to `store()`, which returned `Err`) independently.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct BatchDiagnostics {
    pub(super) folded: usize,
    pub(super) wallets: usize,
    pub(super) persisted: Option<u32>,
    pub(super) persisted_by_wallet: BTreeMap<WalletId, u32>,
    pub(super) frozen: Option<u32>,
    pub(super) rejected: Option<u32>,
    pub(super) faulted: usize,
}

impl BatchDiagnostics {
    pub(super) fn new(folded: usize, wallets: usize) -> Self {
        Self {
            folded,
            wallets,
            ..Self::default()
        }
    }

    pub(super) fn record_persisted(&mut self, height: u32) {
        merge_max_opt(&mut self.persisted, Some(height));
    }

    pub(super) fn record_frozen(&mut self, height: u32) {
        merge_max_opt(&mut self.frozen, Some(height));
    }

    pub(super) fn record_rejected(&mut self, height: u32) {
        merge_max_opt(&mut self.rejected, Some(height));
    }
}

impl fmt::Display for BatchDiagnostics {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "wallet-event batch: folded={} wallets={} synced_height_persisted={:?} \
             synced_height_frozen={:?} synced_height_rejected={:?} faulted={}",
            self.folded, self.wallets, self.persisted, self.frozen, self.rejected, self.faulted,
        )
    }
}

/// Per-wallet fold of one drain committed in a single `store()` round-trip.
#[derive(Default)]
pub(super) struct WalletBatch {
    pub(super) core: CoreChangeSet,
    pub(super) asset_locks: AssetLockChangeSet,
    pub(super) payments: PaymentOverlay,
    pub(super) advance_epoch: Option<u64>,
}

impl WalletBatch {
    fn has_persistable_work(&self) -> bool {
        !Merge::is_empty(&self.core)
            || !Merge::is_empty(&self.asset_locks)
            || !self.payments.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WithheldHeight {
    Frozen(Option<u32>),
    Rejected(Option<u32>),
}

/// Spawn the wallet-event persistence task with an isolated [`DurableCursors`].
///
/// Holds `persister` weakly while parked, upgrading once per drain until the
/// drain's backlog is committed. Exits cleanly after committing buffered events
/// when `cancel` fires or the sender closes.
pub fn spawn_wallet_event_adapter<P>(
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    persister: Weak<P>,
    receiver: mpsc::UnboundedReceiver<WalletEvent>,
    sync_fault: Arc<AtomicBool>,
    cancel: CancellationToken,
) -> JoinHandle<()>
where
    P: PlatformWalletPersistence + 'static,
{
    spawn_wallet_event_adapter_with_durable_cursors(
        wallet_manager,
        persister,
        receiver,
        sync_fault,
        DurableCursors::default(),
        cancel,
    )
}

/// [`spawn_wallet_event_adapter`] sharing `durable_cursors` with the DashPay
/// rescan reconcile writer.
pub fn spawn_wallet_event_adapter_with_durable_cursors<P>(
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    persister: Weak<P>,
    receiver: mpsc::UnboundedReceiver<WalletEvent>,
    sync_fault: Arc<AtomicBool>,
    durable_cursors: DurableCursors,
    cancel: CancellationToken,
) -> JoinHandle<()>
where
    P: PlatformWalletPersistence + 'static,
{
    tokio::spawn(run_wallet_event_adapter(
        wallet_manager,
        persister,
        receiver,
        sync_fault,
        durable_cursors,
        cancel,
    ))
}

/// Project one event and fold it into `batch` in channel order, classifying
/// `SyncHeightAdvanced` against the wallet's [`RewindBarrier`](super::RewindBarrier).
pub(super) async fn project_event_into_batch(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    durable_cursors: &DurableCursors,
    event: &WalletEvent,
    batch: &mut BTreeMap<WalletId, WalletBatch>,
) {
    let wallet_id = event.wallet_id();
    let advance_epoch = match event {
        WalletEvent::SyncHeightAdvanced { .. } => Some({
            let mut wm = wallet_manager.write().await;
            match wm.get_wallet_info_mut(&wallet_id) {
                Some(info) => info.rewind_barrier.take_next(),
                None => {
                    if let Some(retired) = durable_cursors.retired().get_mut(&wallet_id) {
                        retired.in_flight = retired.in_flight.saturating_sub(1);
                    }
                    None
                }
            }
        }),
        _ => None,
    };
    let mut core = build_core_changeset(wallet_manager, event).await;
    let asset_locks = reconstruct_asset_locks_for_event(wallet_manager, event).await;
    let payments = sent_payment_verdicts(wallet_manager, event).await;
    let entry = batch.entry(wallet_id).or_default();
    match advance_epoch {
        Some(None) => {
            tracing::debug!(
                wallet_id = %hex::encode(wallet_id),
                projected = ?core.synced_height,
                "wallet-event adapter: dropping a sync-height advance emitted before a rewind"
            );
            core.synced_height = None;
            core.synced_height_is_rewind = false;
        }
        Some(Some(epoch)) if core.synced_height.is_some() => {
            if entry.advance_epoch.is_some_and(|held| held != epoch) {
                entry.core.synced_height = None;
                entry.core.synced_height_is_rewind = false;
            }
            entry.advance_epoch = Some(epoch);
        }
        _ => {}
    }
    entry.core.merge(core);
    entry.asset_locks.merge(asset_locks);
    merge_payment_overlays(&mut entry.payments, payments);
}

/// Strip advances superseded by a rewind, above the live cursor, or belonging
/// to a removed wallet. Called under [`DurableCursors`] right before commit.
pub(super) async fn drop_watermarks_above_the_live_cursor(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    batch: &mut BTreeMap<WalletId, WalletBatch>,
) {
    let wm = wallet_manager.read().await;
    for (wallet_id, wallet_batch) in batch.iter_mut() {
        let Some(height) = wallet_batch.core.synced_height else {
            continue;
        };
        if wallet_batch.core.synced_height_is_rewind {
            continue;
        }
        let Some(info) = wm.get_wallet_info(wallet_id) else {
            tracing::debug!(
                wallet_id = %hex::encode(wallet_id),
                projected = height,
                "wallet-event adapter: dropping a sync-height advance for a removed wallet"
            );
            wallet_batch.core.synced_height = None;
            continue;
        };
        if wallet_batch
            .advance_epoch
            .is_some_and(|epoch| epoch != info.rewind_barrier.epoch())
        {
            tracing::debug!(
                wallet_id = %hex::encode(wallet_id),
                projected = height,
                "wallet-event adapter: dropping a sync-height advance a rewind overtook"
            );
            wallet_batch.core.synced_height = None;
            continue;
        }
        let live = info.core_wallet.synced_height();
        if height > live {
            tracing::debug!(
                wallet_id = %hex::encode(wallet_id),
                projected = height,
                live,
                "wallet-event adapter: dropping a sync-height advance projected before a rewind"
            );
            wallet_batch.core.synced_height = None;
        }
    }
}

/// Fail-closed durable-watermark guard: strips only `synced_height` when
/// `persistence_faulted` is true, leaving records/UTXOs and other fields intact.
pub(super) fn freeze_synced_height_if_faulted(core: &mut CoreChangeSet, persistence_faulted: bool) {
    if persistence_faulted {
        core.synced_height = None;
        core.synced_height_is_rewind = false;
    }
}

/// Bundles the drain's persistence/fault/diagnostic state for committing one
/// folded batch under the [`DurableCursors`] writer lock.
pub(super) struct BatchCommitter<'a, P: PlatformWalletPersistence + ?Sized> {
    pub(super) persister: &'a P,
    pub(super) fault: &'a mut AdapterFaultState,
    pub(super) sync_fault: &'a AtomicBool,
    pub(super) freeze_logged: &'a AtomicBool,
    pub(super) settled: &'a mut Vec<WalletId>,
    pub(super) diag: BatchDiagnostics,
}

impl<'a, P: PlatformWalletPersistence + ?Sized> BatchCommitter<'a, P> {
    /// Commit `batch` while holding the [`DurableCursors`] writer lock.
    ///
    /// Records every accepted cursor (when `store_commits_inline()` is true) and
    /// faults every unsettled wallet on panic before re-raising, so no writer
    /// taking the lock after a panic observes stale cursor or fault state.
    pub(super) fn commit_batch_under_writer_lock(
        mut self,
        batch: BTreeMap<WalletId, WalletBatch>,
        batch_wallet_ids: &[WalletId],
        cursors: &mut BTreeMap<WalletId, DurableCursor>,
    ) -> BatchDiagnostics {
        let advance_epochs: BTreeMap<WalletId, Option<u64>> = batch
            .iter()
            .map(|(id, wb)| (*id, wb.advance_epoch))
            .collect();
        let unwound = catch_unwind(AssertUnwindSafe(|| {
            for (wallet_id, wallet_batch) in batch {
                self.commit_wallet(wallet_id, wallet_batch);
            }
        }));
        if self.persister.store_commits_inline() {
            for (wallet_id, height) in &self.diag.persisted_by_wallet {
                cursors.insert(
                    *wallet_id,
                    DurableCursor {
                        height: *height,
                        advance_epoch: advance_epochs.get(wallet_id).copied().flatten(),
                    },
                );
            }
        }
        if let Err(panic) = unwound {
            for wallet_id in batch_wallet_ids {
                if !self.settled.contains(wallet_id) {
                    self.fault.fault_wallet(*wallet_id, self.sync_fault);
                }
            }
            resume_unwind(panic);
        }
        self.diag
    }

    fn commit_wallet(&mut self, wallet_id: WalletId, wallet_batch: WalletBatch) {
        let WalletBatch {
            mut core,
            asset_locks,
            payments,
            advance_epoch: _,
        } = wallet_batch;
        let caps = self.persister.persistence_capabilities();

        // Sent-payment verdicts ship only via the overlay slot (`DASHPAY_PAYMENTS`).
        let payments = if payments.is_empty() {
            None
        } else if caps.contains(PersistenceCapabilities::DASHPAY_PAYMENTS) {
            Some(payments)
        } else {
            tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                identities = payments.len(),
                rows = payments.values().map(BTreeMap::len).sum::<usize>(),
                "Persister does not advertise DASHPAY_PAYMENTS; withholding this round's \
                 sent-payment verdicts."
            );
            None
        };

        let is_faulted = self.fault.is_faulted(&wallet_id);
        if is_faulted {
            self.diag.faulted += 1;
        }
        let proposed_height = core.synced_height;
        freeze_synced_height_if_faulted(&mut core, is_faulted);
        if is_faulted {
            if let Some(h) = proposed_height {
                self.diag.record_frozen(h);
            }
        }
        if Merge::is_empty(&core) && Merge::is_empty(&asset_locks) && payments.is_none() {
            return;
        }

        let offered_height = core.synced_height;
        let sweep_removal_unsupported =
            !core.sweeps.is_empty() && !caps.contains(PersistenceCapabilities::CORE_SWEEP_REMOVAL);
        if sweep_removal_unsupported {
            // Strip `synced_height` before calling `store()` so a sweep-blind
            // backend cannot commit a watermark past an unapplied removal.
            core.synced_height = None;
            core.synced_height_is_rewind = false;
        }

        let cs = PlatformWalletChangeSet {
            core: Some(core),
            asset_locks: (!Merge::is_empty(&asset_locks)).then_some(asset_locks),
            dashpay_payments_overlay: payments,
            ..PlatformWalletChangeSet::default()
        };
        let store_result = self.persister.store(wallet_id, cs);
        self.settled.push(wallet_id);

        match store_result {
            Ok(()) if sweep_removal_unsupported => {
                if self.fault_and_freeze(
                    wallet_id,
                    WithheldHeight::Frozen(offered_height),
                    is_faulted,
                ) {
                    log::error!(
                        "SYNC WATERMARK FROZEN: persister for wallet {} does not advertise \
                         CORE_SWEEP_REMOVAL but this round swept one or more transactions; \
                         holding the sync watermark (dashpay/platform#4406).",
                        hex::encode(wallet_id)
                    );
                }
                tracing::error!(
                    wallet_id = %hex::encode(wallet_id),
                    "Persister lacks CORE_SWEEP_REMOVAL for a changeset carrying sweeps; \
                     freezing this wallet's sync watermark"
                );
            }
            Ok(()) => {
                if let Some(h) = offered_height {
                    self.diag.record_persisted(h);
                    self.diag.persisted_by_wallet.insert(wallet_id, h);
                }
            }
            Err(e) => {
                let withheld = if sweep_removal_unsupported {
                    WithheldHeight::Frozen(offered_height)
                } else {
                    WithheldHeight::Rejected(offered_height)
                };
                if self.fault_and_freeze(wallet_id, withheld, is_faulted) {
                    log::error!(
                        "SYNC WATERMARK FROZEN: persister rejected a changeset for wallet {} ({}); \
                         holding its durable sync height (dashpay/platform#4069). \
                         syncFaultDetected() is latched.",
                        hex::encode(wallet_id),
                        e
                    );
                }
                tracing::error!(
                    wallet_id = %hex::encode(wallet_id),
                    error = %e,
                    "Persister rejected core changeset; freezing this wallet's sync watermark (dashpay/platform#4069)"
                );
            }
        }
    }

    fn fault_and_freeze(
        &mut self,
        wallet_id: WalletId,
        withheld: WithheldHeight,
        entered_faulted: bool,
    ) -> bool {
        match withheld {
            WithheldHeight::Frozen(Some(h)) => self.diag.record_frozen(h),
            WithheldHeight::Rejected(Some(h)) => self.diag.record_rejected(h),
            WithheldHeight::Frozen(None) | WithheldHeight::Rejected(None) => {}
        }
        self.fault.fault_wallet(wallet_id, self.sync_fault);
        if !entered_faulted {
            self.diag.faulted += 1;
        }
        !self.freeze_logged.swap(true, Ordering::Relaxed)
    }
}

/// Drain `receiver`, project and fold events per wallet, and commit on a
/// blocking thread so synchronous `store()` calls never park the async runtime.
pub(super) async fn run_wallet_event_adapter<P>(
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    persister: Weak<P>,
    mut receiver: mpsc::UnboundedReceiver<WalletEvent>,
    sync_fault: Arc<AtomicBool>,
    durable_cursors: DurableCursors,
    cancel: CancellationToken,
) where
    P: PlatformWalletPersistence + 'static,
{
    tracing::debug!("wallet-event adapter task started");
    let fault = Arc::new(Mutex::new(AdapterFaultState::default()));
    let freeze_logged = Arc::new(AtomicBool::new(false));
    let mut drain_persister: Option<Arc<P>> = None;

    loop {
        let first = if cancel.is_cancelled() {
            match receiver.try_recv() {
                Ok(event) => Some(event),
                Err(_) => break,
            }
        } else {
            drain_persister = None;
            tokio::select! {
                recv = receiver.recv() => recv,
                _ = cancel.cancelled() => continue,
            }
        };

        let Some(event) = first else {
            if !cancel.is_cancelled() {
                tracing::error!("WalletEvent persistence channel closed unexpectedly");
            }
            break;
        };

        let persister_for_commit = match drain_persister.take().or_else(|| persister.upgrade()) {
            Some(claimed) => claimed,
            None => {
                tracing::warn!(
                    "persister already released when the wallet-event adapter woke; \
                     exiting with the backlog uncommitted — the next scan re-derives it"
                );
                break;
            }
        };

        let mut batch: BTreeMap<WalletId, WalletBatch> = BTreeMap::new();
        let mut closed = false;
        project_event_into_batch(&wallet_manager, &durable_cursors, &event, &mut batch).await;

        let mut folded = 1usize;
        while folded < ADAPTER_STORE_BATCH_LIMIT {
            match receiver.try_recv() {
                Ok(event) => {
                    project_event_into_batch(&wallet_manager, &durable_cursors, &event, &mut batch)
                        .await;
                    folded += 1;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    closed = true;
                    break;
                }
            }
        }

        let mut cursors = Arc::clone(&durable_cursors.cursors).lock_owned().await;
        drop_watermarks_above_the_live_cursor(&wallet_manager, &mut batch).await;
        let batch_wallet_ids: Vec<WalletId> = batch
            .iter()
            .filter(|(_, wb)| wb.has_persistable_work())
            .map(|(id, _)| *id)
            .collect();

        let settled: Arc<Mutex<Vec<WalletId>>> = Arc::new(Mutex::new(Vec::new()));
        let settled_for_commit = Arc::clone(&settled);
        let sync_fault_for_commit = Arc::clone(&sync_fault);
        let fault_for_commit = Arc::clone(&fault);
        let freeze_for_commit = Arc::clone(&freeze_logged);
        let wallet_ids_for_commit = batch_wallet_ids.clone();

        let committed = tokio::task::spawn_blocking(move || {
            let mut fault_guard = lock_unpoisoned(&fault_for_commit);
            let mut settled_guard = lock_unpoisoned(&settled_for_commit);
            let committer = BatchCommitter {
                persister: &*persister_for_commit,
                fault: &mut fault_guard,
                sync_fault: &sync_fault_for_commit,
                freeze_logged: &freeze_for_commit,
                settled: &mut settled_guard,
                diag: BatchDiagnostics::new(folded, batch.len()),
            };
            let diag = committer.commit_batch_under_writer_lock(
                batch,
                &wallet_ids_for_commit,
                &mut cursors,
            );
            drop(cursors);
            (persister_for_commit, diag)
        })
        .await;

        let diag = match committed {
            Ok((claimed, diag)) => {
                drain_persister = Some(claimed);
                diag
            }
            Err(join_error) => {
                let settled_ids: HashSet<WalletId> =
                    lock_unpoisoned(&settled).iter().copied().collect();
                let unsettled: Vec<WalletId> = batch_wallet_ids
                    .iter()
                    .copied()
                    .filter(|id| !settled_ids.contains(id))
                    .collect();
                {
                    let mut fault_guard = lock_unpoisoned(&fault);
                    for wallet_id in &unsettled {
                        fault_guard.fault_wallet(*wallet_id, &sync_fault);
                    }
                }
                if !unsettled.is_empty() && !freeze_logged.swap(true, Ordering::Relaxed) {
                    log::error!(
                        "SYNC WATERMARK FROZEN: the wallet-event commit thread panicked ({}); \
                         {} wallet(s) whose rows have an unknown outcome are now held \
                         (dashpay/platform#4370). syncFaultDetected() is latched.",
                        join_error,
                        unsettled.len()
                    );
                }
                tracing::error!(
                    error = %join_error,
                    folded,
                    settled = settled_ids.len(),
                    frozen = unsettled.len(),
                    "wallet-event commit thread failed; freezing wallets with unknown outcome"
                );
                continue;
            }
        };

        log::info!("{}", diag);

        if closed {
            if !cancel.is_cancelled() {
                tracing::error!("WalletEvent persistence channel closed unexpectedly");
            }
            break;
        }
    }
    tracing::debug!("wallet-event adapter task exiting");
}
