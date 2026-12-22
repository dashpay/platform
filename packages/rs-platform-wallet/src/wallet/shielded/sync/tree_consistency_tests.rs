use crate::test_support::prelude::*;
use std::collections::HashSet;

use dash_async::ThreadRegistry;
use dash_sdk::{Sdk, SdkBuilder};
use drive_proof_verifier::types::{
    ShieldedEncryptedNote, ShieldedEncryptedNotes, ShieldedEncryptedNotesQuery,
};
use grovedb_commitment_tree::{
    DashMemo, Domain, ExtractedNoteCommitment, Note, NoteValue, OrchardDomain,
    OrchardNoteEncryption, RandomSeed, Rho,
};
use rusqlite::Connection;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

use super::{serialize_note, sync_notes_across, StoreEpoch, MAX_CONCURRENT_CHUNK_FETCHES};
use crate::changeset::ShieldedChangeSet;
use crate::events::PlatformEventManager;
use crate::manager::shielded_sync::{ShieldedSyncManager, WalletShieldedOutcome};
use crate::test_support::test_platform_wallet_manager_on;
use crate::wallet::shielded::cancelled_scan_tests::RecordingPersistence;
use crate::wallet::shielded::keys::OrchardKeySet;
use crate::wallet::shielded::operations::select_recorded_spends;
use crate::wallet::shielded::store::{ShieldedNote, ShieldedStore, SubwalletId};
use crate::wallet::shielded::{FileBackedShieldedStore, NetworkShieldedCoordinator};

fn owned_note(keys: &OrchardKeySet, position: u64) -> (ShieldedNote, ShieldedEncryptedNote) {
    let mut spent_nullifier = [0; 32];
    spent_nullifier[0] = position as u8 + 1;
    owned_note_spending(keys, position, spent_nullifier)
}

/// A note of `keys` created by the action that spends the note of `rho_bytes`.
fn owned_note_spending(
    keys: &OrchardKeySet,
    position: u64,
    rho_bytes: [u8; 32],
) -> (ShieldedNote, ShieldedEncryptedNote) {
    let rho = Rho::from_bytes(&rho_bytes).unwrap();
    let rseed = (1u16..=u16::MAX)
        .find_map(|n| {
            let mut bytes = [0; 32];
            bytes[2..4].copy_from_slice(&n.to_le_bytes());
            RandomSeed::from_bytes(bytes, &rho).into_option()
        })
        .unwrap();
    let note =
        Note::from_parts(keys.default_address, NoteValue::from_raw(100), rho, rseed).unwrap();
    let cmx = ExtractedNoteCommitment::from(note.commitment()).to_bytes();
    let encryption = OrchardNoteEncryption::<DashMemo>::new(None, note, [0; 36]);
    let mut ciphertext = OrchardDomain::<DashMemo>::epk_bytes(encryption.epk())
        .0
        .to_vec();
    ciphertext.extend_from_slice(encryption.encrypt_note_plaintext().as_ref());
    ciphertext.extend_from_slice(&[0; 80]);
    (
        ShieldedNote {
            note_data: serialize_note(&note),
            position,
            cmx,
            nullifier: note.nullifier(&keys.full_viewing_key).to_bytes(),
            block_height: 1,
            is_spent: false,
            value: 100,
        },
        ShieldedEncryptedNote {
            cmx: cmx.to_vec(),
            nullifier: rho_bytes.to_vec(),
            cv_net: vec![0; 32],
            encrypted_note: ciphertext,
        },
    )
}

async fn sdk_with_notes(notes: Vec<ShieldedEncryptedNote>) -> Arc<Sdk> {
    let mut sdk = SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .build()
        .unwrap();
    let count = 2048
        * u32::from(
            sdk.version()
                .drive_abci
                .query
                .shielded_queries
                .max_query_chunks,
        );
    for chunk in 0..MAX_CONCURRENT_CHUNK_FETCHES as u64 {
        sdk.mock()
            .expect_fetch(
                ShieldedEncryptedNotesQuery {
                    start_index: u64::from(count) * chunk,
                    count,
                },
                Some(ShieldedEncryptedNotes {
                    notes: if chunk == 0 {
                        notes.clone()
                    } else {
                        Vec::new()
                    },
                    total_count: notes.len() as u64,
                }),
            )
            .await
            .unwrap();
    }
    Arc::new(sdk)
}

/// The recovery a host runs on the typed error: a resync builds the tree the chain has.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_repair_an_inconsistent_tree_with_a_resync() {
    let keys = OrchardKeySet::from_seed(&[42; 32], Network::Testnet, 0).unwrap();
    let (spent, spent_wire) = owned_note(&keys, 0);
    // The second action spends the first note and pays its change.
    let (change, change_wire) = owned_note_spending(&keys, 1, spent.nullifier);
    let host = Arc::new(RecordingPersistence::default());
    let (manager, wallet_id) = test_platform_wallet_manager_on(
        Arc::unwrap_or_clone(sdk_with_notes(vec![spent_wire, change_wire]).await),
        Arc::clone(&host),
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tree.sqlite");
    manager.configure_shielded(&path).await.unwrap();
    let coordinator = manager.shielded_coordinator().await.unwrap();
    coordinator
        .register_wallet(
            wallet_id,
            BTreeMap::from([(0, keys.viewing_keys())]),
            WalletPersister::new(wallet_id, host.clone()),
        )
        .await
        .unwrap();
    let id = SubwalletId::new(wallet_id, 0);
    host.store(
        wallet_id,
        PlatformWalletChangeSet {
            shielded: Some(ShieldedChangeSet {
                notes_saved: BTreeMap::from([(id, vec![spent.clone(), change.clone()])]),
                synced_indices: BTreeMap::from([(id, 2)]),
                ..Default::default()
            }),
            ..Default::default()
        },
    )
    .unwrap();
    let chain_anchor = {
        let mut store = coordinator.store().write().await;
        store.set_tree_sync_height(0).unwrap();
        for note in [&spent, &change] {
            store.append_commitment(&note.cmx, true).unwrap();
            store.save_note(id, note).unwrap();
        }
        store.checkpoint_tree(2).unwrap();
        let chain_anchor = store.tree_anchor().unwrap();
        store.append_commitment(&change.cmx, true).unwrap();
        store.checkpoint_tree(3).unwrap();
        store.set_last_synced_note_index(id, 2).unwrap();
        chain_anchor
    };

    // Another pass finds the same tree, so syncing alone never repairs it.
    for _ in 0..2 {
        let result = manager.shielded_sync().sync_wallet(&wallet_id, true).await;
        assert!(
            matches!(
                result,
                Err(PlatformWalletError::ShieldedTreeInconsistent {
                    local_leaf_count: 3,
                    chain_leaf_count: 2,
                })
            ),
            "the damaged tree must be reported, got {result:?}"
        );
    }

    manager.resync_wallet(&wallet_id).await.unwrap();
    manager
        .shielded_sync()
        .sync_wallet(&wallet_id, true)
        .await
        .expect("the tree is consistent after a resync")
        .expect("the wallet stays registered");

    let store = coordinator.store().read().await;
    assert_eq!(store.tree_size().unwrap(), 2);
    assert_eq!(store.tree_anchor().unwrap(), chain_anchor);
    assert_eq!(store.last_synced_note_index(id).unwrap(), 2);
    assert!(store.is_note_spent(id, &spent.nullifier).unwrap());
    let unspent = store.get_unspent_notes(id).unwrap();
    assert_eq!(
        unspent.iter().map(|note| note.cmx).collect::<Vec<_>>(),
        [change.cmx]
    );
    let (spends, anchor) =
        select_recorded_spends(&*store, &unspent, &HashSet::from([chain_anchor])).unwrap();
    assert_eq!(spends.len(), 1, "the change is spendable again");
    assert_eq!(anchor.to_bytes(), chain_anchor);
    drop(store);

    let host_state = &host.start_state().per_subwallet[&id];
    assert_eq!(host_state.last_synced_index, 2);
    let host_spent: BTreeMap<_, _> = host_state
        .notes
        .iter()
        .map(|note| (note.cmx, note.is_spent))
        .collect();
    assert_eq!(
        host_spent,
        BTreeMap::from([(spent.cmx, true), (change.cmx, false)])
    );
}

/// The background loop has no return value, so each wallet's outcome is typed as well.
#[tokio::test]
async fn should_type_an_inconsistent_tree_in_the_outcome_of_each_wallet() {
    let dir = tempfile::tempdir().unwrap();
    let (coordinator, id) = inconsistent_coordinator(&dir.path().join("tree.sqlite")).await;

    let summary = coordinator.sync(false, &CancellationToken::new()).await;

    assert_eq!(summary.error_count(), 1);
    assert_eq!(summary.success_count(), 0);
    assert!(
        matches!(
            summary.wallet_results.get(&id.wallet_id),
            Some(WalletShieldedOutcome::TreeInconsistent {
                local_leaf_count: 3,
                chain_leaf_count: 2,
            })
        ),
        "got {:?}",
        summary.wallet_results
    );
}

#[tokio::test]
async fn should_preserve_tree_height_across_reopen_and_ignore_one_block_behind_source() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tree.sqlite");
    let keys = OrchardKeySet::from_seed(&[42; 32], Network::Testnet, 0).unwrap();
    let id = SubwalletId::new([42; 32], 0);
    let (first, wire) = owned_note(&keys, 0);
    let (second, _) = owned_note(&keys, 1);
    {
        let mut store = FileBackedShieldedStore::open_path(&path, 100).unwrap();
        // The tree was built from height 1; SDK mock responses are at height 0.
        store.set_tree_sync_height(1).unwrap();
        store.append_commitment(&first.cmx, true).unwrap();
        store.append_commitment(&second.cmx, true).unwrap();
        store.checkpoint_tree(2).unwrap();
    }
    let mut store = FileBackedShieldedStore::open_path(&path, 100).unwrap();
    assert_eq!(store.tree_sync_height().unwrap(), Some(1));
    store.set_last_synced_note_index(id, 2).unwrap();
    let store = Arc::new(RwLock::new(store));
    sync_notes_across(
        &sdk_with_notes(vec![wire]).await,
        &store,
        &StoreEpoch::default().watch(),
        &[(id, keys.viewing_keys())],
        None,
        None,
        &CancellationToken::new(),
    )
    .await
    .expect("one-block-behind source must not trigger inconsistency");
    let mut store = store.write().await;
    assert_eq!(store.tree_size().unwrap(), 2);
    assert_eq!(store.tree_sync_height().unwrap(), Some(1));
    assert_eq!(store.last_synced_note_index(id).unwrap(), 2);
    store.reset_commitment_tree().unwrap();
    assert_eq!(store.tree_sync_height().unwrap(), None);
}

#[tokio::test]
async fn should_record_height_before_appending_commitments() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tree.sqlite");
    let store = Arc::new(RwLock::new(
        FileBackedShieldedStore::open_path(&path, 100).unwrap(),
    ));
    let keys = OrchardKeySet::from_seed(&[42; 32], Network::Testnet, 0).unwrap();
    let id = SubwalletId::new([42; 32], 0);
    let (_, wire) = owned_note(&keys, 0);
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER reject_height BEFORE INSERT ON shielded_tree_sync_height
        BEGIN SELECT RAISE(FAIL, 'injected metadata failure'); END;",
    )
    .unwrap();
    let result = sync_notes_across(
        &sdk_with_notes(vec![wire]).await,
        &store,
        &StoreEpoch::default().watch(),
        &[(id, keys.viewing_keys())],
        None,
        None,
        &CancellationToken::new(),
    )
    .await;
    assert!(matches!(
        result,
        Err(PlatformWalletError::ShieldedStoreError(_))
    ));
    assert_eq!(
        store.read().await.tree_size().unwrap(),
        0,
        "height persistence must succeed before any corresponding leaf is appended"
    );
}

/// A coordinator over a 3-leaf local tree that the 2-note chain contradicts,
/// with the subwallet's cursor at 2 and the tree's recorded height present.
async fn inconsistent_coordinator(
    path: &std::path::Path,
) -> (Arc<NetworkShieldedCoordinator>, SubwalletId) {
    let keys = OrchardKeySet::from_seed(&[42; 32], Network::Testnet, 0).unwrap();
    let id = SubwalletId::new([42; 32], 0);
    let (first, first_wire) = owned_note(&keys, 0);
    let (second, second_wire) = owned_note(&keys, 1);
    let mut store = FileBackedShieldedStore::open_path(path, 100).unwrap();
    for note in [&first, &second, &second] {
        store.append_commitment(&note.cmx, true).unwrap();
    }
    store.save_note(id, &first).unwrap();
    store.set_tree_sync_height(0).unwrap();
    store.checkpoint_tree(3).unwrap();
    store.set_last_synced_note_index(id, 2).unwrap();
    let coordinator = Arc::new(NetworkShieldedCoordinator::new(
        sdk_with_notes(vec![first_wire, second_wire]).await,
        Network::Testnet,
        path.to_path_buf(),
        store,
    ));
    coordinator
        .register_wallet(
            id.wallet_id,
            BTreeMap::from([(0, keys.viewing_keys())]),
            WalletPersister::new(id.wallet_id, Arc::new(NoPlatformPersistence)),
        )
        .await
        .unwrap();
    (coordinator, id)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_attribute_a_failed_pass_to_the_wallets_it_snapshotted() {
    let dir = tempfile::tempdir().unwrap();
    let (coordinator, id) = inconsistent_coordinator(&dir.path().join("tree.sqlite")).await;
    // Park the pass on the store write lock, after its account snapshot.
    let store_guard = coordinator.store().read().await;
    let pass = tokio::spawn({
        let coordinator = Arc::clone(&coordinator);
        async move { coordinator.sync(true, &CancellationToken::new()).await }
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        // Tokio's RwLock is write-preferring: once the pass queues for the
        // write guard, further readers are refused.
        while coordinator.store().try_read().is_ok() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the pass never queued for the store write lock");
    // Unregister mid-pass: the registry drops the wallet at once, and the
    // store purge queues behind the pass.
    let unregister = tokio::spawn({
        let coordinator = Arc::clone(&coordinator);
        async move { coordinator.unregister_wallet(id.wallet_id).await }
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !coordinator.registered_subwallets().await.is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("unregister never dropped the wallet from the registry");
    drop(store_guard);

    let summary = pass.await.unwrap();
    unregister.await.unwrap();

    assert!(
        matches!(
            summary.wallet_results.get(&id.wallet_id),
            Some(WalletShieldedOutcome::TreeInconsistent {
                local_leaf_count: 3,
                chain_leaf_count: 2,
            })
        ),
        "the failure belongs to the wallets the pass ran for, got {:?}",
        summary.wallet_results
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_not_report_the_failed_pass_of_other_wallets_to_an_unregistered_wallet() {
    let dir = tempfile::tempdir().unwrap();
    let (coordinator, _) = inconsistent_coordinator(&dir.path().join("tree.sqlite")).await;
    let leaving = SubwalletId::new([43; 32], 0);
    let keys = OrchardKeySet::from_seed(&[43; 32], Network::Testnet, 0).unwrap();
    coordinator
        .register_wallet(
            leaving.wallet_id,
            BTreeMap::from([(0, keys.viewing_keys())]),
            WalletPersister::new(leaving.wallet_id, Arc::new(NoPlatformPersistence)),
        )
        .await
        .unwrap();
    let sync_manager = Arc::new(ShieldedSyncManager::new(
        Arc::new(PlatformEventManager::new(Vec::new())),
        Arc::new(RwLock::new(Some(Arc::clone(&coordinator)))),
        ThreadRegistry::new(),
    ));
    // The call waits for the store with the wallet still registered, and takes its account
    // snapshot after the wallet left.
    let store_guard = coordinator.store().write().await;
    let call = tokio::spawn({
        let sync_manager = Arc::clone(&sync_manager);
        async move { sync_manager.sync_wallet(&leaving.wallet_id, true).await }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    let unregister = tokio::spawn({
        let coordinator = Arc::clone(&coordinator);
        async move { coordinator.unregister_wallet(leaving.wallet_id).await }
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        while coordinator.registered_subwallets().await.contains(&leaving) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("unregister never dropped the wallet from the registry");
    drop(store_guard);

    let result = call.await.unwrap();
    unregister.await.unwrap();

    assert!(matches!(result, Ok(None)), "got {result:?}");
}

/// Note positions and spends come from the chain's proofs, so an inconsistent tree holds back only
/// the checkpoint and the scan position.
#[tokio::test]
async fn should_save_the_notes_and_spends_of_a_pass_that_finds_the_tree_inconsistent() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tree.sqlite");
    let keys = OrchardKeySet::from_seed(&[42; 32], Network::Testnet, 0).unwrap();
    let id = SubwalletId::new([42; 32], 0);
    let (first, first_wire) = owned_note(&keys, 0);
    let (second, second_wire) = owned_note(&keys, 1);
    // Received past the scan position, by the action that spends `first`.
    let (third, third_wire) = owned_note_spending(&keys, 2, first.nullifier);
    let mut store = FileBackedShieldedStore::open_path(&path, 100).unwrap();
    for note in [&first, &second] {
        store.append_commitment(&note.cmx, true).unwrap();
    }
    store.checkpoint_tree(2).unwrap();
    for note in [&third, &third] {
        store.append_commitment(&note.cmx, true).unwrap();
    }
    store.save_note(id, &first).unwrap();
    store.set_tree_sync_height(0).unwrap();
    store.set_last_synced_note_index(id, 2).unwrap();
    let host = Arc::new(RecordingPersistence::default());
    host.store(
        id.wallet_id,
        PlatformWalletChangeSet {
            shielded: Some(ShieldedChangeSet {
                notes_saved: BTreeMap::from([(id, vec![first.clone()])]),
                synced_indices: BTreeMap::from([(id, 2)]),
                ..Default::default()
            }),
            ..Default::default()
        },
    )
    .unwrap();
    let coordinator = NetworkShieldedCoordinator::new(
        sdk_with_notes(vec![first_wire, second_wire, third_wire]).await,
        Network::Testnet,
        path,
        store,
    );
    coordinator
        .register_wallet(
            id.wallet_id,
            BTreeMap::from([(0, keys.viewing_keys())]),
            WalletPersister::new(id.wallet_id, host.clone()),
        )
        .await
        .unwrap();

    let summary = coordinator.sync(true, &CancellationToken::new()).await;

    assert!(
        matches!(
            summary.wallet_results.get(&id.wallet_id),
            Some(WalletShieldedOutcome::TreeInconsistent {
                local_leaf_count: 4,
                chain_leaf_count: 3,
            })
        ),
        "got {:?}",
        summary.wallet_results
    );
    let store = coordinator.store().read().await;
    assert!(store.is_note_spent(id, &first.nullifier).unwrap());
    let received = store.get_note(id, &third.nullifier).unwrap();
    assert!(received.is_some_and(|note| !note.is_spent));
    assert_eq!(store.last_synced_note_index(id).unwrap(), 2);
    assert!(
        store.witness_at_depth(third.position, 0).unwrap().is_none(),
        "the inconsistent tree is not checkpointed"
    );
    let host_state = &host.start_state().per_subwallet[&id];
    assert_eq!(host_state.last_synced_index, 2);
    let host_spent: BTreeMap<_, _> = host_state
        .notes
        .iter()
        .map(|note| (note.cmx, note.is_spent))
        .collect();
    assert_eq!(host_spent.get(&first.cmx), Some(&true));
    assert_eq!(host_spent.get(&third.cmx), Some(&false));
}
