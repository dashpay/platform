use super::*;

use std::sync::atomic::AtomicUsize;

fn make_loop() -> SyncLoop {
    SyncLoop::new(WalletWorker::DpnsSync, ThreadRegistry::new(), 60)
}

#[tokio::test]
async fn should_keep_admission_sealed_if_shutdown_is_cancelled_during_a_pass() {
    let sync = make_loop();
    let pass = sync.admit();
    assert!(matches!(pass, Admission::Admitted(_)));
    {
        let mut drain = Box::pin(sync.drain_sealed(|| {}, Duration::from_secs(1)));
        assert!(futures::poll!(drain.as_mut()).is_pending());
    }
    drop(pass);
    assert!(matches!(sync.admit(), Admission::Closed));
}

#[test]
fn should_admit_a_pass_and_release_the_slot_when_the_permit_drops() {
    let sync = make_loop();

    let admission = sync.admit();
    assert!(matches!(admission, Admission::Admitted(_)));
    assert!(sync.is_syncing());

    drop(admission);
    assert!(!sync.is_syncing());
}

#[test]
fn should_report_busy_and_leave_the_slot_with_its_owner() {
    let sync = make_loop();
    let first = sync.admit();

    assert!(matches!(sync.admit(), Admission::Busy));
    assert!(sync.is_syncing());

    drop(first);
    assert!(matches!(sync.admit(), Admission::Admitted(_)));
}

#[tokio::test]
async fn should_report_closed_and_release_the_slot_while_the_gate_is_held() {
    let sync = make_loop();
    let guard = sync.drain(|| {}, Duration::from_secs(1)).await.unwrap();

    assert!(matches!(sync.admit(), Admission::Closed));
    assert!(!sync.is_syncing());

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
    assert!(!sync.is_syncing());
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

    assert!(guard.is_none());
    assert_eq!(stops.load(Ordering::SeqCst), 1);
    assert!(sync.admission_closed());

    assert!(matches!(sync.admit(), Admission::Busy));
    assert!(sync.admission_closed());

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
    assert!(later.is_some());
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

/// A coordinator whose pass only counts itself.
struct CountingCoordinator {
    sync: SyncLoop,
    passes: AtomicUsize,
}

impl SyncCoordinator for CountingCoordinator {
    fn sync_loop(&self) -> &SyncLoop {
        &self.sync
    }

    async fn background_pass(&self) {
        if let Admission::Admitted(_permit) = self.sync.admit_sweep() {
            self.passes.fetch_add(1, Ordering::SeqCst);
        }
    }
}

/// A coordinator with work it can do alone when it is marked as due. It records when each
/// pass ran, since the loop started.
struct MarkingCoordinator {
    sync: SyncLoop,
    started: Instant,
    whole: std::sync::Mutex<Vec<Duration>>,
    due: std::sync::Mutex<Vec<Duration>>,
}

impl MarkingCoordinator {
    /// A coordinator on a 15 s timer, which a stream covers: its backstop is 120 s.
    fn streamed() -> Self {
        let coordinator = Self {
            sync: make_loop(),
            started: Instant::now(),
            whole: Default::default(),
            due: Default::default(),
        };
        coordinator.sync.set_interval(Duration::from_secs(15));
        coordinator.sync.trigger().set_streamed(true);
        coordinator
    }

    fn whole(&self) -> Vec<Duration> {
        self.whole.lock().unwrap().clone()
    }

    fn due(&self) -> Vec<Duration> {
        self.due.lock().unwrap().clone()
    }

    /// Run `steps` while the loop runs.
    async fn looping<T>(&self, steps: impl Future<Output = T>) -> T {
        let cancel = CancellationToken::new();
        tokio::select! {
            biased;
            out = steps => out,
            _ = run_sync_loop(self, &cancel) => panic!("the loop ended"),
        }
    }
}

impl SyncCoordinator for MarkingCoordinator {
    fn sync_loop(&self) -> &SyncLoop {
        &self.sync
    }

    async fn background_pass(&self) {
        if let Admission::Admitted(_permit) = self.sync.admit_sweep() {
            self.whole.lock().unwrap().push(self.started.elapsed());
        }
    }

    async fn due_pass(&self) {
        if let Admission::Admitted(_permit) = self.sync.admit_sweep() {
            self.due.lock().unwrap().push(self.started.elapsed());
        }
    }
}

const SECOND: Duration = Duration::from_secs(1);

/// A wake for what is due runs the due pass, at once and again after the follow-up delay, and
/// no whole pass; the timed whole pass still comes when it was due.
#[tokio::test(start_paused = true)]
async fn should_run_only_the_due_pass_on_a_wake_for_what_is_due() {
    let coordinator = MarkingCoordinator::streamed();
    coordinator
        .looping(async {
            tokio::time::sleep(30 * SECOND).await;
            assert_eq!(coordinator.whole(), [Duration::ZERO]);

            coordinator.sync.trigger().wake_for_due();
            tokio::time::sleep(20 * SECOND).await;
            assert_eq!(coordinator.due(), [30 * SECOND, 35 * SECOND]);
            assert_eq!(coordinator.whole(), [Duration::ZERO]);

            tokio::time::sleep(71 * SECOND).await;
            assert_eq!(coordinator.due().len(), 2);
            assert_eq!(
                coordinator.whole(),
                [Duration::ZERO, 120 * SECOND],
                "the due passes did not move the backstop"
            );
        })
        .await;
}

/// Wakes that come faster than the follow-up delay share a pass: a contact that changes its
/// profile every second makes one read every five seconds, not one each.
#[tokio::test(start_paused = true)]
async fn should_share_a_due_pass_between_wakes_closer_than_the_follow_up_delay() {
    let coordinator = MarkingCoordinator::streamed();
    coordinator
        .looping(async {
            tokio::time::sleep(30 * SECOND).await;
            for _ in 0..20 {
                coordinator.sync.trigger().wake_for_due();
                tokio::time::sleep(SECOND).await;
            }
            tokio::time::sleep(20 * SECOND).await;
            assert_eq!(
                coordinator.due(),
                [30, 35, 40, 45, 50, 55].map(|at| at * SECOND),
                "one pass per follow-up delay while the wakes last, and the last wake's two"
            );
            assert_eq!(coordinator.whole(), [Duration::ZERO]);
        })
        .await;
}

/// A wake for a whole pass that arrives with one for what is due runs whole passes: a whole
/// pass does the due work too.
#[tokio::test(start_paused = true)]
async fn should_run_a_whole_pass_when_both_kinds_of_wake_are_waiting() {
    let coordinator = MarkingCoordinator::streamed();
    coordinator
        .looping(async {
            tokio::time::sleep(30 * SECOND).await;
            coordinator.sync.trigger().wake_for_due();
            coordinator.sync.trigger().wake();
            tokio::time::sleep(20 * SECOND).await;
            assert_eq!(
                coordinator.whole(),
                [Duration::ZERO, 30 * SECOND, 35 * SECOND]
            );
            assert!(coordinator.due().is_empty());
        })
        .await;
}

/// A due pass another pass held off is tried again after the follow-up delay.
#[tokio::test(start_paused = true)]
async fn should_retry_a_due_pass_another_pass_held_off() {
    let coordinator = MarkingCoordinator::streamed();
    coordinator
        .looping(async {
            tokio::time::sleep(30 * SECOND).await;
            assert!(coordinator.sync.wedge_slot_for_test());
            coordinator.sync.trigger().wake_for_due();
            tokio::time::sleep(7 * SECOND).await;
            assert!(coordinator.due().is_empty());
            coordinator.sync.release_slot_for_test();
            tokio::time::sleep(20 * SECOND).await;
            assert_eq!(coordinator.due(), [40 * SECOND, 45 * SECOND]);
        })
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_poll_briskly_behind_a_latched_gate_and_resume_when_it_drains() {
    let coordinator = Arc::new(CountingCoordinator {
        sync: make_loop(),
        passes: AtomicUsize::new(0),
    });
    let sync = coordinator.sync_loop();
    sync.set_interval(Duration::from_secs(3600));

    assert!(sync.wedge_slot_for_test());
    assert!(sync.drain(|| {}, Duration::from_millis(50)).await.is_none());

    start_sync_loop(Arc::clone(&coordinator), None, "counting");
    assert!(sync.is_running());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(coordinator.passes.load(Ordering::SeqCst), 0);

    sync.release_slot_for_test();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while coordinator.passes.load(Ordering::SeqCst) == 0 {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!sync.admission_closed());

    assert!(sync
        .drain(|| sync.cancel_loop(), Duration::from_secs(2))
        .await
        .is_some());
    assert!(!sync.is_running());
}

async fn wait_for_passes(coordinator: &CountingCoordinator, passes: usize, why: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while coordinator.passes.load(Ordering::SeqCst) < passes {
        assert!(tokio::time::Instant::now() < deadline, "{why}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_run_a_pass_when_woken_before_the_interval() {
    let coordinator = Arc::new(CountingCoordinator {
        sync: make_loop(),
        passes: AtomicUsize::new(0),
    });
    let sync = coordinator.sync_loop();
    sync.set_interval(Duration::from_secs(3600));

    start_sync_loop(Arc::clone(&coordinator), None, "counting");
    wait_for_passes(&coordinator, 1, "the first pass runs at once").await;
    sync.trigger().wake();
    wait_for_passes(&coordinator, 2, "the wake ended the hour's sleep").await;

    assert!(sync
        .drain(|| sync.cancel_loop(), Duration::from_secs(2))
        .await
        .is_some());
}

fn streamed_counting_coordinator() -> Arc<CountingCoordinator> {
    let coordinator = Arc::new(CountingCoordinator {
        sync: make_loop(),
        passes: AtomicUsize::new(0),
    });
    coordinator.sync.set_interval(Duration::from_secs(1));
    coordinator.sync.trigger().set_streamed(true);
    coordinator
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_run_a_second_pass_shortly_after_a_wake() {
    let coordinator = streamed_counting_coordinator();
    let sync = coordinator.sync_loop();
    start_sync_loop(Arc::clone(&coordinator), None, "counting");
    wait_for_passes(&coordinator, 1, "the first pass runs at once").await;

    sync.trigger().wake();
    wait_for_passes(&coordinator, 3, "the wake's two passes ran").await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(coordinator.passes.load(Ordering::SeqCst), 3);

    assert!(sync
        .drain(|| sync.cancel_loop(), Duration::from_secs(2))
        .await
        .is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_retry_a_woken_pass_another_pass_held_off() {
    let coordinator = streamed_counting_coordinator();
    let sync = coordinator.sync_loop();
    start_sync_loop(Arc::clone(&coordinator), None, "counting");
    wait_for_passes(&coordinator, 1, "the first pass runs at once").await;

    assert!(sync.wedge_slot_for_test());
    sync.trigger().wake();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(coordinator.passes.load(Ordering::SeqCst), 1);
    sync.release_slot_for_test();
    wait_for_passes(&coordinator, 2, "the owed pass ran once the slot was free").await;

    assert!(sync
        .drain(|| sync.cancel_loop(), Duration::from_secs(2))
        .await
        .is_some());
}

#[test]
fn should_count_sweeps_but_not_one_wallet_passes() {
    let sync = make_loop();
    drop(sync.admit());
    assert_eq!(sync.sweeps.load(Ordering::Acquire), 0);
    drop(sync.admit_sweep());
    assert_eq!(sync.sweeps.load(Ordering::Acquire), 1);
    let held = sync.admit();
    assert!(matches!(sync.admit_sweep(), Admission::Busy));
    assert_eq!(sync.sweeps.load(Ordering::Acquire), 1);
    drop(held);
}

#[test]
fn should_slow_a_streamed_loop_to_the_backstop() {
    let sync = make_loop();
    sync.set_interval(Duration::from_secs(15));
    assert_eq!(sync.pace(), Duration::from_secs(15));

    assert!(!sync.trigger().set_streamed(true));
    assert_eq!(sync.pace(), STREAMED_SYNC_INTERVAL);
    sync.set_interval(Duration::from_secs(600));
    assert_eq!(sync.pace(), Duration::from_secs(600));

    assert!(sync.trigger().set_streamed(false));
    sync.set_interval(Duration::from_secs(15));
    assert_eq!(sync.pace(), Duration::from_secs(15));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_call_the_start_hook_once_the_loop_runs() {
    let coordinator = Arc::new(CountingCoordinator {
        sync: make_loop(),
        passes: AtomicUsize::new(0),
    });
    let saw_running = Arc::new(AtomicBool::new(false));
    let weak = Arc::downgrade(&coordinator);
    let seen = Arc::clone(&saw_running);
    coordinator.sync_loop().trigger().on_loop_start(move || {
        let running = weak
            .upgrade()
            .is_some_and(|coordinator| coordinator.sync_loop().is_running());
        seen.store(running, Ordering::SeqCst);
    });

    start_sync_loop(Arc::clone(&coordinator), None, "counting");
    assert!(saw_running.load(Ordering::SeqCst));

    let sync = coordinator.sync_loop();
    assert!(sync
        .drain(|| sync.cancel_loop(), Duration::from_secs(2))
        .await
        .is_some());
}

/// A coordinator a stream wakes for whole passes in every block rests between them: one pass
/// per follow-up delay, not one per wake.
#[tokio::test(start_paused = true)]
async fn should_rest_between_whole_passes_that_wakes_ask_for() {
    let coordinator = MarkingCoordinator::streamed();
    coordinator
        .looping(async {
            tokio::time::sleep(30 * SECOND).await;
            for _ in 0..12 {
                coordinator.sync.trigger().wake();
                tokio::time::sleep(SECOND).await;
            }
            tokio::time::sleep(20 * SECOND).await;
            assert_eq!(
                coordinator.whole(),
                [0, 30, 35, 40, 45, 50].map(|at| at * SECOND),
                "the first wake's pass runs at once, the later ones five seconds apart"
            );
        })
        .await;
}
