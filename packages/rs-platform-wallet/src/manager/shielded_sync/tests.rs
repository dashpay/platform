use super::*;

use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

use dash_spv::EventHandler;
use drive_proof_verifier::types::{
    ShieldedEncryptedNote, ShieldedEncryptedNotes, ShieldedEncryptedNotesQuery,
};

use crate::events::PlatformEventHandler;
use crate::wallet::persister::{NoPlatformPersistence, WalletPersister};
use crate::wallet::shielded::{FileBackedShieldedStore, OrchardKeySet};

/// Counts `on_shielded_sync_completed` dispatches, standing in for the
/// host's FFI handler.
struct CompletionCounter {
    completions: AtomicUsize,
}

impl EventHandler for CompletionCounter {}

impl PlatformEventHandler for CompletionCounter {
    fn on_shielded_sync_completed(&self, _summary: &ShieldedSyncPassSummary) {
        self.completions.fetch_add(1, AtomicOrdering::SeqCst);
    }
}

/// A manager with an empty coordinator slot: `sync_now` still runs the
/// slot → gate → event protocol, which is all these tests exercise.
fn make_manager() -> (Arc<ShieldedSyncManager>, Arc<CompletionCounter>) {
    let counter = Arc::new(CompletionCounter {
        completions: AtomicUsize::new(0),
    });
    let event_manager = Arc::new(PlatformEventManager::new(vec![
        Arc::clone(&counter) as Arc<dyn PlatformEventHandler>
    ]));
    (
        Arc::new(ShieldedSyncManager::new(
            event_manager,
            Arc::new(RwLock::new(None)),
            ThreadRegistry::<WalletWorker>::new(),
        )),
        counter,
    )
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
        mgr.control
            .is_syncing
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok(),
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
        mgr.control.quiescing.is_closed(),
        "timed-out drain latches the gate"
    );

    // The loop's first attempt loses the slot CAS to the wedge; it then
    // polls at `LATCHED_RETRY_INTERVAL`, not the 60 s default.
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

/// The wedged pass is already gone when `start()` runs: the start
/// itself clears the latch.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn start_reopens_a_latched_gate_when_the_wedged_pass_is_gone() {
    let (mgr, counter) = make_manager();

    wedge_sync_slot(&mgr);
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
    assert!(
        mgr.control.quiescing.is_closed(),
        "latch stays while wedged"
    );

    mgr.control.is_syncing.store(false, Ordering::Release);
    mgr.sync_now(true).await;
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
        let _slot = SyncSlotGuard(&holder.control.is_syncing);
        pass_cancel.cancelled().await;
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
