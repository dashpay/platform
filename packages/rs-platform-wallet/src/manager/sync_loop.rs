//! The lifecycle the periodic sync coordinators share.

use std::future::Future;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use dash_async::{StartOutcome, ThreadRegistry, WorkerConfig};
use tokio::sync::Notify;

use crate::manager::{
    coordinator_worker_config, drain_pass, QuiesceGate, QuiesceGuard, SyncSlotGuard, WalletWorker,
    LATCHED_RETRY_INTERVAL,
};
#[cfg(feature = "shielded")]
use crate::manager::{drain_pass_with, DrainTimeout};

macro_rules! sync_controls {
    () => {
        /// Set the polling interval. Clamped to a minimum of 1s.
        ///
        /// The running loop picks this up on its next sleep.
        pub fn set_interval(&self, interval: Duration) {
            self.sync.set_interval(interval);
        }

        /// Current polling interval.
        pub fn interval(&self) -> Duration {
            self.sync.interval()
        }

        /// Whether the background loop is currently running.
        pub fn is_running(&self) -> bool {
            self.sync.is_running()
        }

        /// Whether a sync pass is in flight right now.
        pub fn is_syncing(&self) -> bool {
            self.sync.is_syncing()
        }

        /// Unix seconds of the last completed pass, or `None` if no pass
        /// has ever completed.
        pub fn last_sync_unix_seconds(&self) -> Option<u64> {
            self.sync.last_sync_unix_seconds()
        }

        /// Cancel the background loop **and wait for any in-flight sync pass to fully drain** before
        /// returning — a real quiescence barrier, unlike cancel-only [`stop`](Self::stop).
        #[must_use = "a false return means the pass did NOT drain; the caller must fail closed"]
        pub async fn quiesce(&self) -> bool {
            self.quiesce_within(COORDINATOR_DRAIN_BUDGET).await
        }

        pub(crate) async fn quiesce_within(&self, budget: Duration) -> bool {
            self.quiesce_held_within(budget).await.is_some()
        }

        #[cfg(test)]
        pub(crate) fn wedge_sync_slot_for_test(&self) -> bool {
            self.sync.wedge_slot_for_test()
        }

        #[cfg(test)]
        pub(crate) fn release_sync_slot_for_test(&self) {
            self.sync.release_slot_for_test();
        }

        #[cfg(test)]
        pub(crate) fn sync_admission_closed(&self) -> bool {
            self.sync.admission_closed()
        }
    };
}
pub(super) use sync_controls;

pub(crate) const STREAMED_SYNC_INTERVAL: Duration = Duration::from_secs(120);

pub(crate) const STREAM_FOLLOW_UP_DELAY: Duration = Duration::from_secs(5);

const PASSES_PER_WAKE: u8 = 2;

/// What a state transition stream tells a coordinator's loop: run a pass now, and whether the
/// stream covers what the coordinator syncs, which slows its timer to [`STREAMED_SYNC_INTERVAL`].
#[derive(Default)]
pub(crate) struct StreamTrigger {
    wake: Notify,
    streamed: AtomicBool,
    on_loop_start: OnceLock<Box<dyn Fn() + Send + Sync>>,
}

impl StreamTrigger {
    pub(crate) fn wake(&self) {
        self.wake.notify_one();
    }

    pub(crate) fn set_streamed(&self, streamed: bool) -> bool {
        self.streamed.swap(streamed, Ordering::AcqRel)
    }

    pub(crate) fn is_streamed(&self) -> bool {
        self.streamed.load(Ordering::Acquire)
    }

    pub(crate) fn on_loop_start(&self, hook: impl Fn() + Send + Sync + 'static) {
        let _ = self.on_loop_start.set(Box::new(hook));
    }

    fn loop_started(&self) {
        if let Some(hook) = self.on_loop_start.get() {
            hook();
        }
    }
}

/// Loop, admission and drain state of one sync coordinator.
pub(crate) struct SyncLoop {
    worker: WalletWorker,
    registry: Arc<ThreadRegistry<WalletWorker>>,
    interval_secs: AtomicU64,
    is_syncing: AtomicBool,
    gate: QuiesceGate,
    /// Unix seconds of the last completed pass. `0` = never.
    last_sync_unix: AtomicU64,
    trigger: StreamTrigger,
    sweeps: AtomicU64,
}

/// Outcome of asking to run a pass.
#[must_use = "check admission and hold the permit until the pass and its callbacks finish"]
pub(crate) enum Admission<'a> {
    /// The pass may run; it holds the slot until the permit drops.
    Admitted(PassPermit<'a>),
    /// Another pass holds the slot.
    Busy,
    /// The slot was free but the gate is closed (a drain in flight, a held guard, a latched timeout
    /// or the seal). The slot has been released again.
    Closed,
}

/// Holds a coordinator's `is_syncing` slot for one pass and releases it on drop, **including panic
/// unwind out of the pass body**. Declare it where the pass starts: it must outlive the
/// completion-event dispatch, so a drain waiting on the slot also waits out the host callback.
pub(crate) struct PassPermit<'a> {
    _slot: SyncSlotGuard<'a>,
}

impl SyncLoop {
    pub(crate) fn new(
        worker: WalletWorker,
        registry: Arc<ThreadRegistry<WalletWorker>>,
        default_interval_secs: u64,
    ) -> Self {
        Self {
            worker,
            registry,
            interval_secs: AtomicU64::new(default_interval_secs),
            is_syncing: AtomicBool::new(false),
            gate: QuiesceGate::default(),
            last_sync_unix: AtomicU64::new(0),
            trigger: StreamTrigger::default(),
            sweeps: AtomicU64::new(0),
        }
    }

    pub(crate) fn trigger(&self) -> &StreamTrigger {
        &self.trigger
    }

    pub(crate) fn pace(&self) -> Duration {
        let interval = self.interval();
        if self.trigger.is_streamed() {
            interval.max(STREAMED_SYNC_INTERVAL)
        } else {
            interval
        }
    }

    pub(crate) fn set_interval(&self, interval: Duration) {
        let secs = interval.as_secs().max(1);
        self.interval_secs.store(secs, Ordering::Release);
    }

    pub(crate) fn interval(&self) -> Duration {
        Duration::from_secs(self.interval_secs.load(Ordering::Acquire))
    }

    pub(crate) fn is_running(&self) -> bool {
        self.registry.is_running(self.worker)
    }

    pub(crate) fn is_syncing(&self) -> bool {
        self.is_syncing.load(Ordering::Acquire)
    }

    pub(crate) fn last_sync_unix_seconds(&self) -> Option<u64> {
        match self.last_sync_unix.load(Ordering::Acquire) {
            0 => None,
            n => Some(n),
        }
    }

    pub(crate) fn cancel_loop(&self) {
        self.registry.cancel(self.worker);
    }

    pub(crate) fn admit(&self) -> Admission<'_> {
        let mut gate = self.gate.lock();
        if self
            .is_syncing
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Admission::Busy;
        }
        let slot = SyncSlotGuard(&self.is_syncing);

        gate.latched = false;
        if gate.should_close() {
            return Admission::Closed;
        }
        Admission::Admitted(PassPermit { _slot: slot })
    }

    pub(crate) fn admit_sweep(&self) -> Admission<'_> {
        let admission = self.admit();
        if matches!(admission, Admission::Admitted(_)) {
            self.sweeps.fetch_add(1, Ordering::AcqRel);
        }
        admission
    }

    pub(crate) fn admission_closed(&self) -> bool {
        self.gate.is_closed()
    }

    pub(crate) fn latch_admission_closed(&self) {
        self.gate.latch_closed();
    }

    pub(crate) fn seal_admission(&self) {
        self.gate.seal();
    }

    pub(crate) fn record_completed(&self, unix: u64) {
        self.last_sync_unix.store(unix, Ordering::Release);
    }

    pub(crate) fn unix_now() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }

    pub(crate) async fn drain(
        &self,
        stop: impl FnOnce(),
        budget: Duration,
    ) -> Option<QuiesceGuard<'_>> {
        drain_pass(&self.gate, &self.is_syncing, stop, budget).await
    }

    /// Drain for a mutation that leaves the store intact on timeout.
    #[cfg(feature = "shielded")]
    pub(crate) async fn drain_releasing(
        &self,
        stop: impl FnOnce(),
        budget: Duration,
    ) -> Option<QuiesceGuard<'_>> {
        drain_pass_with(
            &self.gate,
            &self.is_syncing,
            stop,
            budget,
            DrainTimeout::Release,
        )
        .await
    }

    /// Refresh a drained latch, then check for a live latch or terminal seal.
    #[cfg(feature = "shielded")]
    pub(crate) fn admission_stuck_closed(&self) -> bool {
        self.gate.clear_latch_if_drained(&self.is_syncing);
        self.gate.is_stuck_closed()
    }

    /// [`drain`](Self::drain) that **seals** the gate: admission never reopens on this coordinator
    /// instance. Returns whether the pass drained.
    pub(crate) async fn drain_sealed(&self, stop: impl FnOnce(), budget: Duration) -> bool {
        self.seal_admission();
        self.drain(stop, budget).await.is_some()
    }

    #[cfg(test)]
    pub(crate) fn wedge_slot_for_test(&self) -> bool {
        self.is_syncing
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    #[cfg(test)]
    pub(crate) fn release_slot_for_test(&self) {
        self.is_syncing.store(false, Ordering::Release);
    }
}

/// A coordinator whose background loop [`start_sync_loop`] can run.
pub(crate) trait SyncCoordinator: Send + Sync + 'static {
    /// The loop state this coordinator embeds.
    fn sync_loop(&self) -> &SyncLoop;

    /// One pass at the background cadence; its result is discarded. The
    /// future is polled on the loop thread, so it need not be `Send`.
    fn background_pass(&self) -> impl Future<Output = ()>;
}

/// Start `this` coordinator's background loop. Idempotent — a no-op if the
/// loop is already running, or if teardown has begun; the returned
/// [`StartOutcome`] says which.
pub(crate) fn start_sync_loop<C: SyncCoordinator>(
    this: Arc<C>,
    stack_size: Option<NonZeroUsize>,
    label: &'static str,
) -> StartOutcome {
    let handle = tokio::runtime::Handle::current();
    let started = Arc::clone(&this);
    let sync = this.sync_loop();
    let registry = Arc::clone(&sync.registry);
    let worker = sync.worker;
    let cfg = WorkerConfig {
        stack_size,
        ..coordinator_worker_config()
    };
    if !sync.gate.clear_latch_if_drained(&sync.is_syncing) {
        tracing::debug!(
            "{label} sync loop started behind a wedged pass; passes resume once it drains"
        );
    }
    let outcome = registry.start_thread(worker, cfg, move |cancel| {
        handle.block_on(async move {
            let sync = this.sync_loop();
            let mut owed: u8 = 0;
            loop {
                if cancel.is_cancelled() {
                    break;
                }

                let swept = sync.sweeps.load(Ordering::Acquire);
                this.background_pass().await;
                if sync.sweeps.load(Ordering::Acquire) != swept {
                    owed = owed.saturating_sub(1);
                }

                let latch_clear = sync.gate.clear_latch_if_drained(&sync.is_syncing);
                let interval = if !latch_clear {
                    sync.interval().min(LATCHED_RETRY_INTERVAL)
                } else if owed > 0 {
                    sync.interval().min(STREAM_FOLLOW_UP_DELAY)
                } else {
                    sync.pace()
                };
                tokio::select! {
                    _ = tokio::time::sleep(interval) => {}
                    _ = sync.trigger.wake.notified() => owed = PASSES_PER_WAKE,
                    _ = cancel.cancelled() => break,
                }
            }
        });
    });
    started.sync_loop().trigger.loop_started();
    outcome
}

#[cfg(test)]
mod tests;
