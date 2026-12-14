//! Policy of the host TXO-store reconcile (dashpay/platform#4638).
//!
//! A host keeps a write-behind mirror of the wallet's coins and restores
//! the engine from it at every launch, so a coin the mirror lost, or a row
//! it holds unspent for a coin the engine proves spent, outlives a full
//! scan. The repair walks the host's own store, but every decision in it
//! lives here, so each host asks the same questions and gets the same
//! answers:
//!
//! - **when to run** — [`TxoReconciler::due_wallets`] on every SPV progress
//!   poll: each wallet on the rising edge into steady state, then again on
//!   [`TXO_RECONCILE_CADENCE`] while it lasts, and on the next poll while
//!   its cycle is unfinished ([`TxoReconcileFinish`]);
//! - **whether a run may start** — [`TxoReconciler::begin`]: one run per
//!   wallet at a time, SPV in steady state with a scan tip, no latched sync
//!   fault, and the wallet's own scan watermark within
//!   [`TXO_RECONCILE_TIP_MARGIN`] blocks of the tip;
//! - **which engine coins may be healed into the store** —
//!   [`TxoReconciler::heal_page_held`]: [`txo_heal_page`] tags each
//!   inventory row with a [`TxoHealVerdict`], measured against the run's
//!   own tip and the engine's processed height, with the engine held still
//!   until the host has written the page;
//! - **which store rows to mark spent** — [`TxoReconciler::classify_held`]:
//!   [`classify_outpoints`](crate::manager::accessors::classify_outpoints)'s
//!   verdicts, held the same way; a spend counts only once a ChainLock
//!   covers its block;
//! - **how long to retry a page a persistence round staled** —
//!   [`txo_reconcile_retry_stale_page`];
//! - **how much one run does, and where the next one picks up** — each run
//!   reads at most [`TXO_RECONCILE_PAGE_BUDGET`] pages, and the wallet's
//!   checkpoint, moved only by a page the host reports applied
//!   ([`TxoReconciler::heal_page_applied`],
//!   [`TxoReconciler::classify_page_applied`]), says where the next run
//!   starts ([`TxoReconcileStart`]). A run that used its budget with the
//!   cycle unfinished leaves the wallet due, so the next poll continues it.
//!
//! The host keeps only what needs its store: paging its rows, resolving the
//! account that owns each, its transactions, and the fences that keep its
//! persistence callbacks and teardown out of a run's writes. Its store
//! cursor is opaque here: the reconciler keeps it for the next run and
//! hands it back unread.
//!
//! # Lock order
//!
//! A run touches, in this order and never the other way round:
//!
//! 1. a host's handle registry (the C API's manager registry, a fair
//!    `parking_lot` lock), read side only and only transiently, to resolve
//!    the manager for one call — never while a run holds an engine guard;
//! 2. the wallet manager's `RwLock`, read side only, taken by
//!    [`TxoReconciler::heal_page_held`] or [`TxoReconciler::classify_held`]
//!    and kept, in a [`TxoReconcileHeldVerdicts`], until the host's apply
//!    has committed;
//! 3. the host's callback exclusion (Kotlin's `callbackExclusion`), taken
//!    for the apply;
//! 4. the host's store transaction (one Room transaction for one page).
//!
//! The engine calls the persistence callbacks, which take the callback
//! exclusion, while it holds the wallet manager's write lock — the same
//! order, 2 before 3. So a host must take the guard before the exclusion
//! (never wait for the engine while holding the exclusion), must never
//! take a held read inside a persistence callback, and must release the guard
//! after the exclusion. Every other C API path also takes the registry
//! before the engine lock (a blocking read inside a registry read, or a
//! manager create or destroy that writes the registry), so **no path that
//! holds the engine guard ever waits for the registry**: dropping a
//! [`TxoReconcileHeldVerdicts`] touches only the guard's own slot, and the
//! host drops a page's guard before it resolves the manager again for the
//! next page or for [`TxoReconciler::finish`]. A held read resolves the
//! manager with no guard held, then waits for its new guard outside the
//! registry. The schedule mutex and a guard's slot mutex are leaves,
//! taken in that order when both are: each is held only for a few map or
//! slot operations, never across an await or another lock. SPV progress is
//! read only by [`TxoReconciler::due_wallets`] and [`TxoReconciler::begin`],
//! before a run holds anything.
//!
//! tokio's `RwLock` is fair: a writer waiting behind the held guard (a fork
//! in `truncate_above`, a block being applied) queues every later reader
//! behind it, and `parking_lot`'s registry lock likewise parks new readers
//! behind a queued writer. That cannot close a cycle here. The writer holds
//! nothing the guard holder waits for — the guard holder waits only for the
//! callback exclusion and the store, and whatever holds the exclusion is
//! either a callback that already holds its engine lock (a read lock taken
//! before the writer queued; a write lock cannot be held beside the guard)
//! or the host's own code, which makes no engine call under it. A registry
//! reader parked on the engine behind that writer, and a registry writer
//! queued behind that reader, wait on the guard, never the other way
//! round. The one reader that could queue behind such a writer while
//! holding a guard is the same run asking for its next page, which is why
//! a host releases each page's guard first and both held reads drop one it
//! failed to release before they wait for a new one.

use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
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
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
use crate::wallet::PlatformWallet;

/// Confirmations an engine coin needs before a host may heal it into its
/// store: coinbase maturity, and well past any plausible reorg.
pub const TXO_RECONCILE_MIN_CONFIRMATIONS: u32 = 100;

/// How far a wallet's scan watermark may trail the scan tip for the scan to
/// count as complete for that wallet.
pub const TXO_RECONCILE_TIP_MARGIN: u32 = 6;

/// How often each wallet is reconciled again while SPV stays in steady
/// state.
pub const TXO_RECONCILE_CADENCE: Duration = Duration::from_secs(30 * 60);

/// Times in a row one page may be classified again because a persistence
/// round committed between its read and its apply, or was still open at
/// it, before the run gives up.
pub const TXO_RECONCILE_MAX_STALE_RETRIES: u32 = 5;

/// Pages one run may read, the heal pass's engine pages and the classify
/// pass's store pages together (a page read again counts again). Anyone
/// can send dust to a watched address, so the inventory can grow without
/// the owner doing anything; a run that always walked all of it would turn
/// that growth into work on every automatic run. Pages are whatever size
/// the host asks for (a heal page at most
/// [`crate::manager::accessors::WALLET_UTXO_PAGE_MAX`] rows), so one run
/// covers at most this many of them: a wallet whose heal and classify
/// passes fit in that finishes a whole cycle in one run, and a larger one
/// is covered over several on consecutive polls (the budget bounds one
/// run, not the cycle), then waits [`TXO_RECONCILE_CADENCE`] for the next
/// cycle.
pub const TXO_RECONCILE_PAGE_BUDGET: u32 = 16;

/// The longest store cursor a host may hand
/// [`TxoReconciler::classify_page_applied`]: a 36-byte outpoint, an
/// offset, with room to spare.
pub const TXO_RECONCILE_STORE_CURSOR_MAX: usize = 64;

/// Where a run starts, from the wallet's checkpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TxoReconcileStart {
    /// The heal pass, then the classify pass from the store's first row.
    /// `resumed` when an earlier run stopped in the heal pass: its next
    /// page is where that run stopped, which the reconciler keeps, so the
    /// host passes no cursor ([`TxoReconciler::heal_page_held`]).
    Heal { resumed: bool },
    /// Straight to the classify pass, after the store cursor `after` an
    /// earlier run's last applied page left (empty: the first row). The
    /// cursor is the host's own, handed back as it gave it.
    Classify { after: Vec<u8> },
}

/// A run's claim, as [`TxoReconciler::begin`] grants it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TxoReconcileRun {
    /// Where the run starts.
    pub start: TxoReconcileStart,
}

/// One held read of a run: the page, held until the host has applied it,
/// or no read at all because the run has used its
/// [`TXO_RECONCILE_PAGE_BUDGET`].
#[derive(Debug)]
pub enum TxoReconcileRead<T> {
    Page(T, TxoReconcileHeldVerdicts),
    BudgetSpent,
}

/// Where a wallet's next run picks up: in the heal pass after an engine
/// cursor, or in the classify pass after a host store cursor. No entry is
/// a new cycle.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Checkpoint {
    Heal(WalletUtxoCursor),
    Classify(Vec<u8>),
}

/// What an applied page does to its wallet's checkpoint.
enum CheckpointMove {
    /// The page was not the kind the host reported (or its cursor is too
    /// long to keep): nothing moves.
    Ignore,
    /// The wallet's next run starts here.
    Set(Checkpoint),
    /// The cycle is over: the wallet's next run starts a new one.
    Clear,
}

/// What a held read sees of its run's claim, copied out before the read
/// waits for the engine.
struct RunView {
    tip: u32,
    heal_after: Option<WalletUtxoCursor>,
}

/// A page a run read and its host has not yet reported applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingPage {
    /// A heal page; the cursor after it, or `None` for the last page.
    Heal(Option<WalletUtxoCursor>),
    Classify,
}

/// One SPV phase's heights, as dash-spv reports them for progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhaseHeights {
    pub current: u32,
    pub target: u32,
}

/// The part of an SPV progress read the reconcile schedule depends on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScanProgress {
    pub state: SyncState,
    /// Absent until the filter manager has started.
    pub filters: Option<PhaseHeights>,
    /// Absent until the header manager has started.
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

    /// Whether the scan is finished. dash-spv's steady state for a fully
    /// synced client is `WaitForEvents` with the filter phase at its target
    /// height; `Synced` is the transient window before it. Either counts —
    /// anything else is a scan still running, or none at all.
    pub fn is_steady(&self) -> bool {
        match self.state {
            SyncState::Synced => true,
            SyncState::WaitForEvents => self
                .filters
                .is_some_and(|f| f.target > 0 && f.current >= f.target),
            SyncState::WaitingForConnections | SyncState::Syncing | SyncState::Error => false,
        }
    }

    /// The height the scan reached: the filter phase's (the wallet-relevant
    /// one), falling back to the header tip when the filter phase has no
    /// height; `None` when neither has one.
    pub fn scan_tip(&self) -> Option<u32> {
        let positive = |phase: Option<PhaseHeights>| phase.map(|p| p.current).filter(|h| *h > 0);
        positive(self.filters).or_else(|| positive(self.headers))
    }
}

/// Why [`TxoReconciler::begin`] refused a run. Nothing was read or written.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxoReconcileSkip {
    /// The manager does not hold the wallet.
    WalletUnknown = 1,
    /// A run for this wallet is already in flight.
    AlreadyRunning = 2,
    /// SPV is not running, or not in its steady state
    /// ([`ScanProgress::is_steady`]).
    NotSteadyState = 3,
    /// The progress carries no scan tip.
    TipUnavailable = 4,
    /// A persistence round was rejected: rows are missing by design and a
    /// rescan is pending ([`PlatformWalletManager::sync_fault_detected`]).
    SyncFaultDetected = 5,
    /// The wallet's scan watermark trails the scan tip by more than
    /// [`TXO_RECONCILE_TIP_MARGIN`] blocks: it is still being scanned.
    WalletBehindTip = 6,
}

impl TxoReconcileSkip {
    pub fn as_u8(self) -> u8 {
        self as u8
    }
}

/// How a run [`TxoReconciler::begin`] granted ended, as its host reports it
/// to [`TxoReconciler::finish`]: what the wallet's cadence does next.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxoReconcileFinish {
    /// The run did not go ahead: the cadence keeps the restart its claim
    /// stamped.
    NotRun = 0,
    /// The run went ahead, even if it stopped early on a failure: the
    /// cadence restarts now, so a persistent failure is not retried on
    /// every poll. Except when the run applied its whole
    /// [`TXO_RECONCILE_PAGE_BUDGET`] with the cycle unfinished (a
    /// checkpoint still set): then the wallet stays due, and the next poll
    /// continues the cycle where the run stopped.
    Ran = 1,
    /// The run stopped because the host's store deferred it (a persistence
    /// round was open): the page was not applied. The wallet stays due, so
    /// the next poll runs it again.
    Deferred = 2,
}

impl TxoReconcileFinish {
    pub fn as_u8(self) -> u8 {
        self as u8
    }
}

/// The SPV half of the start gate: steady state, a scan tip, and no latched
/// sync fault, in that order. Returns the scan tip a run is measured
/// against.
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

/// The wallet half of the start gate, against the wallet's scan watermark
/// as the engine holds it (`None` when the engine does not hold the
/// wallet). The tip says how far the CLIENT got; a wallet added behind it
/// is still being scanned. The engine's watermark, not a host's persisted
/// copy: that trails the engine by up to one persistence round, and the
/// transition into steady state lands inside that window.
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

/// Whether a host may heal one engine coin into its store — see
/// [`txo_heal_verdict`].
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxoHealVerdict {
    /// No script or no address: the store could not file the row.
    Invalid = 0,
    /// The engine does not call it confirmed, or it is fewer than
    /// [`TXO_RECONCILE_MIN_CONFIRMATIONS`] deep at the tip. A fresh coin can
    /// still reorg out (or, for coinbase, be immature); it ages into a later
    /// run.
    Immature = 1,
    /// May be inserted unspent, if the store lacks the outpoint and can
    /// resolve the account that owns it.
    Eligible = 2,
}

impl TxoHealVerdict {
    pub fn as_u8(self) -> u8 {
        self as u8
    }
}

/// The verdict on one inventory row at `tip_height`. The watch-only contact
/// exclusion is not repeated here: [`wallet_utxos_page`] never offers a
/// contact's coin.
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

/// One page of `wallet_id`'s inventory ([`wallet_utxos_page`], same order,
/// cursor and bounds), each row with its [`TxoHealVerdict`] at
/// `tip_height`. A host reads it through [`TxoReconciler::heal_page_held`],
/// which picks the height ([`txo_heal_reference_height`]) and holds the
/// engine still until the page is written.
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

/// The cursor after one heal page, or `None` when it is the heal pass's
/// last. An empty page is the last whatever the walk reported: it moves no
/// cursor, so another read would return it again. The page's `has_more`
/// is whether this is `Some`, so a host can stop at an empty page.
fn heal_page_next(
    rows: &[(WalletUtxoRow, TxoHealVerdict)],
    has_more: bool,
) -> Option<WalletUtxoCursor> {
    rows.last()
        .filter(|_| has_more)
        .map(|(row, _)| (row.account_type, row.outpoint))
}

/// The height one heal page's confirmations are counted to: the scan tip
/// the run's start gate measured, or the wallet's last processed height in
/// `wm` when that is lower. The tip is the run's, never the host's, so a
/// host cannot pass a height that makes a fresh coin look deep. The
/// processed height is read under the same guard as the page: a fork that
/// truncated the engine since the gate lowered it with the coins it
/// dropped, so a coin is not called deep against blocks the engine no
/// longer has. A wallet the engine does not hold counts to 0, which calls
/// every row immature.
pub fn txo_heal_reference_height(
    wm: &WalletManager<PlatformWalletInfo>,
    wallet_id: &WalletId,
    run_tip: u32,
) -> u32 {
    wm.get_wallet_info(wallet_id)
        .map_or(0, |info| info.last_processed_height())
        .min(run_tip)
}

/// Whether a run classifies a page again after it came back stale for the
/// `stale_in_a_row`-th time in a row (counting this one), or stops
/// incomplete. A round committing between a page's read and its apply may
/// have re-credited one of its coins, so nothing is written and the page is
/// read again; a store under constant write load must not hold the run
/// forever.
pub fn txo_reconcile_retry_stale_page(stale_in_a_row: u32) -> bool {
    stale_in_a_row <= TXO_RECONCILE_MAX_STALE_RETRIES
}

/// The scheduling state behind [`TxoReconciler`]: the steady-state edge,
/// the runs in flight and each wallet's last run.
#[derive(Debug, Default)]
pub struct TxoReconcileSchedule {
    /// The SPV run session steady state was last seen in; `None` while the
    /// client is not steady. A new session is a new steady state even when
    /// no non-steady read was seen in between (a stop and restart quicker
    /// than the host's poll).
    steady_session: Option<u64>,
    in_flight: BTreeMap<WalletId, ReconcileClaim>,
    last_run: BTreeMap<WalletId, Instant>,
    /// Where each wallet's next run picks up. A run that used its budget
    /// with the cycle unfinished leaves the wallet due ([`Self::finish`]),
    /// so the cycle continues on the next poll and finishes within seconds
    /// of consecutive runs, not one budget per cadence. In memory: a fresh
    /// process starts a new cycle and finishes it the same way, so even a
    /// session shorter than the cadence completes one.
    checkpoints: BTreeMap<WalletId, Checkpoint>,
    /// The id the next claim gets.
    next_claim: u64,
}

/// The read side of the wallet manager's lock, owned so it can outlive the
/// call that took it — see [`TxoReconciler::classify_held`].
type EngineReadGuard = OwnedRwLockReadGuard<WalletManager<PlatformWalletInfo>>;

/// Where one page's engine guard lives: shared by the run's claim, which
/// empties it on [`TxoReconcileSchedule::finish`] and at shutdown once SPV
/// has stopped ([`release_txo_holds_after_stop`]), and the
/// host's [`TxoReconcileHeldVerdicts`], which empties it on drop. Whichever
/// comes first releases the guard; the other finds the slot empty.
type HeldSlot = Arc<Mutex<Option<EngineReadGuard>>>;

/// Empty `slot`, releasing the guard outside its mutex.
fn release_slot(slot: &HeldSlot) {
    let guard = slot.lock().unwrap_or_else(PoisonError::into_inner).take();
    drop(guard);
}

/// The engine guard one page's heal or spend verdicts were answered under
/// ([`TxoReconciler::heal_page_held`], [`TxoReconciler::classify_held`]).
/// Dropping it releases the guard; that
/// touches nothing but the guard's own slot — no schedule lookup, no
/// manager, no host registry — so the host can release it whatever else is
/// queued. Drop it once the page is applied.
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

/// One run in flight.
#[derive(Default)]
struct ReconcileClaim {
    /// Tells this claim from a later one for the same wallet, so a
    /// classification that waited across a finish and a new begin does not
    /// hand its guard to the new run.
    id: u64,
    /// The scan tip the run's start gate measured, set when
    /// [`TxoReconciler::begin`] hands the claim over (0 until then). Every
    /// heal page of the run is measured against it
    /// ([`txo_heal_reference_height`]).
    tip: u32,
    /// Pages the run may still read ([`TXO_RECONCILE_PAGE_BUDGET`]).
    pages_left: u32,
    /// Where the run's next heal page starts: `None` at the first page.
    heal_after: Option<WalletUtxoCursor>,
    /// The page last read, until the host reports it applied.
    pending: Option<PendingPage>,
    /// The wallet was removed while the run was in flight
    /// ([`TxoReconcileSchedule::forget`]). The run still holds the wallet
    /// until it finishes, but its finish records nothing: the cadence it
    /// would restart belongs to a wallet that no longer exists.
    forgotten: bool,
    /// The slot of the guard the run's last classification is held under
    /// until its host has applied the verdicts. Emptied by
    /// [`TxoReconcileSchedule::finish`], so a run never outlives its guard.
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
    /// Feed one progress observation (every poll, not only a changed one:
    /// this is the schedule's only clock, and a quiet steady-state client's
    /// progress does not change for the whole cadence). Returns the wallets
    /// to run now: each wallet that has not run in this steady state, or
    /// whose last run is at least [`TXO_RECONCILE_CADENCE`] old — never one
    /// already in flight. The rising edge into steady state forgets every
    /// wallet's last run, so all of `wallets` are due from then on.
    /// Reporting a wallet consumes nothing: its cadence restarts only when a
    /// run claims it ([`Self::try_begin`]) or finishes ([`Self::finish`]),
    /// so a wallet the host cannot run yet is reported again on the next
    /// poll, on the edge or not.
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
            // A new steady state: every wallet is due until a claim stamps
            // it, so one the host skips on this poll is reported again on
            // the next. A run in flight across the edge stamps its own
            // finish if it went ahead.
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

    /// Claim the wallet for one run at `now`; `false` when a run is already
    /// in flight. The claim restarts the wallet's cadence whether or not the
    /// run goes ahead, so a run its gate refuses is not retried on every
    /// poll — except a refusal for [`TxoReconcileSkip::NotSteadyState`] or
    /// [`TxoReconcileSkip::WalletUnknown`], whose release
    /// ([`TxoReconcileFinish::Deferred`]) leaves the wallet due for the
    /// steady state to come, or for a wallet registered under the id.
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

    /// Release the claim [`Self::try_begin`] took, at `now`, as `outcome`
    /// says the run ended ([`TxoReconcileFinish`]): `NotRun` keeps the
    /// claim's stamp, `Ran` restarts the wallet's cadence from `now`, and
    /// `Deferred` leaves the wallet due. So does `Ran` when the run read its
    /// whole budget, applied its last page, and left the wallet's
    /// checkpoint set: it stopped for the budget, mid-cycle, and the next
    /// poll continues the cycle. A run that stopped on a page it never
    /// applied restarts the cadence: each continuation has applied a page
    /// past the last, so the wallet is never due again for no progress. A
    /// claim whose wallet was forgotten meanwhile records nothing. An
    /// engine guard the run still holds is released.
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

    /// Forget a removed wallet's cadence and checkpoint, so one re-added
    /// under the same id is due at once and starts a new cycle. A run still
    /// in flight keeps the wallet until it finishes, but cannot bring
    /// either back.
    pub fn forget(&mut self, wallet_id: &WalletId) {
        self.last_run.remove(wallet_id);
        self.checkpoints.remove(wallet_id);
        if let Some(claim) = self.in_flight.get_mut(wallet_id) {
            claim.forgotten = true;
        }
    }
}

/// Lock the schedule, recovering from poisoning: every method leaves it
/// consistent at each step, so a panicking holder cannot tear it.
fn lock_schedule(schedule: &Mutex<TxoReconcileSchedule>) -> MutexGuard<'_, TxoReconcileSchedule> {
    schedule.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A claim [`TxoReconciler::begin`] took and has not handed to its caller
/// yet. Dropped while still armed — the gate refused, or the `begin`
/// future was dropped mid-await — it releases the claim as a run that did
/// not go ahead, so no caller is left owing a [`TxoReconciler::finish`]
/// it was never told about. Both the hand-over and the release act on this
/// claim only, by its id: a stray finish that released it while the gate
/// waited may have let another run claim the wallet.
struct ProvisionalClaim<'a> {
    schedule: &'a Mutex<TxoReconcileSchedule>,
    wallet_id: WalletId,
    id: u64,
    armed: bool,
}

impl<'a> ProvisionalClaim<'a> {
    /// Claim `wallet_id`; `None` when a run is already in flight.
    fn take(
        schedule: &'a Mutex<TxoReconcileSchedule>,
        wallet_id: WalletId,
        now: Instant,
    ) -> Option<Self> {
        // Built only once the claim is taken: an armed value dropped on the
        // refusal would release the claim of the run already in flight.
        let mut locked = lock_schedule(schedule);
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

    /// The caller now holds the claim, measured against `tip` and starting
    /// where the wallet's checkpoint says, and releases it with
    /// [`TxoReconciler::finish`].
    fn hand_over(mut self, tip: u32) -> TxoReconcileRun {
        self.armed = false;
        let mut schedule = lock_schedule(self.schedule);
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
}

impl ProvisionalClaim<'_> {
    /// Release the claim, if still armed, as a run that ended as `outcome`
    /// says.
    fn release(&mut self, outcome: TxoReconcileFinish) {
        if !self.armed {
            return;
        }
        self.armed = false;
        let mut schedule = lock_schedule(self.schedule);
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

/// A manager's reconcile schedule together with the state its gates read.
/// Cheap to clone; obtained from [`PlatformWalletManager::txo_reconciler`]
/// so a caller can wait on SPV without borrowing the manager.
#[derive(Clone)]
pub struct TxoReconciler {
    schedule: Arc<Mutex<TxoReconcileSchedule>>,
    spv: Arc<SpvRuntime>,
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallets: Arc<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>>,
    sync_fault: Arc<AtomicBool>,
}

impl TxoReconciler {
    /// The wallets to reconcile now — see [`TxoReconcileSchedule::due_wallets`].
    /// SPV not running counts as not steady, which arms the next rising
    /// edge. Call on every progress poll, running or not.
    pub async fn due_wallets(&self) -> Vec<WalletId> {
        let steady = self.scan_progress().await.is_some_and(|p| p.is_steady());
        // Read after the steady-state read, never before: a restart between
        // the two then pairs the new session with the steady read and costs
        // at most one extra (idempotent) run, where the other order would
        // pair the old session with the new client's steady state and miss
        // its rising edge until the cadence came round.
        let session = self.spv.run_session();
        let wallets: Vec<WalletId> = self.wallets.load().keys().copied().collect();
        lock_schedule(&self.schedule).due_wallets(steady, session, wallets, Instant::now())
    }

    /// Claim `wallet_id` for one run and check that it may start, in order:
    /// no run already in flight, SPV in steady state with a scan tip, no
    /// latched sync fault, and the wallet's scan watermark within
    /// [`TXO_RECONCILE_TIP_MARGIN`] blocks of the tip. The claim keeps that
    /// scan tip: the run's heal verdicts are measured against it
    /// ([`Self::heal_page_held`]), and the host never sees it. Returns
    /// where the run starts ([`TxoReconcileStart`]), from the wallet's
    /// checkpoint, and gives the run [`TXO_RECONCILE_PAGE_BUDGET`]
    /// pages. On `Ok` the claim holds until [`Self::finish`]; a refusal
    /// releases it, and so does dropping this future before it completes.
    /// A refusal keeps the claim's cadence stamp, except
    /// [`TxoReconcileSkip::NotSteadyState`]: SPV left its steady state, so
    /// the wallet is due again once it is back, not a cadence later; and
    /// [`TxoReconcileSkip::WalletUnknown`]: the wallet is not loaded (a
    /// begin racing its removal), so one registered under the id is due at
    /// once, as [`TxoReconcileSchedule::forget`] promises.
    pub async fn begin(&self, wallet_id: &WalletId) -> Result<TxoReconcileRun, TxoReconcileSkip> {
        self.claim_across(wallet_id, self.gate(wallet_id)).await
    }

    /// Claim `wallet_id`, then await `gate` holding the claim provisionally:
    /// it passes to the caller only with `gate`'s `Ok`. `gate` is not
    /// polled before the claim is taken.
    async fn claim_across(
        &self,
        wallet_id: &WalletId,
        gate: impl Future<Output = Result<u32, TxoReconcileSkip>>,
    ) -> Result<TxoReconcileRun, TxoReconcileSkip> {
        let mut claim = ProvisionalClaim::take(&self.schedule, *wallet_id, Instant::now())
            .ok_or(TxoReconcileSkip::AlreadyRunning)?;
        let tip = gate.await.inspect_err(|skip| {
            // Not steady yet, or the wallet is not (or no longer) loaded: no
            // stamp, so the wallet is due as soon as it is steady and loaded.
            // A late begin for a wallet removal forgot would otherwise leave
            // a fresh stamp that a same-id wallet re-added in this steady
            // session inherits. Neither can loop: due_wallets reports
            // nothing while not steady, and lists only loaded wallets, so it
            // never reports an unknown one. Every other refusal keeps the
            // claim's stamp when it drops.
            if matches!(
                skip,
                TxoReconcileSkip::NotSteadyState | TxoReconcileSkip::WalletUnknown
            ) {
                claim.release(TxoReconcileFinish::Deferred);
            }
        })?;
        Ok(claim.hand_over(tip))
    }

    /// [`classify_outpoints`] for the run `wallet_id` holds a claim for
    /// ([`Self::begin`]), answered under a read guard on the wallet manager
    /// that is kept when this returns: it comes back as a
    /// [`TxoReconcileHeldVerdicts`], which the host drops once it has
    /// written the verdicts to its store. [`Self::finish`] releases it too,
    /// and so does the manager's shutdown once SPV has stopped cleanly
    /// (never before, and not at all after a failed stop). Only [`OutpointClass::KnownUncredited`]
    /// marks a row spent, and only a spend in a block the wallet's ChainLock
    /// covers earns it.
    ///
    /// Two things make a verdict safe to write. The host's own fences see
    /// its persistence rounds, not the engine, and the engine can move with
    /// no round at all: dash-spv follows a fork through
    /// `WalletManager::truncate_above` under the write lock, which drops the
    /// spenders above the fork and restores the coins they spent, and the
    /// truncation reaches no persistence round (the wider gap of
    /// truncations no host persists is dashpay/platform#5380). Marking the
    /// row spent for a spender such a fork drops would retire a live coin
    /// for good: no later run looks at a spent row, and the restore stops
    /// handing it back. The write outlives the guard, so the spender must
    /// be one no fork can drop: `truncate_above` refuses to go below the
    /// wallet's ChainLock, and a verdict names only a spender at or below
    /// it. The guard keeps the engine still between the read and the
    /// write, so the store never records a verdict the engine has already
    /// moved past.
    ///
    /// The guard is held for one page's apply, so it must not wait on
    /// anything slow; see the module's lock order for what a host may do
    /// while holding it. A run holds one guard at a time: the host drops a
    /// page's before it asks about the next, and one it failed to drop is
    /// released here before this waits.
    ///
    /// Each call is one page of the run's budget, an empty one too: the
    /// host classifies every store page it reads, so the page can be
    /// reported applied ([`Self::classify_page_applied`]). A run that has
    /// used its budget gets [`TxoReconcileRead::BudgetSpent`] and reads
    /// nothing.
    ///
    /// `None` — nothing classified, nothing held — when the wallet holds no
    /// run claim, or its claim was released while this waited (a new claim
    /// taken meanwhile does not get this guard).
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

    /// [`txo_heal_page`] for the run `wallet_id` holds a claim for, held as
    /// [`Self::classify_held`] holds its verdicts: the host drops the
    /// [`TxoReconcileHeldVerdicts`] once it has written the page's eligible
    /// rows. A fork that truncates the engine between the read and the
    /// write would otherwise leave the store holding, unspent, a coin the
    /// engine no longer owns — the classify pass answers `Unknown` for it
    /// and leaves it, and the next launch restores it as spendable. The
    /// same lock order and one-guard-per-run rule apply.
    ///
    /// Confirmations are counted to [`txo_heal_reference_height`] for the
    /// claim's tip, read under the page's own guard, so each page is
    /// measured against the engine it was read from. The host passes no
    /// height, and no cursor either: the page starts where the run's last
    /// applied heal page ended ([`Self::heal_page_applied`]), or where the
    /// wallet's checkpoint left an earlier run. A page read again before it
    /// is reported applied is the same page. Each call is one page of the
    /// run's budget; a run that has used it gets
    /// [`TxoReconcileRead::BudgetSpent`]. The page's `bool` is whether
    /// another heal page follows; it is false on an empty page.
    ///
    /// `None` — nothing read, nothing held — when the wallet holds no run
    /// claim, or its claim was released while this waited.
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

    /// The host has applied the heal page it last read: the run's next heal
    /// page starts after it, and so does the wallet's next run if this one
    /// stops here. After the last heal page the wallet's next run starts
    /// at the classify pass. Returns whether the run may read another
    /// page: it has a claim and budget left.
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

    /// The host has applied the store page it last classified: the
    /// wallet's next run starts after `next_after`, the host's cursor past
    /// that page, or, when `next_after` is `None` because that was the
    /// store's last page, with a new cycle. A cursor longer than
    /// [`TXO_RECONCILE_STORE_CURSOR_MAX`] is not kept. Returns whether the
    /// run may read another page.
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

    /// The body of the two `*_page_applied` calls: `advance` turns the
    /// claim's pending page into a [`CheckpointMove`] for the wallet.
    fn page_applied(
        &self,
        wallet_id: &WalletId,
        advance: impl FnOnce(&mut ReconcileClaim) -> CheckpointMove,
    ) -> bool {
        let mut schedule = lock_schedule(&self.schedule);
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

    /// Answer `read` under a read guard on the wallet manager that is kept
    /// when this returns, attached to `wallet_id`'s run claim — the body of
    /// [`Self::classify_held`] and [`Self::heal_page_held`]. `read` gets
    /// the claim's [`RunView`] and names the page it read, which the claim
    /// keeps until the host reports it applied. A guard the run still holds
    /// is released before this waits for the new one. The page is taken
    /// from the run's budget before the wait.
    async fn hold_engine<T>(
        &self,
        wallet_id: &WalletId,
        read: impl FnOnce(&WalletManager<PlatformWalletInfo>, &RunView) -> (T, PendingPage),
    ) -> Option<TxoReconcileRead<T>> {
        let (claim_id, run) = {
            let mut schedule = lock_schedule(&self.schedule);
            let claim = schedule.in_flight.get_mut(wallet_id)?;
            if let Some(previous) = claim.held.take() {
                release_slot(&previous);
            }
            if claim.pages_left == 0 {
                return Some(TxoReconcileRead::BudgetSpent);
            }
            claim.pages_left -= 1;
            let run = RunView {
                tip: claim.tip,
                heal_after: claim.heal_after,
            };
            (claim.id, run)
        };
        let engine = Arc::clone(&self.wallet_manager).read_owned().await;
        let (answer, pending) = read(&engine, &run);
        let held = TxoReconcileHeldVerdicts {
            slot: Arc::new(Mutex::new(Some(engine))),
        };
        let mut schedule = lock_schedule(&self.schedule);
        let claim = schedule
            .in_flight
            .get_mut(wallet_id)
            .filter(|claim| claim.id == claim_id)?;
        claim.held = Some(Arc::clone(&held.slot));
        claim.pending = Some(pending);
        Some(TxoReconcileRead::Page(answer, held))
    }

    /// Claim `wallet_id` as a [`Self::begin`] whose gate measured `tip`
    /// would, with no gate: for tests that need a run without a steady SPV
    /// client.
    #[cfg(any(test, feature = "test-utils"))]
    pub fn claim_without_gate(&self, wallet_id: &WalletId, tip: u32) -> Option<TxoReconcileRun> {
        ProvisionalClaim::take(&self.schedule, *wallet_id, Instant::now())
            .map(|claim| claim.hand_over(tip))
    }

    /// Release the claim [`Self::begin`] granted, and the engine guard it
    /// may still hold. `outcome` is how the run ended, which says when the
    /// wallet is due again ([`TxoReconcileFinish`]): a run that went ahead
    /// restarts its cadence from now, unless it used its budget mid-cycle
    /// or its store deferred it, which leave the wallet due on the next
    /// poll.
    pub fn finish(&self, wallet_id: &WalletId, outcome: TxoReconcileFinish) {
        lock_schedule(&self.schedule).finish(wallet_id, outcome, Instant::now());
    }

    async fn gate(&self, wallet_id: &WalletId) -> Result<u32, TxoReconcileSkip> {
        let tip = txo_reconcile_scan_gate(
            self.scan_progress().await,
            self.sync_fault.load(Ordering::Relaxed),
        )?;
        let synced_height = {
            let wm = self.wallet_manager.read().await;
            wm.get_wallet_info(wallet_id)
                .map(|info| info.synced_height())
        };
        txo_reconcile_wallet_gate(synced_height, tip)?;
        Ok(tip)
    }

    /// The client's progress, or `None` when it is not running.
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

    /// Drop a removed wallet's reconcile cadence. A run still applying
    /// keeps its engine guard: the removal waits for that one page.
    pub(super) fn forget_txo_reconcile(&self, wallet_id: &WalletId) {
        lock_schedule(&self.txo_reconcile_schedule).forget(wallet_id);
    }

    /// Stop SPV, then release every engine guard a reconcile run still
    /// holds — only if the stop succeeded. Returns the stop's outcome.
    ///
    /// See [`release_txo_holds_after_stop`] for why the order matters.
    pub(super) async fn stop_spv_then_release_txo_reconcile_holds(
        &self,
    ) -> Result<(), PlatformWalletError> {
        release_txo_holds_after_stop(&self.txo_reconcile_schedule, self.spv_manager.stop()).await
    }
}

/// Run `stop_event_source` (the SPV stop), then, only once it has returned
/// `Ok`, release every engine guard a reconcile run in `schedule` still
/// holds. Returns the stop's outcome.
///
/// The guard of a held page is what keeps a fork out of the engine while the
/// host writes that page; the host may still be writing it when teardown
/// starts (its store step passed its stop check before shutdown began). So a
/// guard is never revoked while anything that can apply a fork — SPV, the
/// only writer that truncates the engine — may still run:
///
/// - **Before the stop**, nothing is released. An SPV writer that queues
///   behind a held guard waits for the host to finish its write and drop
///   the guard; the stop's own deadline bounds that wait, so a stalled host
///   becomes a non-clean stop, not a hang.
/// - **After an `Ok` stop**, SPV's run loop and its fork recovery have been
///   joined, so no fork can land under a released guard. A guard released
///   here is one the host failed to drop, and must not hold the teardown's
///   later writers off.
/// - **After a failed or timed-out stop**, nothing is released: SPV work is
///   still live and could apply a fork the moment the guard went. The slot
///   is shared with the host's [`TxoReconcileHeldVerdicts`], so the guard
///   lives until the host drops that (or forever, if it leaked it). That
///   fails closed; the stop's error already makes the shutdown non-clean,
///   and a later shutdown whose stop succeeds releases it.
pub(super) async fn release_txo_holds_after_stop<E>(
    schedule: &Mutex<TxoReconcileSchedule>,
    stop_event_source: impl Future<Output = Result<(), E>>,
) -> Result<(), E> {
    stop_event_source.await?;
    let schedule = lock_schedule(schedule);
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
mod tests;
