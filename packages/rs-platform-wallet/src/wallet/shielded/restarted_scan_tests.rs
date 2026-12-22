//! A scan started over rebuilds the whole commitment tree and finds every note again, also when it
//! was interrupted and the host hands back a scan position past the end of the tree
//! (dashpay/platform#6184).

use crate::manager::shielded_sync::{ShieldedSyncPassSummary, WalletShieldedOutcome};
use crate::test_support::prelude::*;
use std::collections::HashSet;

use dash_sdk::{platform::shielded::try_decrypt_note, Sdk};
use drive_proof_verifier::types::ShieldedEncryptedNote;
use tokio_util::sync::CancellationToken;

use super::{
    cancelled_scan_tests::{
        cancelled_pass, chunked_pool, coordinator_at, coordinator_over, host_note_values, note_to,
        opaque_note, RecordingPersistence, WALLET,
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

/// Bind the wallet as a new process does whose tree file was emptied while the host kept its rows:
/// the notes come back, and the scan position the host stored is not taken past the empty tree.
async fn reopen_over_an_empty_tree(
    coordinator: &NetworkShieldedCoordinator,
    host: &Arc<RecordingPersistence>,
    keys: &AccountViewingKeys,
) {
    let sub = SubwalletId::new(WALLET, 0);
    coordinator.unregister_wallet(WALLET).await;
    coordinator
        .store()
        .write()
        .await
        .reset_commitment_tree()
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
    assert_eq!(store.tree_size().unwrap(), 0);
    assert_eq!(store.last_synced_note_index(sub).unwrap(), 0);
    assert_eq!(store.get_unspent_notes(sub).unwrap().len(), 2);
}

/// A repeated scan does not report the receipts the wallet already holds as new.
fn assert_nothing_new(summary: &ShieldedSyncPassSummary) {
    match summary.wallet_results.get(&WALLET) {
        Some(WalletShieldedOutcome::Ok(wallet)) => {
            assert_eq!(wallet.notes_result.total_new_notes(), 0, "{wallet:?}");
        }
        other => panic!("expected a completed pass, got {other:?}"),
    }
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
async fn should_find_every_note_again_and_report_none_as_new_after_a_restarted_scan() {
    let keys = viewing_keys();
    let sub = SubwalletId::new(WALLET, 0);
    let (sdk, pool_size) = pool_with_a_receipt_in_each_range(&keys).await;
    let (coordinator, host) = coordinator_over(sdk, &keys).await;
    let scanned_root = scan_the_pool(&coordinator, pool_size).await;
    let activity = coordinator
        .store()
        .read()
        .await
        .get_activity(sub, 0, usize::MAX)
        .unwrap();

    coordinator.restart_scan().await.unwrap();
    assert_eq!(host.start_state().per_subwallet[&sub].last_synced_index, 0);
    {
        let store = coordinator.store().read().await;
        let notes = store.get_unspent_notes(sub).unwrap();
        let refused = select_recorded_spends(&*store, &notes, &HashSet::new())
            .err()
            .expect("the tree does not reach the notes yet");
        assert_matches!(
            refused,
            PlatformWalletError::ShieldedMerkleWitnessUnavailable(_)
        );
    }

    let summary = coordinator.sync(true, &CancellationToken::new()).await;
    assert_nothing_new(&summary);
    assert_rebuilt(&coordinator, pool_size, scanned_root).await;
    assert_eq!(
        coordinator
            .store()
            .read()
            .await
            .get_activity(sub, 0, usize::MAX)
            .unwrap(),
        activity
    );
    assert_eq!(
        host.start_state().per_subwallet[&sub].last_synced_index,
        pool_size
    );
}

/// The point of a resync: a note both the wallet and its host lost is found again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_recover_the_notes_a_wallet_lost_on_a_restarted_scan() {
    let keys = viewing_keys();
    let (sdk, pool_size) = pool_with_a_receipt_in_each_range(&keys).await;
    let (coordinator, _) = coordinator_over(sdk, &keys).await;
    let scanned_root = scan_the_pool(&coordinator, pool_size).await;
    coordinator.unregister_wallet(WALLET).await;
    let empty_host = Arc::new(RecordingPersistence::default());
    coordinator
        .register_wallet(
            WALLET,
            [(0, keys.clone())].into_iter().collect(),
            WalletPersister::new(WALLET, empty_host.clone()),
        )
        .await
        .unwrap();
    let sub = SubwalletId::new(WALLET, 0);
    coordinator
        .store()
        .write()
        .await
        .set_last_synced_note_index(sub, pool_size)
        .unwrap();

    coordinator.restart_scan().await.unwrap();
    let summary = coordinator.sync(true, &CancellationToken::new()).await;

    assert_eq!(summary.success_count(), 1, "{summary:?}");
    assert_rebuilt(&coordinator, pool_size, scanned_root).await;
    assert_eq!(
        host_note_values(&empty_host, sub),
        vec![EARLY_VALUE, LATE_VALUE]
    );
}

/// The recovered note gets its own history entry beside the entries of the notes already held.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_add_the_history_of_a_note_recovered_on_a_restarted_scan() {
    let keys = viewing_keys();
    let sub = SubwalletId::new(WALLET, 0);
    let (sdk, pool_size) = pool_with_a_receipt_in_each_range(&keys).await;
    let (coordinator, host) = coordinator_over(sdk, &keys).await;
    scan_the_pool(&coordinator, pool_size).await;

    // The host lost the later receipt, and found the earlier one at another block height.
    let mut kept = host.start_state();
    {
        let rows = kept.per_subwallet.get_mut(&sub).unwrap();
        rows.notes.retain(|note| note.value == EARLY_VALUE);
        rows.notes[0].block_height = 7;
        rows.activity.clear();
    }
    coordinator.unregister_wallet(WALLET).await;
    coordinator
        .register_wallet(
            WALLET,
            [(0, keys.clone())].into_iter().collect(),
            WalletPersister::new(WALLET, host.clone()),
        )
        .await
        .unwrap();
    coordinator.restore_for_wallet(WALLET, &kept).await.unwrap();
    let amounts = || async {
        let store = coordinator.store().read().await;
        let mut amounts: Vec<u64> = store
            .get_activity(sub, 0, usize::MAX)
            .unwrap()
            .iter()
            .map(|entry| entry.amount)
            .collect();
        amounts.sort_unstable();
        amounts
    };
    coordinator.sync(true, &CancellationToken::new()).await;
    assert_eq!(amounts().await, vec![EARLY_VALUE]);

    coordinator.restart_scan().await.unwrap();
    let summary = coordinator.sync(true, &CancellationToken::new()).await;

    assert_eq!(summary.success_count(), 1, "{summary:?}");
    assert_eq!(amounts().await, vec![EARLY_VALUE, LATE_VALUE]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_keep_a_spent_note_spent_through_a_restarted_scan() {
    let keys = viewing_keys();
    let sub = SubwalletId::new(WALLET, 0);
    let (sdk, pool_size) = pool_with_a_receipt_in_each_range(&keys).await;
    let (coordinator, _) = coordinator_over(sdk, &keys).await;
    scan_the_pool(&coordinator, pool_size).await;
    let spent = {
        let mut store = coordinator.store().write().await;
        let spent = store.get_unspent_notes(sub).unwrap()[0].nullifier;
        store.mark_spent(sub, &spent).unwrap();
        spent
    };

    coordinator.restart_scan().await.unwrap();
    let summary = coordinator.sync(true, &CancellationToken::new()).await;

    assert_eq!(summary.success_count(), 1, "{summary:?}");
    let store = coordinator.store().read().await;
    assert!(store.is_note_spent(sub, &spent).unwrap());
    assert_eq!(store.get_unspent_notes(sub).unwrap().len(), 1);
}

/// A pass from the scan position starts past the spend, so only a scan from the first note reads it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_mark_a_note_spent_again_on_a_restarted_scan_after_its_spend_was_lost() {
    let keys = viewing_keys();
    let sub = SubwalletId::new(WALLET, 0);
    let receipt = note_to(keys.default_address, EARLY_VALUE);
    let (note, _) = try_decrypt_note(&keys.prepared_ivk, &receipt).unwrap();
    let nullifier = note.nullifier(&keys.full_viewing_key).to_bytes();
    let spend = ShieldedEncryptedNote {
        nullifier: nullifier.to_vec(),
        ..opaque_note(1)
    };
    let (sdk, _) = chunked_pool(&[vec![receipt, spend], vec![opaque_note(2)]]).await;
    let (coordinator, host) = coordinator_over(sdk, &keys).await;
    coordinator.sync(true, &CancellationToken::new()).await;
    let mut lost = host.start_state();
    for note in &mut lost.per_subwallet.get_mut(&sub).unwrap().notes {
        assert!(std::mem::take(&mut note.is_spent));
    }
    coordinator.unregister_wallet(WALLET).await;
    let host = Arc::new(RecordingPersistence::default());
    coordinator
        .register_wallet(
            WALLET,
            [(0, keys.clone())].into_iter().collect(),
            WalletPersister::new(WALLET, host.clone()),
        )
        .await
        .unwrap();
    coordinator.restore_for_wallet(WALLET, &lost).await.unwrap();
    coordinator.sync(true, &CancellationToken::new()).await;
    let is_spent = || async {
        let store = coordinator.store().read().await;
        store.is_note_spent(sub, &nullifier).unwrap()
    };
    assert!(!is_spent().await);

    coordinator.restart_scan().await.unwrap();
    let summary = coordinator.sync(true, &CancellationToken::new()).await;

    assert_eq!(summary.success_count(), 1, "{summary:?}");
    assert!(is_spent().await);
    let notes = &host.start_state().per_subwallet[&sub].notes;
    assert_eq!(notes.len(), 1);
    assert!(notes[0].is_spent, "the host gets the spent flag back");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_rebuild_the_whole_tree_when_the_host_restores_a_scan_position_past_its_end() {
    let keys = viewing_keys();
    let (sdk, pool_size) = pool_with_a_receipt_in_each_range(&keys).await;
    let (coordinator, host) = coordinator_over(sdk, &keys).await;
    let scanned_root = scan_the_pool(&coordinator, pool_size).await;
    reopen_over_an_empty_tree(&coordinator, &host, &keys).await;

    let summary = coordinator.sync(true, &CancellationToken::new()).await;
    assert_eq!(summary.success_count(), 1, "{summary:?}");
    assert_rebuilt(&coordinator, pool_size, scanned_root).await;
    assert_nothing_new(&summary);

    let summary = coordinator.sync(true, &CancellationToken::new()).await;
    assert_eq!(summary.success_count(), 1, "{summary:?}");
    assert_rebuilt(&coordinator, pool_size, scanned_root).await;
    assert_nothing_new(&summary);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_finish_a_rebuild_a_stop_cut_short_from_where_the_tree_ends() {
    let keys = viewing_keys();
    let (sdk, pool_size) = pool_with_a_receipt_in_each_range(&keys).await;
    let (coordinator, host) = coordinator_over(sdk, &keys).await;
    let scanned_root = scan_the_pool(&coordinator, pool_size).await;
    reopen_over_an_empty_tree(&coordinator, &host, &keys).await;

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
            0
        );
    }

    let summary = coordinator.sync(true, &CancellationToken::new()).await;
    assert_eq!(summary.success_count(), 1, "{summary:?}");
    assert_rebuilt(&coordinator, pool_size, scanned_root).await;
    assert_nothing_new(&summary);
}

async fn fill_with_misplaced_leaves(
    coordinator: &NetworkShieldedCoordinator,
    pool_size: u64,
    scanned_root: [u8; 32],
) {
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

/// The state an earlier build left behind: every pass over an emptied tree appended the pool's
/// last range at the start of the tree, until the tree had the pool's leaf count and other leaves.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_rebuild_a_tree_of_misplaced_leaves_on_a_restarted_scan() {
    let keys = viewing_keys();
    let (sdk, pool_size) = pool_with_a_receipt_in_each_range(&keys).await;
    let (coordinator, host) = coordinator_over(sdk, &keys).await;
    let scanned_root = scan_the_pool(&coordinator, pool_size).await;
    reopen_over_an_empty_tree(&coordinator, &host, &keys).await;
    fill_with_misplaced_leaves(&coordinator, pool_size, scanned_root).await;

    coordinator.restart_scan().await.unwrap();
    let summary = coordinator.sync(true, &CancellationToken::new()).await;
    assert_eq!(summary.success_count(), 1, "{summary:?}");
    assert_rebuilt(&coordinator, pool_size, scanned_root).await;
    assert_nothing_new(&summary);
}

/// The host holds the first position and the tree its old leaves. A pass that read on would keep
/// every one of them and hand the host the end of the pool.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_read_no_note_until_a_restart_that_failed_is_finished() {
    let keys = viewing_keys();
    let sub = SubwalletId::new(WALLET, 0);
    let (sdk, pool_size) = pool_with_a_receipt_in_each_range(&keys).await;
    let (coordinator, host) = coordinator_over(Arc::clone(&sdk), &keys).await;
    let scanned_root = scan_the_pool(&coordinator, pool_size).await;
    reopen_over_an_empty_tree(&coordinator, &host, &keys).await;
    fill_with_misplaced_leaves(&coordinator, pool_size, scanned_root).await;
    let path = coordinator.db_path().to_path_buf();
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER refuse BEFORE DELETE ON commitment_tree_shards
         BEGIN SELECT RAISE(ABORT, 'refused'); END;",
    )
    .unwrap();
    assert!(coordinator.restart_scan().await.is_err());
    drop(coordinator);

    let coordinator = coordinator_at(sdk, &path, &keys, Arc::clone(&host)).await;
    coordinator
        .restore_for_wallet(WALLET, &host.start_state())
        .await
        .unwrap();
    coordinator.mark_hydrated(WALLET, true).await;
    let summary = coordinator.sync(true, &CancellationToken::new()).await;
    assert_eq!(summary.success_count(), 0, "{summary:?}");
    assert_eq!(
        host.start_state().per_subwallet[&sub].last_synced_index,
        0,
        "the pass handed the host no position"
    );

    conn.execute_batch("DROP TRIGGER refuse;").unwrap();
    let summary = coordinator.sync(true, &CancellationToken::new()).await;
    assert_eq!(summary.success_count(), 1, "{summary:?}");
    assert_rebuilt(&coordinator, pool_size, scanned_root).await;
    assert_nothing_new(&summary);
}
