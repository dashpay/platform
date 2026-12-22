//! A scan fills the commitment tree from where the tree ends, also when a subwallet's scan
//! position is ahead of it: after a Clear, a host that kept its rows hands back the position it
//! stored before the Clear (dashpay/platform#6184).

use crate::manager::shielded_sync::{ShieldedSyncPassSummary, WalletShieldedOutcome};
use crate::test_support::prelude::*;
use std::collections::HashSet;

use dash_sdk::Sdk;
use tokio_util::sync::CancellationToken;

use super::{
    cancelled_scan_tests::{
        cancelled_pass, chunked_pool, coordinator_over, host_note_values, note_to, opaque_note,
        RecordingPersistence, WALLET,
    },
    keys::AccountViewingKeys,
    operations::select_recorded_spends,
    NetworkShieldedCoordinator, ShieldedStore, SubwalletId,
};

const EARLY_VALUE: u64 = 100;
const LATE_VALUE: u64 = 500;

fn viewing_keys() -> AccountViewingKeys {
    fixtures::orchard_keys(&[42; 64], 0).viewing_keys()
}

/// A pool of one full fetch range and one more note, with a receipt of `keys` at the first
/// position and one at the last. Returns the pool's note count with the SDK that serves it.
async fn pool_with_a_receipt_in_each_range(keys: &AccountViewingKeys) -> (Arc<Sdk>, u64) {
    let (sdk, range) = chunked_pool(&[
        vec![note_to(keys.default_address, EARLY_VALUE)],
        vec![note_to(keys.default_address, LATE_VALUE)],
    ])
    .await;
    (sdk, range + 1)
}

/// Scan the whole pool and return the root that scan built.
async fn scan_the_pool(coordinator: &NetworkShieldedCoordinator, pool_size: u64) -> [u8; 32] {
    let summary = coordinator.sync(true, &CancellationToken::new()).await;
    assert_eq!(summary.success_count(), 1, "{summary:?}");
    let store = coordinator.store().read().await;
    assert_eq!(store.tree_size().unwrap(), pool_size);
    assert_eq!(
        store
            .last_synced_note_index(SubwalletId::new(WALLET, 0))
            .unwrap(),
        pool_size
    );
    store.tree_anchor().unwrap()
}

/// Clear with a host wipe that deletes nothing, then bind again as a host does that kept the rows
/// it stored: the notes and the scan position come back, over an empty tree.
async fn clear_and_restore_the_host_rows(
    coordinator: &NetworkShieldedCoordinator,
    host: &Arc<RecordingPersistence>,
    keys: &AccountViewingKeys,
    pool_size: u64,
) {
    let sub = SubwalletId::new(WALLET, 0);
    coordinator
        .clear(&crate::test_support::persisters::RecordingPersister::new())
        .await
        .unwrap();
    coordinator
        .register_wallet(
            WALLET,
            [(0, keys.clone())].into_iter().collect(),
            WalletPersister::new(WALLET, host.clone()),
        )
        .await
        .unwrap();
    coordinator
        .restore_for_wallet(WALLET, &host.start_state())
        .await
        .unwrap();
    coordinator.mark_hydrated(WALLET, true).await;

    let store = coordinator.store().read().await;
    assert_eq!(store.tree_size().unwrap(), 0, "the Clear emptied the tree");
    assert_eq!(
        store.last_synced_note_index(sub).unwrap(),
        pool_size,
        "the host handed back the scan position it stored before the Clear"
    );
    assert_eq!(store.get_unspent_notes(sub).unwrap().len(), 2);
}

/// A sync pass after the Clear that only rebuilt the tree: it reports no new note and no scanned
/// position past the restored scan position, and the host has been handed each receipt once, by
/// the scan before the Clear.
fn assert_no_receipt_replayed(summary: &ShieldedSyncPassSummary, host: &RecordingPersistence) {
    match summary.wallet_results.get(&WALLET) {
        Some(WalletShieldedOutcome::Ok(wallet)) => {
            assert_eq!(wallet.notes_result.total_new_notes(), 0, "{wallet:?}");
            assert_eq!(wallet.notes_result.total_scanned, 0, "{wallet:?}");
        }
        other => panic!("expected a completed pass, got {other:?}"),
    }
    assert_eq!(
        host_note_values(host, SubwalletId::new(WALLET, 0)),
        vec![EARLY_VALUE, LATE_VALUE],
        "a receipt the host already holds is not handed to it again"
    );
}

/// The tree holds every leaf of the pool at its own position: it has the root the first full scan
/// built, and both notes are spendable against it as the only anchor Platform recorded.
async fn assert_rebuilt(
    coordinator: &NetworkShieldedCoordinator,
    pool_size: u64,
    scanned_root: [u8; 32],
) {
    let sub = SubwalletId::new(WALLET, 0);
    let store = coordinator.store().read().await;
    assert_eq!(
        store.tree_size().unwrap(),
        pool_size,
        "every leaf is appended again, not only those past the restored scan position"
    );
    assert_eq!(
        store.tree_anchor().unwrap(),
        scanned_root,
        "the rebuilt tree has the root of the first full scan"
    );
    assert_eq!(store.last_synced_note_index(sub).unwrap(), pool_size);

    let notes = store.get_unspent_notes(sub).unwrap();
    let mut positions: Vec<u64> = notes.iter().map(|note| note.position).collect();
    positions.sort_unstable();
    assert_eq!(positions, vec![0, pool_size - 1]);
    assert_eq!(
        store.spendable_balance(sub).unwrap(),
        EARLY_VALUE + LATE_VALUE
    );

    let recorded: HashSet<[u8; 32]> = [scanned_root].into_iter().collect();
    let (spends, anchor) = select_recorded_spends(&*store, &notes, &recorded).unwrap();
    assert_eq!(spends.len(), 2);
    assert_eq!(anchor.to_bytes(), scanned_root);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_rebuild_the_whole_tree_when_the_host_restores_its_scan_position_after_a_clear() {
    let keys = viewing_keys();
    let (sdk, pool_size) = pool_with_a_receipt_in_each_range(&keys).await;
    let (coordinator, host) = coordinator_over(sdk, &keys).await;
    let scanned_root = scan_the_pool(&coordinator, pool_size).await;
    clear_and_restore_the_host_rows(&coordinator, &host, &keys, pool_size).await;

    let summary = coordinator.sync(true, &CancellationToken::new()).await;
    assert_eq!(summary.success_count(), 1, "{summary:?}");
    assert_rebuilt(&coordinator, pool_size, scanned_root).await;
    assert_no_receipt_replayed(&summary, &host);

    let summary = coordinator.sync(true, &CancellationToken::new()).await;
    assert_eq!(summary.success_count(), 1, "{summary:?}");
    assert_rebuilt(&coordinator, pool_size, scanned_root).await;
    assert_no_receipt_replayed(&summary, &host);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_finish_a_rebuild_a_stop_cut_short_from_where_the_tree_ends() {
    let keys = viewing_keys();
    let (sdk, pool_size) = pool_with_a_receipt_in_each_range(&keys).await;
    let (coordinator, host) = coordinator_over(sdk, &keys).await;
    let scanned_root = scan_the_pool(&coordinator, pool_size).await;
    clear_and_restore_the_host_rows(&coordinator, &host, &keys, pool_size).await;

    let summary = cancelled_pass(&coordinator, 1).await;
    assert!(summary.wallet_results.is_empty(), "{summary:?}");
    {
        let store = coordinator.store().read().await;
        assert_eq!(
            store.tree_size().unwrap(),
            pool_size - 1,
            "the stopped pass kept the first range's leaves"
        );
        assert_eq!(
            store
                .last_synced_note_index(SubwalletId::new(WALLET, 0))
                .unwrap(),
            pool_size
        );
    }

    let summary = coordinator.sync(true, &CancellationToken::new()).await;
    assert_eq!(summary.success_count(), 1, "{summary:?}");
    assert_rebuilt(&coordinator, pool_size, scanned_root).await;
    assert_no_receipt_replayed(&summary, &host);
}

/// The state a build without this bound left behind: every pass after a Clear appended the pool's
/// last range at the start of the tree, until the tree had the pool's leaf count and other leaves.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_rebuild_a_tree_of_misplaced_leaves_after_a_clear() {
    let keys = viewing_keys();
    let (sdk, pool_size) = pool_with_a_receipt_in_each_range(&keys).await;
    let (coordinator, host) = coordinator_over(sdk, &keys).await;
    let scanned_root = scan_the_pool(&coordinator, pool_size).await;
    clear_and_restore_the_host_rows(&coordinator, &host, &keys, pool_size).await;
    {
        let mut store = coordinator.store().write().await;
        for position in 0..pool_size {
            let misplaced: [u8; 32] = opaque_note(pool_size + position).cmx.try_into().unwrap();
            store.append_commitment(&misplaced, true).unwrap();
        }
        store
            .checkpoint_tree(u32::try_from(pool_size).unwrap())
            .unwrap();
        assert_ne!(store.tree_anchor().unwrap(), scanned_root);
    }

    clear_and_restore_the_host_rows(&coordinator, &host, &keys, pool_size).await;
    let summary = coordinator.sync(true, &CancellationToken::new()).await;
    assert_eq!(summary.success_count(), 1, "{summary:?}");
    assert_rebuilt(&coordinator, pool_size, scanned_root).await;
    assert_no_receipt_replayed(&summary, &host);
}
