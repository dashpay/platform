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

#[tokio::test]
async fn sync_now_fires_completion_when_not_quiescing() {
    let (mgr, counter) = make_manager();
    mgr.sync_now().await;
    assert_eq!(counter.completions.load(AtomicOrdering::SeqCst), 1);
    assert!(!mgr.is_syncing());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quiesce_blocks_until_in_flight_pass_drains() {
    let (mgr, _counter) = make_manager();

    let holder = Arc::clone(&mgr);
    let pass = tokio::spawn(async move {
        assert!(holder
            .control
            .is_syncing
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok());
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
    assert!(mgr.is_syncing());

    tokio::time::timeout(Duration::from_secs(2), &mut quiesce_fut)
        .await
        .expect("quiesce did not return after the pass drained");

    assert!(!mgr.control.quiescing.is_closed());
    assert!(!mgr.is_syncing());
    pass.await.unwrap();
}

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
    assert!(!drained);
    assert!(mgr.control.quiescing.is_closed());

    mgr.control.is_syncing.store(false, Ordering::Release);
    assert!(mgr.quiesce().await);
    assert!(!mgr.control.quiescing.is_closed());
}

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
    assert_eq!(counter.completions.load(AtomicOrdering::SeqCst), 0);

    drop(guard);

    // Admission is restored for ordinary use once the mutation is done.
    assert!(!mgr.control.quiescing.is_closed());
    mgr.sync_now().await;
    assert_eq!(counter.completions.load(AtomicOrdering::SeqCst), 1);
}

#[tokio::test]
async fn overlapping_quiesce_guards_reopen_only_after_the_last_drop() {
    let (mgr, _counter) = make_manager();

    let outer = mgr.quiesce_held().await.unwrap();
    let inner = mgr.quiesce_held().await.unwrap();

    drop(inner);
    assert!(mgr.control.quiescing.is_closed());

    drop(outer);
    assert!(!mgr.control.quiescing.is_closed());
}

#[tokio::test]
async fn quiesce_sealed_never_reopens_admission() {
    let (mgr, counter) = make_manager();

    assert!(mgr.quiesce_sealed_within(Duration::from_secs(1)).await);
    assert!(mgr.control.quiescing.is_closed());

    assert!(mgr.sync_now().await.is_empty());
    assert_eq!(counter.completions.load(AtomicOrdering::SeqCst), 0);

    // Not even an explicit drain reopens a sealed gate.
    assert!(mgr.quiesce().await);
    assert!(mgr.control.quiescing.is_closed());
    assert!(mgr.sync_now().await.is_empty());
    assert_eq!(counter.completions.load(AtomicOrdering::SeqCst), 0);
}

#[tokio::test]
async fn sync_wallet_is_refused_while_admission_is_shut() {
    let (mgr, _counter) = make_manager();

    let _guard = mgr.quiesce_held().await.unwrap();

    let error = mgr
        .sync_wallet(&[7u8; 32])
        .await
        .expect_err("a per-wallet sync must be refused while a reset holds the gate");
    std::assert_matches!(
        error,
        PlatformWalletError::AddressSync(_),
        "expected an AddressSync refusal, got {error:?}"
    );
    assert!(!mgr.is_syncing());
}

/// Regression for dashpay/platform#5222: a `quiesce` that timed out
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn start_resumes_passes_once_a_timed_out_drains_pass_clears() {
    let (mgr, counter) = make_manager();

    // Wedge a pass, then let a bounded quiesce time out on it.
    assert!(mgr.wedge_sync_slot_for_test());
    assert!(!mgr.quiesce_within(Duration::from_millis(50)).await);
    assert!(mgr.control.quiescing.is_closed());

    // A restart behind the still-wedged pass must not run a pass. The
    // loop's first attempt loses the slot CAS to the wedge; it then
    // polls at `LATCHED_RETRY_INTERVAL`, not the 15 s default.
    Arc::clone(&mgr).start();
    assert!(mgr.is_running());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(mgr.control.quiescing.is_closed());
    assert_eq!(counter.completions.load(AtomicOrdering::SeqCst), 0);

    // The wedged pass drains: the running loop reopens the gate and
    // its next pass completes.
    mgr.control.is_syncing.store(false, Ordering::Release);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while counter.completions.load(AtomicOrdering::SeqCst) == 0 {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!mgr.control.quiescing.is_closed());

    mgr.stop();
    assert!(mgr.quiesce().await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn start_reopens_a_latched_gate_when_the_wedged_pass_is_gone() {
    let (mgr, counter) = make_manager();

    assert!(mgr.wedge_sync_slot_for_test());
    assert!(!mgr.quiesce_within(Duration::from_millis(50)).await);
    mgr.control.is_syncing.store(false, Ordering::Release);
    assert!(mgr.control.quiescing.is_closed());

    Arc::clone(&mgr).start();
    assert!(!mgr.control.quiescing.is_closed());

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while counter.completions.load(AtomicOrdering::SeqCst) == 0 {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    mgr.stop();
    assert!(mgr.quiesce().await);
}

#[tokio::test]
async fn sync_now_reopens_a_drained_latch() {
    let (mgr, counter) = make_manager();

    assert!(mgr.wedge_sync_slot_for_test());
    assert!(!mgr.quiesce_within(Duration::from_millis(50)).await);
    mgr.sync_now().await;
    assert_eq!(counter.completions.load(AtomicOrdering::SeqCst), 0);
    assert!(mgr.control.quiescing.is_closed());

    mgr.control.is_syncing.store(false, Ordering::Release);
    mgr.sync_now().await;
    assert_eq!(counter.completions.load(AtomicOrdering::SeqCst), 1);
    assert!(!mgr.control.quiescing.is_closed());
}
