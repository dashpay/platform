use super::*;

use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
use std::sync::{OnceLock, Weak};

use dash_spv::EventHandler;

use crate::events::PlatformEventHandler;

/// Counts `on_dpns_marketplace_sync_completed` dispatches, standing in
/// for the host's FFI handler, and records how many of them arrived
/// while the coordinator still held its `is_syncing` slot.
struct CompletionCounter {
    completions: AtomicUsize,
    dispatched_with_slot_held: AtomicUsize,
    manager: OnceLock<Weak<DpnsSyncManager>>,
}

impl EventHandler for CompletionCounter {}

impl PlatformEventHandler for CompletionCounter {
    fn on_dpns_marketplace_sync_completed(&self, _summary: &DpnsSyncPassSummary) {
        self.completions.fetch_add(1, AtomicOrdering::SeqCst);
        let slot_held = self
            .manager
            .get()
            .and_then(Weak::upgrade)
            .is_some_and(|manager| manager.is_syncing());
        if slot_held {
            self.dispatched_with_slot_held
                .fetch_add(1, AtomicOrdering::SeqCst);
        }
    }
}

impl CompletionCounter {
    fn completions(&self) -> usize {
        self.completions.load(AtomicOrdering::SeqCst)
    }
}

/// A coordinator over an empty wallet map, wired to a completion
/// counter, plus the registry that owns its loop thread. No wallets
/// means a pass runs zero per-wallet syncs (and no network I/O) but
/// still drives the whole slot → gate → stamp → event protocol.
fn make_manager_with_registry() -> (
    Arc<DpnsSyncManager>,
    Arc<CompletionCounter>,
    Arc<ThreadRegistry<WalletWorker>>,
) {
    let wallets = Arc::new(ArcSwap::from_pointee(BTreeMap::new()));
    let counter = Arc::new(CompletionCounter {
        completions: AtomicUsize::new(0),
        dispatched_with_slot_held: AtomicUsize::new(0),
        manager: OnceLock::new(),
    });
    let events = Arc::new(PlatformEventManager::new(vec![
        Arc::clone(&counter) as Arc<dyn PlatformEventHandler>
    ]));
    let registry = ThreadRegistry::<WalletWorker>::new();
    let manager = Arc::new(DpnsSyncManager::new(wallets, Arc::clone(&registry), events));
    counter
        .manager
        .set(Arc::downgrade(&manager))
        .expect("set once");
    (manager, counter, registry)
}

fn make_manager() -> (Arc<DpnsSyncManager>, Arc<CompletionCounter>) {
    let (manager, counter, _registry) = make_manager_with_registry();
    (manager, counter)
}

/// Poll until `counter` has seen at least one completion.
async fn wait_for_a_completion(counter: &CompletionCounter, what: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while counter.completions() == 0 {
        assert!(tokio::time::Instant::now() < deadline, "{what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn should_round_trip_interval() {
    let (mgr, _counter) = make_manager();

    assert_eq!(
        mgr.interval(),
        Duration::from_secs(DEFAULT_SYNC_INTERVAL_SECS)
    );

    mgr.set_interval(Duration::from_secs(0));
    assert_eq!(mgr.interval(), Duration::from_secs(1));

    mgr.set_interval(Duration::from_secs(120));
    assert_eq!(mgr.interval(), Duration::from_secs(120));
}

/// A normal pass stamps the summary and the coordinator, fires the
/// completion event exactly once and leaves the slot free.
#[tokio::test]
async fn should_dispatch_completion_once_per_pass() {
    let (mgr, counter) = make_manager();
    assert_eq!(mgr.last_sync_unix_seconds(), None);

    let summary = mgr.sync_now().await;

    assert_eq!(counter.completions(), 1);
    assert_ne!(summary.sync_unix_seconds, 0, "a pass that ran is stamped");
    assert_eq!(
        mgr.last_sync_unix_seconds(),
        Some(summary.sync_unix_seconds)
    );
    assert!(!mgr.is_syncing());

    mgr.sync_now().await;
    assert_eq!(counter.completions(), 2);
}

/// The completion event reaches the host while the pass still holds
/// `is_syncing`, so a drain waiting on the slot's falling edge also
/// waits out the host callback.
#[tokio::test]
async fn should_dispatch_completion_before_releasing_the_slot() {
    let (mgr, counter) = make_manager();

    mgr.sync_now().await;

    assert_eq!(counter.completions(), 1);
    assert_eq!(
        counter
            .dispatched_with_slot_held
            .load(AtomicOrdering::SeqCst),
        1,
        "the completion must be dispatched with the slot still held"
    );
    assert!(!mgr.is_syncing(), "the slot is released after the dispatch");
}

/// A second `sync_now` while a pass holds the slot does nothing: empty
/// unstamped summary, no event, and the slot it lost stays with its
/// owner.
#[tokio::test]
async fn should_skip_sync_now_while_slot_is_held() {
    let (mgr, counter) = make_manager();
    assert!(mgr.wedge_sync_slot_for_test());

    let summary = mgr.sync_now().await;

    assert!(summary.is_empty());
    assert_eq!(summary.sync_unix_seconds, 0, "0 means no pass ran");
    assert_eq!(counter.completions(), 0);
    assert_eq!(mgr.last_sync_unix_seconds(), None);
    assert!(
        mgr.is_syncing(),
        "the losing call must not release the in-flight pass's slot"
    );
    assert!(!mgr.sync_admission_closed());

    mgr.release_sync_slot_for_test();
    mgr.sync_now().await;
    assert_eq!(counter.completions(), 1);
}

/// `quiesce()` stays pending while a pass holds the slot and returns
/// once it falls, with admission reopened.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_block_quiesce_until_in_flight_pass_drains() {
    let (mgr, _counter) = make_manager();

    // Hold the slot as an in-flight pass would, for exactly as long as
    // the test decides — no timer the test could miss on a loaded runner.
    assert!(
        mgr.wedge_sync_slot_for_test(),
        "test should own the is_syncing slot"
    );

    let quiesce_fut = mgr.quiesce();
    tokio::pin!(quiesce_fut);

    // While the pass holds the slot, quiesce must stay pending, with
    // admission already shut.
    assert!(
        futures::poll!(quiesce_fut.as_mut()).is_pending(),
        "quiesce returned while a pass was in flight"
    );
    assert!(mgr.sync_admission_closed());
    assert!(mgr.is_syncing(), "pass should still be in flight");

    // Once the pass drains, quiesce must return, with admission reopened.
    mgr.release_sync_slot_for_test();
    let drained = tokio::time::timeout(Duration::from_secs(2), quiesce_fut)
        .await
        .expect("quiesce did not return after the pass drained");
    assert!(drained);
    assert!(!mgr.sync_admission_closed());
    assert!(!mgr.is_syncing());
}

/// A pass that never drains times the drain out and leaves the gate
/// latched; a later successful quiesce reopens it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_time_out_quiesce_and_leave_gate_latched_when_pass_never_drains() {
    let (mgr, _counter) = make_manager();
    assert!(mgr.wedge_sync_slot_for_test());

    let drained = tokio::time::timeout(
        Duration::from_secs(2),
        mgr.quiesce_within(Duration::from_millis(100)),
    )
    .await
    .expect("bounded quiesce must return at its deadline");
    assert!(!drained, "a wedged pass must be reported as non-drained");
    assert!(
        mgr.sync_admission_closed(),
        "gate must stay up after a timed-out drain"
    );

    mgr.release_sync_slot_for_test();
    assert!(mgr.quiesce().await);
    assert!(!mgr.sync_admission_closed());
}

/// A `sync_now` behind a closed gate runs no pass: empty unstamped
/// summary, no completion event, slot released again.
#[tokio::test]
async fn should_bail_sync_now_while_admission_is_shut() {
    let (mgr, counter) = make_manager();

    let gate_hold = mgr
        .quiesce_held_within(Duration::from_secs(1))
        .await
        .expect("an idle coordinator must drain immediately");

    let summary = mgr.sync_now().await;

    assert!(summary.is_empty());
    assert_eq!(summary.sync_unix_seconds, 0);
    assert_eq!(counter.completions(), 0);
    assert_eq!(mgr.last_sync_unix_seconds(), None);
    assert!(!mgr.is_syncing(), "the slot must be released on the bail");
    drop(gate_hold);
}

/// Admission stays shut for as long as the drain's guard is held and
/// is restored when it drops.
#[tokio::test]
async fn should_bar_passes_until_the_quiesce_guard_drops() {
    let (mgr, counter) = make_manager();

    let guard = mgr
        .quiesce_held_within(Duration::from_secs(1))
        .await
        .expect("an idle coordinator must drain immediately");
    assert!(mgr.sync_admission_closed());

    assert!(mgr.sync_now().await.is_empty());
    assert_eq!(counter.completions(), 0);

    drop(guard);

    assert!(!mgr.sync_admission_closed());
    mgr.sync_now().await;
    assert_eq!(counter.completions(), 1);
}

/// Overlapping holders compose: the gate reopens only when the last
/// guard drops.
#[tokio::test]
async fn should_reopen_admission_only_after_the_last_quiesce_guard_drops() {
    let (mgr, _counter) = make_manager();

    let outer = mgr
        .quiesce_held_within(Duration::from_secs(1))
        .await
        .expect("drain");
    let inner = mgr
        .quiesce_held_within(Duration::from_secs(1))
        .await
        .expect("drain");

    drop(inner);
    assert!(
        mgr.sync_admission_closed(),
        "the outer holder is still mutating; admission must stay shut"
    );

    drop(outer);
    assert!(!mgr.sync_admission_closed());
}

/// The shutdown drain seals the gate: no later pass, drain or restart
/// reopens it.
#[tokio::test]
async fn should_never_reopen_admission_after_a_sealed_quiesce() {
    let (mgr, counter) = make_manager();

    assert!(mgr.quiesce_sealed_within(Duration::from_secs(1)).await);
    assert!(mgr.sync_admission_closed(), "seal must leave the gate shut");

    assert!(mgr.sync_now().await.is_empty());
    assert_eq!(counter.completions(), 0);

    assert!(mgr.quiesce().await);
    assert!(mgr.sync_admission_closed());
    assert!(mgr.sync_now().await.is_empty());
    assert_eq!(counter.completions(), 0);
    assert!(!mgr.is_syncing());
}

/// A sealed drain that times out still seals, and reports non-drained.
#[tokio::test]
async fn should_seal_admission_even_when_the_sealed_quiesce_times_out() {
    let (mgr, counter) = make_manager();
    assert!(mgr.wedge_sync_slot_for_test());

    assert!(!mgr.quiesce_sealed_within(Duration::from_millis(50)).await);

    mgr.release_sync_slot_for_test();
    assert!(mgr.sync_now().await.is_empty());
    assert!(
        mgr.sync_admission_closed(),
        "a sealed gate survives the drained-latch reopen"
    );
    assert_eq!(counter.completions(), 0);
}

/// A loop started behind a pass a timed-out drain gave up on runs no
/// pass while that one is wedged, and resumes once it drains.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_resume_passes_once_the_wedged_pass_drains_after_start() {
    let (mgr, counter) = make_manager();

    assert!(mgr.wedge_sync_slot_for_test());
    assert!(!mgr.quiesce_within(Duration::from_millis(50)).await);
    assert!(
        mgr.sync_admission_closed(),
        "timed-out drain latches the gate"
    );

    // The loop's first attempt loses the slot CAS to the wedge; it then
    // polls at `LATCHED_RETRY_INTERVAL`, not the 60 s default.
    Arc::clone(&mgr).start();
    assert!(mgr.is_running());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        mgr.sync_admission_closed(),
        "gate stays latched while wedged"
    );
    assert_eq!(
        counter.completions(),
        0,
        "no pass may run behind a wedged one"
    );

    mgr.release_sync_slot_for_test();
    wait_for_a_completion(
        &counter,
        "loop never resumed passes after the wedged pass drained",
    )
    .await;
    assert!(!mgr.sync_admission_closed(), "latch is cleared");

    mgr.stop();
    assert!(mgr.quiesce().await);
}

/// The wedged pass is already gone when `start()` runs: the start
/// itself clears the latch.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_reopen_a_latched_gate_on_start_when_the_wedged_pass_is_gone() {
    let (mgr, counter) = make_manager();

    assert!(mgr.wedge_sync_slot_for_test());
    assert!(!mgr.quiesce_within(Duration::from_millis(50)).await);
    mgr.release_sync_slot_for_test();
    assert!(
        mgr.sync_admission_closed(),
        "latch outlives the wedged pass"
    );

    Arc::clone(&mgr).start();
    assert!(!mgr.sync_admission_closed(), "start clears a stale latch");

    wait_for_a_completion(
        &counter,
        "loop never ran a pass after start cleared the latch",
    )
    .await;

    mgr.stop();
    assert!(mgr.quiesce().await);
}

/// A one-shot `sync_now` with no loop running clears a latch whose
/// wedged pass has drained, and not one whose pass is still wedged.
#[tokio::test]
async fn should_reopen_a_drained_latch_on_sync_now() {
    let (mgr, counter) = make_manager();

    assert!(mgr.wedge_sync_slot_for_test());
    assert!(!mgr.quiesce_within(Duration::from_millis(50)).await);
    assert!(mgr.sync_now().await.is_empty(), "bails behind the wedge");
    assert_eq!(counter.completions(), 0);
    assert!(mgr.sync_admission_closed(), "latch stays while wedged");

    mgr.release_sync_slot_for_test();
    mgr.sync_now().await;
    assert_eq!(
        counter.completions(),
        1,
        "a direct pass runs once the wedged pass is gone"
    );
    assert!(
        !mgr.sync_admission_closed(),
        "the direct pass cleared the latch"
    );
}

/// The first pass runs as soon as the loop starts, not one interval
/// later (the default interval is far longer than the wait here).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_run_first_pass_immediately_after_start() {
    let (mgr, counter) = make_manager();

    Arc::clone(&mgr).start();
    wait_for_a_completion(&counter, "the loop never ran its first pass").await;
    assert!(mgr.last_sync_unix_seconds().is_some());

    mgr.stop();
    assert!(mgr.quiesce().await);
}

/// `start()` on a running loop is a no-op: it neither restarts the loop
/// (which would run another immediate first pass) nor spawns a second.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_ignore_start_when_loop_is_running() {
    let (mgr, counter, registry) = make_manager_with_registry();

    Arc::clone(&mgr).start();
    wait_for_a_completion(&counter, "the loop never ran its first pass").await;

    Arc::clone(&mgr).start();
    assert!(mgr.is_running());
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        counter.completions(),
        1,
        "a second start must not run another first pass"
    );

    mgr.stop();
    assert!(!mgr.is_running(), "one stop cancels the only loop");
    let report = registry.shutdown().await;
    assert!(report.all_clean(), "clean join: {report:?}");
}

/// A `stop()` followed at once by `start()` leaves the new loop
/// running and cancellable, and both generations join cleanly.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_keep_new_loop_cancellable_after_stop_then_quick_start() {
    let (mgr, _counter, registry) = make_manager_with_registry();

    Arc::clone(&mgr).start();
    assert!(mgr.is_running());

    mgr.stop();
    assert!(!mgr.is_running(), "stop() clears the running flag at once");

    Arc::clone(&mgr).start();
    assert!(mgr.is_running(), "loop B must be running after the restart");

    mgr.stop();
    assert!(!mgr.is_running());
    let report = registry.shutdown().await;
    assert!(
        report.all_clean(),
        "clean shutdown after restart: {report:?}"
    );
}
