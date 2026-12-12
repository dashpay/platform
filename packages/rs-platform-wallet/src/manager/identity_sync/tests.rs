use super::*;
use crate::test_support::noop_persistence;
use crate::test_support::NoopTestPersister as NoopPersister;

use crate::changeset::{PersistenceError, PlatformWalletChangeSet};
use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

struct RecordingPersister {
    stores: AtomicUsize,
}

impl RecordingPersister {
    fn new() -> Self {
        Self {
            stores: AtomicUsize::new(0),
        }
    }
}

impl PlatformWalletPersistence for RecordingPersister {
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        self.stores.fetch_add(1, AtomicOrdering::SeqCst);
        Ok(())
    }

    noop_persistence!(flush, load);
}

/// Build a manager wired to a no-op persister. The SDK is
/// constructed via `SdkBuilder::new_mock` so we don't need a
/// running runtime for the registry/lifecycle tests below; none
/// of them exercise the network path.
fn make_manager() -> Arc<IdentitySyncManager<NoopPersister>> {
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let persister = Arc::new(NoopPersister);
    Arc::new(IdentitySyncManager::new(
        sdk,
        persister,
        ThreadRegistry::<WalletWorker>::new(),
    ))
}

fn make_recording_manager() -> (
    Arc<IdentitySyncManager<RecordingPersister>>,
    Arc<RecordingPersister>,
) {
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let persister = Arc::new(RecordingPersister::new());
    (
        Arc::new(IdentitySyncManager::new(
            sdk,
            Arc::clone(&persister),
            ThreadRegistry::<WalletWorker>::new(),
        )),
        persister,
    )
}

/// `register_identity` populates a row with zero-balance
/// placeholders for each token, and `state_for_identity` returns
/// the cloned row. Validates the read API the FFI snapshot path
/// depends on.
#[tokio::test]
async fn register_and_read_identity_state() {
    let mgr = make_manager();
    let id_a = Identifier::from([1u8; 32]);
    let id_b = Identifier::from([2u8; 32]);
    let token_x = Identifier::from([10u8; 32]);
    let token_y = Identifier::from([11u8; 32]);

    mgr.register_identity(id_a, [token_x, token_y]).await;
    mgr.register_identity(id_b, [token_x]).await;

    let row_a = mgr.state_for_identity(&id_a).await.unwrap();
    assert_eq!(row_a.identity_id, id_a);
    assert_eq!(row_a.last_sync_unix, 0);
    assert_eq!(row_a.tokens.len(), 2);
    assert!(row_a.tokens.iter().all(|t| t.balance == 0));
    assert!(row_a
        .tokens
        .iter()
        .all(|t| t.contract_id == Identifier::default()));
    assert!(row_a.tokens.iter().all(|t| t.identity_contract_nonce == 0));

    // last_sync_unix_for_identity reports None until a pass
    // completes (placeholder rows have last_sync_unix == 0).
    assert_eq!(mgr.last_sync_unix_for_identity(&id_a).await, None);

    // Unknown identity → None on every read API.
    let unknown = Identifier::from([99u8; 32]);
    assert!(mgr.state_for_identity(&unknown).await.is_none());
    assert_eq!(mgr.last_sync_unix_for_identity(&unknown).await, None);

    // all_state returns both rows.
    let all = mgr.all_state().await;
    assert_eq!(all.len(), 2);
    assert!(all.contains_key(&id_a));
    assert!(all.contains_key(&id_b));
}

/// `register_identity` is idempotent: a second call replaces the
/// row, including its watched-token set, and resets
/// `last_sync_unix` to 0.
#[tokio::test]
async fn register_identity_is_idempotent() {
    let mgr = make_manager();
    let id_a = Identifier::from([1u8; 32]);
    let token_x = Identifier::from([10u8; 32]);
    let token_y = Identifier::from([11u8; 32]);
    let token_z = Identifier::from([12u8; 32]);

    mgr.register_identity(id_a, [token_x, token_y]).await;
    // Re-register with a different token set.
    mgr.register_identity(id_a, [token_z]).await;

    let row = mgr.state_for_identity(&id_a).await.unwrap();
    assert_eq!(row.tokens.len(), 1);
    assert_eq!(row.tokens[0].token_id, token_z);
    assert_eq!(row.last_sync_unix, 0);
}

/// `unregister_identity` drops the row; calling it again is a
/// no-op rather than an error.
#[tokio::test]
async fn unregister_identity_is_idempotent() {
    let mgr = make_manager();
    let id_a = Identifier::from([1u8; 32]);
    let token_x = Identifier::from([10u8; 32]);

    mgr.register_identity(id_a, [token_x]).await;
    assert!(mgr.state_for_identity(&id_a).await.is_some());

    mgr.unregister_identity(&id_a).await;
    assert!(mgr.state_for_identity(&id_a).await.is_none());

    // Idempotent: calling again on an unknown identity must not panic.
    mgr.unregister_identity(&id_a).await;
    mgr.unregister_identity(&Identifier::from([99u8; 32])).await;
}

#[tokio::test]
async fn unregistered_identity_does_not_persist_fresh_balances() {
    let (mgr, persister) = make_recording_manager();
    let id_a = Identifier::from([1u8; 32]);
    let token_x = Identifier::from([10u8; 32]);
    let mut fresh = BTreeMap::new();
    fresh.insert(token_x, Some(5u64));

    mgr.register_identity(id_a, [token_x]).await;
    mgr.unregister_identity(&id_a).await;
    mgr.apply_fresh_balances(id_a, fresh).await;

    assert_eq!(persister.stores.load(AtomicOrdering::SeqCst), 0);
}

/// `set_interval` clamps to >=1s and is read back via `interval`.
/// Default interval matches the documented constant. Pinned so
/// future tuning surfaces in the test suite.
#[tokio::test]
async fn interval_round_trip() {
    let mgr = make_manager();

    assert_eq!(
        mgr.interval(),
        Duration::from_secs(DEFAULT_SYNC_INTERVAL_SECS)
    );

    mgr.set_interval(Duration::from_secs(0));
    assert_eq!(mgr.interval(), Duration::from_secs(1));

    mgr.set_interval(Duration::from_secs(120));
    assert_eq!(mgr.interval(), Duration::from_secs(120));
}

/// `quiesce()` must not return while a pass is in flight, and must
/// return promptly once the pass drains.
///
/// Drives the real `is_syncing` lifecycle: a background task takes
/// the slot via the same `compare_exchange` the real `sync_now`
/// uses, holds it across a sleep (standing in for the pass body +
/// persister fan-out, which `sync_now` keeps the flag set across),
/// then clears it. We assert `quiesce()` is still pending while the
/// flag is held and completes after it falls — i.e. the falling edge
/// of `is_syncing` is what unblocks the barrier.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quiesce_blocks_until_in_flight_pass_drains() {
    let mgr = make_manager();

    // Stand in for an in-flight `sync_now`: take the `is_syncing`
    // slot exactly as the real pass does, hold it, then release.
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

    // Give the holder task a chance to take the slot before we
    // start draining.
    while !mgr.is_syncing() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    let quiesce_fut = mgr.quiesce();
    tokio::pin!(quiesce_fut);

    // While the pass holds the flag, quiesce must stay pending.
    tokio::select! {
        _ = &mut quiesce_fut => panic!("quiesce returned while a pass was in flight"),
        _ = tokio::time::sleep(Duration::from_millis(50)) => {}
    }
    assert!(mgr.is_syncing(), "pass should still be in flight");

    // Once the pass drains, quiesce must return (well within a
    // generous bound — it polls every 20ms).
    tokio::time::timeout(Duration::from_secs(2), &mut quiesce_fut)
        .await
        .expect("quiesce did not return after the pass drained");

    // The gate is reopened before quiesce returns.
    assert!(!mgr.control.quiescing.is_closed());
    assert!(!mgr.is_syncing());
    pass.await.unwrap();
}

/// A pass that never drains must NOT hang `quiesce_within` forever:
/// the drain returns `false` at its deadline and deliberately leaves
/// the `quiescing` gate closed (so the wedged pass cannot be followed by
/// a fresh one). A later successful quiesce reopens the gate. Sibling
/// of the dashpay / platform-address regression tests.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quiesce_within_times_out_and_leaves_gate_up_when_pass_never_drains() {
    let mgr = make_manager();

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
/// running the pass — in particular, without calling
/// `persister.store(...)`. This is the gate that prevents a pass
/// from slipping in between `quiesce`'s `stop()` and its drain.
#[tokio::test]
async fn sync_now_bails_when_quiescing() {
    let (mgr, persister) = make_recording_manager();
    let id_a = Identifier::from([1u8; 32]);
    let token_x = Identifier::from([10u8; 32]);
    mgr.register_identity(id_a, [token_x]).await;

    // Raise the gate as an in-flight `quiesce()` would (a drain holds
    // the gate from its first instruction).
    let gate_hold = mgr.control.quiescing.hold();

    mgr.sync_now().await;

    // No persister store happened, and the slot was released so a
    // later (post-quiesce) pass can still run.
    assert_eq!(persister.stores.load(AtomicOrdering::SeqCst), 0);
    assert!(!mgr.is_syncing());
    drop(gate_hold);
}

/// Round-trip: register → read → update_watched_tokens → read.
/// `update_watched_tokens` preserves the rows for tokens still in
/// the new set, drops removed ones, and inserts placeholders for
/// added ones. It is a no-op on an unknown identity.
#[tokio::test]
async fn update_watched_tokens_round_trip() {
    let mgr = make_manager();
    let id_a = Identifier::from([1u8; 32]);
    let token_x = Identifier::from([10u8; 32]);
    let token_y = Identifier::from([11u8; 32]);
    let token_z = Identifier::from([12u8; 32]);

    mgr.register_identity(id_a, [token_x, token_y]).await;

    // Mutate the row in place to simulate a populated balance for
    // token_x — we want to verify update_watched_tokens preserves
    // it across the swap.
    {
        let mut state = mgr.state.write().await;
        let row = state.get_mut(&id_a).unwrap();
        for info in row.tokens.iter_mut() {
            if info.token_id == token_x {
                info.balance = 12_345;
                info.identity_contract_nonce = 7;
            }
        }
    }

    // New set: keep token_x, drop token_y, add token_z.
    mgr.update_watched_tokens(id_a, [token_x, token_z]).await;

    let row = mgr.state_for_identity(&id_a).await.unwrap();
    assert_eq!(row.tokens.len(), 2);

    let by_id: BTreeMap<Identifier, IdentityTokenSyncInfo> =
        row.tokens.iter().map(|t| (t.token_id, *t)).collect();
    // Preserved.
    let kept = by_id.get(&token_x).unwrap();
    assert_eq!(kept.balance, 12_345);
    assert_eq!(kept.identity_contract_nonce, 7);
    // Dropped.
    assert!(!by_id.contains_key(&token_y));
    // Added with placeholders.
    let added = by_id.get(&token_z).unwrap();
    assert_eq!(added.balance, 0);
    assert_eq!(added.identity_contract_nonce, 0);
    assert_eq!(added.contract_id, Identifier::default());

    // Unknown identity: no-op (does not promote to register).
    let unknown = Identifier::from([99u8; 32]);
    mgr.update_watched_tokens(unknown, [token_x]).await;
    assert!(mgr.state_for_identity(&unknown).await.is_none());
}

/// A repeated token id is watched once, by `register_identity` and by
/// `update_watched_tokens`: one balance batch with a repeat fails
/// proof verification as a whole and would hide every other token in
/// it.
#[tokio::test]
async fn should_watch_a_repeated_token_id_once() {
    let mgr = make_manager();
    let id_a = Identifier::from([1u8; 32]);
    let token_x = Identifier::from([10u8; 32]);
    let token_y = Identifier::from([11u8; 32]);

    mgr.register_identity(id_a, [token_x, token_y, token_x])
        .await;
    let row = mgr.state_for_identity(&id_a).await.unwrap();
    let ids: Vec<Identifier> = row.tokens.iter().map(|t| t.token_id).collect();
    assert_eq!(ids, vec![token_x, token_y]);

    mgr.update_watched_tokens(id_a, [token_y, token_y]).await;
    let row = mgr.state_for_identity(&id_a).await.unwrap();
    let ids: Vec<Identifier> = row.tokens.iter().map(|t| t.token_id).collect();
    assert_eq!(ids, vec![token_y]);
}

/// A result for a token that left the watch list while the pass was
/// reading is not persisted, so a deleted contract's balance is not
/// written back after the host replaced the watch list.
#[tokio::test]
async fn should_not_persist_a_result_for_a_token_no_longer_watched() {
    let (mgr, persister) = make_recording_manager();
    let id_a = Identifier::from([1u8; 32]);
    let token_x = Identifier::from([10u8; 32]);
    let token_y = Identifier::from([11u8; 32]);
    mgr.register_identity(id_a, [token_x]).await;
    // The watch list changed after the pass snapshotted [token_x].
    mgr.register_identity(id_a, [token_y]).await;

    let mut fresh = BTreeMap::new();
    fresh.insert(token_x, Some(5u64));
    mgr.apply_fresh_balances(id_a, fresh).await;

    assert_eq!(persister.stores.load(AtomicOrdering::SeqCst), 0);
    let row = mgr.state_for_identity(&id_a).await.unwrap();
    assert_eq!(row.tokens.len(), 1);
    assert_eq!(row.tokens[0].token_id, token_y);
    assert_eq!(row.tokens[0].balance, 0);
}

/// A pass that resumes after shutdown sealed the gate (its drain timed
/// out) stores nothing, so a retired manager cannot overwrite balances
/// its replacement wrote.
#[tokio::test]
async fn should_not_persist_a_result_after_the_gate_is_sealed() {
    let (mgr, persister) = make_recording_manager();
    let id_a = Identifier::from([1u8; 32]);
    let token_x = Identifier::from([10u8; 32]);
    mgr.register_identity(id_a, [token_x]).await;
    // A pass is still reading when shutdown gives up on the drain.
    mgr.control.is_syncing.store(true, Ordering::Release);
    assert!(!mgr.quiesce_sealed_within(Duration::from_millis(50)).await);

    let mut fresh = BTreeMap::new();
    fresh.insert(token_x, Some(5u64));
    mgr.apply_fresh_balances(id_a, fresh).await;

    assert_eq!(persister.stores.load(AtomicOrdering::SeqCst), 0);
    mgr.control.is_syncing.store(false, Ordering::Release);
}

/// A quiesce whose barrier cannot take the registry lock in time (a
/// store stalled inside the persister holds it) reports an incomplete
/// drain instead of waiting without limit, and keeps admission shut.
#[tokio::test]
async fn should_report_a_quiesce_timeout_while_a_store_is_stalled() {
    let mgr = make_manager();
    let stalled_store = mgr.state.write().await;

    let drained = mgr.quiesce_within(Duration::from_millis(50)).await;

    assert!(!drained);
    assert!(mgr.sync_admission_closed());
    drop(stalled_store);
}

/// The manual sync waits for a pass in flight and then runs its own, so
/// a registration that pass snapshotted past is still synced.
#[tokio::test]
async fn should_run_a_manual_pass_after_the_pass_in_flight() {
    let mgr = make_manager();
    mgr.control.is_syncing.store(true, Ordering::Release);
    let releaser = {
        let mgr = Arc::clone(&mgr);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(60)).await;
            mgr.control.is_syncing.store(false, Ordering::Release);
        })
    };

    assert!(mgr.sync_now_after_in_flight().await);

    releaser.await.unwrap();
    assert!(mgr.last_sync_unix_seconds().is_some(), "its own pass ran");
    assert!(!mgr.is_syncing());
}

/// A manual sync already waiting returns `false` as soon as the gate
/// closes, well before its wait budget runs out.
#[tokio::test(start_paused = true)]
async fn should_report_no_pass_when_the_gate_closes_while_waiting() {
    let mgr = make_manager();
    mgr.control.is_syncing.store(true, Ordering::Release);
    let started = tokio::time::Instant::now();
    let closer = {
        let mgr = Arc::clone(&mgr);
        tokio::spawn(async move {
            // Close the gate while the manual sync is already waiting.
            tokio::time::sleep(Duration::from_millis(100)).await;
            mgr.control.quiescing.seal();
        })
    };

    assert!(!mgr.sync_now_after_in_flight().await);

    closer.await.unwrap();
    assert!(
        started.elapsed() < COORDINATOR_DRAIN_BUDGET / 2,
        "returned on the gate, not the deadline"
    );
    mgr.control.is_syncing.store(false, Ordering::Release);
}

/// A slot the waiter first sees free only once the wait budget has run
/// out does not start a pass.
#[tokio::test(start_paused = true)]
async fn should_not_start_a_pass_after_the_wait_budget() {
    let mgr = make_manager();
    mgr.control.is_syncing.store(true, Ordering::Release);
    let releaser = {
        let mgr = Arc::clone(&mgr);
        tokio::spawn(async move {
            // Released between the waiter's last poll before the
            // deadline and its first poll at it, so the waiter first sees
            // the slot free once the budget has run out.
            tokio::time::sleep(COORDINATOR_DRAIN_BUDGET - Duration::from_millis(10)).await;
            mgr.control.is_syncing.store(false, Ordering::Release);
        })
    };

    assert!(!mgr.sync_now_after_in_flight().await);

    releaser.await.unwrap();
    assert!(mgr.last_sync_unix_seconds().is_none(), "no pass ran");
}

/// When another caller takes the slot the moment it frees, the manual
/// sync waits again and runs its own pass instead of returning while the
/// other pass is still under way.
#[tokio::test]
async fn should_retry_when_another_caller_takes_the_slot_first() {
    let mgr = make_manager();
    mgr.control.is_syncing.store(true, Ordering::Release);
    let other = {
        let mgr = Arc::clone(&mgr);
        tokio::spawn(async move {
            // Release, then immediately hold the slot again as a second
            // caller would, for another stretch.
            tokio::time::sleep(Duration::from_millis(40)).await;
            mgr.control.is_syncing.store(false, Ordering::Release);
            mgr.control.is_syncing.store(true, Ordering::Release);
            tokio::time::sleep(Duration::from_millis(60)).await;
            mgr.control.is_syncing.store(false, Ordering::Release);
        })
    };

    assert_eq!(mgr.try_sync_pass().await, SyncAttempt::Busy);
    assert!(mgr.sync_now_after_in_flight().await);

    other.await.unwrap();
    assert!(mgr.last_sync_unix_seconds().is_some(), "its own pass ran");
}

/// A store stalled inside the persister holds both the slot and the
/// registry lock; the quiesce still reports within one budget. Time is
/// paused, so the bound measures the deadline, not the runner.
#[tokio::test(start_paused = true)]
async fn should_report_within_one_budget_while_a_store_holds_slot_and_lock() {
    let mgr = make_manager();
    mgr.control.is_syncing.store(true, Ordering::Release);
    let stalled_store = mgr.state.write().await;

    let started = tokio::time::Instant::now();
    let drained = mgr.quiesce_within(Duration::from_millis(100)).await;

    assert!(!drained);
    assert!(started.elapsed() < Duration::from_millis(180));
    drop(stalled_store);
    mgr.control.is_syncing.store(false, Ordering::Release);
}

/// A token proved absent (the identity holds none yet) has its stored
/// row removed but stays watched, so a later pass sees it arrive
/// without the caller registering it again.
#[tokio::test]
async fn should_keep_watching_a_token_proved_absent() {
    let (mgr, persister) = make_recording_manager();
    let id_a = Identifier::from([1u8; 32]);
    let token_x = Identifier::from([10u8; 32]);
    let token_y = Identifier::from([11u8; 32]);
    mgr.register_identity(id_a, [token_x, token_y]).await;

    let mut fresh = BTreeMap::new();
    fresh.insert(token_x, None);
    fresh.insert(token_y, Some(5u64));
    mgr.apply_fresh_balances(id_a, fresh).await;
    assert_eq!(persister.stores.load(AtomicOrdering::SeqCst), 1);

    let row = mgr.state_for_identity(&id_a).await.unwrap();
    let by_id: BTreeMap<Identifier, IdentityTokenSyncInfo> =
        row.tokens.iter().map(|t| (t.token_id, *t)).collect();
    assert_eq!(by_id.get(&token_x).map(|t| t.balance), Some(0));
    assert_eq!(by_id.get(&token_y).map(|t| t.balance), Some(5));

    // The next balance arrives for the still-watched token.
    let mut later = BTreeMap::new();
    later.insert(token_x, Some(7u64));
    mgr.apply_fresh_balances(id_a, later).await;
    let row = mgr.state_for_identity(&id_a).await.unwrap();
    let x = row.tokens.iter().find(|t| t.token_id == token_x).unwrap();
    assert_eq!(x.balance, 7);
}
