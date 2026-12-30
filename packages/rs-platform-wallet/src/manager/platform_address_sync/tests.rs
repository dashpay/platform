use super::*;

use std::sync::{
    atomic::{AtomicUsize, Ordering as AtomicOrdering},
    OnceLock, Weak,
};

use dash_spv::EventHandler;

use crate::events::PlatformEventHandler;

/// Event handler that just counts `on_platform_address_sync_completed` dispatches. Stands in for
/// the host's FFI handler so we can assert the quiescing gate suppresses the completion callback.
/// It also records how many dispatches arrived while the coordinator still held its `is_syncing`
/// slot.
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

fn make_manager() -> (Arc<PlatformAddressSyncManager>, Arc<CompletionCounter>) {
    let (manager, counter, _registry) = make_manager_with_registry();
    (manager, counter)
}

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
    counter.manager.set(Arc::downgrade(&manager)).unwrap();
    (manager, counter, registry)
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

    assert!(mgr.wedge_sync_slot_for_test());

    let quiesce_fut = mgr.quiesce();
    tokio::pin!(quiesce_fut);

    assert!(futures::poll!(quiesce_fut.as_mut()).is_pending());
    assert!(mgr.sync_admission_closed());
    assert!(mgr.is_syncing());

    mgr.release_sync_slot_for_test();
    let drained = tokio::time::timeout(Duration::from_secs(2), quiesce_fut)
        .await
        .unwrap();
    assert!(drained);
    assert!(!mgr.sync_admission_closed());
    assert!(!mgr.is_syncing());
}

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
    assert!(!drained);
    assert!(mgr.sync_admission_closed());

    mgr.release_sync_slot_for_test();
    assert!(mgr.quiesce().await);
    assert!(!mgr.sync_admission_closed());
}

#[tokio::test]
async fn sync_now_bails_when_quiescing() {
    let (mgr, counter) = make_manager();

    let gate_hold = mgr.quiesce_held().await.unwrap();

    let summary = mgr.sync_now().await;

    assert!(summary.is_empty());
    assert_eq!(counter.completions.load(AtomicOrdering::SeqCst), 0);
    assert!(!mgr.is_syncing());
    drop(gate_hold);
}

#[tokio::test]
async fn quiesce_held_bars_passes_until_the_guard_drops() {
    let (mgr, counter) = make_manager();

    let guard = mgr.quiesce_held().await.unwrap();

    // Stand-in for the mutation the holder performs (the per-wallet
    // reset): a pass dispatched concurrently must not run.
    assert!(mgr.sync_now().await.is_empty());
    assert_eq!(counter.completions.load(AtomicOrdering::SeqCst), 0);

    drop(guard);

    assert!(!mgr.sync_admission_closed());
    mgr.sync_now().await;
    assert_eq!(counter.completions.load(AtomicOrdering::SeqCst), 1);
}

#[tokio::test]
async fn overlapping_quiesce_guards_reopen_only_after_the_last_drop() {
    let (mgr, _counter) = make_manager();

    let outer = mgr.quiesce_held().await.unwrap();
    let inner = mgr.quiesce_held().await.unwrap();

    drop(inner);
    assert!(mgr.sync_admission_closed());

    drop(outer);
    assert!(!mgr.sync_admission_closed());
}

#[tokio::test]
async fn quiesce_sealed_never_reopens_admission() {
    let (mgr, counter) = make_manager();

    assert!(mgr.quiesce_sealed_within(Duration::from_secs(1)).await);
    assert!(mgr.sync_admission_closed());

    assert!(mgr.sync_now().await.is_empty());
    assert_eq!(counter.completions.load(AtomicOrdering::SeqCst), 0);

    assert!(mgr.quiesce().await);
    assert!(mgr.sync_admission_closed());
    assert!(mgr.sync_now().await.is_empty());
    assert_eq!(counter.completions.load(AtomicOrdering::SeqCst), 0);
}

#[tokio::test]
async fn sync_wallet_is_refused_while_admission_is_shut() {
    let (mgr, _counter) = make_manager();

    let _guard = mgr.quiesce_held().await.unwrap();

    let error = mgr.sync_wallet(&[7u8; 32]).await.unwrap_err();
    std::assert_matches!(error, PlatformWalletError::AddressSync(_));
    assert!(!mgr.is_syncing());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn start_resumes_passes_once_a_timed_out_drains_pass_clears() {
    let (mgr, counter) = make_manager();

    assert!(mgr.wedge_sync_slot_for_test());
    assert!(!mgr.quiesce_within(Duration::from_millis(50)).await);
    assert!(mgr.sync_admission_closed());

    // A restart behind the still-wedged pass must not run a pass. The
    // loop's first attempt loses the slot CAS to the wedge; it then
    // polls at `LATCHED_RETRY_INTERVAL`, not the 15 s default.
    Arc::clone(&mgr).start();
    assert!(mgr.is_running());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(mgr.sync_admission_closed());
    assert_eq!(counter.completions.load(AtomicOrdering::SeqCst), 0);

    mgr.release_sync_slot_for_test();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while counter.completions.load(AtomicOrdering::SeqCst) == 0 {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!mgr.sync_admission_closed());

    mgr.stop();
    assert!(mgr.quiesce().await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn start_reopens_a_latched_gate_when_the_wedged_pass_is_gone() {
    let (mgr, counter) = make_manager();

    assert!(mgr.wedge_sync_slot_for_test());
    assert!(!mgr.quiesce_within(Duration::from_millis(50)).await);
    mgr.release_sync_slot_for_test();
    assert!(mgr.sync_admission_closed());

    Arc::clone(&mgr).start();
    assert!(!mgr.sync_admission_closed());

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
    assert!(mgr.sync_admission_closed());

    mgr.release_sync_slot_for_test();
    mgr.sync_now().await;
    assert_eq!(counter.completions.load(AtomicOrdering::SeqCst), 1);
    assert!(!mgr.sync_admission_closed());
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

#[tokio::test]
async fn should_stamp_a_completed_pass() {
    let (mgr, _counter) = make_manager();
    assert_eq!(mgr.last_sync_unix_seconds(), None);

    let summary = mgr.sync_now().await;

    assert_ne!(summary.sync_unix_seconds, 0);
    assert_eq!(
        mgr.last_sync_unix_seconds(),
        Some(summary.sync_unix_seconds)
    );
}

#[tokio::test]
async fn should_dispatch_completion_before_releasing_the_slot() {
    let (mgr, counter) = make_manager();

    mgr.sync_now().await;

    assert_eq!(counter.completions.load(AtomicOrdering::SeqCst), 1);
    assert_eq!(
        counter
            .dispatched_with_slot_held
            .load(AtomicOrdering::SeqCst),
        1
    );
    assert!(!mgr.is_syncing());
}

#[tokio::test]
async fn should_skip_sync_now_while_slot_is_held() {
    let (mgr, counter) = make_manager();
    assert!(mgr.wedge_sync_slot_for_test());

    let summary = mgr.sync_now().await;

    assert!(summary.is_empty());
    assert_eq!(summary.sync_unix_seconds, 0);
    assert_eq!(counter.completions.load(AtomicOrdering::SeqCst), 0);
    assert_eq!(mgr.last_sync_unix_seconds(), None);
    assert!(mgr.is_syncing());
    assert!(!mgr.sync_admission_closed());

    mgr.release_sync_slot_for_test();
    mgr.sync_now().await;
    assert_eq!(counter.completions.load(AtomicOrdering::SeqCst), 1);
}

#[tokio::test]
async fn should_not_stamp_sync_now_refused_by_a_shut_gate() {
    let (mgr, _counter) = make_manager();
    let _guard = mgr.quiesce_held().await.unwrap();

    let summary = mgr.sync_now().await;

    assert_eq!(summary.sync_unix_seconds, 0);
    assert_eq!(mgr.last_sync_unix_seconds(), None);
}

#[tokio::test]
async fn should_return_busy_error_when_slot_is_held() {
    let (mgr, _counter) = make_manager();
    assert!(mgr.wedge_sync_slot_for_test());

    let error = mgr.sync_wallet(&[7u8; 32]).await.unwrap_err();

    match error {
        PlatformWalletError::AddressSync(message) => assert_eq!(
            message,
            "a platform-address sync pass is already in flight; retry once it completes"
        ),
        other => panic!("expected an AddressSync refusal, got {other:?}"),
    }
    assert!(mgr.is_syncing());
}

#[tokio::test]
async fn should_return_quiescing_error_when_admission_is_shut() {
    let (mgr, _counter) = make_manager();
    let _guard = mgr.quiesce_held().await.unwrap();

    let error = mgr.sync_wallet(&[7u8; 32]).await.unwrap_err();

    match error {
        PlatformWalletError::AddressSync(message) => assert_eq!(
            message,
            "platform-address sync is quiescing; retry once the reset / teardown completes"
        ),
        other => panic!("expected an AddressSync refusal, got {other:?}"),
    }
    assert!(!mgr.is_syncing());
}

#[tokio::test]
async fn should_admit_sync_wallet_and_release_the_slot_for_an_unknown_wallet() {
    let (mgr, counter) = make_manager();

    assert!(mgr.wedge_sync_slot_for_test());
    assert!(!mgr.quiesce_within(Duration::from_millis(50)).await);
    mgr.release_sync_slot_for_test();
    assert!(mgr.sync_admission_closed());

    let error = mgr.sync_wallet(&[7u8; 32]).await.unwrap_err();

    std::assert_matches!(error, PlatformWalletError::WalletNotFound(_));
    assert!(!mgr.sync_admission_closed());
    assert!(!mgr.is_syncing());
    assert_eq!(counter.completions.load(AtomicOrdering::SeqCst), 0);
    assert_eq!(mgr.last_sync_unix_seconds(), None);
}

#[tokio::test]
async fn should_seal_admission_even_when_the_sealed_quiesce_times_out() {
    let (mgr, counter) = make_manager();
    assert!(mgr.wedge_sync_slot_for_test());

    assert!(!mgr.quiesce_sealed_within(Duration::from_millis(50)).await);

    mgr.release_sync_slot_for_test();
    assert!(mgr.sync_now().await.is_empty());
    assert!(mgr.sync_admission_closed());
    assert_eq!(counter.completions.load(AtomicOrdering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_run_first_pass_immediately_after_start() {
    let (mgr, counter) = make_manager();

    Arc::clone(&mgr).start();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while counter.completions.load(AtomicOrdering::SeqCst) == 0 {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(mgr.last_sync_unix_seconds().is_some());

    mgr.stop();
    assert!(mgr.quiesce().await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_ignore_start_when_loop_is_running() {
    let (mgr, counter, registry) = make_manager_with_registry();

    Arc::clone(&mgr).start();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while counter.completions.load(AtomicOrdering::SeqCst) == 0 {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    Arc::clone(&mgr).start();
    assert!(mgr.is_running());
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(counter.completions.load(AtomicOrdering::SeqCst), 1);

    mgr.stop();
    assert!(!mgr.is_running());
    let report = registry.shutdown().await;
    assert!(report.all_clean(), "clean join: {report:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_keep_new_loop_cancellable_after_stop_then_quick_start() {
    let (mgr, _counter, registry) = make_manager_with_registry();

    Arc::clone(&mgr).start();
    assert!(mgr.is_running());

    mgr.stop();
    assert!(!mgr.is_running());

    Arc::clone(&mgr).start();
    assert!(mgr.is_running());

    mgr.stop();
    assert!(!mgr.is_running());
    let report = registry.shutdown().await;
    assert!(
        report.all_clean(),
        "clean shutdown after restart: {report:?}"
    );
}

/// Records the pass id of every completion it is handed.
struct PassIds(std::sync::Mutex<Vec<u64>>);

impl EventHandler for PassIds {}

impl PlatformEventHandler for PassIds {
    fn on_platform_address_sync_completed(&self, summary: &PlatformAddressSyncSummary) {
        self.0.lock().expect("not poisoned").push(summary.pass_id);
    }
}

fn make_manager_recording_pass_ids() -> (Arc<PlatformAddressSyncManager>, Arc<PassIds>) {
    let ids = Arc::new(PassIds(std::sync::Mutex::new(Vec::new())));
    let event_manager = Arc::new(PlatformEventManager::new(vec![
        Arc::clone(&ids) as Arc<dyn PlatformEventHandler>
    ]));
    let manager = Arc::new(PlatformAddressSyncManager::new(
        Arc::new(ArcSwap::from_pointee(BTreeMap::new())),
        event_manager,
        ThreadRegistry::<WalletWorker>::new(),
    ));
    (manager, ids)
}

#[tokio::test]
async fn should_number_passes_from_one_and_hand_the_event_the_summarys_id() {
    let (mgr, ids) = make_manager_recording_pass_ids();

    let first = mgr.sync_now().await;
    let second = mgr.sync_now().await;

    assert_eq!(first.pass_id, 1);
    assert_eq!(second.pass_id, 2);
    assert_eq!(*ids.0.lock().expect("not poisoned"), vec![1, 2]);
}

#[tokio::test]
async fn should_give_a_pass_that_did_not_run_no_id_and_keep_numbering_after_a_reset() {
    let (mgr, ids) = make_manager_recording_pass_ids();
    assert_eq!(mgr.sync_now().await.pass_id, 1);

    // A pass refused while the coordinator quiesces (as a reset of the sync
    // state does) runs nothing, sends nothing and takes no number.
    let guard = mgr.quiesce_held().await.expect("drains at once");
    let skipped = mgr.sync_now().await;
    assert_eq!(skipped.pass_id, 0);
    assert_eq!(skipped.sync_unix_seconds, 0);
    drop(guard);

    // The next pass after the reset is told apart from every earlier one.
    assert_eq!(mgr.sync_now().await.pass_id, 2);
    assert_eq!(*ids.0.lock().expect("not poisoned"), vec![1, 2]);
}

/// A shutdown waits for the searches for `P2pqkh` addresses under way, which write to the
/// store between their passes, and takes none afterwards.
#[tokio::test]
async fn should_wait_for_a_search_under_way_when_it_is_sealed_and_take_none_afterwards() {
    let (mgr, _counter) = make_manager();

    let under_way = mgr.discoveries.enter().expect("an open manager takes it");
    assert!(
        !mgr.quiesce_sealed_within(Duration::from_millis(100)).await,
        "a search is still under way"
    );
    assert!(mgr.discoveries.closed.is_stopped(), "it was told to end");
    drop(under_way);
    assert!(mgr.quiesce_sealed_within(Duration::from_millis(100)).await);

    assert!(mgr.discoveries.enter().is_none());
    // Before the wallet is looked up or a seed read.
    let no_seed = || panic!("a manager that shut down reads no seed");
    let refused = mgr
        .discover_p2pqkh_addresses(
            &[7u8; 32],
            dpp::identity::KeyType::ML_DSA_65,
            &no_seed,
            &crate::wallet::P2pqkhDiscoveryStop::new(),
        )
        .await
        .expect("the search ends well");
    assert_eq!(refused.end, crate::wallet::P2pqkhDiscoveryEnd::SyncClosed);
}
