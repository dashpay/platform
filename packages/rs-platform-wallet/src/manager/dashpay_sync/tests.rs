use super::*;

use key_wallet::mnemonic::Mnemonic;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::Network;

use crate::changeset::{
    ClientStartState, PersistenceError, PlatformWalletChangeSet, PlatformWalletPersistence,
};
use crate::events::{EventHandler, PlatformEventHandler};
use crate::PlatformWalletManager;

// Canonical all-`abandon` BIP-39 test vector. Deterministic, so the
// wallet id is reproducible across runs.
const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
     abandon abandon abandon abandon abandon about";

/// No-op persister: these tests don't need the real persistence
/// pipeline, just a handle satisfying the manager constructor.
struct NoopPersister;

impl PlatformWalletPersistence for NoopPersister {
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

struct NoopEventHandler;
impl EventHandler for NoopEventHandler {}
impl PlatformEventHandler for NoopEventHandler {}

/// Build a manager over a mock SDK. None of the tests below reach
/// the network: the wallets they register carry zero identities, so
/// each `dashpay_sync()` iterates an empty identity set and returns
/// `Ok(())` without issuing a query.
fn make_manager() -> Arc<PlatformWalletManager<NoopPersister>> {
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap());
    let persister = Arc::new(NoopPersister);
    let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    Arc::new(PlatformWalletManager::new(sdk, persister, event_handler))
}

/// Register a fresh wallet on the manager and return its id.
/// `Some(0)` birth height skips the SPV-tip lookup so the test never
/// consults SPV. A fresh wallet carries no managed identities — so
/// it carries **zero watched tokens** in the
/// [`IdentitySyncManager`](crate::manager::identity_sync::IdentitySyncManager)
/// registry, which is exactly the case that registry-driven DashPay
/// sync would skip.
async fn register_test_wallet(manager: &Arc<PlatformWalletManager<NoopPersister>>) -> WalletId {
    let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap();
    let seed_bytes = mnemonic.to_seed("");
    let wallet = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &seed_bytes,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("wallet registration should succeed");
    wallet.wallet_id()
}

#[tokio::test]
async fn recurring_pass_syncs_every_wallet_including_zero_token_identities() {
    let manager = make_manager();
    let wallet_id = register_test_wallet(&manager).await;

    // Precondition: the token registry is empty (the wallet has no
    // identities, hence no watched tokens). A registry-driven sweep
    // would have nothing to iterate and would skip this wallet.
    assert_eq!(manager.identity_sync().try_queue_depth().unwrap_or(0), 0);

    // Run one recurring DashPay sweep.
    let summary = manager.dashpay_sync().sync_now().await;

    // The wallet was swept despite watching zero tokens.
    assert!(summary.wallet_results.contains_key(&wallet_id));
    assert_eq!(summary.success_count(), 1);
    assert_eq!(summary.error_count(), 0);
    assert!(manager.dashpay_sync().last_sync_unix_seconds().is_some());
}

#[tokio::test]
async fn sync_now_is_reentrant_safe() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    // Take the `is_syncing` slot exactly as a real pass does, so the
    // concurrent `sync_now` below observes a pass in flight.
    assert!(mgr.wedge_sync_slot_for_test());

    // While the slot is held, `sync_now` must bail with an empty
    // summary rather than running a second overlapping pass.
    let summary = mgr.sync_now().await;
    assert!(summary.is_empty());
    assert_eq!(summary.sync_unix_seconds, 0);
    assert_eq!(mgr.last_sync_unix_seconds(), None);
    assert!(mgr.is_syncing());

    // Release the slot — a subsequent pass works normally.
    mgr.release_sync_slot_for_test();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quiesce_blocks_until_in_flight_pass_drains() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    // Hold the slot as an in-flight pass would, for exactly as long as
    // the test decides — no timer the test could miss on a loaded runner.
    assert!(mgr.wedge_sync_slot_for_test());

    let quiesce_fut = mgr.quiesce();
    tokio::pin!(quiesce_fut);

    // While the pass holds the slot, quiesce must stay pending, with
    // admission already shut.
    assert!(futures::poll!(quiesce_fut.as_mut()).is_pending());
    assert!(mgr.sync_admission_closed());
    assert!(mgr.is_syncing());

    // Once the pass drains, quiesce must return, with admission reopened.
    mgr.release_sync_slot_for_test();
    let drained = tokio::time::timeout(Duration::from_secs(2), quiesce_fut)
        .await
        .expect("quiesce did not return after the pass drained");
    assert!(drained);
    assert!(!mgr.sync_admission_closed());
    assert!(!mgr.is_syncing());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quiesce_within_times_out_and_leaves_gate_up_when_pass_never_drains() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    // Wedge: take the slot exactly as a real pass would and never
    // release it (stands in for a pass stalled in an await).
    assert!(mgr.wedge_sync_slot_for_test());

    let drained = tokio::time::timeout(
        Duration::from_secs(2),
        mgr.quiesce_within(Duration::from_millis(100)),
    )
    .await
    .expect("bounded quiesce must return at its deadline");
    assert!(!drained);
    assert!(mgr.sync_admission_closed());

    // Release the wedge; the next quiesce drains and reopens the gate.
    mgr.release_sync_slot_for_test();
    assert!(mgr.quiesce().await);
    assert!(!mgr.sync_admission_closed());
}

#[tokio::test]
async fn sync_now_bails_when_quiescing() {
    let manager = make_manager();
    let _wallet_id = register_test_wallet(&manager).await;
    let mgr = manager.dashpay_sync_arc();

    // Raise the gate as an in-flight `quiesce()` would (a drain holds
    // the gate from its first instruction).
    let gate_hold = mgr
        .quiesce_held_within(Duration::from_secs(1))
        .await
        .expect("an idle coordinator must drain immediately");

    let summary = mgr.sync_now().await;

    // Empty summary (the registered wallet was NOT swept), slot
    // released so a later (post-quiesce) pass can still run.
    assert!(summary.is_empty());
    assert!(!mgr.is_syncing());
    drop(gate_hold);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stop_then_quick_start_keeps_new_loop_cancellable() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    // Loop A starts (empty wallet set → each pass is a no-op, no I/O).
    Arc::clone(&mgr).start();
    assert!(mgr.is_running());

    // stop() cancels loop A; the running flag clears immediately.
    mgr.stop();
    assert!(!mgr.is_running());

    // Loop B starts before loop A has necessarily drained. The registry
    // reaps the prior generation under the start slot lock and installs a
    // fresh generation, so A's later epilogue cannot clear B's token.
    Arc::clone(&mgr).start();
    assert!(mgr.is_running());

    // A real shutdown still cancels loop B and joins it cleanly — proof
    // B stayed cancellable after A's stale exit.
    mgr.stop();
    assert!(!mgr.is_running());
    let report = manager.shutdown().await;
    assert!(
        report.all_clean(),
        "clean shutdown after restart: {report:?}"
    );
}

#[tokio::test]
async fn interval_round_trip() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    assert_eq!(
        mgr.interval(),
        Duration::from_secs(DEFAULT_SYNC_INTERVAL_SECS)
    );

    mgr.set_interval(Duration::from_secs(0));
    assert_eq!(mgr.interval(), Duration::from_secs(1));

    mgr.set_interval(Duration::from_secs(120));
    assert_eq!(mgr.interval(), Duration::from_secs(120));
}

/// Poll until the coordinator has stamped a completed pass.
async fn wait_for_a_pass(stamped: impl Fn() -> bool, what: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !stamped() {
        assert!(tokio::time::Instant::now() < deadline, "{what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn should_bar_passes_until_the_quiesce_guard_drops() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    let guard = mgr
        .quiesce_held_within(Duration::from_secs(1))
        .await
        .expect("an idle coordinator must drain immediately");
    assert!(mgr.sync_admission_closed());

    assert!(mgr.sync_now().await.is_empty());
    assert_eq!(mgr.last_sync_unix_seconds(), None);
    assert!(!mgr.is_syncing());

    drop(guard);

    assert!(!mgr.sync_admission_closed());
    mgr.sync_now().await;
    assert!(mgr.last_sync_unix_seconds().is_some());
}

#[tokio::test]
async fn should_reopen_admission_only_after_the_last_quiesce_guard_drops() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    let outer = mgr
        .quiesce_held_within(Duration::from_secs(1))
        .await
        .unwrap();
    let inner = mgr
        .quiesce_held_within(Duration::from_secs(1))
        .await
        .unwrap();

    drop(inner);
    assert!(mgr.sync_admission_closed());

    drop(outer);
    assert!(!mgr.sync_admission_closed());
}

#[tokio::test]
async fn should_never_reopen_admission_after_a_sealed_quiesce() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    assert!(mgr.quiesce_sealed_within(Duration::from_secs(1)).await);
    assert!(mgr.sync_admission_closed());

    assert!(mgr.sync_now().await.is_empty());
    assert_eq!(mgr.last_sync_unix_seconds(), None);

    assert!(mgr.quiesce().await);
    assert!(mgr.sync_admission_closed());
    assert!(mgr.sync_now().await.is_empty());
    assert_eq!(mgr.last_sync_unix_seconds(), None);
    assert!(!mgr.is_syncing());
}

#[tokio::test]
async fn should_seal_admission_even_when_the_sealed_quiesce_times_out() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();
    assert!(mgr.wedge_sync_slot_for_test());

    assert!(!mgr.quiesce_sealed_within(Duration::from_millis(50)).await);

    mgr.release_sync_slot_for_test();
    assert!(mgr.sync_now().await.is_empty());
    assert!(mgr.sync_admission_closed());
    assert_eq!(mgr.last_sync_unix_seconds(), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_resume_passes_once_the_wedged_pass_drains_after_start() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    assert!(mgr.wedge_sync_slot_for_test());
    assert!(!mgr.quiesce_within(Duration::from_millis(50)).await);
    assert!(mgr.sync_admission_closed());

    // The loop's first attempt loses the slot CAS to the wedge; it then
    // polls at `LATCHED_RETRY_INTERVAL`, not the 15 s default.
    Arc::clone(&mgr).start();
    assert!(mgr.is_running());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(mgr.sync_admission_closed());
    assert_eq!(mgr.last_sync_unix_seconds(), None);

    mgr.release_sync_slot_for_test();
    wait_for_a_pass(
        || mgr.last_sync_unix_seconds().is_some(),
        "loop never resumed passes after the wedged pass drained",
    )
    .await;
    assert!(!mgr.sync_admission_closed());

    mgr.stop();
    assert!(mgr.quiesce().await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_reopen_a_latched_gate_on_start_when_the_wedged_pass_is_gone() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    assert!(mgr.wedge_sync_slot_for_test());
    assert!(!mgr.quiesce_within(Duration::from_millis(50)).await);
    mgr.release_sync_slot_for_test();
    assert!(mgr.sync_admission_closed());

    Arc::clone(&mgr).start();
    assert!(!mgr.sync_admission_closed());

    wait_for_a_pass(
        || mgr.last_sync_unix_seconds().is_some(),
        "loop never ran a pass after start cleared the latch",
    )
    .await;

    mgr.stop();
    assert!(mgr.quiesce().await);
}

#[tokio::test]
async fn should_reopen_a_drained_latch_on_sync_now() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    assert!(mgr.wedge_sync_slot_for_test());
    assert!(!mgr.quiesce_within(Duration::from_millis(50)).await);
    assert!(mgr.sync_now().await.is_empty());
    assert_eq!(mgr.last_sync_unix_seconds(), None);
    assert!(mgr.sync_admission_closed());

    mgr.release_sync_slot_for_test();
    mgr.sync_now().await;
    assert!(mgr.last_sync_unix_seconds().is_some());
    assert!(!mgr.sync_admission_closed());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_run_first_pass_immediately_after_start() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    Arc::clone(&mgr).start();
    wait_for_a_pass(
        || mgr.last_sync_unix_seconds().is_some(),
        "the loop never ran its first pass",
    )
    .await;

    mgr.stop();
    assert!(mgr.quiesce().await);
}

#[tokio::test]
async fn should_not_stamp_sync_now_refused_by_a_shut_gate() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();
    let _guard = mgr
        .quiesce_held_within(Duration::from_secs(1))
        .await
        .unwrap();

    let summary = mgr.sync_now().await;

    assert_eq!(summary.sync_unix_seconds, 0);
    assert_eq!(mgr.last_sync_unix_seconds(), None);
}

#[tokio::test]
async fn should_stamp_a_completed_pass() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    let summary = mgr.sync_now().await;

    assert_ne!(summary.sync_unix_seconds, 0);
    assert_eq!(
        mgr.last_sync_unix_seconds(),
        Some(summary.sync_unix_seconds)
    );
    assert!(!mgr.is_syncing());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_ignore_start_when_loop_is_running() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    Arc::clone(&mgr).start();
    assert!(mgr.is_running());

    Arc::clone(&mgr).start();
    assert!(mgr.is_running());

    mgr.stop();
    assert!(!mgr.is_running());
    let report = manager.shutdown().await;
    assert!(report.all_clean(), "clean join: {report:?}");
    assert_eq!(report.detached, 0);
}
