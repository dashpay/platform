//! Policy and scheduling of the host TXO-store reconcile.
//!
//! Centralizes when a wallet is due, start-gate eligibility, per-page heal and
//! spend classification under an engine read guard, stale-page retry limits,
//! and per-run page budgets with checkpoint resumption.
//!
//! # Lock order
//!
//! 1. Host handle registry (transient read only; never while holding an engine guard).
//! 2. `wallet_manager` `RwLock` (read side, held in [`TxoReconcileHeldVerdicts`]
//!    until the host commits the page).
//! 3. Host callback exclusion.
//! 4. Host store transaction.
//!
//! Dropping [`TxoReconcileHeldVerdicts`] touches only its leaf slot mutex;
//! `schedule` and `slot` mutexes are leaves (in that order when both are held).

use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use arc_swap::ArcSwap;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
use key_wallet_manager::WalletManager;
use tokio::sync::{OwnedRwLockReadGuard, RwLock};

use crate::changeset::PlatformWalletPersistence;
use crate::error::PlatformWalletError;
use crate::manager::accessors::{
    classify_outpoints, wallet_utxos_page, OutpointClass, OutpointOwnershipQuery, WalletUtxoCursor,
    WalletUtxoRow,
};
use crate::manager::PlatformWalletManager;
use crate::spv::{ProgressPercentage, SpvRuntime, SyncProgress, SyncState};
use crate::util::lock_unpoisoned;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
use crate::wallet::PlatformWallet;

/// Confirmations an engine coin needs before a host may heal it into its store.
pub const TXO_RECONCILE_MIN_CONFIRMATIONS: u32 = 100;

/// Maximum blocks a wallet's scan watermark may trail the scan tip to count as complete.
pub const TXO_RECONCILE_TIP_MARGIN: u32 = 6;

/// How often each wallet reconciles again while SPV stays in steady state.
pub const TXO_RECONCILE_CADENCE: Duration = Duration::from_secs(30 * 60);

/// Consecutive stale-page retries before a run stops incomplete.
pub const TXO_RECONCILE_MAX_STALE_RETRIES: u32 = 5;

/// Total heal + classify pages a single run may read before yielding to the next poll.
pub const TXO_RECONCILE_PAGE_BUDGET: u32 = 16;

/// Maximum store cursor length accepted by [`TxoReconciler::classify_page_applied`].
pub const TXO_RECONCILE_STORE_CURSOR_MAX: usize = 64;

/// Where a run starts, derived from the wallet's checkpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TxoReconcileStart {
    Heal { resumed: bool },
    Classify { after: Vec<u8> },
}

/// A run's claim granted by [`TxoReconciler::begin`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TxoReconcileRun {
    pub start: TxoReconcileStart,
}

/// Result of a held read: a guarded page, or [`Self::BudgetSpent`].
#[derive(Debug)]
pub enum TxoReconcileRead<T> {
    Page(T, TxoReconcileHeldVerdicts),
    BudgetSpent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Checkpoint {
    Heal(WalletUtxoCursor),
    Classify(Vec<u8>),
}

enum CheckpointMove {
    Ignore,
    Set(Checkpoint),
    Clear,
}

struct RunView {
    tip: u32,
    heal_after: Option<WalletUtxoCursor>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingPage {
    Heal(Option<WalletUtxoCursor>),
    Classify,
}

/// One SPV phase's `(current, target)` heights.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhaseHeights {
    pub current: u32,
    pub target: u32,
}

/// Subset of SPV sync progress consulted by the reconcile schedule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScanProgress {
    pub state: SyncState,
    pub filters: Option<PhaseHeights>,
    pub headers: Option<PhaseHeights>,
}

impl ScanProgress {
    pub fn from_sync_progress(progress: &SyncProgress) -> Self {
        let heights = |current: u32, target: u32| PhaseHeights { current, target };
        Self {
            state: progress.state(),
            filters: progress
                .filters()
                .ok()
                .map(|f| heights(f.current_height(), f.target_height())),
            headers: progress
                .headers()
                .ok()
                .map(|h| heights(h.current_height(), h.target_height())),
        }
    }

    pub fn is_steady(&self) -> bool {
        match self.state {
            SyncState::Synced => true,
            SyncState::WaitForEvents => self
                .filters
                .is_some_and(|f| f.target > 0 && f.current >= f.target),
            SyncState::WaitingForConnections | SyncState::Syncing | SyncState::Error => false,
        }
    }

    pub fn scan_tip(&self) -> Option<u32> {
        let positive = |phase: Option<PhaseHeights>| phase.map(|p| p.current).filter(|h| *h > 0);
        positive(self.filters).or_else(|| positive(self.headers))
    }
}

/// Reason [`TxoReconciler::begin`] refused a run.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxoReconcileSkip {
    WalletUnknown = 1,
    AlreadyRunning = 2,
    NotSteadyState = 3,
    TipUnavailable = 4,
    SyncFaultDetected = 5,
    WalletBehindTip = 6,
}

impl TxoReconcileSkip {
    pub fn as_u8(self) -> u8 {
        self as u8
    }
}

/// How a run ended, reported to [`TxoReconciler::finish`].
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxoReconcileFinish {
    NotRun = 0,
    Ran = 1,
    Deferred = 2,
}

impl TxoReconcileFinish {
    pub fn as_u8(self) -> u8 {
        self as u8
    }
}

/// SPV half of the start gate: steady state, scan tip, and no sync fault.
pub fn txo_reconcile_scan_gate(
    progress: Option<ScanProgress>,
    sync_fault: bool,
) -> Result<u32, TxoReconcileSkip> {
    let progress = progress
        .filter(ScanProgress::is_steady)
        .ok_or(TxoReconcileSkip::NotSteadyState)?;
    let tip = progress
        .scan_tip()
        .ok_or(TxoReconcileSkip::TipUnavailable)?;
    if sync_fault {
        return Err(TxoReconcileSkip::SyncFaultDetected);
    }
    Ok(tip)
}

/// Wallet half of the start gate against the engine's scan watermark.
pub fn txo_reconcile_wallet_gate(
    wallet_synced_height: Option<u32>,
    tip_height: u32,
) -> Result<(), TxoReconcileSkip> {
    let synced = wallet_synced_height.ok_or(TxoReconcileSkip::WalletUnknown)?;
    if synced.saturating_add(TXO_RECONCILE_TIP_MARGIN) >= tip_height {
        Ok(())
    } else {
        Err(TxoReconcileSkip::WalletBehindTip)
    }
}

/// Whether a host may heal one engine coin into its store.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxoHealVerdict {
    Invalid = 0,
    Immature = 1,
    Eligible = 2,
}

impl TxoHealVerdict {
    pub fn as_u8(self) -> u8 {
        self as u8
    }
}

/// Verdict on one inventory row at `tip_height`.
pub fn txo_heal_verdict(row: &WalletUtxoRow, tip_height: u32) -> TxoHealVerdict {
    if row.script_pubkey.is_empty() || row.address.is_empty() {
        return TxoHealVerdict::Invalid;
    }
    let deep_enough = row.height > 0
        && tip_height >= row.height
        && tip_height - row.height + 1 >= TXO_RECONCILE_MIN_CONFIRMATIONS;
    if row.is_confirmed && deep_enough {
        TxoHealVerdict::Eligible
    } else {
        TxoHealVerdict::Immature
    }
}

/// One page of `wallet_id`'s inventory tagged with [`TxoHealVerdict`] at `tip_height`.
pub fn txo_heal_page(
    wm: &WalletManager<PlatformWalletInfo>,
    wallet_id: &WalletId,
    after: Option<&WalletUtxoCursor>,
    limit: usize,
    tip_height: u32,
) -> (Vec<(WalletUtxoRow, TxoHealVerdict)>, bool) {
    let (rows, has_more) = wallet_utxos_page(wm, wallet_id, after, limit);
    let rows = rows
        .into_iter()
        .map(|row| {
            let verdict = txo_heal_verdict(&row, tip_height);
            (row, verdict)
        })
        .collect();
    (rows, has_more)
}

fn heal_page_next(
    rows: &[(WalletUtxoRow, TxoHealVerdict)],
    has_more: bool,
) -> Option<WalletUtxoCursor> {
    rows.last()
        .filter(|_| has_more)
        .map(|(row, _)| (row.account_type, row.outpoint))
}

/// Reference height for heal-page confirmation depth: `min(last_processed_height, run_tip)`.
pub fn txo_heal_reference_height(
    wm: &WalletManager<PlatformWalletInfo>,
    wallet_id: &WalletId,
    run_tip: u32,
) -> u32 {
    wm.get_wallet_info(wallet_id)
        .map_or(0, |info| info.last_processed_height())
        .min(run_tip)
}

/// Whether to retry a page after `stale_in_a_row` consecutive stale reads.
pub fn txo_reconcile_retry_stale_page(stale_in_a_row: u32) -> bool {
    stale_in_a_row <= TXO_RECONCILE_MAX_STALE_RETRIES
}

/// Scheduling state behind [`TxoReconciler`].
#[derive(Debug, Default)]
pub struct TxoReconcileSchedule {
    steady_session: Option<u64>,
    in_flight: BTreeMap<WalletId, ReconcileClaim>,
    last_run: BTreeMap<WalletId, Instant>,
    checkpoints: BTreeMap<WalletId, Checkpoint>,
    next_claim: u64,
}

type EngineReadGuard = OwnedRwLockReadGuard<WalletManager<PlatformWalletInfo>>;
type HeldSlot = Arc<Mutex<Option<EngineReadGuard>>>;

fn release_slot(slot: &HeldSlot) {
    let guard = lock_unpoisoned(slot).take();
    drop(guard);
}

/// Holds the engine read guard under which a page's verdicts were computed.
/// Drop once the host has committed the page.
pub struct TxoReconcileHeldVerdicts {
    slot: HeldSlot,
}

impl fmt::Debug for TxoReconcileHeldVerdicts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TxoReconcileHeldVerdicts")
            .finish_non_exhaustive()
    }
}

impl Drop for TxoReconcileHeldVerdicts {
    fn drop(&mut self) {
        release_slot(&self.slot);
    }
}

#[derive(Default)]
struct ReconcileClaim {
    id: u64,
    tip: u32,
    pages_left: u32,
    heal_after: Option<WalletUtxoCursor>,
    pending: Option<PendingPage>,
    forgotten: bool,
    held: Option<HeldSlot>,
}

impl fmt::Debug for ReconcileClaim {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReconcileClaim")
            .field("id", &self.id)
            .field("tip", &self.tip)
            .field("pages_left", &self.pages_left)
            .field("pending", &self.pending)
            .field("forgotten", &self.forgotten)
            .field("holds_engine", &self.held.is_some())
            .finish()
    }
}

impl TxoReconcileSchedule {
    /// Feed a progress observation and return the wallets due to reconcile now.
    pub fn due_wallets(
        &mut self,
        steady: bool,
        spv_session: u64,
        wallets: impl IntoIterator<Item = WalletId>,
        now: Instant,
    ) -> Vec<WalletId> {
        if !steady {
            self.steady_session = None;
            return Vec::new();
        }
        if self.steady_session != Some(spv_session) {
            self.last_run.clear();
            self.steady_session = Some(spv_session);
        }
        wallets
            .into_iter()
            .filter(|wallet_id| !self.in_flight.contains_key(wallet_id))
            .filter(|wallet_id| {
                self.last_run.get(wallet_id).is_none_or(|last| {
                    now.saturating_duration_since(*last) >= TXO_RECONCILE_CADENCE
                })
            })
            .collect()
    }

    /// Claim `wallet_id` at `now`; returns `false` if a run is already in flight.
    pub fn try_begin(&mut self, wallet_id: WalletId, now: Instant) -> bool {
        if self.in_flight.contains_key(&wallet_id) {
            return false;
        }
        self.next_claim += 1;
        let claim = ReconcileClaim {
            id: self.next_claim,
            ..ReconcileClaim::default()
        };
        self.in_flight.insert(wallet_id, claim);
        self.last_run.insert(wallet_id, now);
        true
    }

    /// Release an in-flight claim, updating cadence according to `outcome` and
    /// releasing any held engine guard.
    pub fn finish(&mut self, wallet_id: &WalletId, outcome: TxoReconcileFinish, now: Instant) {
        let Some(claim) = self.in_flight.remove(wallet_id) else {
            return;
        };
        if let Some(slot) = &claim.held {
            release_slot(slot);
        }
        if claim.forgotten {
            return;
        }
        let cycle_unfinished = claim.pages_left == 0
            && claim.pending.is_none()
            && self.checkpoints.contains_key(wallet_id);
        match outcome {
            TxoReconcileFinish::NotRun => {}
            TxoReconcileFinish::Ran if !cycle_unfinished => {
                self.last_run.insert(*wallet_id, now);
            }
            TxoReconcileFinish::Ran | TxoReconcileFinish::Deferred => {
                self.last_run.remove(wallet_id);
            }
        }
    }

    /// Forget a removed wallet's cadence and checkpoint; any in-flight run is
    /// marked forgotten so its finish restores nothing.
    pub fn forget(&mut self, wallet_id: &WalletId) {
        self.last_run.remove(wallet_id);
        self.checkpoints.remove(wallet_id);
        if let Some(claim) = self.in_flight.get_mut(wallet_id) {
            claim.forgotten = true;
        }
    }
}

struct ProvisionalClaim<'a> {
    schedule: &'a Mutex<TxoReconcileSchedule>,
    wallet_id: WalletId,
    id: u64,
    armed: bool,
}

impl<'a> ProvisionalClaim<'a> {
    fn take(
        schedule: &'a Mutex<TxoReconcileSchedule>,
        wallet_id: WalletId,
        now: Instant,
    ) -> Option<Self> {
        let mut locked = lock_unpoisoned(schedule);
        if !locked.try_begin(wallet_id, now) {
            return None;
        }
        let id = locked.in_flight.get(&wallet_id)?.id;
        Some(Self {
            schedule,
            wallet_id,
            id,
            armed: true,
        })
    }

    fn hand_over(mut self, tip: u32) -> TxoReconcileRun {
        self.armed = false;
        let mut schedule = lock_unpoisoned(self.schedule);
        let checkpoint = schedule.checkpoints.get(&self.wallet_id).cloned();
        let (heal_after, start) = match checkpoint {
            None => (None, TxoReconcileStart::Heal { resumed: false }),
            Some(Checkpoint::Heal(after)) => {
                (Some(after), TxoReconcileStart::Heal { resumed: true })
            }
            Some(Checkpoint::Classify(after)) => (None, TxoReconcileStart::Classify { after }),
        };
        if let Some(claim) = schedule
            .in_flight
            .get_mut(&self.wallet_id)
            .filter(|claim| claim.id == self.id)
        {
            claim.tip = tip;
            claim.pages_left = TXO_RECONCILE_PAGE_BUDGET;
            claim.heal_after = heal_after;
        }
        TxoReconcileRun { start }
    }

    fn release(&mut self, outcome: TxoReconcileFinish) {
        if !self.armed {
            return;
        }
        self.armed = false;
        let mut schedule = lock_unpoisoned(self.schedule);
        if schedule
            .in_flight
            .get(&self.wallet_id)
            .is_some_and(|claim| claim.id == self.id)
        {
            schedule.finish(&self.wallet_id, outcome, Instant::now());
        }
    }
}

impl Drop for ProvisionalClaim<'_> {
    fn drop(&mut self) {
        self.release(TxoReconcileFinish::NotRun);
    }
}

/// Manager's reconcile schedule paired with the state its gates inspect.
#[derive(Clone)]
pub struct TxoReconciler {
    schedule: Arc<Mutex<TxoReconcileSchedule>>,
    spv: Arc<SpvRuntime>,
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallets: Arc<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>>,
    sync_fault: Arc<AtomicBool>,
}

impl TxoReconciler {
    /// Wallets due to reconcile now. Call on every SPV progress poll.
    pub async fn due_wallets(&self) -> Vec<WalletId> {
        let steady = self.scan_progress().await.is_some_and(|p| p.is_steady());
        // Read session AFTER steady-state check so a restart between them
        // triggers at most one extra idempotent run rather than missing an edge.
        let session = self.spv.run_session();
        let wallets: Vec<WalletId> = self.wallets.load().keys().copied().collect();
        lock_unpoisoned(&self.schedule).due_wallets(steady, session, wallets, Instant::now())
    }

    /// Claim `wallet_id` for a run after checking steady state, tip, sync fault,
    /// and wallet watermark margin.
    pub async fn begin(&self, wallet_id: &WalletId) -> Result<TxoReconcileRun, TxoReconcileSkip> {
        self.claim_across(wallet_id, self.gate(wallet_id)).await
    }

    async fn claim_across(
        &self,
        wallet_id: &WalletId,
        gate: impl Future<Output = Result<u32, TxoReconcileSkip>>,
    ) -> Result<TxoReconcileRun, TxoReconcileSkip> {
        let mut claim = ProvisionalClaim::take(&self.schedule, *wallet_id, Instant::now())
            .ok_or(TxoReconcileSkip::AlreadyRunning)?;
        let tip = gate.await.inspect_err(|skip| {
            if matches!(
                skip,
                TxoReconcileSkip::NotSteadyState | TxoReconcileSkip::WalletUnknown
            ) {
                claim.release(TxoReconcileFinish::Deferred);
            }
        })?;
        Ok(claim.hand_over(tip))
    }

    /// Classify `queries` under a held engine read guard for `wallet_id`'s run.
    pub async fn classify_held(
        &self,
        wallet_id: &WalletId,
        queries: &[OutpointOwnershipQuery],
    ) -> Option<TxoReconcileRead<Vec<OutpointClass>>> {
        self.hold_engine(wallet_id, |wm, _| {
            (
                classify_outpoints(wm, wallet_id, queries),
                PendingPage::Classify,
            )
        })
        .await
    }

    /// Read the next heal page under a held engine read guard for `wallet_id`'s run.
    pub async fn heal_page_held(
        &self,
        wallet_id: &WalletId,
        limit: usize,
    ) -> Option<TxoReconcileRead<(Vec<(WalletUtxoRow, TxoHealVerdict)>, bool)>> {
        self.hold_engine(wallet_id, |wm, run| {
            let height = txo_heal_reference_height(wm, wallet_id, run.tip);
            let (rows, has_more) =
                txo_heal_page(wm, wallet_id, run.heal_after.as_ref(), limit, height);
            let next = heal_page_next(&rows, has_more);
            ((rows, next.is_some()), PendingPage::Heal(next))
        })
        .await
    }

    /// Mark the last heal page applied and advance the checkpoint. Returns
    /// whether budget remains for another page.
    pub fn heal_page_applied(&self, wallet_id: &WalletId) -> bool {
        self.page_applied(wallet_id, |claim| match claim.pending {
            Some(PendingPage::Heal(next)) => {
                claim.heal_after = next;
                CheckpointMove::Set(match next {
                    Some(after) => Checkpoint::Heal(after),
                    None => Checkpoint::Classify(Vec::new()),
                })
            }
            _ => CheckpointMove::Ignore,
        })
    }

    /// Mark the last classify page applied and advance (or clear) the checkpoint.
    pub fn classify_page_applied(&self, wallet_id: &WalletId, next_after: Option<&[u8]>) -> bool {
        self.page_applied(wallet_id, |claim| match claim.pending {
            Some(PendingPage::Classify) => match next_after {
                Some(after) if after.len() > TXO_RECONCILE_STORE_CURSOR_MAX => {
                    CheckpointMove::Ignore
                }
                Some(after) => CheckpointMove::Set(Checkpoint::Classify(after.to_vec())),
                None => CheckpointMove::Clear,
            },
            _ => CheckpointMove::Ignore,
        })
    }

    fn page_applied(
        &self,
        wallet_id: &WalletId,
        advance: impl FnOnce(&mut ReconcileClaim) -> CheckpointMove,
    ) -> bool {
        let mut schedule = lock_unpoisoned(&self.schedule);
        let Some(claim) = schedule.in_flight.get_mut(wallet_id) else {
            return false;
        };
        let moved = advance(claim);
        claim.pending = None;
        let (forgotten, may_continue) = (claim.forgotten, claim.pages_left > 0);
        match moved {
            _ if forgotten => {}
            CheckpointMove::Set(checkpoint) => {
                schedule.checkpoints.insert(*wallet_id, checkpoint);
            }
            CheckpointMove::Clear => {
                schedule.checkpoints.remove(wallet_id);
            }
            CheckpointMove::Ignore => {}
        }
        may_continue
    }

    async fn hold_engine<T>(
        &self,
        wallet_id: &WalletId,
        read: impl FnOnce(&WalletManager<PlatformWalletInfo>, &RunView) -> (T, PendingPage),
    ) -> Option<TxoReconcileRead<T>> {
        let (claim_id, run) = {
            let mut schedule = lock_unpoisoned(&self.schedule);
            let claim = schedule.in_flight.get_mut(wallet_id)?;
            if let Some(previous) = claim.held.take() {
                release_slot(&previous);
            }
            if claim.pages_left == 0 {
                return Some(TxoReconcileRead::BudgetSpent);
            }
            claim.pages_left -= 1;
            (
                claim.id,
                RunView {
                    tip: claim.tip,
                    heal_after: claim.heal_after,
                },
            )
        };
        let engine = Arc::clone(&self.wallet_manager).read_owned().await;
        let (answer, pending) = read(&engine, &run);
        let held = TxoReconcileHeldVerdicts {
            slot: Arc::new(Mutex::new(Some(engine))),
        };
        let mut schedule = lock_unpoisoned(&self.schedule);
        let claim = schedule
            .in_flight
            .get_mut(wallet_id)
            .filter(|claim| claim.id == claim_id)?;
        claim.held = Some(Arc::clone(&held.slot));
        claim.pending = Some(pending);
        Some(TxoReconcileRead::Page(answer, held))
    }

    #[cfg(any(test, feature = "test-utils"))]
    pub fn claim_without_gate(&self, wallet_id: &WalletId, tip: u32) -> Option<TxoReconcileRun> {
        ProvisionalClaim::take(&self.schedule, *wallet_id, Instant::now())
            .map(|claim| claim.hand_over(tip))
    }

    /// Release the run's claim and any held engine guard.
    pub fn finish(&self, wallet_id: &WalletId, outcome: TxoReconcileFinish) {
        lock_unpoisoned(&self.schedule).finish(wallet_id, outcome, Instant::now());
    }

    async fn gate(&self, wallet_id: &WalletId) -> Result<u32, TxoReconcileSkip> {
        let tip = txo_reconcile_scan_gate(
            self.scan_progress().await,
            self.sync_fault.load(Ordering::Relaxed),
        )?;
        let synced_height = self
            .wallet_manager
            .read()
            .await
            .get_wallet_info(wallet_id)
            .map(|info| info.synced_height());
        txo_reconcile_wallet_gate(synced_height, tip)?;
        Ok(tip)
    }

    async fn scan_progress(&self) -> Option<ScanProgress> {
        if !self.spv.is_running() {
            return None;
        }
        self.spv
            .sync_progress()
            .await
            .map(|progress| ScanProgress::from_sync_progress(&progress))
    }
}

impl<P: PlatformWalletPersistence + 'static> PlatformWalletManager<P> {
    /// This manager's TXO-store reconcile schedule and gates.
    pub fn txo_reconciler(&self) -> TxoReconciler {
        TxoReconciler {
            schedule: Arc::clone(&self.txo_reconcile_schedule),
            spv: Arc::clone(&self.spv_manager),
            wallet_manager: Arc::clone(&self.wallet_manager),
            wallets: Arc::clone(&self.wallets),
            sync_fault: Arc::clone(&self.sync_fault),
        }
    }

    pub(super) fn forget_txo_reconcile(&self, wallet_id: &WalletId) {
        lock_unpoisoned(&self.txo_reconcile_schedule).forget(wallet_id);
    }

    pub(super) async fn stop_spv_then_release_txo_reconcile_holds(
        &self,
    ) -> Result<(), PlatformWalletError> {
        release_txo_holds_after_stop(&self.txo_reconcile_schedule, self.spv_manager.stop()).await
    }
}

/// Stop SPV, and ONLY if the stop succeeded release every engine guard still
/// held by an in-flight reconcile run (failing closed if SPV is still live).
pub(super) async fn release_txo_holds_after_stop<E>(
    schedule: &Mutex<TxoReconcileSchedule>,
    stop_event_source: impl Future<Output = Result<(), E>>,
) -> Result<(), E> {
    stop_event_source.await?;
    let schedule = lock_unpoisoned(schedule);
    for slot in schedule
        .in_flight
        .values()
        .filter_map(|claim| claim.held.as_ref())
    {
        release_slot(slot);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::future::pending;
    use std::pin::pin;
    use std::task::{Context, Waker};

    use dash_async::WorkerStatus;
    use dashcore::ephemerealdata::chain_lock::ChainLock;
    use dashcore::{Network, OutPoint, Txid};
    use key_wallet::test_utils::TestWalletContext;
    use key_wallet_manager::WalletInterface;
    use tokio::time::timeout;

    use super::*;
    use crate::events::PlatformEventManager;
    use crate::manager::accessors::classify_outpoints;
    use crate::manager::accessors::txo_inventory_tests::{
        bip44_account_0, collateral_burn, funding, in_block, manager_with, query,
    };
    use crate::manager::WalletWorker;
    use crate::test_support::test_platform_wallet_manager;

    const TIP: u32 = 2_535_898;
    const A: WalletId = [0xA1; 32];
    const B: WalletId = [0xB2; 32];
    const CHAIN_LOCKED: u32 = 100_010;
    const BLOCKED: Duration = Duration::from_millis(50);
    const PROCEEDS: Duration = Duration::from_secs(10);

    fn progress(state: SyncState, filters: Option<(u32, u32)>, headers: u32) -> ScanProgress {
        ScanProgress {
            state,
            filters: filters.map(|(current, target)| PhaseHeights { current, target }),
            headers: Some(PhaseHeights {
                current: headers,
                target: headers,
            }),
        }
    }

    fn steady() -> ScanProgress {
        progress(SyncState::WaitForEvents, Some((TIP, TIP)), TIP)
    }

    fn syncing() -> ScanProgress {
        progress(SyncState::Syncing, Some((199_999, TIP)), TIP)
    }

    fn not_running() -> ScanProgress {
        ScanProgress {
            state: SyncState::WaitForEvents,
            filters: None,
            headers: None,
        }
    }

    fn row(height: u32, is_confirmed: bool) -> WalletUtxoRow {
        let mut script = vec![0x76, 0xa9, 0x14];
        script.extend([0x5b; 20]);
        script.extend([0x88, 0xac]);
        WalletUtxoRow {
            account_type: bip44_account_0(),
            outpoint: OutPoint::new(Txid::from_byte_array([0x11; 32]), 0),
            value_duffs: 19_549,
            script_pubkey: script,
            address: "yStxXHHzhAx58JhaPBNhn3xsH93UwBM2nd".to_owned(),
            height,
            is_confirmed,
            is_instantlocked: false,
            is_coinbase: false,
            is_locked: false,
        }
    }

    fn run(schedule: &mut TxoReconcileSchedule, due: &[WalletId], at: Instant) {
        for wallet_id in due {
            assert!(schedule.try_begin(*wallet_id, at));
            schedule.finish(wallet_id, TxoReconcileFinish::Ran, at);
        }
    }

    fn reconciler() -> TxoReconciler {
        reconciler_over(WalletManager::<PlatformWalletInfo>::new(Network::Testnet))
    }

    fn reconciler_over(wallet_manager: WalletManager<PlatformWalletInfo>) -> TxoReconciler {
        let wallet_manager = Arc::new(RwLock::new(wallet_manager));
        let spv = Arc::new(SpvRuntime::new(
            Arc::clone(&wallet_manager),
            Arc::new(PlatformEventManager::new(Vec::new())),
        ));
        TxoReconciler {
            schedule: Arc::default(),
            spv,
            wallet_manager,
            wallets: Arc::new(ArcSwap::from_pointee(BTreeMap::new())),
            sync_fault: Arc::new(AtomicBool::new(false)),
        }
    }

    async fn wallet_with_coins(count: u8) -> (WalletManager<PlatformWalletInfo>, WalletId) {
        let mut ctx = TestWalletContext::new_random();
        let script = ctx.receive_address.script_pubkey();
        for seed in 51u8..51 + count {
            assert!(
                ctx.check_transaction(&funding(script.clone(), seed, 3_000), in_block(100_000))
                    .await
                    .is_relevant
            );
        }
        manager_with(ctx)
    }

    async fn wallet_with_three_spent_coins() -> (
        WalletManager<PlatformWalletInfo>,
        WalletId,
        Vec<OutpointOwnershipQuery>,
    ) {
        let mut ctx = TestWalletContext::new_random();
        let script = ctx.receive_address.script_pubkey();
        let mut queries = Vec::new();
        for (seed, spender_height) in [
            (31u8, CHAIN_LOCKED - 1),
            (32, CHAIN_LOCKED),
            (33, CHAIN_LOCKED + 1),
        ] {
            let funded = funding(script.clone(), seed, 7_000);
            assert!(
                ctx.check_transaction(&funded, in_block(100_000))
                    .await
                    .is_relevant
            );
            let coin = OutPoint {
                txid: funded.txid(),
                vout: 0,
            };
            assert!(
                ctx.check_transaction(&collateral_burn(coin), in_block(spender_height))
                    .await
                    .is_relevant
            );
            queries.push(query(bip44_account_0(), coin, &script));
        }
        let (mut wm, wallet_id) = manager_with(ctx);
        wm.update_wallet_last_processed_height(&wallet_id, CHAIN_LOCKED + 10);
        wm.get_wallet_info_mut(&wallet_id)
            .expect("wallet")
            .core_wallet
            .metadata
            .last_applied_chain_lock = Some(ChainLock::dummy(CHAIN_LOCKED));
        (wm, wallet_id, queries)
    }

    fn spawn_fork(reconciler: &TxoReconciler) -> tokio::task::JoinHandle<()> {
        let engine = Arc::clone(&reconciler.wallet_manager);
        tokio::spawn(async move {
            engine
                .write()
                .await
                .truncate_above(CHAIN_LOCKED)
                .expect("fork at ChainLock");
        })
    }

    fn page<T>(read: Option<TxoReconcileRead<T>>) -> (T, TxoReconcileHeldVerdicts) {
        match read.expect("wallet holds run claim") {
            TxoReconcileRead::Page(page, held) => (page, held),
            TxoReconcileRead::BudgetSpent => panic!("run has budget left"),
        }
    }

    async fn classify(
        reconciler: &TxoReconciler,
        wallet_id: &WalletId,
        queries: &[OutpointOwnershipQuery],
    ) -> (Vec<OutpointClass>, TxoReconcileHeldVerdicts) {
        page(reconciler.classify_held(wallet_id, queries).await)
    }

    async fn heal_one(reconciler: &TxoReconciler, wallet_id: &WalletId) -> (OutPoint, bool) {
        let ((rows, has_more), held) = page(reconciler.heal_page_held(wallet_id, 1).await);
        drop(held);
        (rows[0].0.outpoint, has_more)
    }

    fn holds_engine(reconciler: &TxoReconciler, wallet_id: &WalletId) -> bool {
        lock_unpoisoned(&reconciler.schedule).in_flight[wallet_id]
            .held
            .as_ref()
            .is_some_and(|slot| lock_unpoisoned(slot).is_some())
    }

    fn due_at(reconciler: &TxoReconciler, wallet_id: &WalletId, now: Instant) -> bool {
        lock_unpoisoned(&reconciler.schedule)
            .due_wallets(true, 1, [*wallet_id], now)
            .contains(wallet_id)
    }

    fn due_now(reconciler: &TxoReconciler, wallet_id: &WalletId) -> bool {
        due_at(reconciler, wallet_id, Instant::now())
    }

    async fn host_run(
        reconciler: &TxoReconciler,
        wallet_id: &WalletId,
        healed: &mut BTreeSet<OutPoint>,
    ) -> bool {
        let run = reconciler
            .claim_without_gate(wallet_id, TIP)
            .expect("claimed");
        let mut healing = matches!(run.start, TxoReconcileStart::Heal { .. });
        let mut classified = false;
        loop {
            let may_continue = if healing {
                let Some(TxoReconcileRead::Page((rows, more), held)) =
                    reconciler.heal_page_held(wallet_id, 1).await
                else {
                    break;
                };
                drop(held);
                healed.extend(rows.iter().map(|(row, _)| row.outpoint));
                healing = more;
                reconciler.heal_page_applied(wallet_id)
            } else {
                let Some(TxoReconcileRead::Page(_, held)) =
                    reconciler.classify_held(wallet_id, &[]).await
                else {
                    break;
                };
                drop(held);
                reconciler.classify_page_applied(wallet_id, None);
                classified = true;
                false
            };
            if !may_continue {
                break;
            }
        }
        reconciler.finish(wallet_id, TxoReconcileFinish::Ran);
        classified
    }

    #[test]
    fn scan_progress_gates_and_verdict_rules() {
        // Steady-state gate refuses unfinished scans.
        assert!(!syncing().is_steady());
        assert!(!progress(SyncState::WaitingForConnections, None, TIP).is_steady());
        assert!(!progress(SyncState::Error, Some((TIP, TIP)), TIP).is_steady());
        assert!(!progress(SyncState::WaitForEvents, Some((2_535_800, TIP)), TIP).is_steady());
        assert!(!progress(SyncState::WaitForEvents, None, TIP).is_steady());
        assert!(!progress(SyncState::WaitForEvents, Some((0, 0)), TIP).is_steady());
        assert!(!not_running().is_steady());
        assert!(progress(SyncState::Synced, Some((TIP, TIP)), TIP).is_steady());
        assert!(steady().is_steady());

        // Scan tip falls back from filter height to header tip.
        assert_eq!(steady().scan_tip(), Some(TIP));
        assert_eq!(progress(SyncState::Synced, None, TIP).scan_tip(), Some(TIP));
        assert_eq!(
            progress(SyncState::Synced, Some((0, 0)), 2_535_000).scan_tip(),
            Some(2_535_000)
        );
        assert_eq!(not_running().scan_tip(), None);
        assert_eq!(
            ScanProgress::from_sync_progress(&SyncProgress::default()),
            not_running()
        );

        // Scan gate order: steady -> tip -> sync_fault.
        assert_eq!(txo_reconcile_scan_gate(Some(steady()), false), Ok(TIP));
        assert_eq!(
            txo_reconcile_scan_gate(None, false),
            Err(TxoReconcileSkip::NotSteadyState)
        );
        assert_eq!(
            txo_reconcile_scan_gate(Some(syncing()), true),
            Err(TxoReconcileSkip::NotSteadyState)
        );
        assert_eq!(
            txo_reconcile_scan_gate(
                Some(ScanProgress {
                    state: SyncState::Synced,
                    filters: None,
                    headers: None,
                }),
                true
            ),
            Err(TxoReconcileSkip::TipUnavailable)
        );
        assert_eq!(
            txo_reconcile_scan_gate(Some(steady()), true),
            Err(TxoReconcileSkip::SyncFaultDetected)
        );

        // Wallet watermark margin.
        assert_eq!(
            txo_reconcile_wallet_gate(Some(1_565_211), 1_565_211),
            Ok(())
        );
        assert_eq!(
            txo_reconcile_wallet_gate(Some(1_565_205), 1_565_211),
            Ok(())
        );
        assert_eq!(
            txo_reconcile_wallet_gate(Some(1_565_204), 1_565_211),
            Err(TxoReconcileSkip::WalletBehindTip)
        );
        assert_eq!(
            txo_reconcile_wallet_gate(Some(0), 1_565_211),
            Err(TxoReconcileSkip::WalletBehindTip)
        );
        assert_eq!(
            txo_reconcile_wallet_gate(None, 3),
            Err(TxoReconcileSkip::WalletUnknown)
        );
        assert_eq!(txo_reconcile_wallet_gate(Some(u32::MAX), u32::MAX), Ok(()));

        // Heal verdicts (depth + validity), empty pages, and stale retries.
        let tip = 1_000_000;
        assert_eq!(
            txo_heal_verdict(&row(tip - 99, true), tip),
            TxoHealVerdict::Eligible
        );
        assert_eq!(
            txo_heal_verdict(&row(tip - 98, true), tip),
            TxoHealVerdict::Immature
        );
        assert_eq!(
            txo_heal_verdict(&row(tip - 500, false), tip),
            TxoHealVerdict::Immature
        );
        assert_eq!(
            txo_heal_verdict(&row(0, true), tip),
            TxoHealVerdict::Immature
        );
        assert_eq!(
            txo_heal_verdict(&row(tip + 1, true), tip),
            TxoHealVerdict::Immature
        );

        let mut no_script = row(500_000, true);
        no_script.script_pubkey.clear();
        assert_eq!(txo_heal_verdict(&no_script, tip), TxoHealVerdict::Invalid);
        let mut no_address = row(500_000, true);
        no_address.address.clear();
        assert_eq!(txo_heal_verdict(&no_address, tip), TxoHealVerdict::Invalid);
        let mut immature_and_invalid = row(tip, false);
        immature_and_invalid.address.clear();
        assert_eq!(
            txo_heal_verdict(&immature_and_invalid, tip),
            TxoHealVerdict::Invalid
        );

        let wm = WalletManager::<PlatformWalletInfo>::new(Network::Testnet);
        let (rows, has_more) = txo_heal_page(&wm, &[0xEE; 32], None, 10, TIP);
        assert!(rows.is_empty() && !has_more);

        assert_eq!(heal_page_next(&[], true), None);
        assert_eq!(heal_page_next(&[], false), None);
        let one = [(row(TIP, true), TxoHealVerdict::Eligible)];
        assert_eq!(heal_page_next(&one, false), None);
        assert_eq!(
            heal_page_next(&one, true),
            Some((one[0].0.account_type, one[0].0.outpoint))
        );

        for stale in 1..=5 {
            assert!(txo_reconcile_retry_stale_page(stale));
        }
        assert!(!txo_reconcile_retry_stale_page(6));
        assert_eq!(TXO_RECONCILE_MAX_STALE_RETRIES, 5);
    }

    #[tokio::test]
    async fn an_empty_heal_page_ends_the_heal_pass() {
        let reconciler = reconciler();
        assert!(reconciler.claim_without_gate(&A, TIP).is_some());
        let ((rows, has_more), held) = page(reconciler.heal_page_held(&A, 10).await);
        drop(held);
        assert!(rows.is_empty() && !has_more);
        assert!(reconciler.heal_page_applied(&A));
        assert_eq!(
            lock_unpoisoned(&reconciler.schedule).checkpoints.get(&A),
            Some(&Checkpoint::Classify(Vec::new()))
        );
    }

    #[test]
    fn schedule_cadence_steady_edges_skips_and_forget() {
        let sec = Duration::from_secs(1);
        let min = |m: u64| Duration::from_secs(60 * m);
        let half = TXO_RECONCILE_CADENCE / 2;

        // Rising edge + per-wallet cadence + finish restart.
        let mut s = TxoReconcileSchedule::default();
        let t0 = Instant::now();
        assert!(s.due_wallets(false, 1, [A, B], t0).is_empty());
        assert_eq!(s.due_wallets(true, 1, [A, B], t0), vec![A, B]);
        run(&mut s, &[A, B], t0);
        assert!(s.due_wallets(true, 1, [A, B], t0 + sec).is_empty());
        // Leaving steady state arms next rising edge.
        assert!(s.due_wallets(false, 1, [A], t0 + 2 * sec).is_empty());
        assert_eq!(s.due_wallets(true, 1, [A], t0 + 3 * sec), vec![A]);
        run(&mut s, &[A], t0 + 3 * sec);
        // Session bump between polls is a new steady state.
        assert_eq!(s.due_wallets(true, 2, [A, B], t0 + 4 * sec), vec![A, B]);
        // Skipped wallet stays due until claimed.
        run(&mut s, &[A], t0 + 4 * sec);
        assert_eq!(s.due_wallets(true, 2, [A, B], t0 + 5 * sec), vec![B]);
        assert_eq!(s.due_wallets(true, 2, [A, B], t0 + 6 * sec), vec![B]);
        run(&mut s, &[B], t0 + 6 * sec);
        assert!(s.due_wallets(true, 2, [A, B], t0 + 7 * sec).is_empty());

        // Per-wallet independent cadences.
        let mut s = TxoReconcileSchedule::default();
        assert_eq!(s.due_wallets(true, 1, [A], t0), vec![A]);
        run(&mut s, &[A], t0);
        assert_eq!(s.due_wallets(true, 1, [A, B], t0 + half), vec![B]);
        run(&mut s, &[B], t0 + half);
        assert_eq!(
            s.due_wallets(true, 1, [A, B], t0 + TXO_RECONCILE_CADENCE),
            vec![A]
        );
        run(&mut s, &[A], t0 + TXO_RECONCILE_CADENCE);
        assert_eq!(
            s.due_wallets(true, 1, [A, B], t0 + half + TXO_RECONCILE_CADENCE),
            vec![B]
        );
        run(&mut s, &[B], t0 + half + TXO_RECONCILE_CADENCE);
        let a_ran = t0 + TXO_RECONCILE_CADENCE + half + half / 2;
        assert!(s.try_begin(A, a_ran - min(1)));
        s.finish(&A, TxoReconcileFinish::Ran, a_ran);
        assert!(s
            .due_wallets(true, 1, [A, B], t0 + 2 * TXO_RECONCILE_CADENCE)
            .is_empty());
        assert_eq!(
            s.due_wallets(true, 1, [A, B], a_ran + TXO_RECONCILE_CADENCE),
            vec![A, B]
        );

        // In-flight exclusion across steady edge, finish outcomes (Deferred / Ran / NotRun).
        let mut s = TxoReconcileSchedule::default();
        assert!(s.try_begin(A, t0));
        assert!(!s.try_begin(A, t0));
        assert_eq!(s.due_wallets(true, 1, [A, B], t0), vec![B]);
        assert!(s.try_begin(B, t0));
        assert!(s.due_wallets(true, 2, [A, B], t0 + sec).is_empty());
        s.finish(&A, TxoReconcileFinish::Ran, t0 + 2 * sec);
        s.finish(&B, TxoReconcileFinish::NotRun, Instant::now());
        assert_eq!(s.due_wallets(true, 2, [A, B], t0 + 3 * sec), vec![B]);

        let mut s = TxoReconcileSchedule::default();
        assert_eq!(s.due_wallets(true, 1, [A], t0), vec![A]);
        assert!(s.try_begin(A, t0));
        s.finish(&A, TxoReconcileFinish::Deferred, t0 + sec);
        assert_eq!(s.due_wallets(true, 1, [A], t0 + 2 * sec), vec![A]);
        let ran = t0 + 3 * sec;
        assert!(s.try_begin(A, ran));
        s.finish(&A, TxoReconcileFinish::Ran, ran + min(5));
        assert!(s
            .due_wallets(true, 1, [A], ran + TXO_RECONCILE_CADENCE)
            .is_empty());
        assert_eq!(
            s.due_wallets(true, 1, [A], ran + min(5) + TXO_RECONCILE_CADENCE),
            vec![A]
        );
        let claimed = ran + min(5) + TXO_RECONCILE_CADENCE;
        assert!(s.try_begin(A, claimed));
        s.finish(&A, TxoReconcileFinish::NotRun, claimed + min(5));
        assert!(s.due_wallets(true, 1, [A], claimed + sec).is_empty());
        assert_eq!(
            s.due_wallets(true, 1, [A], claimed + TXO_RECONCILE_CADENCE),
            vec![A]
        );

        // Forget: immediately due, and finishing a forgotten in-flight run restores no cadence.
        let mut s = TxoReconcileSchedule::default();
        assert_eq!(s.due_wallets(true, 1, [A], t0), vec![A]);
        run(&mut s, &[A], t0);
        s.forget(&A);
        assert_eq!(s.due_wallets(true, 1, [A], t0 + sec), vec![A]);
        assert!(s.try_begin(A, t0 + sec));
        s.forget(&A);
        assert!(!s.try_begin(A, t0 + 2 * sec));
        assert!(s.due_wallets(true, 1, [A], t0 + 2 * sec).is_empty());
        s.finish(&A, TxoReconcileFinish::Ran, t0 + 3 * sec);
        assert_eq!(s.due_wallets(true, 1, [A], t0 + 4 * sec), vec![A]);
        run(&mut s, &[A], t0 + 4 * sec);
        assert!(s.due_wallets(true, 1, [A], t0 + 5 * sec).is_empty());
    }

    #[tokio::test]
    async fn claim_lifecycle_refusals_and_deferred_skips() {
        let reconciler = reconciler();
        assert!(reconciler.due_wallets().await.is_empty());
        assert_eq!(
            reconciler.begin(&A).await,
            Err(TxoReconcileSkip::NotSteadyState)
        );
        assert_eq!(
            reconciler.begin(&A).await,
            Err(TxoReconcileSkip::NotSteadyState)
        );

        // Granted claim holds until finish.
        assert!(lock_unpoisoned(&reconciler.schedule).try_begin(A, Instant::now()));
        assert_eq!(
            reconciler.begin(&A).await,
            Err(TxoReconcileSkip::AlreadyRunning)
        );
        reconciler.finish(&A, TxoReconcileFinish::Ran);
        assert_eq!(
            reconciler.begin(&A).await,
            Err(TxoReconcileSkip::NotSteadyState)
        );

        // Dropped provisional claim releases immediately.
        {
            let mut blocked = pin!(reconciler.claim_across(&A, pending()));
            let mut cx = Context::from_waker(Waker::noop());
            assert!(blocked.as_mut().poll(&mut cx).is_pending());
            assert!(!lock_unpoisoned(&reconciler.schedule).try_begin(A, Instant::now()));
        }
        assert!(lock_unpoisoned(&reconciler.schedule).try_begin(A, Instant::now()));
        reconciler.finish(&A, TxoReconcileFinish::NotRun);

        // Only a passing gate hands the claim over and records tip.
        let claim_tip = || {
            lock_unpoisoned(&reconciler.schedule)
                .in_flight
                .get(&A)
                .map(|c| c.tip)
        };
        assert_eq!(
            reconciler
                .claim_across(&A, async { Err(TxoReconcileSkip::WalletBehindTip) })
                .await,
            Err(TxoReconcileSkip::WalletBehindTip)
        );
        assert!(reconciler.claim_across(&A, async { Ok(TIP) }).await.is_ok());
        assert_eq!(claim_tip(), Some(TIP));
        assert_eq!(
            reconciler.claim_across(&A, async { Ok(TIP + 1) }).await,
            Err(TxoReconcileSkip::AlreadyRunning)
        );
        assert_eq!(claim_tip(), Some(TIP));
        reconciler.finish(&A, TxoReconcileFinish::Ran);
        assert!(reconciler
            .claim_across(&A, async { Ok(TIP + 1) })
            .await
            .is_ok());
        assert_eq!(claim_tip(), Some(TIP + 1));
        reconciler.finish(&A, TxoReconcileFinish::Ran);

        // NotSteadyState and WalletUnknown refusals leave the wallet due; WalletBehindTip stamps cadence.
        let r2 = self::reconciler();
        assert!(due_now(&r2, &A));
        assert_eq!(r2.begin(&A).await, Err(TxoReconcileSkip::NotSteadyState));
        assert!(due_now(&r2, &A));
        lock_unpoisoned(&r2.schedule).forget(&A);
        assert_eq!(
            r2.claim_across(&A, async { Err(TxoReconcileSkip::WalletUnknown) })
                .await,
            Err(TxoReconcileSkip::WalletUnknown)
        );
        assert!(due_now(&r2, &A));
        assert_eq!(
            r2.claim_across(&A, async { Err(TxoReconcileSkip::WalletBehindTip) })
                .await,
            Err(TxoReconcileSkip::WalletBehindTip)
        );
        assert!(!due_now(&r2, &A));
    }

    #[tokio::test]
    async fn a_run_reads_at_most_its_page_budget() {
        let reconciler = reconciler();
        assert!(reconciler.claim_without_gate(&A, TIP).is_some());
        for _ in 0..TXO_RECONCILE_PAGE_BUDGET / 2 {
            drop(page(reconciler.heal_page_held(&A, 10).await));
            drop(classify(&reconciler, &A, &[]).await);
        }
        assert!(!reconciler.classify_page_applied(&A, Some(b"x")));
        assert!(matches!(
            reconciler.heal_page_held(&A, 10).await,
            Some(TxoReconcileRead::BudgetSpent)
        ));
        assert!(matches!(
            reconciler.classify_held(&A, &[]).await,
            Some(TxoReconcileRead::BudgetSpent)
        ));
        assert!(!holds_engine(&reconciler, &A));
        reconciler.finish(&A, TxoReconcileFinish::Ran);

        assert!(reconciler.claim_without_gate(&A, TIP).is_some());
        drop(page(reconciler.heal_page_held(&A, 10).await));
        reconciler.finish(&A, TxoReconcileFinish::Ran);
    }

    #[tokio::test]
    async fn the_next_run_resumes_after_the_last_applied_page() {
        let (wm, wallet_id) = wallet_with_coins(3).await;
        let reconciler = reconciler_over(wm);
        let start = |r: &TxoReconciler| {
            r.claim_without_gate(&wallet_id, TIP)
                .expect("claimed")
                .start
        };

        assert_eq!(
            start(&reconciler),
            TxoReconcileStart::Heal { resumed: false }
        );
        let (first, _) = heal_one(&reconciler, &wallet_id).await;
        assert!(reconciler.heal_page_applied(&wallet_id));
        let (second, _) = heal_one(&reconciler, &wallet_id).await;
        assert_ne!(first, second);
        reconciler.finish(&wallet_id, TxoReconcileFinish::Ran);

        assert_eq!(
            start(&reconciler),
            TxoReconcileStart::Heal { resumed: true }
        );
        assert_eq!(heal_one(&reconciler, &wallet_id).await, (second, true));
        assert!(reconciler.heal_page_applied(&wallet_id));
        let (_, more) = heal_one(&reconciler, &wallet_id).await;
        assert!(!more);
        assert!(reconciler.heal_page_applied(&wallet_id));
        reconciler.finish(&wallet_id, TxoReconcileFinish::Ran);

        assert_eq!(
            start(&reconciler),
            TxoReconcileStart::Classify { after: Vec::new() }
        );
        drop(classify(&reconciler, &wallet_id, &[]).await);
        assert!(reconciler.classify_page_applied(&wallet_id, Some(b"store cursor")));
        reconciler.finish(&wallet_id, TxoReconcileFinish::Ran);

        assert_eq!(
            start(&reconciler),
            TxoReconcileStart::Classify {
                after: b"store cursor".to_vec()
            }
        );
        drop(classify(&reconciler, &wallet_id, &[]).await);
        assert!(reconciler.classify_page_applied(&wallet_id, None));
        reconciler.finish(&wallet_id, TxoReconcileFinish::Ran);

        assert_eq!(
            start(&reconciler),
            TxoReconcileStart::Heal { resumed: false }
        );
        reconciler.finish(&wallet_id, TxoReconcileFinish::Ran);
    }

    #[tokio::test]
    async fn budget_exhaustion_mid_cycle_stays_due_and_finishes_on_consecutive_polls() {
        // Exact budget in heal leaves wallet due at Classify checkpoint, then cadence applies.
        let (wm, wallet_id) = wallet_with_coins(TXO_RECONCILE_PAGE_BUDGET as u8).await;
        let reconciler = reconciler_over(wm);
        assert!(due_now(&reconciler, &wallet_id));
        let mut healed = BTreeSet::new();
        assert!(!host_run(&reconciler, &wallet_id, &mut healed).await);
        assert_eq!(healed.len(), TXO_RECONCILE_PAGE_BUDGET as usize);
        assert_eq!(
            lock_unpoisoned(&reconciler.schedule)
                .checkpoints
                .get(&wallet_id),
            Some(&Checkpoint::Classify(Vec::new()))
        );
        assert!(due_now(&reconciler, &wallet_id));
        assert!(host_run(&reconciler, &wallet_id, &mut healed).await);
        let finished = Instant::now();
        assert!(!due_now(&reconciler, &wallet_id));
        assert!(due_at(
            &reconciler,
            &wallet_id,
            finished + TXO_RECONCILE_CADENCE
        ));

        // Larger than one budget finishes across consecutive polls, including after schedule reset.
        let coins = TXO_RECONCILE_PAGE_BUDGET as u8 + 4;
        let (wm, wallet_id) = wallet_with_coins(coins).await;
        let reconciler = reconciler_over(wm);
        let mut healed = BTreeSet::new();
        assert!(!host_run(&reconciler, &wallet_id, &mut healed).await);
        assert!(due_now(&reconciler, &wallet_id));
        assert!(host_run(&reconciler, &wallet_id, &mut healed).await);
        assert_eq!(healed.len(), coins as usize);
        assert!(!due_now(&reconciler, &wallet_id));

        let reset = TxoReconciler {
            schedule: Arc::default(),
            ..reconciler
        };
        let mut healed = BTreeSet::new();
        let mut polls = 0;
        while due_now(&reset, &wallet_id) {
            polls += 1;
            assert!(polls <= 2);
            host_run(&reset, &wallet_id, &mut healed).await;
        }
        assert_eq!((polls, healed.len()), (2, coins as usize));
    }

    #[tokio::test]
    async fn only_an_applied_page_of_a_live_wallet_moves_its_checkpoint() {
        let (wm, wallet_id) = wallet_with_coins(3).await;
        let reconciler = reconciler_over(wm);
        let checkpoint = |r: &TxoReconciler| {
            lock_unpoisoned(&r.schedule)
                .checkpoints
                .get(&wallet_id)
                .cloned()
        };
        assert!(reconciler.claim_without_gate(&wallet_id, TIP).is_some());
        drop(classify(&reconciler, &wallet_id, &[]).await);
        reconciler.heal_page_applied(&wallet_id);
        assert_eq!(checkpoint(&reconciler), None);
        drop(classify(&reconciler, &wallet_id, &[]).await);
        reconciler
            .classify_page_applied(&wallet_id, Some(&[0u8; TXO_RECONCILE_STORE_CURSOR_MAX + 1]));
        assert_eq!(checkpoint(&reconciler), None);
        heal_one(&reconciler, &wallet_id).await;
        assert!(reconciler.heal_page_applied(&wallet_id));
        assert!(matches!(checkpoint(&reconciler), Some(Checkpoint::Heal(_))));

        lock_unpoisoned(&reconciler.schedule).forget(&wallet_id);
        assert_eq!(checkpoint(&reconciler), None);
        heal_one(&reconciler, &wallet_id).await;
        reconciler.heal_page_applied(&wallet_id);
        assert_eq!(checkpoint(&reconciler), None);
        reconciler.finish(&wallet_id, TxoReconcileFinish::Ran);
    }

    #[tokio::test]
    async fn classification_requires_live_claim_and_outliving_claim_holds_nothing() {
        let reconciler = reconciler();
        assert!(reconciler.classify_held(&A, &[]).await.is_none());
        assert!(reconciler.claim_without_gate(&A, TIP).is_some());
        let (classes, held) = classify(&reconciler, &A, &[]).await;
        assert!(classes.is_empty() && holds_engine(&reconciler, &A));
        drop(held);
        assert!(!holds_engine(&reconciler, &A));

        let writer = Arc::clone(&reconciler.wallet_manager).write_owned().await;
        let mut waiting = pin!(reconciler.classify_held(&A, &[]));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(waiting.as_mut().poll(&mut cx).is_pending());

        reconciler.finish(&A, TxoReconcileFinish::Ran);
        assert!(reconciler.claim_without_gate(&A, TIP).is_some());
        drop(writer);
        assert!(timeout(PROCEEDS, waiting).await.expect("done").is_none());
        assert!(!holds_engine(&reconciler, &A));
    }

    async fn assert_fork_blocked_then_proceeds(reconciler: &TxoReconciler, release: impl FnOnce()) {
        let mut fork = spawn_fork(reconciler);
        assert!(timeout(BLOCKED, &mut fork).await.is_err());
        release();
        timeout(PROCEEDS, fork)
            .await
            .expect("proceeds")
            .expect("fork");
    }

    #[tokio::test]
    async fn a_fork_waits_until_a_held_heal_page_is_released() {
        let (wm, wallet_id, _) = wallet_with_three_spent_coins().await;
        let reconciler = reconciler_over(wm);
        assert!(reconciler.heal_page_held(&wallet_id, 10).await.is_none());
        assert!(reconciler.claim_without_gate(&wallet_id, TIP).is_some());

        let (_, held) = page(reconciler.heal_page_held(&wallet_id, 10).await);
        assert!(holds_engine(&reconciler, &wallet_id));
        assert_fork_blocked_then_proceeds(&reconciler, || drop(held)).await;
        reconciler.finish(&wallet_id, TxoReconcileFinish::Ran);
    }

    #[test]
    fn a_released_provisional_claim_leaves_the_next_claim_alone() {
        let schedule = Mutex::new(TxoReconcileSchedule::default());
        let claim_tip = || lock_unpoisoned(&schedule).in_flight.get(&A).map(|c| c.tip);

        let stale = ProvisionalClaim::take(&schedule, A, Instant::now()).expect("claimed");
        lock_unpoisoned(&schedule).finish(&A, TxoReconcileFinish::NotRun, Instant::now());
        assert!(lock_unpoisoned(&schedule).try_begin(A, Instant::now()));
        stale.hand_over(TIP);
        assert_eq!(claim_tip(), Some(0));

        lock_unpoisoned(&schedule).finish(&A, TxoReconcileFinish::NotRun, Instant::now());
        let stale = ProvisionalClaim::take(&schedule, A, Instant::now()).expect("claimed");
        lock_unpoisoned(&schedule).finish(&A, TxoReconcileFinish::NotRun, Instant::now());
        assert!(lock_unpoisoned(&schedule).try_begin(A, Instant::now()));
        drop(stale);
        assert_eq!(claim_tip(), Some(0));
    }

    #[tokio::test]
    async fn a_heal_page_is_measured_against_the_runs_tip_and_the_engine() {
        const FUNDED: u32 = 100_000;
        let deep = FUNDED + TXO_RECONCILE_MIN_CONFIRMATIONS - 1;
        let mut ctx = TestWalletContext::new_random();
        let funded = funding(ctx.receive_address.script_pubkey(), 41, 9_000);
        assert!(
            ctx.check_transaction(&funded, in_block(FUNDED))
                .await
                .is_relevant
        );
        let (mut wm, wallet_id) = manager_with(ctx);
        wm.update_wallet_last_processed_height(&wallet_id, deep);
        let reconciler = reconciler_over(wm);
        type HealRead = TxoReconcileRead<(Vec<(WalletUtxoRow, TxoHealVerdict)>, bool)>;
        let verdict = |read: Option<HealRead>| {
            let ((rows, _), held) = page(read);
            drop(held);
            assert_eq!(rows.len(), 1);
            rows[0].1
        };

        assert!(reconciler
            .claim_without_gate(&wallet_id, deep - 1)
            .is_some());
        assert_eq!(
            verdict(reconciler.heal_page_held(&wallet_id, 10).await),
            TxoHealVerdict::Immature
        );
        reconciler.finish(&wallet_id, TxoReconcileFinish::Ran);

        assert!(reconciler.claim_without_gate(&wallet_id, TIP).is_some());
        assert_eq!(
            verdict(reconciler.heal_page_held(&wallet_id, 10).await),
            TxoHealVerdict::Eligible
        );
        reconciler
            .wallet_manager
            .write()
            .await
            .truncate_above(FUNDED + 50)
            .expect("no ChainLock in the way");
        assert_eq!(
            verdict(reconciler.heal_page_held(&wallet_id, 10).await),
            TxoHealVerdict::Immature
        );
        reconciler.finish(&wallet_id, TxoReconcileFinish::Ran);
    }

    #[tokio::test]
    async fn fork_waits_until_held_verdicts_dropped_or_run_finished() {
        use OutpointClass::{KnownUncredited, Unknown, Unspent};
        let (wm, wallet_id, queries) = wallet_with_three_spent_coins().await;
        let reconciler = reconciler_over(wm);
        assert!(reconciler.claim_without_gate(&wallet_id, TIP).is_some());

        let (classes, held) = classify(&reconciler, &wallet_id, &queries).await;
        assert_eq!(classes, vec![KnownUncredited, KnownUncredited, Unknown]);
        assert_fork_blocked_then_proceeds(&reconciler, || drop(held)).await;
        let wm = reconciler.wallet_manager.read().await;
        assert_eq!(
            classify_outpoints(&wm, &wallet_id, &queries),
            vec![KnownUncredited, KnownUncredited, Unspent]
        );

        let (wm, wallet_id, queries) = wallet_with_three_spent_coins().await;
        let reconciler = reconciler_over(wm);
        assert!(reconciler.claim_without_gate(&wallet_id, TIP).is_some());
        let (_, held) = classify(&reconciler, &wallet_id, &queries).await;
        assert_fork_blocked_then_proceeds(&reconciler, || {
            reconciler.finish(&wallet_id, TxoReconcileFinish::Ran);
        })
        .await;
        drop(held);
    }

    #[tokio::test]
    async fn spv_stop_releases_held_page_only_on_success() {
        let (wm, wallet_id, _) = wallet_with_three_spent_coins().await;
        let reconciler = reconciler_over(wm);
        assert!(reconciler.claim_without_gate(&wallet_id, TIP).is_some());
        let (_, held) = page(reconciler.heal_page_held(&wallet_id, 10).await);

        let failed = release_txo_holds_after_stop(&reconciler.schedule, async {
            Err::<(), _>("SPV teardown timed out")
        })
        .await;
        assert_eq!(failed, Err("SPV teardown timed out"));
        assert!(holds_engine(&reconciler, &wallet_id));
        assert_fork_blocked_then_proceeds(&reconciler, || drop(held)).await;

        let (_, held) = page(reconciler.heal_page_held(&wallet_id, 10).await);
        let stopped = release_txo_holds_after_stop(&reconciler.schedule, async {
            assert!(holds_engine(&reconciler, &wallet_id));
            Ok::<(), &str>(())
        })
        .await;
        assert_eq!(stopped, Ok(()));
        assert!(!holds_engine(&reconciler, &wallet_id));
        timeout(PROCEEDS, spawn_fork(&reconciler))
            .await
            .expect("proceeds")
            .expect("fork");
        drop(held);
        reconciler.finish(&wallet_id, TxoReconcileFinish::Ran);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shutdown_with_a_stopped_spv_releases_a_held_page() {
        let (manager, wallet_id) = test_platform_wallet_manager().await;
        let reconciler = manager.txo_reconciler();
        assert!(reconciler.claim_without_gate(&wallet_id, TIP).is_some());
        let (_, held) = page(reconciler.heal_page_held(&wallet_id, 10).await);
        assert!(holds_engine(&reconciler, &wallet_id));

        let report = timeout(PROCEEDS, manager.shutdown())
            .await
            .expect("shutdown not held off");
        assert_eq!(
            report.per_worker.get(&WalletWorker::Spv),
            Some(&WorkerStatus::Ok)
        );
        assert!(!holds_engine(&reconciler, &wallet_id));
        let writer = timeout(PROCEEDS, reconciler.wallet_manager.write())
            .await
            .expect("writer proceeds");
        drop(writer);
        drop(held);
        reconciler.finish(&wallet_id, TxoReconcileFinish::NotRun);
    }

    #[tokio::test]
    async fn a_spend_counts_once_a_chain_lock_covers_its_block() {
        use OutpointClass::{KnownUncredited, Unknown};
        let (mut wm, wallet_id, queries) = wallet_with_three_spent_coins().await;
        let lock_at = |wm: &mut WalletManager<PlatformWalletInfo>, height: Option<u32>| {
            wm.get_wallet_info_mut(&wallet_id)
                .expect("wallet")
                .core_wallet
                .metadata
                .last_applied_chain_lock = height.map(ChainLock::dummy);
        };
        lock_at(&mut wm, None);
        assert_eq!(
            classify_outpoints(&wm, &wallet_id, &queries),
            vec![Unknown; 3]
        );
        lock_at(&mut wm, Some(CHAIN_LOCKED));
        assert_eq!(
            classify_outpoints(&wm, &wallet_id, &queries),
            vec![KnownUncredited, KnownUncredited, Unknown]
        );
        lock_at(&mut wm, Some(CHAIN_LOCKED + 1));
        assert_eq!(
            classify_outpoints(&wm, &wallet_id, &queries),
            vec![KnownUncredited; 3]
        );
    }

    #[tokio::test]
    async fn the_next_page_does_not_deadlock_behind_a_waiting_fork() {
        use OutpointClass::{KnownUncredited, Unspent};
        let (wm, wallet_id, queries) = wallet_with_three_spent_coins().await;
        let reconciler = reconciler_over(wm);
        assert!(reconciler.claim_without_gate(&wallet_id, TIP).is_some());
        let (_, stale) = classify(&reconciler, &wallet_id, &queries).await;
        let mut fork = spawn_fork(&reconciler);
        assert!(timeout(BLOCKED, &mut fork).await.is_err());

        let (next, held) = timeout(PROCEEDS, classify(&reconciler, &wallet_id, &queries))
            .await
            .expect("not deadlocked");
        assert_eq!(next, vec![KnownUncredited, KnownUncredited, Unspent]);
        timeout(PROCEEDS, fork).await.expect("fork").expect("join");
        drop(stale);
        assert!(holds_engine(&reconciler, &wallet_id));
        drop(held);
        assert!(!holds_engine(&reconciler, &wallet_id));
    }
}
