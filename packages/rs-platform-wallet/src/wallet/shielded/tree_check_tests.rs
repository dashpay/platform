//! A tree that differs from the chain's is found after a scan and rebuilt by the next one.

use crate::test_support::prelude::*;
use std::collections::HashSet;

use dash_sdk::dapi_grpc::platform::v0::GetMostRecentShieldedAnchorRequest;
use dash_sdk::platform::Query;
use dash_sdk::query_types::{MostRecentShieldedAnchor, NoParamQuery, ShieldedNotesCount};
use dash_sdk::Sdk;
use tokio_util::sync::CancellationToken;

use super::{
    cancelled_scan_tests::{
        chunked_pool, coordinator_over, note_to, opaque_note, RecordingPersistence, WALLET,
    },
    keys::AccountViewingKeys,
    operations::select_recorded_spends,
    tree_check::{had_leaves_at, judge, ProvedCount, Verdict},
    NetworkShieldedCoordinator, ShieldedStore, SubwalletId,
};

const SUB: SubwalletId = SubwalletId {
    wallet_id: WALLET,
    account_index: 0,
};
const VALUE: u64 = 500;
const POOL_SIZE: u64 = 3;
const OTHER_ROOT: [u8; 32] = [9; 32];

async fn chain_reports(sdk: &Sdk, count: u64, latest_root: [u8; 32]) {
    let mut sdk = sdk.clone();
    sdk.mock()
        .expect_fetch(NoParamQuery {}, Some(ShieldedNotesCount(count)))
        .await
        .unwrap();
    sdk.mock()
        .expect_fetch(NoParamQuery {}, Some(MostRecentShieldedAnchor(latest_root)))
        .await
        .unwrap();
}

/// A wallet that scanned a pool of [`POOL_SIZE`] notes, the first one its own. Returns the pool's
/// root too, which that scan built. The chain does not answer a check yet.
async fn scanned_wallet() -> (
    Arc<Sdk>,
    NetworkShieldedCoordinator,
    Arc<RecordingPersistence>,
    [u8; 32],
) {
    let keys: AccountViewingKeys = fixtures::orchard_keys(&[42; 64], 0).viewing_keys();
    let (sdk, _) = chunked_pool(&[vec![
        note_to(keys.default_address, VALUE),
        opaque_note(1),
        opaque_note(2),
    ]])
    .await;
    let (coordinator, host) = coordinator_over(Arc::clone(&sdk), &keys).await;
    pass(&coordinator, true).await;
    let root = {
        let store = coordinator.store().read().await;
        assert_eq!(store.tree_size().unwrap(), POOL_SIZE);
        store.tree_anchor().unwrap()
    };
    (sdk, coordinator, host, root)
}

async fn pass(coordinator: &NetworkShieldedCoordinator, force: bool) {
    let summary = coordinator.sync(force, &CancellationToken::new()).await;
    assert_eq!(summary.success_count(), 1, "{summary:?}");
}

/// What two overlapping scans left behind: a leaf appended twice, and the pool grown to the
/// tree's size since.
async fn store_a_leaf_twice(coordinator: &NetworkShieldedCoordinator) {
    let mut store = coordinator.store().write().await;
    let own = store.get_unspent_notes(SUB).unwrap()[0].cmx;
    let other: [u8; 32] = opaque_note(1).cmx.try_into().unwrap();
    store.reset_commitment_tree().unwrap();
    for cmx in [own, other, other] {
        store.append_commitment(&cmx, true).unwrap();
    }
    store.checkpoint_tree(POOL_SIZE as u32).unwrap();
}

async fn is_restart_due(coordinator: &NetworkShieldedCoordinator) -> bool {
    coordinator.store().read().await.is_restart_due().unwrap()
}

async fn can_spend_against(coordinator: &NetworkShieldedCoordinator, root: [u8; 32]) -> bool {
    let store = coordinator.store().read().await;
    let notes = store.get_unspent_notes(SUB).unwrap();
    assert_eq!(notes.len(), 1);
    select_recorded_spends(&*store, &notes, &HashSet::from([root])).is_ok()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_rebuild_a_tree_that_holds_a_leaf_twice() {
    let (sdk, coordinator, host, root) = scanned_wallet().await;
    chain_reports(&sdk, POOL_SIZE, root).await;
    store_a_leaf_twice(&coordinator).await;
    assert!(!can_spend_against(&coordinator, root).await);

    pass(&coordinator, true).await;
    assert!(is_restart_due(&coordinator).await);

    // The background pass, which skips a wallet that is caught up.
    pass(&coordinator, false).await;

    assert!(!is_restart_due(&coordinator).await);
    assert_eq!(
        coordinator.store().read().await.tree_anchor().unwrap(),
        root
    );
    assert!(can_spend_against(&coordinator, root).await);
    assert_eq!(
        host.start_state().per_subwallet[&SUB].last_synced_index,
        POOL_SIZE
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_rebuild_again_once_a_rebuilt_tree_matched() {
    let (sdk, coordinator, _, root) = scanned_wallet().await;
    chain_reports(&sdk, POOL_SIZE, root).await;

    for _ in 0..2 {
        // Empties the tree as production does, so the wrong one is a tree not judged yet.
        coordinator.restart_scan().await.unwrap();
        store_a_leaf_twice(&coordinator).await;

        pass(&coordinator, true).await;
        assert!(is_restart_due(&coordinator).await);
        pass(&coordinator, true).await;
        assert!(!is_restart_due(&coordinator).await);
        assert!(can_spend_against(&coordinator, root).await);
    }
}

/// A pass that waited for the one that found the wrong tree reads that tree too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_still_rebuild_when_a_waiting_pass_reads_the_wrong_tree_too() {
    let (sdk, coordinator, _, root) = scanned_wallet().await;
    chain_reports(&sdk, POOL_SIZE, root).await;
    store_a_leaf_twice(&coordinator).await;
    let epoch = coordinator.epoch_watch();

    assert!(coordinator.check_tree(&epoch).await);
    assert!(coordinator.check_tree(&epoch).await);

    pass(&coordinator, false).await;
    assert!(can_spend_against(&coordinator, root).await);
    assert_eq!(
        coordinator.store().read().await.tree_anchor().unwrap(),
        root
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_ask_the_chain_once_for_a_tree_that_matches() {
    let (sdk, coordinator, _, root) = scanned_wallet().await;
    chain_reports(&sdk, POOL_SIZE, root).await;
    let request: GetMostRecentShieldedAnchorRequest =
        NoParamQuery {}.query(&sdk.query_settings()).unwrap();
    let mut mock = (*sdk).clone();
    let asked_before = mock.mock().request_count(&request).await;

    for _ in 0..3 {
        pass(&coordinator, true).await;
    }

    assert!(!is_restart_due(&coordinator).await);
    assert_eq!(mock.mock().request_count(&request).await, asked_before + 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_not_rebuild_again_when_the_rebuilt_tree_still_differs() {
    let (sdk, coordinator, _, _) = scanned_wallet().await;
    chain_reports(&sdk, POOL_SIZE, OTHER_ROOT).await;

    pass(&coordinator, true).await;
    assert!(is_restart_due(&coordinator).await);

    for _ in 0..2 {
        pass(&coordinator, true).await;
        assert!(!is_restart_due(&coordinator).await);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_leave_the_tree_when_the_chain_does_not_answer() {
    let (_, coordinator, _, _) = scanned_wallet().await;
    store_a_leaf_twice(&coordinator).await;

    pass(&coordinator, true).await;

    assert!(!is_restart_due(&coordinator).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_not_restart_again_for_a_tree_a_restart_already_emptied() {
    let (sdk, coordinator, _, root) = scanned_wallet().await;
    chain_reports(&sdk, POOL_SIZE, root).await;
    let before_restart = coordinator.epoch_watch();
    coordinator.restart_scan().await.unwrap();
    store_a_leaf_twice(&coordinator).await;

    assert!(!coordinator.check_tree(&before_restart).await);
    assert!(!is_restart_due(&coordinator).await);

    assert!(coordinator.check_tree(&coordinator.epoch_watch()).await);
    assert!(is_restart_due(&coordinator).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_judge_a_root_only_at_the_size_of_the_local_tree() {
    const ROOT: [u8; 32] = [1; 32];
    // (pool size, latest root, height of the counts, height of the root, verdict)
    for (count, latest, count_height, root_height, expected) in [
        (5, ROOT, 10, 10, Verdict::Matches),
        (5, OTHER_ROOT, 10, 10, Verdict::Differs),
        // The pool is shorter, or has grown since the scan.
        (4, OTHER_ROOT, 10, 10, Verdict::Unknown),
        (6, OTHER_ROOT, 10, 10, Verdict::Unknown),
        // The root is older than the first count, or newer than the last.
        (5, OTHER_ROOT, 10, 9, Verdict::Unknown),
        (5, OTHER_ROOT, 10, 11, Verdict::Unknown),
    ] {
        let mut sdk = Sdk::new_mock();
        sdk.mock()
            .set_response_height_of::<ShieldedNotesCount>(count_height)
            .set_response_height_of::<MostRecentShieldedAnchor>(root_height);
        chain_reports(&sdk, count, latest).await;

        assert_eq!(
            judge(&sdk, 5, ROOT).await.unwrap(),
            expected,
            "count {count} at {count_height}, root at {root_height}"
        );
    }
}

#[test]
fn should_take_only_equal_counts_around_the_height() {
    let proves = |(count_before, before), height, (count_after, after)| {
        had_leaves_at(
            height,
            5,
            ProvedCount {
                count: count_before,
                height: before,
            },
            ProvedCount {
                count: count_after,
                height: after,
            },
        )
    };

    assert!(proves((5, 10), 11, (5, 12)));
    assert!(proves((5, 10), 10, (5, 12)));
    assert!(proves((5, 10), 12, (5, 12)));

    assert!(!proves((5, 10), 9, (5, 12)));
    assert!(!proves((5, 10), 13, (5, 12)));
    assert!(!proves((5, 10), 11, (6, 12)));
    assert!(!proves((4, 10), 11, (5, 12)));
    // A second node that is behind the first.
    assert!(!proves((5, 12), 11, (5, 10)));
}

/// Stopped during the check, which then has no verdict: the next background pass makes it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_not_count_a_pass_stopped_during_the_check_as_caught_up() {
    let (sdk, coordinator, _, root) = scanned_wallet().await;
    chain_reports(&sdk, POOL_SIZE, root).await;
    store_a_leaf_twice(&coordinator).await;
    let cancel = CancellationToken::new();
    coordinator.cancel_before_tree_check(cancel.clone());

    coordinator.sync(true, &cancel).await;
    assert!(!is_restart_due(&coordinator).await);

    pass(&coordinator, false).await;
    assert!(is_restart_due(&coordinator).await);
}
