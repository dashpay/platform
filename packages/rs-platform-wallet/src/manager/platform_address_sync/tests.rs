use super::*;

use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

use dash_spv::EventHandler;

use crate::events::PlatformEventHandler;

/// Event handler that just counts `on_platform_address_sync_completed`
/// dispatches. Stands in for the host's FFI handler so we can assert
/// the quiescing gate suppresses the completion callback.
struct CompletionCounter {
    completions: AtomicUsize,
}

impl CompletionCounter {
    fn new() -> Self {
        Self {
            completions: AtomicUsize::new(0),
        }
    }
}

impl EventHandler for CompletionCounter {}

impl PlatformEventHandler for CompletionCounter {
    fn on_platform_address_sync_completed(&self, _summary: &PlatformAddressSyncSummary) {
        self.completions.fetch_add(1, AtomicOrdering::SeqCst);
    }
}

/// Build a manager over an empty wallet map wired to a completion
/// counter. No wallets means `sync_now` runs zero per-wallet syncs
/// but still drives the full flag → gate → completion-event protocol
/// we're testing here.
fn make_manager() -> (Arc<PlatformAddressSyncManager>, Arc<CompletionCounter>) {
    let wallets = Arc::new(ArcSwap::from_pointee(BTreeMap::new()));
    let counter = Arc::new(CompletionCounter::new());
    let event_manager = Arc::new(PlatformEventManager::new(vec![
        Arc::clone(&counter) as Arc<dyn PlatformEventHandler>
    ]));
    (
        Arc::new(PlatformAddressSyncManager::new(
            wallets,
            event_manager,
            ThreadRegistry::<WalletWorker>::new(),
        )),
        counter,
    )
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
/// Drives the real `is_syncing` lifecycle: a background task takes
/// the slot via the same `compare_exchange` the real `sync_now`
/// uses, holds it across a sleep (standing in for the pass body +
/// completion-event dispatch, which `sync_now` keeps the flag set
/// across), then clears it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quiesce_blocks_until_in_flight_pass_drains() {
    let (mgr, _counter) = make_manager();

    let holder = Arc::clone(&mgr);
    let pass = tokio::spawn(async move {
        assert!(
            holder
                .control
                .is_syncing
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok(),
            "test should own the is_syncing slot"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
        holder.control.is_syncing.store(false, Ordering::Release);
    });

    while !mgr.is_syncing() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    let quiesce_fut = mgr.quiesce();
    tokio::pin!(quiesce_fut);

    tokio::select! {
        _ = &mut quiesce_fut => panic!("quiesce returned while a pass was in flight"),
        _ = tokio::time::sleep(Duration::from_millis(50)) => {}
    }
    assert!(mgr.is_syncing(), "pass should still be in flight");

    tokio::time::timeout(Duration::from_secs(2), &mut quiesce_fut)
        .await
        .expect("quiesce did not return after the pass drained");

    assert!(!mgr.control.quiescing.is_closed());
    assert!(!mgr.is_syncing());
    pass.await.unwrap();
}

/// A pass that never drains must NOT hang `quiesce_within` forever:
/// the drain returns `false` at its deadline and deliberately leaves
/// the `quiescing` gate closed (so the wedged pass cannot be followed by
/// a fresh one). A later successful quiesce reopens the gate. Sibling
/// of the dashpay / identity regression tests.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quiesce_within_times_out_and_leaves_gate_up_when_pass_never_drains() {
    let (mgr, _counter) = make_manager();

    assert!(mgr
        .control
        .is_syncing
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_ok());

    let drained = tokio::time::timeout(
        Duration::from_secs(2),
        mgr.quiesce_within(Duration::from_millis(100)),
    )
    .await
    .expect("bounded quiesce must return at its deadline");
    assert!(!drained, "a wedged pass must be reported as non-drained");
    assert!(
        mgr.control.quiescing.is_closed(),
        "gate must stay up after a timed-out drain"
    );

    mgr.control.is_syncing.store(false, Ordering::Release);
    assert!(mgr.quiesce().await);
    assert!(!mgr.control.quiescing.is_closed());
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
    let gate_hold = mgr.control.quiescing.hold();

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
    assert!(!mgr.control.quiescing.is_closed());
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
        mgr.control.quiescing.is_closed(),
        "the outer holder is still mutating; admission must stay shut"
    );

    drop(outer);
    assert!(!mgr.control.quiescing.is_closed());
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
    assert!(
        mgr.control.quiescing.is_closed(),
        "seal must leave the gate shut"
    );

    assert!(mgr.sync_now().await.is_empty());
    assert_eq!(counter.completions.load(AtomicOrdering::SeqCst), 0);

    // Not even an explicit drain reopens a sealed gate.
    assert!(mgr.quiesce().await);
    assert!(mgr.control.quiescing.is_closed());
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
        mgr.control.quiescing.is_closed(),
        "timed-out drain latches the gate"
    );

    // A restart behind the still-wedged pass must not run a pass. The
    // loop's first attempt loses the slot CAS to the wedge; it then
    // polls at `LATCHED_RETRY_INTERVAL`, not the 15 s default.
    Arc::clone(&mgr).start();
    assert!(mgr.is_running());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        mgr.control.quiescing.is_closed(),
        "gate stays latched while wedged"
    );
    assert_eq!(
        counter.completions.load(AtomicOrdering::SeqCst),
        0,
        "no pass may run behind a wedged one"
    );

    // The wedged pass drains: the running loop reopens the gate and
    // its next pass completes.
    mgr.control.is_syncing.store(false, Ordering::Release);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while counter.completions.load(AtomicOrdering::SeqCst) == 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "loop never resumed passes after the wedged pass drained"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!mgr.control.quiescing.is_closed(), "latch is cleared");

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
    mgr.control.is_syncing.store(false, Ordering::Release);
    assert!(
        mgr.control.quiescing.is_closed(),
        "latch outlives the wedged pass"
    );

    Arc::clone(&mgr).start();
    assert!(
        !mgr.control.quiescing.is_closed(),
        "start clears a stale latch"
    );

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
    assert!(
        mgr.control.quiescing.is_closed(),
        "latch stays while wedged"
    );

    mgr.control.is_syncing.store(false, Ordering::Release);
    mgr.sync_now().await;
    assert_eq!(
        counter.completions.load(AtomicOrdering::SeqCst),
        1,
        "a direct pass runs once the wedged pass is gone"
    );
    assert!(
        !mgr.control.quiescing.is_closed(),
        "the direct pass cleared the latch"
    );
}
