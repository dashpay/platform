use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use dash_async::{ThreadRegistry, WorkerConfig, DEFAULT_JOIN_BUDGET};

use super::WalletWorker;

const LATCHED_RETRY_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Debug)]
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

/// RAII holder for a coordinator's `is_syncing` slot: clears the flag on drop, **including panic
/// unwind out of a pass body**. Every pass must hold one of these instead of storing `false`
/// manually — a panicking pass that leaves `is_syncing` latched would wedge `quiesce()`'s drain
/// until its budget lapses on every subsequent teardown.
pub(super) struct SyncSlotGuard<'a>(pub(super) &'a AtomicBool);

impl Drop for SyncSlotGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Admission and the start of a drain serialize on the same mutex. A pass that
/// claims the slot can clear a timeout latch, but never a live hold or a seal.
#[derive(Default)]
pub(super) struct QuiesceGate(Mutex<GateBookkeeping>);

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

    pub(super) fn is_closed(&self) -> bool {
        self.lock().should_close()
    }

    pub(super) fn hold(&self) -> QuiesceGuard<'_> {
        self.lock().holds += 1;
        QuiesceGuard(self)
    }

    fn drain_succeeded(&self) {
        self.lock().latched = false;
    }

    pub(super) fn latch_closed(&self) {
        self.lock().latched = true;
    }

    pub(super) fn reopen_if_drained(&self, is_syncing: &AtomicBool) -> bool {
        let mut state = self.lock();
        if !is_syncing.load(Ordering::Acquire) {
            state.latched = false;
        }
        !state.latched
    }

    fn release(&self) {
        self.lock().holds -= 1;
    }

    pub(super) fn seal(&self) {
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
        /// Set the delay between passes, clamped to at least one second. Takes effect at the next sleep.
        pub fn set_interval(&self, interval: Duration) {
            self.control.set_interval(interval);
        }

        /// Current polling interval.
        pub fn interval(&self) -> Duration {
            self.control.interval()
        }

        /// Whether the periodic worker is running.
        pub fn is_running(&self) -> bool {
            self.control.is_running()
        }

        /// Whether a periodic or manual pass holds the sync slot.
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

        /// Stop the worker and wait for the active pass, including persistence callbacks.
        /// A timeout returns `false`: do not tear down host state, even if the loop has stopped.
        /// Once the old pass finishes, a later start or manual pass can resume syncing.
        /// This is a drain, not a permanent shutdown or a guard against subsequent callers.
        #[must_use = "a false return means the pass did NOT drain; the caller must fail closed"]
        pub async fn quiesce(&self) -> bool {
            self.quiesce_within(COORDINATOR_DRAIN_BUDGET).await
        }

        pub(crate) async fn quiesce_within(&self, budget: Duration) -> bool {
            self.quiesce_held_within(budget).await.is_some()
        }

        pub(crate) async fn quiesce_sealed_within(&self, budget: Duration) -> bool {
            self.control.quiescing.seal();
            self.quiesce_within(budget).await
        }
    };
}

pub(super) use sync_api;
