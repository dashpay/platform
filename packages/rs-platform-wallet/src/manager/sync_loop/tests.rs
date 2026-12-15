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

/// Behind a latched gate the loop polls at `LATCHED_RETRY_INTERVAL`
/// instead of its interval, so passes resume about a second after the
/// wedged pass drains even with a long interval configured.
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

/// Wait until `coordinator` has run `passes` passes, failing after a few seconds.
async fn wait_for_passes(coordinator: &CountingCoordinator, passes: usize, why: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while coordinator.passes.load(Ordering::SeqCst) < passes {
        assert!(tokio::time::Instant::now() < deadline, "{why}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// A stream's wake runs a pass at once, though the loop would sleep an hour, and a wake
/// that comes while a pass runs is kept for the sleep after it.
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

/// A streamed loop whose interval is 1 s, so the follow-up waits 1 s while the backstop
/// waits two minutes.
fn streamed_counting_coordinator() -> Arc<CountingCoordinator> {
    let coordinator = Arc::new(CountingCoordinator {
        sync: make_loop(),
        passes: AtomicUsize::new(0),
    });
    coordinator.sync.set_interval(Duration::from_secs(1));
    coordinator.sync.trigger().set_streamed(true);
    coordinator
}

/// A wake asks for a pass at once and a second one shortly after, for a node that served
/// the first from before the matched block; then the loop is back on the backstop.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_run_a_second_pass_shortly_after_a_wake() {
    let coordinator = streamed_counting_coordinator();
    let sync = coordinator.sync_loop();
    start_sync_loop(Arc::clone(&coordinator), None, "counting");
    wait_for_passes(&coordinator, 1, "the first pass runs at once").await;

    sync.trigger().wake();
    wait_for_passes(&coordinator, 3, "the wake's two passes ran").await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(
        coordinator.passes.load(Ordering::SeqCst),
        3,
        "back on the backstop"
    );

    assert!(sync
        .drain(|| sync.cancel_loop(), Duration::from_secs(2))
        .await
        .is_some());
}

/// A woken pass that finds the slot held by another pass, a manual sync, stays owed and
/// runs once the slot is free, not at the backstop.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_retry_a_woken_pass_another_pass_held_off() {
    let coordinator = streamed_counting_coordinator();
    let sync = coordinator.sync_loop();
    start_sync_loop(Arc::clone(&coordinator), None, "counting");
    wait_for_passes(&coordinator, 1, "the first pass runs at once").await;

    assert!(sync.wedge_slot_for_test());
    sync.trigger().wake();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(coordinator.passes.load(Ordering::SeqCst), 1, "held off");
    sync.release_slot_for_test();
    wait_for_passes(&coordinator, 2, "the owed pass ran once the slot was free").await;

    assert!(sync
        .drain(|| sync.cancel_loop(), Duration::from_secs(2))
        .await
        .is_some());
}

/// Only a sweep pays what a stream wake owes: a one-wallet pass admitted meanwhile does not
/// count.
#[test]
fn should_count_sweeps_but_not_one_wallet_passes() {
    let sync = make_loop();
    drop(sync.admit());
    assert_eq!(sync.sweeps.load(Ordering::Acquire), 0);
    drop(sync.admit_sweep());
    assert_eq!(sync.sweeps.load(Ordering::Acquire), 1);
    let held = sync.admit();
    assert!(matches!(sync.admit_sweep(), Admission::Busy));
    assert_eq!(
        sync.sweeps.load(Ordering::Acquire),
        1,
        "a refused sweep is not one"
    );
    drop(held);
}

/// A loop a working stream covers sleeps the backstop interval at least, and its own
/// interval when that is longer.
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

/// The start hook runs once the loop is registered, so what it starts sees the loop run.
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
