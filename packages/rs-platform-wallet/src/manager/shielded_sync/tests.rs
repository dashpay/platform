use super::*;

use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
use std::sync::{OnceLock, Weak};

use dash_spv::EventHandler;
use drive_proof_verifier::types::{
    ShieldedEncryptedNote, ShieldedEncryptedNotes, ShieldedEncryptedNotesQuery,
};

use crate::events::PlatformEventHandler;
use crate::wallet::persister::{NoPlatformPersistence, WalletPersister};
use crate::wallet::shielded::{FileBackedShieldedStore, OrchardKeySet};

/// Counts `on_shielded_sync_completed` dispatches, standing in for the
/// host's FFI handler, and records how many of them arrived while the
/// coordinator still held its `is_syncing` slot.
struct CompletionCounter {
    completions: AtomicUsize,
    dispatched_with_slot_held: AtomicUsize,
    manager: OnceLock<Weak<ShieldedSyncManager>>,
}

impl EventHandler for CompletionCounter {}

impl PlatformEventHandler for CompletionCounter {
    fn on_shielded_sync_completed(&self, _summary: &ShieldedSyncPassSummary) {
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

/// A manager with an empty coordinator slot: `sync_now` still runs the
/// slot → gate → event protocol, which is all these tests exercise.
fn make_manager() -> (Arc<ShieldedSyncManager>, Arc<CompletionCounter>) {
    let parts = make_manager_parts();
    (parts.manager, parts.counter)
}

/// Everything a test may need to drive: the manager, its completion
/// counter, the coordinator slot it shares with the wallet manager,
/// and the registry that owns its loop thread.
struct ManagerParts {
    manager: Arc<ShieldedSyncManager>,
    counter: Arc<CompletionCounter>,
    coordinator_slot: Arc<RwLock<Option<Arc<NetworkShieldedCoordinator>>>>,
    registry: Arc<ThreadRegistry<WalletWorker>>,
}

fn make_manager_parts() -> ManagerParts {
    let counter = Arc::new(CompletionCounter {
        completions: AtomicUsize::new(0),
        dispatched_with_slot_held: AtomicUsize::new(0),
        manager: OnceLock::new(),
    });
    let event_manager = Arc::new(PlatformEventManager::new(vec![
        Arc::clone(&counter) as Arc<dyn PlatformEventHandler>
    ]));
    let coordinator_slot = Arc::new(RwLock::new(None));
    let registry = ThreadRegistry::<WalletWorker>::new();
    let manager = Arc::new(ShieldedSyncManager::new(
        event_manager,
        Arc::clone(&coordinator_slot),
        Arc::clone(&registry),
    ));
    counter
        .manager
        .set(Arc::downgrade(&manager))
        .expect("set once");
    ManagerParts {
        manager,
        counter,
        coordinator_slot,
        registry,
    }
}

/// A real coordinator over an empty store with no bound wallet: its
/// pass touches neither the network nor a persister and reports no
/// wallets.
fn empty_coordinator(dir: &std::path::Path) -> Arc<NetworkShieldedCoordinator> {
    let db_path = dir.join("tree.sqlite");
    let store = FileBackedShieldedStore::open_path(&db_path, 100).expect("open file store");
    Arc::new(NetworkShieldedCoordinator::new(
        Arc::new(dash_sdk::Sdk::new_mock()),
        dashcore::Network::Testnet,
        db_path,
        store,
    ))
}

/// A manager whose coordinator has one wallet registered and scans a
/// mock pool of two notes. With `gap`, the pool's second fetched range
/// holds a note as well: the first range ends short of the second one's
/// start, so the positions between them are in neither.
async fn make_manager_over_pool(
    dir: &std::path::Path,
    gap: bool,
) -> (Arc<ShieldedSyncManager>, Arc<CompletionCounter>) {
    let mut sdk = dash_sdk::Sdk::new_mock();
    let count = 2048
        * u32::from(
            sdk.version()
                .drive_abci
                .query
                .shielded_queries
                .max_query_chunks,
        );
    let opaque = |n: u8| {
        let mut cmx = [0u8; 32];
        cmx[0] = n;
        ShieldedEncryptedNote {
            cmx: cmx.to_vec(),
            nullifier: vec![0xAA; 32],
            cv_net: vec![],
            encrypted_note: vec![],
        }
    };
    let total_count = if gap { u64::from(count) + 1 } else { 2 };
    // The scan's window of 16 range fetches.
    for range in 0..16u64 {
        let notes = match range {
            0 => vec![opaque(1), opaque(2)],
            1 if gap => vec![opaque(3)],
            _ => Vec::new(),
        };
        sdk.mock()
            .expect_fetch(
                ShieldedEncryptedNotesQuery {
                    start_index: u64::from(count) * range,
                    count,
                },
                Some(ShieldedEncryptedNotes { notes, total_count }),
            )
            .await
            .expect("a pool range");
    }
    let db_path = dir.join("tree.sqlite");
    let coordinator = NetworkShieldedCoordinator::new(
        Arc::new(sdk),
        dashcore::Network::Testnet,
        db_path.clone(),
        FileBackedShieldedStore::open_path(&db_path, 100).expect("open the store"),
    );
    let wallet_id: WalletId = [0x11; 32];
    let views = OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, 0)
        .expect("derive viewing keys")
        .viewing_keys();
    coordinator
        .register_wallet(
            wallet_id,
            BTreeMap::from([(0u32, views)]),
            WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence)),
        )
        .await
        .expect("register the wallet");

    let counter = Arc::new(CompletionCounter {
        completions: AtomicUsize::new(0),
        dispatched_with_slot_held: AtomicUsize::new(0),
        manager: OnceLock::new(),
    });
    let event_manager = Arc::new(PlatformEventManager::new(vec![
        Arc::clone(&counter) as Arc<dyn PlatformEventHandler>
    ]));
    (
        Arc::new(ShieldedSyncManager::new(
            event_manager,
            Arc::new(RwLock::new(Some(Arc::new(coordinator)))),
            ThreadRegistry::<WalletWorker>::new(),
        )),
        counter,
    )
}

/// A pass whose scan stops at a gap between two fetched ranges
/// (dashpay/platform#6109) reconciled no wallet's ledger: it sets no
/// last-sync time and dispatches no completion, so a host does not read
/// an unchanged ledger as freshly scanned. A pass over a pool without
/// the gap sets and dispatches both.
#[tokio::test]
async fn should_report_no_completion_for_a_pass_whose_scan_stops_at_a_gap() {
    let dir = tempfile::tempdir().expect("a directory");
    let (mgr, counter) = make_manager_over_pool(dir.path(), true).await;

    let summary = mgr.sync_now(true).await;

    assert!(summary.is_empty(), "{summary:?}");
    assert_eq!(summary.sync_unix_seconds, 0);
    assert_eq!(mgr.last_sync_unix_seconds(), None);
    assert_eq!(counter.completions.load(AtomicOrdering::SeqCst), 0);
    assert!(!mgr.is_syncing(), "the pass released its slot");
    assert!(
        mgr.sync_wallet(&[0x11; 32], true)
            .await
            .expect("the pass does not fail")
            .is_none(),
        "a single wallet's pass reports nothing either"
    );

    let dir = tempfile::tempdir().expect("a directory");
    let (mgr, counter) = make_manager_over_pool(dir.path(), false).await;

    let summary = mgr.sync_now(true).await;

    assert_eq!(summary.success_count(), 1, "{summary:?}");
    assert!(mgr.last_sync_unix_seconds().is_some());
    assert_eq!(counter.completions.load(AtomicOrdering::SeqCst), 1);
}

fn wedge_sync_slot(mgr: &ShieldedSyncManager) {
    assert!(
        mgr.wedge_sync_slot_for_test(),
        "test should own the is_syncing slot"
    );
}

/// Regression for dashpay/platform#5222, traced on this coordinator in
/// Dash Wallet iOS: Sync Info → Stop during a pass longer than the
/// drain budget (`ErrorShutdownIncomplete`), then Sync Now / restart.
/// The loop reported running while every pass bailed on the latched
/// gate. Now the loop reopens the gate as soon as the wedged pass has
/// drained, and not before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn start_resumes_passes_once_a_timed_out_drains_pass_clears() {
    let (mgr, counter) = make_manager();

    wedge_sync_slot(&mgr);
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
        counter.completions.load(AtomicOrdering::SeqCst),
        0,
        "no pass may run behind a wedged one"
    );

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

/// The wedged pass is already gone when `start()` runs: the start
/// itself clears the latch.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn start_reopens_a_latched_gate_when_the_wedged_pass_is_gone() {
    let (mgr, counter) = make_manager();

    wedge_sync_slot(&mgr);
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

/// A one-shot `sync_now` with no loop running: the latch outlives the
/// wedged pass, and the direct call clears it itself (a restart is
/// not required).
#[tokio::test]
async fn sync_now_reopens_a_drained_latch() {
    let (mgr, counter) = make_manager();

    wedge_sync_slot(&mgr);
    assert!(!mgr.quiesce_within(Duration::from_millis(50)).await);
    assert!(
        mgr.sync_now(true).await.is_empty(),
        "bails behind the wedge"
    );
    assert!(mgr.sync_admission_closed(), "latch stays while wedged");

    mgr.release_sync_slot_for_test();
    mgr.sync_now(true).await;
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

/// `stop()` cancels the token the in-flight pass runs under and
/// rotates in a fresh one, so a pass started after the stop is not
/// born cancelled (dashpay/platform#5200).
#[tokio::test]
async fn should_cancel_current_pass_token_on_stop_and_rotate() {
    let (mgr, _counter) = make_manager();

    let in_flight = mgr.pass_token();
    assert!(!in_flight.is_cancelled());

    mgr.stop();
    assert!(in_flight.is_cancelled(), "stop cancels the running pass");
    assert!(
        !mgr.pass_token().is_cancelled(),
        "a pass after the stop runs under a fresh token"
    );
}

/// A pass that observes its token lets `quiesce()` drain right away,
/// instead of after the whole pass or the drain budget: the stop
/// inside the drain cancels the pass, the pass releases the slot, the
/// drain sees the falling edge.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_quiesce_promptly_when_pass_observes_cancellation() {
    let (mgr, _counter) = make_manager();

    // Stand-in for a pass parked in a network await that checks its
    // token: holds the slot until the manager cancels it.
    let holder = Arc::clone(&mgr);
    let pass = tokio::spawn(async move {
        // Token before the slot, as the production entry points do:
        // taken after, a quiesce that saw the occupied slot first
        // would have rotated the parent and this task would wait on
        // a fresh, uncancelled lineage.
        let pass_cancel = holder.pass_token();
        wedge_sync_slot(&holder);
        pass_cancel.cancelled().await;
        holder.release_sync_slot_for_test();
    });
    while !mgr.is_syncing() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    let drained = tokio::time::timeout(Duration::from_secs(2), mgr.quiesce())
        .await
        .expect("quiesce must not wait out the drain budget");
    assert!(drained, "the cancelled pass must drain");
    assert!(!mgr.is_syncing());
    pass.await.expect("pass task");
}

fn completions(counter: &CompletionCounter) -> usize {
    counter.completions.load(AtomicOrdering::SeqCst)
}

/// Poll until `counter` has seen at least one completion.
async fn wait_for_a_completion(counter: &CompletionCounter, what: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while completions(counter) == 0 {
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

/// A pass with no coordinator configured still completes: it stamps
/// the summary and the manager with its own clock and fires the
/// completion event exactly once.
#[tokio::test]
async fn should_dispatch_completion_once_per_pass() {
    let (mgr, counter) = make_manager();
    assert_eq!(mgr.last_sync_unix_seconds(), None);

    let summary = mgr.sync_now(true).await;

    assert_eq!(completions(&counter), 1);
    assert_ne!(summary.sync_unix_seconds, 0, "a pass that ran is stamped");
    assert_eq!(
        mgr.last_sync_unix_seconds(),
        Some(summary.sync_unix_seconds)
    );
    assert!(!mgr.is_syncing());

    mgr.sync_now(false).await;
    assert_eq!(completions(&counter), 2);
}

/// A pass run by a configured coordinator is stamped, recorded and
/// reported like any other. (Both the coordinator and the manager
/// read the wall clock, so this cannot tell whose stamp was kept.)
#[tokio::test]
async fn should_stamp_and_report_a_pass_run_by_the_coordinator() {
    let parts = make_manager_parts();
    let dir = tempfile::tempdir().expect("tempdir");
    *parts.coordinator_slot.write().await = Some(empty_coordinator(dir.path()));

    let summary = parts.manager.sync_now(true).await;

    assert!(summary.is_empty(), "no wallet is bound");
    assert_ne!(summary.sync_unix_seconds, 0);
    assert_eq!(
        parts.manager.last_sync_unix_seconds(),
        Some(summary.sync_unix_seconds)
    );
    assert_eq!(completions(&parts.counter), 1);
}

/// The completion event reaches the host while the pass still holds
/// `is_syncing`, so a drain waiting on the slot's falling edge also
/// waits out the host callback.
#[tokio::test]
async fn should_dispatch_completion_before_releasing_the_slot() {
    let (mgr, counter) = make_manager();

    mgr.sync_now(true).await;

    assert_eq!(completions(&counter), 1);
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
    wedge_sync_slot(&mgr);

    let summary = mgr.sync_now(true).await;

    assert!(summary.is_empty());
    assert_eq!(summary.sync_unix_seconds, 0, "0 means no pass ran");
    assert_eq!(completions(&counter), 0);
    assert_eq!(mgr.last_sync_unix_seconds(), None);
    assert!(
        mgr.is_syncing(),
        "the losing call must not release the in-flight pass's slot"
    );
    assert!(!mgr.sync_admission_closed());

    mgr.release_sync_slot_for_test();
    mgr.sync_now(true).await;
    assert_eq!(completions(&counter), 1);
}

/// A `sync_now` behind a closed gate runs no pass: empty unstamped
/// summary, no completion event, slot released again.
#[tokio::test]
async fn should_bail_sync_now_while_admission_is_shut() {
    let (mgr, counter) = make_manager();

    let gate_hold = mgr
        .quiesce_held()
        .await
        .expect("an idle coordinator must drain immediately");

    let summary = mgr.sync_now(true).await;

    assert!(summary.is_empty());
    assert_eq!(summary.sync_unix_seconds, 0);
    assert_eq!(completions(&counter), 0);
    assert_eq!(mgr.last_sync_unix_seconds(), None);
    assert!(!mgr.is_syncing(), "the slot must be released on the bail");
    drop(gate_hold);
}

/// A pass that never drains times the drain out and leaves the gate
/// latched; a later successful quiesce reopens it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_time_out_quiesce_and_leave_gate_latched_when_pass_never_drains() {
    let (mgr, _counter) = make_manager();
    wedge_sync_slot(&mgr);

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

/// Admission stays shut for as long as the drain's guard is held and
/// is restored when it drops.
#[tokio::test]
async fn should_bar_passes_until_the_quiesce_guard_drops() {
    let (mgr, counter) = make_manager();

    let guard = mgr
        .quiesce_held()
        .await
        .expect("an idle coordinator must drain immediately");
    assert!(mgr.sync_admission_closed());

    assert!(mgr.sync_now(true).await.is_empty());
    assert_eq!(completions(&counter), 0);

    drop(guard);

    assert!(!mgr.sync_admission_closed());
    mgr.sync_now(true).await;
    assert_eq!(completions(&counter), 1);
}

/// Overlapping holders compose: the gate reopens only when the last
/// guard drops.
#[tokio::test]
async fn should_reopen_admission_only_after_the_last_quiesce_guard_drops() {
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

/// The shutdown drain seals the gate: no later pass, drain or restart
/// reopens it.
#[tokio::test]
async fn should_never_reopen_admission_after_a_sealed_quiesce() {
    let (mgr, counter) = make_manager();

    assert!(mgr.quiesce_sealed_within(Duration::from_secs(1)).await);
    assert!(mgr.sync_admission_closed(), "seal must leave the gate shut");

    assert!(mgr.sync_now(true).await.is_empty());
    assert_eq!(completions(&counter), 0);

    assert!(mgr.quiesce().await);
    assert!(mgr.sync_admission_closed());
    assert!(mgr.sync_now(true).await.is_empty());
    assert_eq!(completions(&counter), 0);
    assert!(!mgr.is_syncing());
}

/// A sealed drain that times out still seals, and reports non-drained:
/// once the wedged pass is gone, a direct pass can neither reopen
/// admission nor stamp nor dispatch a completion.
#[tokio::test]
async fn should_seal_admission_even_when_the_sealed_quiesce_times_out() {
    let (mgr, counter) = make_manager();
    wedge_sync_slot(&mgr);

    assert!(!mgr.quiesce_sealed_within(Duration::from_millis(50)).await);

    mgr.release_sync_slot_for_test();
    assert!(mgr.sync_now(true).await.is_empty());
    assert!(
        mgr.sync_admission_closed(),
        "a sealed gate survives the drained-latch reopen"
    );
    assert_eq!(completions(&counter), 0);
    assert_eq!(mgr.last_sync_unix_seconds(), None);
    assert!(!mgr.is_syncing());
}

/// A drain cancels the pass token before it waits, so a pass that
/// took its token before the drain is on the cancelled lineage.
#[tokio::test]
async fn should_cancel_the_pass_token_when_quiescing() {
    let (mgr, _counter) = make_manager();
    let in_flight = mgr.pass_token();

    assert!(mgr.quiesce().await);

    assert!(in_flight.is_cancelled(), "the drain stops the pass");
    assert!(!mgr.pass_token().is_cancelled());
}

/// A pass stopped before its scan produced anything is not a
/// completed pass: no timestamp and no completion event.
///
/// The pass is parked on the coordinator-slot read (after it took its
/// token and the slot), stopped there, then released: with no
/// coordinator it yields the empty summary under a cancelled token.
/// Polling the pass by hand makes that order an assertion: a pass that
/// read the coordinator before claiming the slot fails here instead
/// of waiting on the lock this test holds.
#[tokio::test]
async fn should_not_stamp_or_dispatch_when_cancelled_pass_is_empty() {
    let parts = make_manager_parts();
    let mgr = Arc::clone(&parts.manager);

    let slot_writer = parts.coordinator_slot.write().await;
    let pass = mgr.sync_now(true);
    tokio::pin!(pass);
    assert!(
        futures::poll!(pass.as_mut()).is_pending(),
        "the pass must wait for the coordinator read lock"
    );
    assert!(
        mgr.is_syncing(),
        "the pass must claim the sync slot before reading the coordinator"
    );

    mgr.stop();
    drop(slot_writer);
    let summary = tokio::time::timeout(Duration::from_secs(5), pass)
        .await
        .expect("the pass must finish once the slot lock is released");

    assert!(summary.is_empty());
    assert_eq!(
        summary.sync_unix_seconds, 0,
        "a cut-short pass is unstamped"
    );
    assert_eq!(mgr.last_sync_unix_seconds(), None);
    assert_eq!(completions(&parts.counter), 0);
    assert!(!mgr.is_syncing());

    // The stop rotated the token: the next pass is not born cancelled.
    mgr.sync_now(true).await;
    assert_eq!(completions(&parts.counter), 1);
}

/// `sync_wallet` behind an in-flight pass reports `None` and leaves
/// that pass's slot alone.
#[tokio::test]
async fn should_return_none_when_slot_is_held() {
    let parts = make_manager_parts();
    let dir = tempfile::tempdir().expect("tempdir");
    *parts.coordinator_slot.write().await = Some(empty_coordinator(dir.path()));
    let mgr = parts.manager;
    wedge_sync_slot(&mgr);

    let outcome = mgr
        .sync_wallet(&[7u8; 32], true)
        .await
        .expect("a refusal is not an error");

    assert!(outcome.is_none());
    assert!(
        mgr.is_syncing(),
        "the refused call must not release the in-flight pass's slot"
    );
    assert!(!mgr.sync_admission_closed());
}

/// `sync_wallet` behind a closed gate reports `None` and releases the
/// slot it briefly claimed.
#[tokio::test]
async fn should_return_none_when_admission_is_shut() {
    let parts = make_manager_parts();
    let dir = tempfile::tempdir().expect("tempdir");
    *parts.coordinator_slot.write().await = Some(empty_coordinator(dir.path()));
    let mgr = parts.manager;
    let _guard = mgr.quiesce_held().await.expect("drain");

    let outcome = mgr
        .sync_wallet(&[7u8; 32], true)
        .await
        .expect("a refusal is not an error");

    assert!(outcome.is_none());
    assert!(!mgr.is_syncing(), "the slot must be released on the bail");
    assert!(mgr.sync_admission_closed());
}

/// An admitted `sync_wallet` for a wallet the coordinator does not
/// know reports `None`, fires no completion event, leaves no
/// timestamp, and clears a drained latch on the way in.
#[tokio::test]
async fn should_admit_sync_wallet_and_report_none_for_an_unbound_wallet() {
    let parts = make_manager_parts();
    let dir = tempfile::tempdir().expect("tempdir");
    *parts.coordinator_slot.write().await = Some(empty_coordinator(dir.path()));
    let mgr = parts.manager;

    wedge_sync_slot(&mgr);
    assert!(!mgr.quiesce_within(Duration::from_millis(50)).await);
    mgr.release_sync_slot_for_test();
    assert!(
        mgr.sync_admission_closed(),
        "latch outlives the wedged pass"
    );

    let outcome = mgr
        .sync_wallet(&[7u8; 32], true)
        .await
        .expect("the pass itself succeeds");

    assert!(outcome.is_none());
    assert!(!mgr.sync_admission_closed(), "the call cleared the latch");
    assert!(!mgr.is_syncing());
    assert_eq!(completions(&parts.counter), 0);
    assert_eq!(mgr.last_sync_unix_seconds(), None);
}

/// With no coordinator configured `sync_wallet` returns before it
/// reaches admission: a drained latch is left as it was.
#[tokio::test]
async fn should_leave_admission_untouched_when_sync_wallet_finds_no_coordinator() {
    let (mgr, _counter) = make_manager();

    wedge_sync_slot(&mgr);
    assert!(!mgr.quiesce_within(Duration::from_millis(50)).await);
    mgr.release_sync_slot_for_test();

    let outcome = mgr
        .sync_wallet(&[7u8; 32], true)
        .await
        .expect("no coordinator is not an error");

    assert!(outcome.is_none());
    assert!(
        mgr.sync_admission_closed(),
        "the coordinator read comes before admission"
    );
    assert!(!mgr.is_syncing());
}

/// The first pass runs as soon as the loop starts, not one interval
/// later (the default interval is far longer than the wait here).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_run_first_pass_immediately_after_start() {
    let (mgr, counter) = make_manager();

    Arc::clone(&mgr).start();
    wait_for_a_completion(&counter, "the loop never ran its first pass").await;
    assert!(mgr.last_sync_unix_seconds().is_some());

    assert!(mgr.quiesce().await);
}

/// `start()` on a running loop is a no-op: it neither restarts the loop
/// (which would run another immediate first pass) nor spawns a second.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_ignore_start_when_loop_is_running() {
    let parts = make_manager_parts();
    let mgr = parts.manager;

    Arc::clone(&mgr).start();
    wait_for_a_completion(&parts.counter, "the loop never ran its first pass").await;

    Arc::clone(&mgr).start();
    assert!(mgr.is_running());
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        completions(&parts.counter),
        1,
        "a second start must not run another first pass"
    );

    mgr.stop();
    assert!(!mgr.is_running(), "one stop cancels the only loop");
    let report = parts.registry.shutdown().await;
    assert!(report.all_clean(), "clean join: {report:?}");
}

/// A `stop()` followed at once by `start()` leaves the new loop
/// running and cancellable, and both generations join cleanly.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_keep_new_loop_cancellable_after_stop_then_quick_start() {
    let parts = make_manager_parts();
    let mgr = parts.manager;

    Arc::clone(&mgr).start();
    assert!(mgr.is_running());

    mgr.stop();
    assert!(!mgr.is_running(), "stop() clears the running flag at once");

    Arc::clone(&mgr).start();
    assert!(mgr.is_running(), "loop B must be running after the restart");

    mgr.stop();
    assert!(!mgr.is_running());
    let report = parts.registry.shutdown().await;
    assert!(
        report.all_clean(),
        "clean shutdown after restart: {report:?}"
    );
}
