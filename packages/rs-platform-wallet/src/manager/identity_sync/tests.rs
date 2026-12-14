use super::*;

use crate::changeset::{ClientStartState, PersistenceError, PlatformWalletChangeSet};
use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

/// Test-only persister that swallows every `store` call and
/// records nothing. Lifecycle / registry tests don't need the
/// real persistence pipeline; they just need a handle that
/// satisfies the `Arc<dyn PlatformWalletPersistence>` constructor
/// parameter.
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

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

/// Build a manager wired to a no-op persister. The SDK is
/// constructed via `SdkBuilder::new_mock` so we don't need a
/// running runtime for the registry/lifecycle tests below; none
/// of them exercise the network path.
fn make_manager() -> Arc<IdentitySyncManager<NoopPersister>> {
    make_manager_with_registry().0
}

/// [`make_manager`] plus the registry that owns the loop thread, for
/// tests that join it.
fn make_manager_with_registry() -> (
    Arc<IdentitySyncManager<NoopPersister>>,
    Arc<ThreadRegistry<WalletWorker>>,
) {
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let persister = Arc::new(NoopPersister);
    let registry = ThreadRegistry::<WalletWorker>::new();
    (
        Arc::new(IdentitySyncManager::new(
            sdk,
            persister,
            Arc::clone(&registry),
        )),
        registry,
    )
}

const PROVED_HEIGHT: u64 = 4_242;
const PROVED_TIME_MS: u64 = 1_750_000_000_000;

/// Build a recording manager whose mock SDK answers exactly the given
/// balance queries, proved at [`PROVED_HEIGHT`] / [`PROVED_TIME_MS`].
/// Any other query fails, standing in for a DAPI error.
async fn make_answering_manager(
    answers: Vec<(IdentityTokenBalancesQuery, IdentityTokenBalances)>,
) -> (
    Arc<IdentitySyncManager<RecordingPersister>>,
    Arc<RecordingPersister>,
) {
    let mut sdk = dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk");
    let mut mock = sdk.mock();
    mock.set_response_height(PROVED_HEIGHT)
        .set_response_time_ms(PROVED_TIME_MS);
    for (query, balances) in answers {
        mock.expect_fetch_many::<Identifier, TokenAmount, _, IdentityTokenBalances>(
            query,
            Some(balances),
        )
        .await
        .expect("token balances expectation");
    }
    drop(mock);
    let persister = Arc::new(RecordingPersister::new());
    (
        Arc::new(IdentitySyncManager::new(
            Arc::new(sdk),
            Arc::clone(&persister),
            ThreadRegistry::<WalletWorker>::new(),
        )),
        persister,
    )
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
/// Drives the real `is_syncing` lifecycle: the test takes the slot
/// via the same `compare_exchange` the real `sync_now` uses and holds
/// it (standing in for the pass body + persister fan-out, which
/// `sync_now` keeps the flag set across), then clears it. We assert
/// `quiesce()` is still pending while the flag is held and completes
/// after it falls — i.e. the falling edge of `is_syncing` is what
/// unblocks the barrier.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quiesce_blocks_until_in_flight_pass_drains() {
    let mgr = make_manager();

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
/// of the dashpay / platform-address regression tests.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quiesce_within_times_out_and_leaves_gate_up_when_pass_never_drains() {
    let mgr = make_manager();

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
    let gate_hold = mgr
        .quiesce_held_within(Duration::from_secs(1))
        .await
        .expect("an idle coordinator must drain immediately");

    let summary = mgr.sync_now().await;

    // No persister store happened, and the slot was released so a
    // later (post-quiesce) pass can still run.
    assert_eq!(persister.stores.load(AtomicOrdering::SeqCst), 0);
    assert!(!summary.pass_ran(), "a skipped pass must not report as ran");
    assert!(summary.is_empty());
    assert!(!mgr.is_syncing());
    drop(gate_hold);
}

/// A successful read reports the proved balances and the Platform block
/// they were proved at, so a caller can order them against local writes.
#[tokio::test]
async fn should_report_proved_balances_and_block_for_each_identity_read() {
    let id_a = Identifier::from([1u8; 32]);
    let token_x = Identifier::from([10u8; 32]);
    let token_y = Identifier::from([11u8; 32]);
    let query = IdentityTokenBalancesQuery {
        identity_id: id_a,
        token_ids: vec![token_x, token_y],
    };
    let answer: IdentityTokenBalances = [(token_x, Some(7u64)), (token_y, None)]
        .into_iter()
        .collect();
    let (mgr, _persister) = make_answering_manager(vec![(query, answer)]).await;
    mgr.register_identity(id_a, [token_x, token_y]).await;

    let summary = mgr.sync_now().await;

    assert!(summary.pass_ran());
    assert_eq!(summary.success_count(), 1);
    assert_eq!(summary.error_count(), 0);
    let outcome = summary.identity_results.get(&id_a).expect("identity read");
    assert!(outcome.is_ok());
    match outcome.batches.as_slice() {
        [TokenBalanceBatchOutcome::Ok {
            balances,
            proved_at,
        }] => {
            assert_eq!(balances.get(&token_x), Some(&Some(7)));
            assert_eq!(balances.get(&token_y), Some(&None));
            assert_eq!(*proved_at, BlockTime::new(PROVED_HEIGHT, 0, PROVED_TIME_MS));
        }
        other => panic!("expected one proved batch, got {other:?}"),
    }
}

/// A failed read is reported with a typed error for the identity, and the
/// failed identity's cache row keeps its unchecked placeholder.
#[tokio::test]
async fn should_report_typed_failure_for_identity_whose_read_fails() {
    let id_a = Identifier::from([1u8; 32]);
    let id_b = Identifier::from([2u8; 32]);
    let token_x = Identifier::from([10u8; 32]);
    let query_a = IdentityTokenBalancesQuery {
        identity_id: id_a,
        token_ids: vec![token_x],
    };
    let answer: IdentityTokenBalances = [(token_x, Some(3u64))].into_iter().collect();
    let (mgr, _persister) = make_answering_manager(vec![(query_a, answer)]).await;
    mgr.register_identity(id_a, [token_x]).await;
    mgr.register_identity(id_b, [token_x]).await;

    let summary = mgr.sync_now().await;

    assert!(summary.pass_ran());
    assert_eq!(summary.success_count(), 1);
    assert_eq!(summary.error_count(), 1);
    assert!(summary.identity_results[&id_a].is_ok());
    let failed = &summary.identity_results[&id_b];
    assert!(!failed.is_ok());
    match failed.batches.as_slice() {
        [TokenBalanceBatchOutcome::Err {
            token_ids,
            error: TokenBalanceReadError::Fetch(_),
        }] => assert_eq!(token_ids, &vec![token_x]),
        other => panic!("expected one failed batch, got {other:?}"),
    }
    let row_b = mgr.state_for_identity(&id_b).await.expect("row kept");
    assert_eq!(row_b.last_sync_unix, 0);
    assert_eq!(row_b.tokens[0].balance, 0);
}

/// When one batch of an identity fails and another succeeds, each batch
/// reports its own outcome, so the failed batch's placeholders are not
/// mistaken for checked balances (dashpay/platform#5771).
#[tokio::test]
async fn should_report_each_batch_when_one_batch_of_an_identity_fails() {
    let id_a = Identifier::from([1u8; 32]);
    let tokens: Vec<Identifier> = (0..=MAX_TOKENS_PER_BALANCE_BATCH)
        .map(|i| {
            let mut bytes = [0u8; 32];
            bytes[..8].copy_from_slice(&(i as u64).to_be_bytes());
            Identifier::from(bytes)
        })
        .collect();
    let (first, rest) = tokens.split_at(MAX_TOKENS_PER_BALANCE_BATCH);
    let query = IdentityTokenBalancesQuery {
        identity_id: id_a,
        token_ids: first.to_vec(),
    };
    let answer: IdentityTokenBalances = first.iter().map(|t| (*t, Some(1u64))).collect();
    let (mgr, _persister) = make_answering_manager(vec![(query, answer)]).await;
    mgr.register_identity(id_a, tokens.clone()).await;

    let summary = mgr.sync_now().await;

    let outcome = &summary.identity_results[&id_a];
    assert!(!outcome.is_ok());
    assert_eq!(summary.error_count(), 1);
    match outcome.batches.as_slice() {
        [TokenBalanceBatchOutcome::Ok { balances, .. }, TokenBalanceBatchOutcome::Err { token_ids, .. }] =>
        {
            assert_eq!(balances.len(), MAX_TOKENS_PER_BALANCE_BATCH);
            assert_eq!(token_ids.as_slice(), rest);
        }
        other => panic!("expected a proved then a failed batch, got {other:?}"),
    }
}

/// A pass that ran with nothing to read still reports as ran, unlike a
/// pass skipped because admission was closed.
#[tokio::test]
async fn should_report_pass_with_no_watched_identities_as_ran() {
    let mgr = make_manager();

    let summary = mgr.sync_now().await;

    assert!(summary.pass_ran());
    assert!(summary.is_empty());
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
    assert!(mgr.wedge_sync_slot_for_test());
    assert!(!mgr.quiesce_sealed_within(Duration::from_millis(50)).await);

    let mut fresh = BTreeMap::new();
    fresh.insert(token_x, Some(5u64));
    mgr.apply_fresh_balances(id_a, fresh).await;

    assert_eq!(persister.stores.load(AtomicOrdering::SeqCst), 0);
    mgr.release_sync_slot_for_test();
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
    assert!(mgr.wedge_sync_slot_for_test());
    let releaser = {
        let mgr = Arc::clone(&mgr);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(60)).await;
            mgr.release_sync_slot_for_test();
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
    assert!(mgr.wedge_sync_slot_for_test());
    let started = tokio::time::Instant::now();
    let closer = {
        let mgr = Arc::clone(&mgr);
        tokio::spawn(async move {
            // Close the gate while the manual sync is already waiting.
            tokio::time::sleep(Duration::from_millis(100)).await;
            mgr.seal_sync_admission_for_test();
        })
    };

    assert!(!mgr.sync_now_after_in_flight().await);

    closer.await.unwrap();
    assert!(
        started.elapsed() < COORDINATOR_DRAIN_BUDGET / 2,
        "returned on the gate, not the deadline"
    );
    mgr.release_sync_slot_for_test();
}

/// A slot the waiter first sees free only once the wait budget has run
/// out does not start a pass.
#[tokio::test(start_paused = true)]
async fn should_not_start_a_pass_after_the_wait_budget() {
    let mgr = make_manager();
    assert!(mgr.wedge_sync_slot_for_test());
    let releaser = {
        let mgr = Arc::clone(&mgr);
        tokio::spawn(async move {
            // Released between the waiter's last poll before the
            // deadline and its first poll at it, so the waiter first sees
            // the slot free once the budget has run out.
            tokio::time::sleep(COORDINATOR_DRAIN_BUDGET - Duration::from_millis(10)).await;
            mgr.release_sync_slot_for_test();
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
    assert!(mgr.wedge_sync_slot_for_test());
    let other = {
        let mgr = Arc::clone(&mgr);
        tokio::spawn(async move {
            // Release, then immediately hold the slot again as a second
            // caller would, for another stretch.
            tokio::time::sleep(Duration::from_millis(40)).await;
            mgr.release_sync_slot_for_test();
            assert!(mgr.wedge_sync_slot_for_test());
            tokio::time::sleep(Duration::from_millis(60)).await;
            mgr.release_sync_slot_for_test();
        })
    };

    assert!(matches!(mgr.try_sync_pass().await, SyncAttempt::Busy));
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
    assert!(mgr.wedge_sync_slot_for_test());
    let stalled_store = mgr.state.write().await;

    let started = tokio::time::Instant::now();
    let drained = mgr.quiesce_within(Duration::from_millis(100)).await;

    assert!(!drained);
    assert!(started.elapsed() < Duration::from_millis(180));
    drop(stalled_store);
    mgr.release_sync_slot_for_test();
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
    let mgr = make_manager();

    let guard = mgr
        .quiesce_held_within(Duration::from_secs(1))
        .await
        .expect("an idle coordinator must drain immediately");
    assert!(mgr.sync_admission_closed());

    mgr.sync_now().await;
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
    let mgr = make_manager();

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
    let mgr = make_manager();

    assert!(mgr.quiesce_sealed_within(Duration::from_secs(1)).await);
    assert!(mgr.sync_admission_closed(), "seal must leave the gate shut");

    mgr.sync_now().await;
    assert_eq!(mgr.last_sync_unix_seconds(), None);

    assert!(mgr.quiesce().await);
    assert!(mgr.sync_admission_closed());
    mgr.sync_now().await;
    assert_eq!(mgr.last_sync_unix_seconds(), None);
    assert!(!mgr.is_syncing());
}

/// A sealed drain that times out still seals, and reports non-drained.
#[tokio::test]
async fn should_seal_admission_even_when_the_sealed_quiesce_times_out() {
    let mgr = make_manager();
    assert!(mgr.wedge_sync_slot_for_test());

    assert!(!mgr.quiesce_sealed_within(Duration::from_millis(50)).await);

    mgr.release_sync_slot_for_test();
    mgr.sync_now().await;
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
    let mgr = make_manager();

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
    let mgr = make_manager();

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
    let mgr = make_manager();

    assert!(mgr.wedge_sync_slot_for_test());
    assert!(!mgr.quiesce_within(Duration::from_millis(50)).await);
    mgr.sync_now().await;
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
    let mgr = make_manager();

    Arc::clone(&mgr).start();
    wait_for_a_pass(
        || mgr.last_sync_unix_seconds().is_some(),
        "the loop never ran its first pass",
    )
    .await;

    mgr.stop();
    assert!(mgr.quiesce().await);
}

/// A pass over an empty registry still completes and stamps the
/// coordinator.
#[tokio::test]
async fn should_stamp_a_completed_pass() {
    let mgr = make_manager();
    assert_eq!(mgr.last_sync_unix_seconds(), None);

    mgr.sync_now().await;

    assert!(mgr.last_sync_unix_seconds().is_some());
    assert!(!mgr.is_syncing());
}

/// A second `sync_now` while a pass holds the slot does nothing: no
/// timestamp, and the slot it lost stays with its owner.
#[tokio::test]
async fn should_skip_sync_now_while_slot_is_held() {
    let mgr = make_manager();
    assert!(mgr.wedge_sync_slot_for_test());

    mgr.sync_now().await;

    assert_eq!(mgr.last_sync_unix_seconds(), None);
    assert!(
        mgr.is_syncing(),
        "the losing call must not release the in-flight pass's slot"
    );
    assert!(!mgr.sync_admission_closed());

    mgr.release_sync_slot_for_test();
    mgr.sync_now().await;
    assert!(mgr.last_sync_unix_seconds().is_some());
}

/// A refused `sync_now` behind a closed gate leaves no timestamp.
#[tokio::test]
async fn should_not_stamp_sync_now_refused_by_a_shut_gate() {
    let mgr = make_manager();
    let _guard = mgr
        .quiesce_held_within(Duration::from_secs(1))
        .await
        .expect("drain");

    mgr.sync_now().await;

    assert_eq!(mgr.last_sync_unix_seconds(), None);
}

/// `start()` on a running loop is a no-op: the loop keeps running, one
/// `stop()` cancels it, and exactly one thread is there to join.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_ignore_start_when_loop_is_running() {
    let (mgr, registry) = make_manager_with_registry();

    Arc::clone(&mgr).start();
    assert!(mgr.is_running());

    Arc::clone(&mgr).start();
    assert!(mgr.is_running());

    mgr.stop();
    assert!(!mgr.is_running(), "one stop cancels the only loop");
    let report = registry.shutdown().await;
    assert!(report.all_clean(), "clean join: {report:?}");
    assert_eq!(report.detached, 0, "no second loop thread was left behind");
}

/// A `stop()` followed at once by `start()` leaves the new loop
/// running and cancellable, and both generations join cleanly.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_keep_new_loop_cancellable_after_stop_then_quick_start() {
    let (mgr, registry) = make_manager_with_registry();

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
