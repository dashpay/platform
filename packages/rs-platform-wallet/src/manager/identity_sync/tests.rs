use super::*;
use crate::test_support::prelude::*;

use crate::test_support::{NoopTestPersister, RecordingPersister};

fn make_manager() -> Arc<IdentitySyncManager<NoopTestPersister>> {
    make_manager_with_registry().0
}

fn make_manager_with_registry() -> (
    Arc<IdentitySyncManager<NoopTestPersister>>,
    Arc<ThreadRegistry<WalletWorker>>,
) {
    let sdk = fixtures::mock_sdk();
    let persister = Arc::new(NoopTestPersister);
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

async fn make_answering_manager(
    answers: Vec<(IdentityTokenBalancesQuery, IdentityTokenBalances)>,
) -> (
    Arc<IdentitySyncManager<RecordingPersister>>,
    Arc<RecordingPersister>,
) {
    let mut sdk = dash_sdk::Sdk::new_mock();
    let mut mock = sdk.mock();
    mock.set_response_height(PROVED_HEIGHT)
        .set_response_time_ms(PROVED_TIME_MS);
    for (query, balances) in answers {
        mock.expect_fetch_many::<Identifier, TokenAmount, _, IdentityTokenBalances>(
            query,
            Some(balances),
        )
        .await
        .unwrap();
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
    let sdk = fixtures::mock_sdk();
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

#[tokio::test]
async fn register_and_read_identity_state() {
    let mgr = make_manager();
    let id_a = identifier(1u8);
    let id_b = identifier(2u8);
    let token_x = identifier(10u8);
    let token_y = identifier(11u8);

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

    assert_eq!(mgr.last_sync_unix_for_identity(&id_a).await, None);

    let unknown = identifier(99u8);
    assert!(mgr.state_for_identity(&unknown).await.is_none());
    assert_eq!(mgr.last_sync_unix_for_identity(&unknown).await, None);

    let all = mgr.all_state().await;
    assert_eq!(all.len(), 2);
    assert!(all.contains_key(&id_a));
    assert!(all.contains_key(&id_b));
}

#[tokio::test]
async fn register_identity_is_idempotent() {
    let mgr = make_manager();
    let id_a = identifier(1u8);
    let token_x = identifier(10u8);
    let token_y = identifier(11u8);
    let token_z = identifier(12u8);

    mgr.register_identity(id_a, [token_x, token_y]).await;
    mgr.register_identity(id_a, [token_z]).await;

    let row = mgr.state_for_identity(&id_a).await.unwrap();
    assert_eq!(row.tokens.len(), 1);
    assert_eq!(row.tokens[0].token_id, token_z);
    assert_eq!(row.last_sync_unix, 0);
}

#[tokio::test]
async fn unregister_identity_is_idempotent() {
    let mgr = make_manager();
    let id_a = identifier(1u8);
    let token_x = identifier(10u8);

    mgr.register_identity(id_a, [token_x]).await;
    assert!(mgr.state_for_identity(&id_a).await.is_some());

    mgr.unregister_identity(&id_a).await;
    assert!(mgr.state_for_identity(&id_a).await.is_none());

    // Idempotent: calling again on an unknown identity must not panic.
    mgr.unregister_identity(&id_a).await;
    mgr.unregister_identity(&identifier(99u8)).await;
}

#[tokio::test]
async fn unregistered_identity_does_not_persist_fresh_balances() {
    let (mgr, persister) = make_recording_manager();
    let id_a = identifier(1u8);
    let token_x = identifier(10u8);
    let mut fresh = BTreeMap::new();
    fresh.insert(token_x, Some(5u64));

    mgr.register_identity(id_a, [token_x]).await;
    mgr.unregister_identity(&id_a).await;
    mgr.apply_fresh_balances(id_a, fresh).await;

    assert_eq!(persister.stored().len(), 0);
}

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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quiesce_blocks_until_in_flight_pass_drains() {
    let mgr = make_manager();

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
    let mgr = make_manager();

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
    let (mgr, persister) = make_recording_manager();
    let id_a = identifier(1u8);
    let token_x = identifier(10u8);
    mgr.register_identity(id_a, [token_x]).await;

    let gate_hold = mgr
        .quiesce_held_within(Duration::from_secs(1))
        .await
        .unwrap();

    let summary = mgr.sync_now().await;

    assert_eq!(persister.stored().len(), 0);
    assert!(!summary.pass_ran());
    assert!(summary.is_empty());
    assert!(!mgr.is_syncing());
    drop(gate_hold);
}

#[tokio::test]
async fn should_report_proved_balances_and_block_for_each_identity_read() {
    let id_a = identifier(1u8);
    let token_x = identifier(10u8);
    let token_y = identifier(11u8);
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
    let outcome = summary.identity_results.get(&id_a).unwrap();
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

#[tokio::test]
async fn should_report_typed_failure_for_identity_whose_read_fails() {
    let id_a = identifier(1u8);
    let id_b = identifier(2u8);
    let token_x = identifier(10u8);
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
    let row_b = mgr.state_for_identity(&id_b).await.unwrap();
    assert_eq!(row_b.last_sync_unix, 0);
    assert_eq!(row_b.tokens[0].balance, 0);
}

#[tokio::test]
async fn should_report_each_batch_when_one_batch_of_an_identity_fails() {
    let id_a = identifier(1u8);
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

#[tokio::test]
async fn should_report_pass_with_no_watched_identities_as_ran() {
    let mgr = make_manager();

    let summary = mgr.sync_now().await;

    assert!(summary.pass_ran());
    assert!(summary.is_empty());
}

#[tokio::test]
async fn update_watched_tokens_round_trip() {
    let mgr = make_manager();
    let id_a = identifier(1u8);
    let token_x = identifier(10u8);
    let token_y = identifier(11u8);
    let token_z = identifier(12u8);

    mgr.register_identity(id_a, [token_x, token_y]).await;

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

    mgr.update_watched_tokens(id_a, [token_x, token_z]).await;

    let row = mgr.state_for_identity(&id_a).await.unwrap();
    assert_eq!(row.tokens.len(), 2);

    let by_id: BTreeMap<Identifier, IdentityTokenSyncInfo> =
        row.tokens.iter().map(|t| (t.token_id, *t)).collect();
    let kept = by_id.get(&token_x).unwrap();
    assert_eq!(kept.balance, 12_345);
    assert_eq!(kept.identity_contract_nonce, 7);
    assert!(!by_id.contains_key(&token_y));
    let added = by_id.get(&token_z).unwrap();
    assert_eq!(added.balance, 0);
    assert_eq!(added.identity_contract_nonce, 0);
    assert_eq!(added.contract_id, Identifier::default());

    let unknown = identifier(99u8);
    mgr.update_watched_tokens(unknown, [token_x]).await;
    assert!(mgr.state_for_identity(&unknown).await.is_none());
}

#[tokio::test]
async fn should_watch_a_repeated_token_id_once() {
    let mgr = make_manager();
    let id_a = identifier(1u8);
    let token_x = identifier(10u8);
    let token_y = identifier(11u8);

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

#[tokio::test]
async fn should_not_persist_a_result_for_a_token_no_longer_watched() {
    let (mgr, persister) = make_recording_manager();
    let id_a = identifier(1u8);
    let token_x = identifier(10u8);
    let token_y = identifier(11u8);
    mgr.register_identity(id_a, [token_x]).await;
    mgr.register_identity(id_a, [token_y]).await;

    let mut fresh = BTreeMap::new();
    fresh.insert(token_x, Some(5u64));
    mgr.apply_fresh_balances(id_a, fresh).await;

    assert_eq!(persister.stored().len(), 0);
    let row = mgr.state_for_identity(&id_a).await.unwrap();
    assert_eq!(row.tokens.len(), 1);
    assert_eq!(row.tokens[0].token_id, token_y);
    assert_eq!(row.tokens[0].balance, 0);
}

#[tokio::test]
async fn should_not_persist_a_result_after_the_gate_is_sealed() {
    let (mgr, persister) = make_recording_manager();
    let id_a = identifier(1u8);
    let token_x = identifier(10u8);
    mgr.register_identity(id_a, [token_x]).await;
    assert!(mgr.wedge_sync_slot_for_test());
    assert!(!mgr.quiesce_sealed_within(Duration::from_millis(50)).await);

    let mut fresh = BTreeMap::new();
    fresh.insert(token_x, Some(5u64));
    mgr.apply_fresh_balances(id_a, fresh).await;

    assert_eq!(persister.stored().len(), 0);
    mgr.release_sync_slot_for_test();
}

#[tokio::test]
async fn should_report_a_quiesce_timeout_while_a_store_is_stalled() {
    let mgr = make_manager();
    let stalled_store = mgr.state.write().await;

    let drained = mgr.quiesce_within(Duration::from_millis(50)).await;

    assert!(!drained);
    assert!(mgr.sync_admission_closed());
    drop(stalled_store);
}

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
    assert!(mgr.last_sync_unix_seconds().is_some());
    assert!(!mgr.is_syncing());
}

#[tokio::test(start_paused = true)]
async fn should_report_no_pass_when_the_gate_closes_while_waiting() {
    let mgr = make_manager();
    assert!(mgr.wedge_sync_slot_for_test());
    let started = tokio::time::Instant::now();
    let closer = {
        let mgr = Arc::clone(&mgr);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            mgr.seal_sync_admission_for_test();
        })
    };

    assert!(!mgr.sync_now_after_in_flight().await);

    closer.await.unwrap();
    assert!(started.elapsed() < COORDINATOR_DRAIN_BUDGET / 2);
    mgr.release_sync_slot_for_test();
}

#[tokio::test(start_paused = true)]
async fn should_not_start_a_pass_after_the_wait_budget() {
    let mgr = make_manager();
    assert!(mgr.wedge_sync_slot_for_test());
    let releaser = {
        let mgr = Arc::clone(&mgr);
        tokio::spawn(async move {
            tokio::time::sleep(COORDINATOR_DRAIN_BUDGET - Duration::from_millis(10)).await;
            mgr.release_sync_slot_for_test();
        })
    };

    assert!(!mgr.sync_now_after_in_flight().await);

    releaser.await.unwrap();
    assert!(mgr.last_sync_unix_seconds().is_none());
}

#[tokio::test]
async fn should_retry_when_another_caller_takes_the_slot_first() {
    let mgr = make_manager();
    assert!(mgr.wedge_sync_slot_for_test());
    let other = {
        let mgr = Arc::clone(&mgr);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(40)).await;
            mgr.release_sync_slot_for_test();
            assert!(mgr.wedge_sync_slot_for_test());
            tokio::time::sleep(Duration::from_millis(60)).await;
            mgr.release_sync_slot_for_test();
        })
    };

    assert_matches!(mgr.try_sync_pass().await, SyncAttempt::Busy);
    assert!(mgr.sync_now_after_in_flight().await);

    other.await.unwrap();
    assert!(mgr.last_sync_unix_seconds().is_some());
}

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

#[tokio::test]
async fn should_keep_watching_a_token_proved_absent() {
    let (mgr, persister) = make_recording_manager();
    let id_a = identifier(1u8);
    let token_x = identifier(10u8);
    let token_y = identifier(11u8);
    mgr.register_identity(id_a, [token_x, token_y]).await;

    let mut fresh = BTreeMap::new();
    fresh.insert(token_x, None);
    fresh.insert(token_y, Some(5u64));
    mgr.apply_fresh_balances(id_a, fresh).await;
    assert_eq!(persister.stored().len(), 1);

    let row = mgr.state_for_identity(&id_a).await.unwrap();
    let by_id: BTreeMap<Identifier, IdentityTokenSyncInfo> =
        row.tokens.iter().map(|t| (t.token_id, *t)).collect();
    assert_eq!(by_id.get(&token_x).map(|t| t.balance), Some(0));
    assert_eq!(by_id.get(&token_y).map(|t| t.balance), Some(5));

    let mut later = BTreeMap::new();
    later.insert(token_x, Some(7u64));
    mgr.apply_fresh_balances(id_a, later).await;
    let row = mgr.state_for_identity(&id_a).await.unwrap();
    let x = row.tokens.iter().find(|t| t.token_id == token_x).unwrap();
    assert_eq!(x.balance, 7);
}

async fn wait_for_a_pass(stamped: impl Fn() -> bool, what: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !stamped() {
        assert!(tokio::time::Instant::now() < deadline, "{what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn should_bar_passes_until_the_quiesce_guard_drops() {
    let mgr = make_manager();

    let guard = mgr
        .quiesce_held_within(Duration::from_secs(1))
        .await
        .unwrap();
    assert!(mgr.sync_admission_closed());

    mgr.sync_now().await;
    assert_eq!(mgr.last_sync_unix_seconds(), None);
    assert!(!mgr.is_syncing());

    drop(guard);

    assert!(!mgr.sync_admission_closed());
    mgr.sync_now().await;
    assert!(mgr.last_sync_unix_seconds().is_some());
}

#[tokio::test]
async fn should_reopen_admission_only_after_the_last_quiesce_guard_drops() {
    let mgr = make_manager();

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
    let mgr = make_manager();

    assert!(mgr.quiesce_sealed_within(Duration::from_secs(1)).await);
    assert!(mgr.sync_admission_closed());

    mgr.sync_now().await;
    assert_eq!(mgr.last_sync_unix_seconds(), None);

    assert!(mgr.quiesce().await);
    assert!(mgr.sync_admission_closed());
    mgr.sync_now().await;
    assert_eq!(mgr.last_sync_unix_seconds(), None);
    assert!(!mgr.is_syncing());
}

#[tokio::test]
async fn should_seal_admission_even_when_the_sealed_quiesce_times_out() {
    let mgr = make_manager();
    assert!(mgr.wedge_sync_slot_for_test());

    assert!(!mgr.quiesce_sealed_within(Duration::from_millis(50)).await);

    mgr.release_sync_slot_for_test();
    mgr.sync_now().await;
    assert!(mgr.sync_admission_closed());
    assert_eq!(mgr.last_sync_unix_seconds(), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_resume_passes_once_the_wedged_pass_drains_after_start() {
    let mgr = make_manager();

    assert!(mgr.wedge_sync_slot_for_test());
    assert!(!mgr.quiesce_within(Duration::from_millis(50)).await);
    assert!(mgr.sync_admission_closed());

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
    let mgr = make_manager();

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
    let mgr = make_manager();

    assert!(mgr.wedge_sync_slot_for_test());
    assert!(!mgr.quiesce_within(Duration::from_millis(50)).await);
    mgr.sync_now().await;
    assert_eq!(mgr.last_sync_unix_seconds(), None);
    assert!(mgr.sync_admission_closed());

    mgr.release_sync_slot_for_test();
    mgr.sync_now().await;
    assert!(mgr.last_sync_unix_seconds().is_some());
    assert!(!mgr.sync_admission_closed());
}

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

#[tokio::test]
async fn should_stamp_a_completed_pass() {
    let mgr = make_manager();
    assert_eq!(mgr.last_sync_unix_seconds(), None);

    mgr.sync_now().await;

    assert!(mgr.last_sync_unix_seconds().is_some());
    assert!(!mgr.is_syncing());
}

#[tokio::test]
async fn should_skip_sync_now_while_slot_is_held() {
    let mgr = make_manager();
    assert!(mgr.wedge_sync_slot_for_test());

    mgr.sync_now().await;

    assert_eq!(mgr.last_sync_unix_seconds(), None);
    assert!(mgr.is_syncing());
    assert!(!mgr.sync_admission_closed());

    mgr.release_sync_slot_for_test();
    mgr.sync_now().await;
    assert!(mgr.last_sync_unix_seconds().is_some());
}

#[tokio::test]
async fn should_not_stamp_sync_now_refused_by_a_shut_gate() {
    let mgr = make_manager();
    let _guard = mgr
        .quiesce_held_within(Duration::from_secs(1))
        .await
        .unwrap();

    mgr.sync_now().await;

    assert_eq!(mgr.last_sync_unix_seconds(), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_ignore_start_when_loop_is_running() {
    let (mgr, registry) = make_manager_with_registry();

    Arc::clone(&mgr).start();
    assert!(mgr.is_running());

    Arc::clone(&mgr).start();
    assert!(mgr.is_running());

    mgr.stop();
    assert!(!mgr.is_running());
    let report = registry.shutdown().await;
    assert!(report.all_clean(), "clean join: {report:?}");
    assert_eq!(report.detached, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_keep_new_loop_cancellable_after_stop_then_quick_start() {
    let (mgr, registry) = make_manager_with_registry();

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

/// A token read a state transition match asked for reads only the marked identity. A read
/// proved below the block of the match has not seen it, so it stays owed; one proved at that
/// block settles it.
#[tokio::test]
async fn should_read_only_the_tokens_a_match_marked_until_proved_at_its_block() {
    let (id_a, id_b) = (identifier(1u8), identifier(2u8));
    let token_x = identifier(10u8);
    let query_a = IdentityTokenBalancesQuery {
        identity_id: id_a,
        token_ids: vec![token_x],
    };
    let answer: IdentityTokenBalances = [(token_x, Some(7u64))].into_iter().collect();
    let (mgr, persister) = make_answering_manager(vec![(query_a, answer)]).await;
    mgr.register_identity(id_a, [token_x]).await;
    mgr.register_identity(id_b, [token_x]).await;

    assert!(mgr.read_tokens_due_now().await);
    assert!(persister.stored().is_empty(), "nothing is marked");

    mgr.mark_tokens_due(id_a, PROVED_HEIGHT + 1);
    mgr.mark_tokens_due(id_a, PROVED_HEIGHT - 5);
    assert!(mgr.read_tokens_due_now().await);
    assert_eq!(
        persister.stored().len(),
        1,
        "only the marked identity is read"
    );
    assert_eq!(
        mgr.tokens_marked_due(),
        BTreeMap::from([(id_a, PROVED_HEIGHT + 1)]),
        "proved a block below the match: still owed"
    );
    assert_eq!(
        mgr.last_sync_unix_seconds(),
        None,
        "not a whole pass: the identity whose read would fail was not read"
    );

    mgr.mark_tokens_due(id_a, PROVED_HEIGHT);
    assert_eq!(
        mgr.tokens_marked_due(),
        BTreeMap::from([(id_a, PROVED_HEIGHT + 1)]),
        "the later match is the one owed"
    );
}

/// A read proved at the block of the match settles it, in the due pass and in a whole pass;
/// an identity that watches no token, or was removed, owes nothing.
#[tokio::test]
async fn should_settle_a_marked_token_read_proved_at_the_block_of_the_match() {
    let id_a = identifier(1u8);
    let token_x = identifier(10u8);
    let query_a = || IdentityTokenBalancesQuery {
        identity_id: id_a,
        token_ids: vec![token_x],
    };
    let answer = || -> IdentityTokenBalances { [(token_x, Some(7u64))].into_iter().collect() };

    let (mgr, _) = make_answering_manager(vec![(query_a(), answer())]).await;
    mgr.register_identity(id_a, [token_x]).await;
    mgr.mark_tokens_due(id_a, PROVED_HEIGHT);
    assert!(mgr.read_tokens_due_now().await);
    assert!(mgr.tokens_marked_due().is_empty());

    let (mgr, _) = make_answering_manager(vec![(query_a(), answer())]).await;
    mgr.register_identity(id_a, [token_x]).await;
    mgr.mark_tokens_due(id_a, PROVED_HEIGHT);
    assert!(mgr.sync_now().await.pass_ran());
    assert!(
        mgr.tokens_marked_due().is_empty(),
        "a whole pass reads it too"
    );

    let unregistered = identifier(3u8);
    mgr.mark_tokens_due(unregistered, 1);
    assert!(mgr.read_tokens_due_now().await);
    assert!(mgr.tokens_marked_due().is_empty(), "nothing to read");

    mgr.mark_tokens_due(id_a, PROVED_HEIGHT + 1);
    mgr.unregister_identity(&id_a).await;
    assert!(mgr.tokens_marked_due().is_empty());
}

/// A token added to the watched ones while a pass reads the others was not read, so a match
/// that came meanwhile stays owed however high the answer was proved.
#[tokio::test]
async fn should_keep_a_token_read_due_when_a_token_was_added_while_it_ran() {
    let id = identifier(1u8);
    let (token_x, token_y) = (identifier(10u8), identifier(11u8));
    let query = IdentityTokenBalancesQuery {
        identity_id: id,
        token_ids: vec![token_x],
    };
    let answer: IdentityTokenBalances = [(token_x, Some(7u64))].into_iter().collect();
    let (mgr, _) = make_answering_manager(vec![(query, answer)]).await;
    mgr.register_identity(id, [token_x]).await;

    let outcome = mgr.sync_identity(id, &[token_x]).await;
    mgr.update_watched_tokens(id, [token_x, token_y]).await;
    mgr.mark_tokens_due(id, PROVED_HEIGHT);
    mgr.settle_tokens_due(&id, &[token_x], &outcome).await;
    assert_eq!(
        mgr.tokens_marked_due(),
        BTreeMap::from([(id, PROVED_HEIGHT)])
    );

    mgr.update_watched_tokens(id, [token_x]).await;
    mgr.settle_tokens_due(&id, &[token_x], &outcome).await;
    assert!(mgr.tokens_marked_due().is_empty());
}
