use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use dash_async::{ThreadRegistry, WorkerConfig, DEFAULT_JOIN_BUDGET};

use super::WalletWorker;

/// How often a running sync loop re-checks a latched gate while the pass
/// a timed-out drain gave up on still holds `is_syncing`. The loop cannot
/// run a pass behind that one anyway, so instead of sleeping its normal
/// interval (up to 60 s) it polls the slot at this cadence and resumes
/// within about a second of the wedged pass draining.
const LATCHED_RETRY_INTERVAL: Duration = Duration::from_secs(1);

pub(super) enum AdmissionError {
    Busy,
    Closed,
}

pub(super) struct SyncControl {
    registry: Arc<ThreadRegistry<WalletWorker>>,
    worker: WalletWorker,
    interval_secs: AtomicU64,
    last_sync_unix: AtomicU64,
    pub(super) is_syncing: AtomicBool,
    pub(super) quiescing: QuiesceGate,
}

impl SyncControl {
    pub(super) fn new(
        registry: Arc<ThreadRegistry<WalletWorker>>,
        worker: WalletWorker,
        interval_secs: u64,
    ) -> Self {
        Self {
            registry,
            worker,
            interval_secs: AtomicU64::new(interval_secs),
            last_sync_unix: AtomicU64::new(0),
            is_syncing: AtomicBool::new(false),
            quiescing: QuiesceGate::default(),
        }
    }

    pub(super) fn set_interval(&self, interval: Duration) {
        self.interval_secs
            .store(interval.as_secs().max(1), Ordering::Release);
    }

    pub(super) fn interval(&self) -> Duration {
        Duration::from_secs(self.interval_secs.load(Ordering::Acquire))
    }

    pub(super) fn is_running(&self) -> bool {
        self.registry.is_running(self.worker)
    }

    pub(super) fn is_syncing(&self) -> bool {
        self.is_syncing.load(Ordering::Acquire)
    }

    pub(super) fn last_sync(&self) -> Option<u64> {
        match self.last_sync_unix.load(Ordering::Acquire) {
            0 => None,
            timestamp => Some(timestamp),
        }
    }

    pub(super) fn complete(&self, timestamp: u64) -> u64 {
        let completed = if timestamp == 0 {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs()
        } else {
            timestamp
        };
        self.last_sync_unix.store(completed, Ordering::Release);
        completed
    }

    pub(super) fn enter(&self) -> Result<SyncSlotGuard<'_>, AdmissionError> {
        let mut gate = self.quiescing.lock();
        self.is_syncing
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| AdmissionError::Busy)?;
        let slot = SyncSlotGuard(&self.is_syncing);
        gate.latched = false;
        if gate.should_close() {
            return Err(AdmissionError::Closed);
        }
        Ok(slot)
    }

    pub(super) fn start<Manager: Send + Sync + 'static>(
        manager: Arc<Manager>,
        control: fn(&Manager) -> &Self,
        pass: impl AsyncFn(&Manager) + Send + 'static,
    ) {
        let handle = tokio::runtime::Handle::current();
        let state = control(&manager);
        let config = WorkerConfig {
            join_budget: DEFAULT_JOIN_BUDGET,
            stack_size: match state.worker {
                WalletWorker::DashPaySync | WalletWorker::DpnsSync => {
                    NonZeroUsize::new(8 * 1024 * 1024)
                }
                _ => None,
            },
        };
        if !state.quiescing.reopen_if_drained(&state.is_syncing) {
            tracing::debug!(worker = ?state.worker, "sync loop waiting for a prior pass to drain");
        }
        let registry = Arc::clone(&state.registry);
        registry.start_thread(state.worker, config, move |cancel| {
            handle.block_on(async move {
                let state = control(&manager);
                while !cancel.is_cancelled() {
                    pass(&manager).await;
                    let open = state.quiescing.reopen_if_drained(&state.is_syncing);
                    let delay = if open {
                        state.interval()
                    } else {
                        state.interval().min(LATCHED_RETRY_INTERVAL)
                    };
                    tokio::select! {
                        _ = tokio::time::sleep(delay) => {}
                        _ = cancel.cancelled() => break,
                    }
                }
            });
        });
    }

    pub(super) fn stop(&self) {
        self.registry.cancel(self.worker);
    }

    pub(super) async fn drain(
        &self,
        stop: impl FnOnce(),
        budget: Duration,
    ) -> Option<QuiesceGuard<'_>> {
        drain_pass(&self.quiescing, &self.is_syncing, stop, budget).await
    }
}

/// RAII holder for a coordinator's `is_syncing` slot: clears the flag on
/// drop, **including panic unwind out of a pass body**. Every pass must
/// hold one of these instead of storing `false` manually — a panicking
/// pass that leaves `is_syncing` latched would wedge `quiesce()`'s drain
/// until its budget lapses on every subsequent teardown.
pub(super) struct SyncSlotGuard<'a>(pub(super) &'a AtomicBool);

impl Drop for SyncSlotGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Sync-pass admission gate shared by all coordinators.
///
/// Admission and taking a drain hold use the same lock. Either the pass
/// has claimed the slot before the drain checks it, or the pass sees the
/// hold and cannot start. The lock never spans a callback or an await.
///
/// Four independent reasons close it, deliberately kept apart:
/// - an active drain ([`drain_pass`]) counts as a holder from entry,
/// - a live [`QuiesceGuard`] holder — a caller that drained and is still
///   mutating; the gate reopens when the last hold drops,
/// - the latch — a drain that timed out leaves the gate stuck closed with
///   no holder, so the wedged pass cannot be followed by a fresh one; the
///   next *successful* drain clears it, as does a loop (re)start once the
///   wedged pass has released `is_syncing`
///   ([`reopen_if_drained`](Self::reopen_if_drained)),
/// - [`seal`](Self::seal) — terminal, set by
///   [`shutdown`](super::PlatformWalletManager::shutdown); never reopens, so a
///   direct `sync_now` that was already dispatched on a host thread
///   cannot start a fresh pass after the drain concluded and the FFI
///   freed the callback context.
#[derive(Default)]
pub(super) struct QuiesceGate(Mutex<GateBookkeeping>);

#[derive(Default)]
struct GateBookkeeping {
    /// Live [`QuiesceGuard`]s — including every drain still in flight,
    /// which takes its hold at [`drain_pass`] entry rather than after its
    /// final `is_syncing` observation. The early hold is load-bearing:
    /// were a drain not counted until it finished, a concurrent holder's
    /// drop could reopen the gate in the window between the drain's last
    /// `is_syncing` load and its own hold, letting a direct sync claim
    /// the slot and pass the gate check — and the drain would then return
    /// "success" to a caller about to wipe state under that live pass.
    holds: usize,
    /// A drain timed out with the pass still holding `is_syncing`; keeps
    /// the gate closed with no holder until a later drain succeeds.
    latched: bool,
    /// Terminal close. Wins over everything.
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

    /// Whether new sync passes are currently barred.
    pub(super) fn is_closed(&self) -> bool {
        self.lock().should_close()
    }

    /// Take a hold, closing the gate. Called at [`drain_pass`] entry (the
    /// drain itself is a holder) — there is no close-without-hold except
    /// the timeout latch and the seal.
    pub(super) fn hold(&self) -> QuiesceGuard<'_> {
        self.lock().holds += 1;
        QuiesceGuard(self)
    }

    /// A drain observed the pass fully drained while holding the gate:
    /// clear any latch left by a previously timed-out drain. The caller
    /// still holds its guard, so the gate stays closed until that drops.
    fn drain_succeeded(&self) {
        self.lock().latched = false;
    }

    /// A drain gave up with the pass still holding `is_syncing`: latch the
    /// gate closed so dropping the drain's own hold cannot reopen it.
    pub(super) fn latch_closed(&self) {
        self.lock().latched = true;
    }

    /// Clear the timeout latch if the pass it guarded has since drained.
    ///
    /// The loop checks on restart and when choosing the next delay.
    /// Manual admission clears the same latch only after winning the slot.
    /// A hold or seal still wins. Returns `true` when no latch remains.
    pub(super) fn reopen_if_drained(&self, is_syncing: &AtomicBool) -> bool {
        let mut state = self.lock();
        if !is_syncing.load(Ordering::Acquire) {
            state.latched = false;
        }
        !state.latched
    }

    /// Drop a hold, reopening the gate only if nothing else closes it.
    fn release(&self) {
        self.lock().holds -= 1;
    }

    /// Close the gate permanently. Used by manager shutdown, after which
    /// no pass may ever start again on this manager instance.
    pub(super) fn seal(&self) {
        self.lock().sealed = true;
    }
}

/// RAII hold on a closed [`QuiesceGate`]: keeps new passes barred for as
/// long as the holder is mutating state a pass would touch, and reopens
/// the gate on drop — including `?` early-return and panic unwind.
///
/// Without this, `quiesce()` reopened the gate the instant it returned, so
/// `clear_shielded` / `reset_platform_address_sync_state` ran their wipe
/// with admission already re-opened: a direct `sync_now` on a host thread
/// could snapshot pre-wipe state and re-persist it right after the wipe.
#[must_use = "dropping the guard immediately reopens sync admission, which defeats the barrier"]
pub(crate) struct QuiesceGuard<'a>(&'a QuiesceGate);

impl Drop for QuiesceGuard<'_> {
    fn drop(&mut self) {
        self.0.release();
    }
}

/// Shared drain body behind every coordinator's `quiesce*` family: take a
/// hold on the gate so no new pass can start, cancel the loop, then wait
/// for the in-flight pass (if any) to release `is_syncing`.
///
/// `is_syncing` is held across a pass's persister / host-callback fan-out,
/// so its falling edge *with the gate closed* is a sound "fully drained,
/// nothing more will fire" signal. The hold is taken at ENTRY — before the
/// first `is_syncing` observation — so the gate is closed continuously
/// from here to the returned guard's drop, and no concurrent holder's
/// release can open an admission window mid-drain (the race a
/// close-then-hold-at-the-end sequence has).
///
/// Returns a [`QuiesceGuard`] that keeps the gate closed until it drops.
/// Returns `None` when the pass was still holding `is_syncing` at the
/// deadline; the gate is latched closed on that path (the wedged pass
/// must not be followed by a fresh one — a later successful drain clears
/// the latch) and the caller must fail closed.
pub(super) async fn drain_pass<'a>(
    gate: &'a QuiesceGate,
    is_syncing: &AtomicBool,
    stop: impl FnOnce(),
    budget: Duration,
) -> Option<QuiesceGuard<'a>> {
    let guard = gate.hold();
    stop();
    let deadline = tokio::time::Instant::now() + budget;
    while is_syncing.load(Ordering::Acquire) {
        if tokio::time::Instant::now() >= deadline {
            // Latch BEFORE the guard drops so there is no instant in
            // which the gate is open on the timeout path.
            gate.latch_closed();
            drop(guard);
            return None;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    gate.drain_succeeded();
    Some(guard)
}

macro_rules! sync_api {
    ($($arg:expr),*) => {
        /// Set the polling interval in whole seconds (minimum one). Takes effect on the next sleep.
        pub fn set_interval(&self, interval: Duration) {
            self.control.set_interval(interval);
        }

        /// Current polling interval.
        pub fn interval(&self) -> Duration {
            self.control.interval()
        }

        /// Whether the background loop is currently running.
        pub fn is_running(&self) -> bool {
            self.control.is_running()
        }

        /// Whether a manual or periodic pass is in flight.
        pub fn is_syncing(&self) -> bool {
            self.control.is_syncing()
        }

        /// Unix seconds of the last completed pass, or `None` before the first completion.
        pub fn last_sync_unix_seconds(&self) -> Option<u64> {
            self.control.last_sync()
        }

        /// Start the dedicated thread for non-Send sync futures. The first pass runs immediately.
        /// Idempotent while running. On restart the registry may briefly block reaping the old
        /// thread, so call from the host thread with the Tokio runtime entered.
        pub fn start(self: Arc<Self>) {
            SyncControl::start(self, |manager| &manager.control, async |manager| {
                manager.sync_now($($arg),*).await;
            });
        }

        /// Stop the loop and wait for the current pass, including persistence and callbacks.
        /// Returns false on timeout. Admission stays closed until the wedged pass drains.
        #[must_use = "a false return means the pass did NOT drain; the caller must fail closed"]
        pub async fn quiesce(&self) -> bool {
            self.quiesce_within(COORDINATOR_DRAIN_BUDGET).await
        }

        pub(crate) async fn quiesce_within(&self, budget: Duration) -> bool {
            self.quiesce_held_within(budget).await.is_some()
        }

        pub(crate) async fn quiesce_sealed_within(&self, budget: Duration) -> bool {
            let guard = self.quiesce_held_within(budget).await;
            self.control.quiescing.seal();
            guard.is_some()
        }
    };
}

pub(super) use sync_api;
