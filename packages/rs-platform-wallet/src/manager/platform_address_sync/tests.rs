use super::*;

use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
use std::sync::{OnceLock, Weak};

use dash_spv::EventHandler;

use crate::events::PlatformEventHandler;

/// Event handler that just counts `on_platform_address_sync_completed`
/// dispatches. Stands in for the host's FFI handler so we can assert
/// the quiescing gate suppresses the completion callback. It also
/// records how many dispatches arrived while the coordinator still
/// held its `is_syncing` slot.
struct CompletionCounter {
    completions: AtomicUsize,
    dispatched_with_slot_held: AtomicUsize,
    manager: OnceLock<Weak<PlatformAddressSyncManager>>,
}

impl CompletionCounter {
    fn new() -> Self {
        Self {
            completions: AtomicUsize::new(0),
            dispatched_with_slot_held: AtomicUsize::new(0),
            manager: OnceLock::new(),
        }
    }
}

impl EventHandler for CompletionCounter {}

impl PlatformEventHandler for CompletionCounter {
    fn on_platform_address_sync_completed(&self, _summary: &PlatformAddressSyncSummary) {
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

/// Build a manager over an empty wallet map wired to a completion
/// counter. No wallets means `sync_now` runs zero per-wallet syncs
/// but still drives the full flag → gate → completion-event protocol
/// we're testing here.
fn make_manager() -> (Arc<PlatformAddressSyncManager>, Arc<CompletionCounter>) {
    let (manager, counter, _registry) = make_manager_with_registry();
    (manager, counter)
}

/// [`make_manager`] plus the registry that owns the loop thread, for
/// tests that join it.
fn make_manager_with_registry() -> (
    Arc<PlatformAddressSyncManager>,
    Arc<CompletionCounter>,
    Arc<ThreadRegistry<WalletWorker>>,
) {
    let wallets = Arc::new(ArcSwap::from_pointee(BTreeMap::new()));
    let counter = Arc::new(CompletionCounter::new());
    let event_manager = Arc::new(PlatformEventManager::new(vec![
        Arc::clone(&counter) as Arc<dyn PlatformEventHandler>
    ]));
    let registry = ThreadRegistry::<WalletWorker>::new();
    let manager = Arc::new(PlatformAddressSyncManager::new(
        wallets,
        event_manager,
        Arc::clone(&registry),
    ));
    counter
        .manager
        .set(Arc::downgrade(&manager))
        .expect("set once");
    (manager, counter, registry)
}

/// A normal pass (no gate) fires the completion event and leaves the
/// flags clean. Baseline for the gated case below.
#[tokio::test]
async fn sync_now_fires_completion_when_not_quiescing() {
    let (mgr, counter) = make_manager();
    mgr.sync_now().await;
    assert_eq!(counter.completions.load(AtomicOrdering::SeqCst), 1);
    assert!(!mgr.is_syncing());
}

/// `quiesce()` must not return while a pass is in flight, and must
/// return promptly once the pass drains.
///
/// Drives the real `is_syncing` lifecycle: the test takes the slot
/// via the same `compare_exchange` the real `sync_now` uses and holds
/// it (standing in for the pass body + completion-event dispatch,
/// which `sync_now` keeps the flag set across), then clears it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quiesce_blocks_until_in_flight_pass_drains() {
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

/// A pass that never drains must NOT hang `quiesce_within` forever:
/// the drain returns `false` at its deadline and deliberately leaves
/// the `quiescing` gate closed (so the wedged pass cannot be followed by
/// a fresh one). A later successful quiesce reopens the gate. Sibling
/// of the dashpay / identity regression tests.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quiesce_within_times_out_and_leaves_gate_up_when_pass_never_drains() {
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

/// A `sync_now()` invoked while `quiescing` is set must bail without
/// running the pass — in particular, without firing the
/// `on_platform_address_sync_completed` host callback. This is the
/// gate that prevents a pass from slipping in between `quiesce`'s
/// `stop()` and its drain.
#[tokio::test]
async fn sync_now_bails_when_quiescing() {
    let (mgr, counter) = make_manager();

    // Raise the gate as an in-flight `quiesce()` would (a drain holds
    // the gate from its first instruction).
    let gate_hold = mgr
        .quiesce_held()
        .await
        .expect("an idle coordinator must drain immediately");

    let summary = mgr.sync_now().await;

    // Empty summary, no host completion callback, slot released so a
    // later (post-quiesce) pass can still run.
    assert!(summary.is_empty());
    assert_eq!(counter.completions.load(AtomicOrdering::SeqCst), 0);
    assert!(!mgr.is_syncing());
    drop(gate_hold);
}

/// The barrier `reset_platform_address_sync_state` needs: admission
/// must stay shut for as long as the caller holds the guard, not just
/// until the drain returns.
///
/// RED before the fix — `quiesce()` reopened the gate on return, so a
/// direct `sync_now` on a host thread could run a full pass (and fire
/// the completion callback) while the reset was still rewriting
/// watermarks and balances, then persist state the reset had cleared.
#[tokio::test]
async fn quiesce_held_bars_passes_until_the_guard_drops() {
    let (mgr, counter) = make_manager();

    let guard = mgr
        .quiesce_held()
        .await
        .expect("an idle coordinator must drain immediately");

    // Stand-in for the mutation the holder performs (the per-wallet
    // reset): a pass dispatched concurrently must not run.
    assert!(mgr.sync_now().await.is_empty());
    assert_eq!(
        counter.completions.load(AtomicOrdering::SeqCst),
        0,
        "no pass — and so no host callback — may run while the guard is held"
    );

    drop(guard);

    // Admission is restored for ordinary use once the mutation is done.
    assert!(!mgr.sync_admission_closed());
    mgr.sync_now().await;
    assert_eq!(counter.completions.load(AtomicOrdering::SeqCst), 1);
}

/// Overlapping holders compose: the gate reopens only when the LAST
/// guard drops. A per-guard boolean would reopen admission at the
/// first drop while the outer holder was still mutating.
#[tokio::test]
async fn overlapping_quiesce_guards_reopen_only_after_the_last_drop() {
    let (mgr, _counter) = make_manager();

    let outer = mgr.quiesce_held().await.expect("drain");
    let inner = mgr.quiesce_held().await.expect("drain");

    drop(inner);
    assert!(
        mgr.sync_admission_closed(),
        "the outer holder is still mutating; admission must stay shut"
    );

    drop(outer);
    assert!(!mgr.sync_admission_closed());
}

/// Shutdown seals the gate: admission must never reopen, because the
/// FFI frees the host callback context the moment `destroy` returns.
///
/// A `sync_now` already dispatched on a host thread (the FFI resolves
/// the manager under a shared read guard, so it can be mid-flight
/// while `destroy` runs) must find the gate shut and bail rather than
/// run a pass that fires callbacks into freed memory.
#[tokio::test]
async fn quiesce_sealed_never_reopens_admission() {
    let (mgr, counter) = make_manager();

    assert!(mgr.quiesce_sealed_within(Duration::from_secs(1)).await);
    assert!(mgr.sync_admission_closed(), "seal must leave the gate shut");

    assert!(mgr.sync_now().await.is_empty());
    assert_eq!(counter.completions.load(AtomicOrdering::SeqCst), 0);

    // Not even an explicit drain reopens a sealed gate.
    assert!(mgr.quiesce().await);
    assert!(mgr.sync_admission_closed());
    assert!(mgr.sync_now().await.is_empty());
    assert_eq!(counter.completions.load(AtomicOrdering::SeqCst), 0);
}

/// `sync_wallet` is a second entry point into the same per-wallet
/// state, so it must observe the same admission as `sync_now` —
/// bypassing the `is_syncing` slot or the gate would let a per-wallet
/// sync take a wallet's provider lock and persist a fresh watermark
/// right after a reset cleared it.
#[tokio::test]
async fn sync_wallet_is_refused_while_admission_is_shut() {
    let (mgr, _counter) = make_manager();

    let _guard = mgr.quiesce_held().await.expect("drain");

    let error = mgr
        .sync_wallet(&[7u8; 32])
        .await
        .expect_err("a per-wallet sync must be refused while a reset holds the gate");
    assert!(
        matches!(error, PlatformWalletError::AddressSync(_)),
        "expected an AddressSync refusal, got {error:?}"
    );
    assert!(!mgr.is_syncing(), "the slot must be released on the bail");
}

/// Regression for dashpay/platform#5222: a `quiesce` that timed out
/// latches the gate, and before this fix a later `start()` spawned a
/// loop whose every pass bailed on the closed gate — the host saw a
/// running loop that never synced and never emitted a completion.
/// Now the loop reopens the gate once the wedged pass has drained,
/// and not a moment earlier.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn start_resumes_passes_once_a_timed_out_drains_pass_clears() {
    let (mgr, counter) = make_manager();

    // Wedge a pass, then let a bounded quiesce time out on it.
    assert!(mgr.wedge_sync_slot_for_test());
    assert!(!mgr.quiesce_within(Duration::from_millis(50)).await);
    assert!(
        mgr.sync_admission_closed(),
        "timed-out drain latches the gate"
    );

    // A restart behind the still-wedged pass must not run a pass. The
    // loop's first attempt loses the slot CAS to the wedge; it then
    // polls at `LATCHED_RETRY_INTERVAL`, not the 15 s default.
    Arc::clone(&mgr).start();
    assert!(mgr.is_running());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        mgr.sync_admission_closed(),
        "gate stays latched while wedged"
    );
    assert_eq!(
        counter.completions.load(AtomicOrdering::SeqCst),
        0,
        "no pass may run behind a wedged one"
    );

    // The wedged pass drains: the running loop reopens the gate and
    // its next pass completes.
    mgr.release_sync_slot_for_test();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while counter.completions.load(AtomicOrdering::SeqCst) == 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "loop never resumed passes after the wedged pass drained"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!mgr.sync_admission_closed(), "latch is cleared");

    mgr.stop();
    assert!(mgr.quiesce().await);
}

/// Same as above, but the wedged pass has already drained by the time
/// `start()` runs: the start itself clears the latch.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn start_reopens_a_latched_gate_when_the_wedged_pass_is_gone() {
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

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while counter.completions.load(AtomicOrdering::SeqCst) == 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "loop never ran a pass after start cleared the latch"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    mgr.stop();
    assert!(mgr.quiesce().await);
}

/// A one-shot `sync_now` with no loop running clears a latch whose
/// wedged pass has drained, instead of bailing until a restart.
#[tokio::test]
async fn sync_now_reopens_a_drained_latch() {
    let (mgr, counter) = make_manager();

    assert!(mgr.wedge_sync_slot_for_test());
    assert!(!mgr.quiesce_within(Duration::from_millis(50)).await);
    mgr.sync_now().await;
    assert_eq!(counter.completions.load(AtomicOrdering::SeqCst), 0);
    assert!(mgr.sync_admission_closed(), "latch stays while wedged");

    mgr.release_sync_slot_for_test();
    mgr.sync_now().await;
    assert_eq!(
        counter.completions.load(AtomicOrdering::SeqCst),
        1,
        "a direct pass runs once the wedged pass is gone"
    );
    assert!(
        !mgr.sync_admission_closed(),
        "the direct pass cleared the latch"
    );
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

/// A pass that ran stamps both the summary and the coordinator.
#[tokio::test]
async fn should_stamp_a_completed_pass() {
    let (mgr, _counter) = make_manager();
    assert_eq!(mgr.last_sync_unix_seconds(), None);

    let summary = mgr.sync_now().await;

    assert_ne!(summary.sync_unix_seconds, 0, "a pass that ran is stamped");
    assert_eq!(
        mgr.last_sync_unix_seconds(),
        Some(summary.sync_unix_seconds)
    );
}

/// The completion event reaches the host while the pass still holds
/// `is_syncing`, so a drain waiting on the slot's falling edge also
/// waits out the host callback.
#[tokio::test]
async fn should_dispatch_completion_before_releasing_the_slot() {
    let (mgr, counter) = make_manager();

    mgr.sync_now().await;

    assert_eq!(counter.completions.load(AtomicOrdering::SeqCst), 1);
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
    assert_eq!(counter.completions.load(AtomicOrdering::SeqCst), 0);
    assert_eq!(mgr.last_sync_unix_seconds(), None);
    assert!(
        mgr.is_syncing(),
        "the losing call must not release the in-flight pass's slot"
    );
    assert!(!mgr.sync_admission_closed());

    mgr.release_sync_slot_for_test();
    mgr.sync_now().await;
    assert_eq!(counter.completions.load(AtomicOrdering::SeqCst), 1);
}

/// A refused `sync_now` behind a closed gate leaves no timestamp.
#[tokio::test]
async fn should_not_stamp_sync_now_refused_by_a_shut_gate() {
    let (mgr, _counter) = make_manager();
    let _guard = mgr.quiesce_held().await.expect("drain");

    let summary = mgr.sync_now().await;

    assert_eq!(summary.sync_unix_seconds, 0);
    assert_eq!(mgr.last_sync_unix_seconds(), None);
}

/// `sync_wallet` behind an in-flight pass is refused with the
/// "already in flight" message, and leaves that pass's slot alone.
#[tokio::test]
async fn should_return_busy_error_when_slot_is_held() {
    let (mgr, _counter) = make_manager();
    assert!(mgr.wedge_sync_slot_for_test());

    let error = mgr
        .sync_wallet(&[7u8; 32])
        .await
        .expect_err("a per-wallet sync must be refused while a pass is in flight");

    match error {
        PlatformWalletError::AddressSync(message) => assert_eq!(
            message,
            "a platform-address sync pass is already in flight; retry once it completes"
        ),
        other => panic!("expected an AddressSync refusal, got {other:?}"),
    }
    assert!(
        mgr.is_syncing(),
        "the refused call must not release the in-flight pass's slot"
    );
}

/// `sync_wallet` behind a closed gate is refused with the "quiescing"
/// message — distinct from the slot-busy one.
#[tokio::test]
async fn should_return_quiescing_error_when_admission_is_shut() {
    let (mgr, _counter) = make_manager();
    let _guard = mgr.quiesce_held().await.expect("drain");

    let error = mgr
        .sync_wallet(&[7u8; 32])
        .await
        .expect_err("a per-wallet sync must be refused while the gate is held");

    match error {
        PlatformWalletError::AddressSync(message) => assert_eq!(
            message,
            "platform-address sync is quiescing; retry once the reset / teardown completes"
        ),
        other => panic!("expected an AddressSync refusal, got {other:?}"),
    }
    assert!(!mgr.is_syncing(), "the slot must be released on the bail");
}

/// An admitted `sync_wallet` for an unknown wallet reports it and
/// releases the slot; it clears a drained latch on the way in, like
/// `sync_now`.
#[tokio::test]
async fn should_admit_sync_wallet_and_release_the_slot_for_an_unknown_wallet() {
    let (mgr, counter) = make_manager();

    assert!(mgr.wedge_sync_slot_for_test());
    assert!(!mgr.quiesce_within(Duration::from_millis(50)).await);
    mgr.release_sync_slot_for_test();
    assert!(
        mgr.sync_admission_closed(),
        "latch outlives the wedged pass"
    );

    let error = mgr
        .sync_wallet(&[7u8; 32])
        .await
        .expect_err("the wallet is not registered");

    assert!(
        matches!(error, PlatformWalletError::WalletNotFound(_)),
        "expected WalletNotFound, got {error:?}"
    );
    assert!(!mgr.sync_admission_closed(), "the call cleared the latch");
    assert!(!mgr.is_syncing());
    assert_eq!(
        counter.completions.load(AtomicOrdering::SeqCst),
        0,
        "a per-wallet sync fires no completion event"
    );
    assert_eq!(mgr.last_sync_unix_seconds(), None);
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
    assert_eq!(counter.completions.load(AtomicOrdering::SeqCst), 0);
}

/// The first pass runs as soon as the loop starts, not one interval
/// later (the default interval is far longer than the wait here).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_run_first_pass_immediately_after_start() {
    let (mgr, counter) = make_manager();

    Arc::clone(&mgr).start();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while counter.completions.load(AtomicOrdering::SeqCst) == 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the loop never ran its first pass"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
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
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while counter.completions.load(AtomicOrdering::SeqCst) == 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the loop never ran its first pass"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    Arc::clone(&mgr).start();
    assert!(mgr.is_running());
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        counter.completions.load(AtomicOrdering::SeqCst),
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
