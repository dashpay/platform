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
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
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
    let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).expect("valid test mnemonic");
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

/// **The load-bearing assertion.** A recurring DashPay sync pass
/// must drive `dashpay_sync()` for **every** registered wallet —
/// including wallets whose identities watch **zero tokens**.
///
/// `IdentitySyncManager`'s registry skips identities with empty token
/// lists (`identity_sync.rs` filters `!row.tokens.is_empty()`), so a
/// DashPay coordinator driven off that registry would never sync a
/// token-less wallet. This test pins that the sweep is **wallet-driven,
/// not registry-driven**: the wallet is present in the `wallets` map
/// but absent from the token registry, and the sweep must still visit
/// it.
#[tokio::test]
async fn recurring_pass_syncs_every_wallet_including_zero_token_identities() {
    let manager = make_manager();
    let wallet_id = register_test_wallet(&manager).await;

    // Precondition: the token registry is empty (the wallet has no
    // identities, hence no watched tokens). A registry-driven sweep
    // would have nothing to iterate and would skip this wallet.
    assert_eq!(
        manager.identity_sync().try_queue_depth().unwrap_or(0),
        0,
        "token registry must be empty — this is the case registry-driven DashPay would skip"
    );

    // Run one recurring DashPay sweep.
    let summary = manager.dashpay_sync().sync_now().await;

    // The wallet was swept despite watching zero tokens.
    assert!(
        summary.wallet_results.contains_key(&wallet_id),
        "recurring DashPay sweep must visit every wallet, including zero-token ones"
    );
    assert_eq!(
        summary.success_count(),
        1,
        "the wallet's sync should succeed"
    );
    assert_eq!(summary.error_count(), 0);
    assert!(
        manager.dashpay_sync().last_sync_unix_seconds().is_some(),
        "a completed pass stamps last_sync_unix"
    );
}

/// `sync_now` is re-entrant-safe: a second concurrent call returns an
/// empty summary and does no work while a pass is in flight. We drive
/// the real `is_syncing` lifecycle directly (the pass body itself is
/// network-bound and not easily held open in a unit test).
#[tokio::test]
async fn sync_now_is_reentrant_safe() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    // Take the `is_syncing` slot exactly as a real pass does, so the
    // concurrent `sync_now` below observes a pass in flight.
    assert!(
        mgr.wedge_sync_slot_for_test(),
        "test should own the is_syncing slot"
    );

    // While the slot is held, `sync_now` must bail with an empty
    // summary rather than running a second overlapping pass.
    let summary = mgr.sync_now().await;
    assert!(
        summary.is_empty(),
        "re-entrant sync_now must return an empty summary"
    );
    assert_eq!(summary.sync_unix_seconds, 0, "0 means no pass ran");
    assert_eq!(mgr.last_sync_unix_seconds(), None);
    assert!(
        mgr.is_syncing(),
        "the losing call must not release the in-flight pass's slot"
    );

    // Release the slot — a subsequent pass works normally.
    mgr.release_sync_slot_for_test();
}

/// `quiesce()` must not return while a pass is in flight, and must
/// return promptly once the pass drains — the shutdown barrier that
/// guarantees no further `dashpay_sync()`/persister fan-out runs
/// after the manager is torn down.
///
/// Drives the real `is_syncing` lifecycle: the test takes the slot via
/// the same `compare_exchange` the real `sync_now` uses and holds it
/// (standing in for the pass body), then clears it. We assert
/// `quiesce()` is still pending while the flag is held and completes
/// after it falls.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quiesce_blocks_until_in_flight_pass_drains() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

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
/// a fresh one). A later successful quiesce reopens the gate. This is
/// the bound that keeps FFI `destroy` from blocking indefinitely on a
/// stalled network / persister await.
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
    assert!(!drained, "a wedged pass must be reported as non-drained");
    assert!(
        mgr.sync_admission_closed(),
        "gate must stay up after a timed-out drain"
    );

    // Release the wedge; the next quiesce drains and reopens the gate.
    mgr.release_sync_slot_for_test();
    assert!(mgr.quiesce().await);
    assert!(!mgr.sync_admission_closed());
}

/// A `sync_now()` invoked while `quiescing` is set must bail without
/// running the pass — the gate that prevents a pass slipping in
/// between `quiesce`'s `stop()` and its drain.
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

/// Regression: a `stop()` + quick `start()` must leave the NEW loop
/// running and cancellable — a stale prior generation's exit epilogue
/// must not clobber the new generation's cancellation token.
///
/// The failure this pins is a use-after-free across the FFI persister:
/// if the old loop's exit nulled the new loop's token, `is_running()`
/// would lie (`false` while the new loop runs) and a shutdown
/// `stop()`/`quiesce()` would silently no-op while the new loop kept
/// fanning out `persister.store(...)` through a freed context.
///
/// `stop()` / `is_running()` now route through the shared
/// `ThreadRegistry`, whose generation-guarded slot enforces this: a
/// restart reaps the prior generation under the start slot lock and the
/// prior's epilogue is gen-gated. The registry's own
/// `generation_match_epilogue_preserves_new_token` test pins the
/// primitive; this one pins the manager wiring through real
/// `start()`/`stop()` on live OS-thread loops.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stop_then_quick_start_keeps_new_loop_cancellable() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    // Loop A starts (empty wallet set → each pass is a no-op, no I/O).
    Arc::clone(&mgr).start();
    assert!(mgr.is_running());

    // stop() cancels loop A; the running flag clears immediately.
    mgr.stop();
    assert!(!mgr.is_running(), "stop() clears the running flag at once");

    // Loop B starts before loop A has necessarily drained. The registry
    // reaps the prior generation under the start slot lock and installs a
    // fresh generation, so A's later epilogue cannot clear B's token.
    Arc::clone(&mgr).start();
    assert!(mgr.is_running(), "loop B must be running after the restart");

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

/// `set_interval` clamps to >=1s and round-trips through `interval`.
/// The default matches the documented constant.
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

/// Admission stays shut for as long as the drain's guard is held and
/// is restored when it drops.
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
    assert_eq!(
        mgr.last_sync_unix_seconds(),
        None,
        "no pass may run while the guard is held"
    );
    assert!(!mgr.is_syncing(), "the slot must be released on the bail");

    drop(guard);

    assert!(!mgr.sync_admission_closed());
    mgr.sync_now().await;
    assert!(mgr.last_sync_unix_seconds().is_some());
}

/// Overlapping holders compose: the gate reopens only when the last
/// guard drops.
#[tokio::test]
async fn should_reopen_admission_only_after_the_last_quiesce_guard_drops() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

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

/// The shutdown drain seals the gate: no later pass or drain reopens
/// it.
#[tokio::test]
async fn should_never_reopen_admission_after_a_sealed_quiesce() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    assert!(mgr.quiesce_sealed_within(Duration::from_secs(1)).await);
    assert!(mgr.sync_admission_closed(), "seal must leave the gate shut");

    assert!(mgr.sync_now().await.is_empty());
    assert_eq!(mgr.last_sync_unix_seconds(), None);

    assert!(mgr.quiesce().await);
    assert!(mgr.sync_admission_closed());
    assert!(mgr.sync_now().await.is_empty());
    assert_eq!(mgr.last_sync_unix_seconds(), None);
    assert!(!mgr.is_syncing());
}

/// A sealed drain that times out still seals, and reports non-drained.
#[tokio::test]
async fn should_seal_admission_even_when_the_sealed_quiesce_times_out() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();
    assert!(mgr.wedge_sync_slot_for_test());

    assert!(!mgr.quiesce_sealed_within(Duration::from_millis(50)).await);

    mgr.release_sync_slot_for_test();
    assert!(mgr.sync_now().await.is_empty());
    assert!(
        mgr.sync_admission_closed(),
        "a sealed gate survives the drained-latch reopen"
    );
    assert_eq!(mgr.last_sync_unix_seconds(), None);
}

/// A loop started behind a pass a timed-out drain gave up on runs no
/// pass while that one is wedged, and resumes once it drains.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_resume_passes_once_the_wedged_pass_drains_after_start() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    assert!(mgr.wedge_sync_slot_for_test());
    assert!(!mgr.quiesce_within(Duration::from_millis(50)).await);
    assert!(
        mgr.sync_admission_closed(),
        "timed-out drain latches the gate"
    );

    // The loop's first attempt loses the slot CAS to the wedge; it then
    // polls at `LATCHED_RETRY_INTERVAL`, not the 15 s default.
    Arc::clone(&mgr).start();
    assert!(mgr.is_running());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        mgr.sync_admission_closed(),
        "gate stays latched while wedged"
    );
    assert_eq!(
        mgr.last_sync_unix_seconds(),
        None,
        "no pass may run behind a wedged one"
    );

    mgr.release_sync_slot_for_test();
    wait_for_a_pass(
        || mgr.last_sync_unix_seconds().is_some(),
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
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    assert!(mgr.wedge_sync_slot_for_test());
    assert!(!mgr.quiesce_within(Duration::from_millis(50)).await);
    mgr.release_sync_slot_for_test();
    assert!(
        mgr.sync_admission_closed(),
        "latch outlives the wedged pass"
    );

    Arc::clone(&mgr).start();
    assert!(!mgr.sync_admission_closed(), "start clears a stale latch");

    wait_for_a_pass(
        || mgr.last_sync_unix_seconds().is_some(),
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
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    assert!(mgr.wedge_sync_slot_for_test());
    assert!(!mgr.quiesce_within(Duration::from_millis(50)).await);
    assert!(mgr.sync_now().await.is_empty());
    assert_eq!(mgr.last_sync_unix_seconds(), None, "bails behind the wedge");
    assert!(mgr.sync_admission_closed(), "latch stays while wedged");

    mgr.release_sync_slot_for_test();
    mgr.sync_now().await;
    assert!(
        mgr.last_sync_unix_seconds().is_some(),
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

/// A refused `sync_now` behind a closed gate leaves no timestamp, in
/// the summary or on the coordinator.
#[tokio::test]
async fn should_not_stamp_sync_now_refused_by_a_shut_gate() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();
    let _guard = mgr
        .quiesce_held_within(Duration::from_secs(1))
        .await
        .expect("drain");

    let summary = mgr.sync_now().await;

    assert_eq!(summary.sync_unix_seconds, 0);
    assert_eq!(mgr.last_sync_unix_seconds(), None);
}

/// A pass that ran stamps the summary and the coordinator alike.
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

/// `start()` on a running loop is a no-op: the loop keeps running, one
/// `stop()` cancels it, and shutdown joins it cleanly.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_ignore_start_when_loop_is_running() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    Arc::clone(&mgr).start();
    assert!(mgr.is_running());

    Arc::clone(&mgr).start();
    assert!(mgr.is_running());

    mgr.stop();
    assert!(!mgr.is_running(), "one stop cancels the only loop");
    let report = manager.shutdown().await;
    assert!(report.all_clean(), "clean join: {report:?}");
    assert_eq!(report.detached, 0, "no second loop thread was left behind");
}
