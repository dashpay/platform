//! The lifecycle the periodic sync coordinators share.
//!
//! Every coordinator runs the same loop on a registry-owned OS thread,
//! admits a pass the same way (claim the `is_syncing` slot, then honor the
//! [`QuiesceGate`]) and drains it the same way. [`SyncLoop`] holds that
//! state and those steps; a coordinator embeds one and keeps what is its
//! own — the pass body, its result type, its completion event and, for the
//! shielded coordinator, its pass-cancellation token.
//!
//! The gate, the slot guard and the drain themselves ([`QuiesceGate`],
//! [`SyncSlotGuard`], [`drain_pass`]) live in the parent module.

use std::future::Future;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use dash_async::{ThreadRegistry, WorkerConfig};
use futures::FutureExt;
use tokio::sync::Notify;
use tokio::time::Instant;

use crate::manager::{
    coordinator_worker_config, drain_pass, QuiesceGate, QuiesceGuard, SyncSlotGuard, WalletWorker,
    LATCHED_RETRY_INTERVAL,
};

/// Loop, admission and drain state of one sync coordinator.
pub(crate) struct SyncLoop {
    /// Registry key of this coordinator's loop thread.
    worker: WalletWorker,
    /// Shared registry that owns the loop's lifecycle: it spawns the OS
    /// thread, owns its cancellation token, and joins it at shutdown. A
    /// generation-guarded slot handles a `stop()` + quick `start()`
    /// without a stale loop clobbering the new one.
    registry: Arc<ThreadRegistry<WalletWorker>>,
    interval_secs: AtomicU64,
    is_syncing: AtomicBool,
    /// Gates new passes while a drain waits out an in-flight one, while a
    /// [`QuiesceGuard`] holder mutates state, and terminally once shutdown
    /// seals it. A pass bails (after taking the `is_syncing` slot) when it
    /// is closed, so once a drain observes `is_syncing == false` no
    /// further pass can start.
    gate: QuiesceGate,
    /// Unix seconds of the last completed pass. `0` = never.
    last_sync_unix: AtomicU64,
    /// Asks the running loop for a pass ahead of its interval — see
    /// [`wake`](Self::wake). Holds at most one request, so wakes that
    /// arrive while a pass runs fold into a single further pass.
    wake: Notify,
    /// Passes admitted so far. The loop reads it around a woken pass to
    /// learn whether any pass started after the wake.
    admitted_passes: AtomicU64,
}

/// Shortest wait between the end of a pass and a pass a
/// [`wake`](SyncLoop::wake) starts. Whoever causes the wakes — a peer
/// writing to the network at every block — cannot make woken passes run
/// back to back. The interval's own pass is not held to it: one that fell
/// due while a woken pass ran starts as soon as that pass ends.
pub(crate) const WOKEN_PASS_SPACING: Duration = Duration::from_secs(1);

/// Stands in for a deadline past what an [`Instant`] can hold.
const NEVER: Duration = Duration::from_secs(86_400 * 365 * 30);

/// The instant `wait` after `now`. An interval may be set as long as
/// `u64::MAX` seconds, which a plain addition overflows on.
fn deadline_after(now: Instant, wait: Duration) -> Instant {
    now.checked_add(wait).unwrap_or_else(|| now + NEVER)
}

/// How soon a woken loop tries again when no pass started after the wake:
/// the slot was held by a pass that began before it, which may have read
/// the network before the change the wake announces.
const WOKEN_PASS_RETRY_INTERVAL: Duration = Duration::from_secs(1);

/// Outcome of asking to run a pass.
#[must_use = "check admission and hold the permit until the pass and its callbacks finish"]
pub(crate) enum Admission<'a> {
    /// The pass may run; it holds the slot until the permit drops.
    Admitted(PassPermit<'a>),
    /// Another pass holds the slot.
    Busy,
    /// The slot was free but the gate is closed (a drain in flight, a
    /// held guard, a latched timeout or the seal). The slot has been
    /// released again.
    Closed,
}

/// Holds a coordinator's `is_syncing` slot for one pass and releases it on
/// drop, **including panic unwind out of the pass body**. Declare it where
/// the pass starts: it must outlive the completion-event dispatch, so a
/// drain waiting on the slot also waits out the host callback.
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
            wake: Notify::new(),
            admitted_passes: AtomicU64::new(0),
        }
    }

    /// Ask the running loop for a pass now instead of at the end of its
    /// interval. The pass is an ordinary one: it goes through
    /// [`admit`](Self::admit), so a drain, a held guard or the seal bars it
    /// like any other.
    ///
    /// It never postpones the interval's own pass, and it waits out
    /// [`WOKEN_PASS_SPACING`] after the pass before. A wake while a pass
    /// runs is kept for one further pass. With no loop running it does
    /// nothing: the next start begins with a pass anyway.
    pub(crate) fn wake(&self) {
        if self.is_running() {
            self.wake.notify_one();
        }
    }

    /// Number of passes admitted so far.
    fn admitted_passes(&self) -> u64 {
        self.admitted_passes.load(Ordering::Acquire)
    }

    /// Set the polling interval. Clamped to a minimum of 1s. The running
    /// loop picks this up on its next sleep.
    pub(crate) fn set_interval(&self, interval: Duration) {
        let secs = interval.as_secs().max(1);
        self.interval_secs.store(secs, Ordering::Release);
    }

    /// Current polling interval.
    pub(crate) fn interval(&self) -> Duration {
        Duration::from_secs(self.interval_secs.load(Ordering::Acquire))
    }

    /// Whether the background loop is currently running.
    pub(crate) fn is_running(&self) -> bool {
        self.registry.is_running(self.worker)
    }

    /// Whether a sync pass is in flight right now.
    pub(crate) fn is_syncing(&self) -> bool {
        self.is_syncing.load(Ordering::Acquire)
    }

    /// Unix seconds of the last completed pass, or `None` if no pass has
    /// ever completed.
    pub(crate) fn last_sync_unix_seconds(&self) -> Option<u64> {
        match self.last_sync_unix.load(Ordering::Acquire) {
            0 => None,
            n => Some(n),
        }
    }

    /// Request cancellation of the loop thread. Cancel-only: a pass
    /// already running keeps going; [`drain`](Self::drain) is the barrier.
    pub(crate) fn cancel_loop(&self) {
        self.registry.cancel(self.worker);
    }

    /// Ask to run a pass: claim the `is_syncing` slot, then honor the gate.
    pub(crate) fn admit(&self) -> Admission<'_> {
        // A drained timeout latch is cleared here as well as in
        // `start_sync_loop`: with no loop running, a one-shot pass after a
        // timed-out drain would otherwise bail on the stale latch until
        // something restarted the loop. Safe before the CAS — a false
        // `is_syncing` means no pass is in flight — and the gate check
        // after the CAS still honors a live hold or the seal.
        self.gate.reopen_if_drained(&self.is_syncing);
        if self
            .is_syncing
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Admission::Busy;
        }
        // Clears `is_syncing` on every exit path — including panic unwind —
        // so a failed pass can never wedge a drain.
        let slot = SyncSlotGuard(&self.is_syncing);

        // A drain may have closed the gate between our CAS and here; if
        // so, release the slot and bail without running a pass so the
        // drain can complete and its caller gets a true barrier.
        if self.gate.is_closed() {
            return Admission::Closed;
        }
        self.admitted_passes.fetch_add(1, Ordering::AcqRel);
        Admission::Admitted(PassPermit { _slot: slot })
    }

    /// Whether new sync passes are currently barred — a drain in flight, a
    /// held guard, a latched timeout, or the terminal seal `shutdown`
    /// applies. A pass that outlived a drain reads this before it stores.
    pub(crate) fn admission_closed(&self) -> bool {
        self.gate.is_closed()
    }

    /// Latch admission closed until the pass now holding the slot has
    /// released it — what a timed-out [`drain`](Self::drain) does itself.
    /// For a coordinator whose drain has a second wait of its own that can
    /// time out after the slot fell.
    pub(crate) fn latch_admission_closed(&self) {
        self.gate.latch_closed();
    }

    /// Close admission for good. Call it while still holding the drain's
    /// guard, so the guard's drop cannot reopen the gate.
    pub(crate) fn seal_admission(&self) {
        self.gate.seal();
    }

    /// Record `unix` as the completion time of the pass that just ran.
    pub(crate) fn record_completed(&self, unix: u64) {
        self.last_sync_unix.store(unix, Ordering::Release);
    }

    /// Wall-clock unix seconds, `0` if the clock is before the epoch.
    pub(crate) fn unix_now() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }

    /// Close admission, call `stop`, then wait up to `budget` for the
    /// in-flight pass to release the slot — see [`drain_pass`].
    ///
    /// The returned guard keeps admission shut until it drops. `None`
    /// means the pass did not drain in time: the gate is left latched
    /// closed and the caller must fail closed.
    pub(crate) async fn drain(
        &self,
        stop: impl FnOnce(),
        budget: Duration,
    ) -> Option<QuiesceGuard<'_>> {
        drain_pass(&self.gate, &self.is_syncing, stop, budget).await
    }

    /// [`drain`](Self::drain) that **seals** the gate: admission never
    /// reopens on this coordinator instance. Returns whether the pass
    /// drained.
    pub(crate) async fn drain_sealed(&self, stop: impl FnOnce(), budget: Duration) -> bool {
        let guard = self.drain(stop, budget).await;
        let drained = guard.is_some();
        // Seal before the guard drops so its Drop cannot reopen.
        self.seal_admission();
        drop(guard);
        drained
    }

    /// Test-only: claim the `is_syncing` slot and never release it,
    /// standing in for a pass wedged in a network / persister await.
    /// Returns `false` if the slot was already taken.
    #[cfg(test)]
    pub(crate) fn wedge_slot_for_test(&self) -> bool {
        self.is_syncing
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    /// Test-only: release a slot taken by
    /// [`wedge_slot_for_test`](Self::wedge_slot_for_test), as the wedged
    /// pass finally draining would.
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
/// loop is already running, or if teardown has begun.
///
/// The loop runs on a dedicated registry-owned OS thread, not on a tokio
/// worker: the SDK futures a pass drives are `!Send`, so they cannot ride
/// on `tokio::spawn`. `Handle::block_on` keeps them on the main runtime's
/// reactor; only the polling thread is dedicated. `stack_size` overrides
/// the platform default stack for that thread, and `label` names the
/// coordinator in the log line below.
///
/// The first pass runs immediately; later ones every
/// [`SyncLoop::interval`], and sooner when [`SyncLoop::wake`] asks.
pub(crate) fn start_sync_loop<C: SyncCoordinator>(
    this: Arc<C>,
    stack_size: Option<NonZeroUsize>,
    label: &'static str,
) {
    let handle = tokio::runtime::Handle::current();
    let sync = this.sync_loop();
    let registry = Arc::clone(&sync.registry);
    let worker = sync.worker;
    let cfg = WorkerConfig {
        stack_size,
        ..coordinator_worker_config()
    };
    // A timed-out drain latched the gate; reopen it once the wedged pass
    // has drained (now, or after each pass below).
    if !sync.gate.reopen_if_drained(&sync.is_syncing) {
        tracing::debug!(
            "{label} sync loop started behind a wedged pass; passes resume once it drains"
        );
    }
    // The registry owns the whole lifecycle under one slot lock: it takes
    // the `closing` / `clearing` latches, installs the cancellation token,
    // spawns the thread, and parks any still-draining prior generation, so
    // there is no check-then-spawn gap to race.
    registry.start_thread(worker, cfg, move |cancel| {
        handle.block_on(async move {
            let sync = this.sync_loop();
            // A wake kept from before this start asked the loop that ran
            // then; this one begins with a pass of its own.
            let _ = sync.wake.notified().now_or_never();
            // When the interval's own pass is next due.
            let mut next_poll = Instant::now();
            // Whether the pass about to run comes ahead of the interval's own.
            let mut woken = false;
            // A wake no pass has started after yet.
            let mut wake_pending = false;
            loop {
                if cancel.is_cancelled() {
                    break;
                }

                let admitted_before = sync.admitted_passes();
                this.background_pass().await;
                if sync.admitted_passes() != admitted_before {
                    wake_pending = false;
                }

                // The pass clears a drained latch itself before its slot CAS.
                // Sample the latch AFTER the pass, so a latch raised or cleared
                // while it ran is what picks the cadence: behind a still-wedged
                // pass the call above bailed, so poll the slot briskly instead of
                // sleeping a full interval and passes resume promptly once that
                // pass drains.
                let gate_open = sync.gate.reopen_if_drained(&sync.is_syncing);
                let interval = if gate_open {
                    sync.interval()
                } else {
                    sync.interval().min(LATCHED_RETRY_INTERVAL)
                };
                let now = Instant::now();
                // A woken pass leaves the interval's pass where it was due: one
                // that read the network too early is followed up on time. It
                // is only brought forward when the interval got shorter.
                let after_interval = deadline_after(now, interval);
                next_poll = if woken {
                    next_poll.min(after_interval)
                } else {
                    after_interval
                };
                // No pass started after the wake: the slot was held by one that
                // began before it. Try again soon, and keep trying after the
                // interval's own attempt found the slot held too.
                let retry_at = wake_pending.then(|| now + WOKEN_PASS_RETRY_INTERVAL);
                let timer_at = retry_at.map_or(next_poll, |retry_at| retry_at.min(next_poll));
                let timer_is_retry = retry_at.is_some_and(|retry_at| retry_at < next_poll);

                // Cancellation is polled first: a loop being replaced must not
                // take the wake meant for the one replacing it.
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => break,
                    _ = tokio::time::sleep_until(timer_at) => woken = timer_is_retry,
                    _ = async {
                        tokio::time::sleep_until(now + WOKEN_PASS_SPACING).await;
                        sync.wake.notified().await;
                    } => {
                        woken = true;
                        wake_pending = true;
                    }
                }
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::atomic::AtomicUsize;

    fn make_loop() -> SyncLoop {
        SyncLoop::new(WalletWorker::DpnsSync, ThreadRegistry::new(), 60)
    }

    #[test]
    fn should_admit_a_pass_and_release_the_slot_when_the_permit_drops() {
        let sync = make_loop();

        let admission = sync.admit();
        assert!(matches!(admission, Admission::Admitted(_)));
        assert!(sync.is_syncing(), "the permit holds the slot");

        drop(admission);
        assert!(!sync.is_syncing());
    }

    #[test]
    fn should_report_busy_and_leave_the_slot_with_its_owner() {
        let sync = make_loop();
        let first = sync.admit();

        assert!(matches!(sync.admit(), Admission::Busy));
        assert!(
            sync.is_syncing(),
            "the losing call must not release the in-flight pass's slot"
        );

        drop(first);
        assert!(matches!(sync.admit(), Admission::Admitted(_)));
    }

    #[tokio::test]
    async fn should_report_closed_and_release_the_slot_while_the_gate_is_held() {
        let sync = make_loop();
        let guard = sync
            .drain(|| {}, Duration::from_secs(1))
            .await
            .expect("an idle loop drains immediately");

        assert!(matches!(sync.admit(), Admission::Closed));
        assert!(!sync.is_syncing(), "the slot must be released on the bail");

        drop(guard);
        assert!(matches!(sync.admit(), Admission::Admitted(_)));
    }

    #[tokio::test]
    async fn should_release_the_slot_when_a_pass_panics() {
        let sync = make_loop();

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _permit = sync.admit();
            panic!("pass body panicked");
        }));

        assert!(result.is_err());
        assert!(
            !sync.is_syncing(),
            "the permit clears the slot during unwind"
        );
    }

    #[tokio::test]
    async fn should_call_stop_once_and_latch_the_gate_when_the_drain_times_out() {
        let sync = make_loop();
        assert!(sync.wedge_slot_for_test());
        let stops = AtomicUsize::new(0);

        let guard = sync
            .drain(
                || {
                    stops.fetch_add(1, Ordering::SeqCst);
                },
                Duration::from_millis(50),
            )
            .await;

        assert!(guard.is_none(), "a wedged pass must time the drain out");
        assert_eq!(stops.load(Ordering::SeqCst), 1);
        assert!(sync.admission_closed(), "timed-out drain latches the gate");

        // Still wedged: admission loses the slot and keeps the latch.
        assert!(matches!(sync.admit(), Admission::Busy));
        assert!(sync.admission_closed());

        // Drained: the next admission clears the latch itself.
        sync.release_slot_for_test();
        assert!(matches!(sync.admit(), Admission::Admitted(_)));
        assert!(!sync.admission_closed());
    }

    #[tokio::test]
    async fn should_seal_admission_for_good() {
        let sync = make_loop();

        assert!(sync.drain_sealed(|| {}, Duration::from_secs(1)).await);

        assert!(matches!(sync.admit(), Admission::Closed));
        let later = sync.drain(|| {}, Duration::from_secs(1)).await;
        assert!(later.is_some(), "an idle sealed loop still drains");
        drop(later);
        assert!(matches!(sync.admit(), Admission::Closed));
    }

    #[test]
    fn should_stamp_and_report_the_last_completed_pass() {
        let sync = make_loop();
        assert_eq!(sync.last_sync_unix_seconds(), None);

        sync.record_completed(1_700_000_000);

        assert_eq!(sync.last_sync_unix_seconds(), Some(1_700_000_000));
        assert_ne!(SyncLoop::unix_now(), 0);
    }

    /// A coordinator whose pass counts itself and, while `hold` is set,
    /// stays in flight.
    struct CountingCoordinator {
        sync: SyncLoop,
        passes: AtomicUsize,
        hold: AtomicBool,
    }

    impl CountingCoordinator {
        /// A coordinator whose loop, once started, runs its first pass and
        /// then sleeps for longer than any test.
        fn idle() -> Arc<Self> {
            let coordinator = Arc::new(Self {
                sync: make_loop(),
                passes: AtomicUsize::new(0),
                hold: AtomicBool::new(false),
            });
            coordinator.sync.set_interval(Duration::from_secs(3600));
            coordinator
        }

        fn passes(&self) -> usize {
            self.passes.load(Ordering::SeqCst)
        }

        /// Wait until `count` passes have started; `false` after `within`.
        async fn reaches(&self, count: usize, within: Duration) -> bool {
            let deadline = Instant::now() + within;
            while self.passes() < count {
                if Instant::now() >= deadline {
                    return false;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            true
        }

        async fn stop(&self) {
            assert!(self
                .sync
                .drain(|| self.sync.cancel_loop(), Duration::from_secs(2))
                .await
                .is_some());
        }
    }

    impl SyncCoordinator for CountingCoordinator {
        fn sync_loop(&self) -> &SyncLoop {
            &self.sync
        }

        async fn background_pass(&self) {
            if let Admission::Admitted(_permit) = self.sync.admit() {
                self.passes.fetch_add(1, Ordering::SeqCst);
                while self.hold.load(Ordering::SeqCst) {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }
        }
    }

    /// Behind a latched gate the loop polls at `LATCHED_RETRY_INTERVAL`
    /// instead of its interval, so passes resume about a second after the
    /// wedged pass drains even with a long interval configured.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_poll_briskly_behind_a_latched_gate_and_resume_when_it_drains() {
        let coordinator = CountingCoordinator::idle();
        let sync = coordinator.sync_loop();

        assert!(sync.wedge_slot_for_test());
        assert!(sync.drain(|| {}, Duration::from_millis(50)).await.is_none());

        start_sync_loop(Arc::clone(&coordinator), None, "counting");
        assert!(sync.is_running());
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(coordinator.passes.load(Ordering::SeqCst), 0);

        sync.release_slot_for_test();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while coordinator.passes.load(Ordering::SeqCst) == 0 {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the loop slept its full interval behind the latch"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!sync.admission_closed());

        assert!(sync
            .drain(|| sync.cancel_loop(), Duration::from_secs(2))
            .await
            .is_some());
        assert!(!sync.is_running());
    }

    /// Long enough for a pass the loop was about to run to have run.
    const SETTLE: Duration = Duration::from_millis(300);

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_run_a_woken_pass_once_the_spacing_has_passed() {
        let coordinator = CountingCoordinator::idle();
        start_sync_loop(Arc::clone(&coordinator), None, "counting");
        assert!(coordinator.reaches(1, Duration::from_secs(5)).await);

        coordinator.sync.wake();

        tokio::time::sleep(SETTLE).await;
        assert_eq!(coordinator.passes(), 1, "a wake waits out the spacing");
        assert!(
            coordinator.reaches(2, WOKEN_PASS_SPACING * 3).await,
            "the wake did not start a pass"
        );
        coordinator.stop().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_keep_the_interval_when_nobody_wakes_the_loop() {
        let coordinator = CountingCoordinator::idle();
        start_sync_loop(Arc::clone(&coordinator), None, "counting");
        assert!(coordinator.reaches(1, Duration::from_secs(5)).await);

        tokio::time::sleep(WOKEN_PASS_SPACING + SETTLE).await;

        assert_eq!(coordinator.passes(), 1);
        coordinator.stop().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_run_exactly_one_more_pass_when_woken_during_a_pass() {
        let coordinator = CountingCoordinator::idle();
        coordinator.hold.store(true, Ordering::SeqCst);
        start_sync_loop(Arc::clone(&coordinator), None, "counting");
        assert!(coordinator.reaches(1, Duration::from_secs(5)).await);

        for _ in 0..3 {
            coordinator.sync.wake();
        }
        coordinator.hold.store(false, Ordering::SeqCst);

        assert!(coordinator.reaches(2, WOKEN_PASS_SPACING * 3).await);
        tokio::time::sleep(WOKEN_PASS_SPACING + SETTLE).await;
        assert_eq!(coordinator.passes(), 2, "three wakes fold into one pass");
        coordinator.stop().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_retry_soon_when_woken_while_another_pass_holds_the_slot() {
        let coordinator = CountingCoordinator::idle();
        start_sync_loop(Arc::clone(&coordinator), None, "counting");
        assert!(coordinator.reaches(1, Duration::from_secs(5)).await);
        // A pass started outside the loop, before the wake.
        assert!(coordinator.sync.wedge_slot_for_test());

        coordinator.sync.wake();
        tokio::time::sleep(WOKEN_PASS_SPACING + WOKEN_PASS_RETRY_INTERVAL + SETTLE).await;
        assert_eq!(coordinator.passes(), 1, "the slot is held");

        coordinator.sync.release_slot_for_test();
        assert!(
            coordinator.reaches(2, WOKEN_PASS_RETRY_INTERVAL * 3).await,
            "the woken loop gave up instead of trying again"
        );
        coordinator.stop().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_keep_retrying_a_wake_after_the_interval_pass_found_the_slot_held() {
        let interval = Duration::from_secs(3);
        let coordinator = CountingCoordinator::idle();
        coordinator.sync.set_interval(interval);
        start_sync_loop(Arc::clone(&coordinator), None, "counting");
        assert!(coordinator.reaches(1, Duration::from_secs(5)).await);
        let first_pass = Instant::now();
        // A pass started outside the loop, before the wake.
        assert!(coordinator.sync.wedge_slot_for_test());

        coordinator.sync.wake();
        // The retries and then the interval's own attempt all find the slot
        // held.
        tokio::time::sleep_until(first_pass + interval + SETTLE).await;
        assert_eq!(coordinator.passes(), 1, "the slot is held");

        coordinator.sync.release_slot_for_test();
        assert!(
            coordinator
                .reaches(2, WOKEN_PASS_RETRY_INTERVAL + SETTLE * 2)
                .await,
            "the wake was dropped when the interval's attempt found the slot held"
        );
        coordinator.stop().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_keep_running_with_the_longest_interval() {
        let coordinator = CountingCoordinator::idle();
        coordinator.sync.set_interval(Duration::from_secs(u64::MAX));
        start_sync_loop(Arc::clone(&coordinator), None, "counting");
        assert!(coordinator.reaches(1, Duration::from_secs(5)).await);

        // The loop is still there to answer a wake.
        coordinator.sync.wake();

        assert!(
            coordinator.reaches(2, WOKEN_PASS_SPACING * 3).await,
            "the loop did not outlive setting its next deadline"
        );
        coordinator.stop().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_ignore_a_wake_while_the_loop_is_stopped() {
        let coordinator = CountingCoordinator::idle();

        coordinator.sync.wake();
        start_sync_loop(Arc::clone(&coordinator), None, "counting");
        assert!(coordinator.reaches(1, Duration::from_secs(5)).await);

        tokio::time::sleep(WOKEN_PASS_SPACING + SETTLE).await;
        assert_eq!(coordinator.passes(), 1, "only the pass a start begins with");
        coordinator.stop().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_not_postpone_the_interval_pass_after_a_woken_pass() {
        let interval = Duration::from_secs(3);
        let coordinator = CountingCoordinator::idle();
        coordinator.sync.set_interval(interval);
        start_sync_loop(Arc::clone(&coordinator), None, "counting");
        assert!(coordinator.reaches(1, Duration::from_secs(5)).await);
        let first_pass = Instant::now();

        // Woken about halfway through the interval.
        tokio::time::sleep(interval / 2).await;
        coordinator.sync.wake();
        assert!(coordinator.reaches(2, Duration::from_secs(1)).await);

        // The interval's pass comes when it was due, not an interval after
        // the woken one.
        tokio::time::sleep_until(first_pass + interval + SETTLE * 2).await;
        assert_eq!(coordinator.passes(), 3);
        coordinator.stop().await;
    }
}
