use std::collections::BTreeMap;
use std::sync::Arc;

use dash_async::ThreadRegistry;
use dash_sdk::platform::fetch_current_no_parameters::FetchCurrent;
use dash_sdk::Sdk;
use dashcore::Network;
use drive_proof_verifier::types::{
    NoParamQuery, ShieldedAnchors, ShieldedEncryptedNote, ShieldedEncryptedNotes,
    ShieldedEncryptedNotesQuery,
};
use grovedb_commitment_tree::{
    DashMemo, Domain, ExtractedNoteCommitment, Note, NoteValue, OrchardDomain,
    OrchardNoteEncryption, RandomSeed, Rho,
};
use rusqlite::Connection;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

use super::{serialize_note, sync_notes_across, StoreEpoch, MAX_CONCURRENT_CHUNK_FETCHES};
use crate::changeset::{
    ClientStartState, PersistenceError, PlatformWalletChangeSet, PlatformWalletPersistence,
    ShieldedChangeSet,
};
use crate::error::PlatformWalletError;
use crate::events::PlatformEventManager;
use crate::manager::shielded_sync::{ShieldedSyncManager, WalletShieldedOutcome};
use crate::wallet::persister::{NoPlatformPersistence, WalletPersister};
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::shielded::balance::ShieldedBalanceSource;
use crate::wallet::shielded::keys::OrchardKeySet;
use crate::wallet::shielded::store::{ShieldedNote, ShieldedStore, SubwalletId};
use crate::wallet::shielded::{
    derive_activity_from_scan_data, FileBackedShieldedStore, NetworkShieldedCoordinator,
    ScanDeriveInput,
};

fn owned_note(keys: &OrchardKeySet, position: u64) -> (ShieldedNote, ShieldedEncryptedNote) {
    let mut rho_bytes = [0; 32];
    rho_bytes[0] = position as u8 + 1;
    owned_note_spending(keys, position, rho_bytes)
}

/// A note owned by `keys` whose action spends the note with nullifier
/// `rho_bytes` (an Orchard output's rho is its action's nullifier).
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
    let mut sdk = Sdk::new_mock();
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

#[tokio::test]
async fn should_rebuild_tree_preserving_notes_and_spends_then_match_recorded_anchor() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tree.sqlite");
    let keys = OrchardKeySet::from_seed(&[42; 32], Network::Testnet, 0).unwrap();
    let id = SubwalletId::new([42; 32], 0);
    let (first, first_wire) = owned_note(&keys, 0);
    let (mut spent, spent_wire) = owned_note(&keys, 1);
    spent.is_spent = true;
    let sdk = sdk_with_notes(vec![first_wire, spent_wire]).await;
    let mut store = FileBackedShieldedStore::open_path(&path, 100).unwrap();
    for note in [&first, &spent] {
        store.append_commitment(&note.cmx, true).unwrap();
        store.save_note(id, note).unwrap();
    }
    store.set_tree_sync_height(0).unwrap();
    store.checkpoint_tree(2).unwrap();
    let recorded_anchor = store.tree_anchor().unwrap();
    store.append_commitment(&spent.cmx, true).unwrap();
    store.checkpoint_tree(3).unwrap();
    store.set_last_synced_note_index(id, 2).unwrap();
    let coordinator = Arc::new(NetworkShieldedCoordinator::new(
        sdk,
        Network::Testnet,
        path.clone(),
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

    assert!(matches!(
        coordinator.try_sync(true, &CancellationToken::new()).await,
        Err(PlatformWalletError::ShieldedTreeInconsistent {
            local_leaf_count: 3,
            chain_leaf_count: 2,
        })
    ));
    let sync_manager = ShieldedSyncManager::new(
        Arc::new(PlatformEventManager::new(Vec::new())),
        Arc::new(RwLock::new(Some(Arc::clone(&coordinator)))),
        ThreadRegistry::new(),
    );
    assert!(sync_manager
        .sync_wallet(&[99; 32], true)
        .await
        .unwrap()
        .is_none());
    assert!(matches!(
        sync_manager.sync_wallet(&id.wallet_id, true).await,
        Err(PlatformWalletError::ShieldedTreeInconsistent {
            local_leaf_count: 3,
            chain_leaf_count: 2,
        })
    ));
    // The background pass reports the same verdict per wallet as a typed
    // outcome, so hosts need not parse the error text to offer a rebuild.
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
        "background sync must report a typed inconsistency, got {:?}",
        summary.wallet_results.get(&id.wallet_id)
    );
    let operation = coordinator.operation_guard().await;
    assert!(matches!(
        coordinator.rebuild_shielded_tree().await,
        Err(PlatformWalletError::ShieldedOperationInProgress)
    ));
    assert_eq!(coordinator.store().read().await.tree_size().unwrap(), 3);
    drop(operation);

    coordinator.rebuild_shielded_tree().await.unwrap();
    {
        let store = coordinator.store().read().await;
        assert_eq!(store.tree_size().unwrap(), 0);
        assert_eq!(store.last_synced_note_index(id).unwrap(), 0);
        let notes = store.get_all_notes(id).unwrap();
        assert_eq!(notes.len(), 2);
        assert!(notes
            .iter()
            .any(|n| n.nullifier == spent.nullifier && n.is_spent));
    }
    assert_eq!(
        FileBackedShieldedStore::open_file_view(&path, 100)
            .unwrap()
            .tree_size()
            .unwrap(),
        0
    );
    let summary = coordinator.sync(false, &CancellationToken::new()).await;
    assert_eq!(summary.error_count(), 0);
    assert_eq!(
        summary.success_count(),
        1,
        "registration must survive rebuild"
    );
    let store = coordinator.store().read().await;
    assert_eq!(store.tree_size().unwrap(), 2);
    assert_eq!(store.last_synced_note_index(id).unwrap(), 2);
    let notes = store.get_all_notes(id).unwrap();
    assert_eq!(notes.len(), 2);
    assert!(notes
        .iter()
        .any(|n| n.nullifier == spent.nullifier && n.is_spent));
    assert_eq!(store.get_unspent_notes(id).unwrap().len(), 1);
    let witness = store.witness_at_depth(0, 0).unwrap().unwrap();
    let root = witness
        .root(ExtractedNoteCommitment::from_bytes(&first.cmx).unwrap())
        .to_bytes();
    drop(store);
    let mut anchors_sdk = Sdk::new_mock();
    anchors_sdk
        .mock()
        .expect_fetch(
            NoParamQuery {},
            Some(ShieldedAnchors(vec![recorded_anchor])),
        )
        .await
        .unwrap();
    let anchors = ShieldedAnchors::fetch_current(&anchors_sdk).await.unwrap();
    assert!(anchors.0.contains(&root));
    // Enter the caught-up cooldown, then prove explicit rebuild bypasses it.
    coordinator.sync(false, &CancellationToken::new()).await;
    coordinator.rebuild_shielded_tree().await.unwrap();
    let summary = coordinator.sync(false, &CancellationToken::new()).await;
    assert_eq!(summary.error_count(), 0);
    assert_eq!(coordinator.store().read().await.tree_size().unwrap(), 2);
}

#[tokio::test]
async fn should_rescan_empty_tree_despite_restored_watermark() {
    let dir = tempfile::tempdir().unwrap();
    let mut store =
        FileBackedShieldedStore::open_path(dir.path().join("tree.sqlite"), 100).unwrap();
    let keys = OrchardKeySet::from_seed(&[42; 32], Network::Testnet, 0).unwrap();
    let id = SubwalletId::new([42; 32], 0);
    let (note, wire) = owned_note(&keys, 0);
    // A host can restore its old watermark after a rebuild and process restart.
    store.set_last_synced_note_index(id, 1).unwrap();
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
    .unwrap();
    let store = store.read().await;
    assert_eq!(store.tree_size().unwrap(), 1);
    let restored: Vec<_> = store
        .get_all_notes(id)
        .unwrap()
        .iter()
        .map(|note| note.nullifier)
        .collect();
    assert_eq!(restored, [note.nullifier]);
    assert!(store.witness(note.position).unwrap().is_some());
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

#[test]
fn should_reset_scan_metadata_when_rewinding_for_rebuild() {
    let dir = tempfile::tempdir().unwrap();
    let mut store =
        FileBackedShieldedStore::open_path(dir.path().join("tree.sqlite"), 100).unwrap();
    let keys = OrchardKeySet::from_seed(&[42; 32], Network::Testnet, 0).unwrap();
    let with_notes = SubwalletId::new([42; 32], 0);
    let empty = SubwalletId::new([42; 32], 1);
    let (note, _) = owned_note(&keys, 0);
    store.save_note(with_notes, &note).unwrap();
    store.set_last_synced_note_index(with_notes, 2).unwrap();
    store.set_last_synced_note_index(empty, 2).unwrap();

    store.rewind_scan_watermarks();

    // The emptied tree no longer backs the old scan coverage; only the
    // retained note ledger remains as evidence.
    let balance = store.local_account_balance(with_notes).unwrap();
    assert_eq!(balance.last_scanned_index, None);
    assert_eq!(balance.source, ShieldedBalanceSource::Restored);
    assert_eq!(balance.spendable_credits, 100);
    let balance = store.local_account_balance(empty).unwrap();
    assert_eq!(balance.last_scanned_index, None);
    assert_eq!(balance.source, ShieldedBalanceSource::NoHistory);
}

#[test]
fn should_lookup_only_the_discovered_nullifier_spent_status() {
    let dir = tempfile::tempdir().unwrap();
    let mut store =
        FileBackedShieldedStore::open_path(dir.path().join("tree.sqlite"), 100).unwrap();
    let keys = OrchardKeySet::from_seed(&[42; 32], Network::Testnet, 0).unwrap();
    let id = SubwalletId::new([42; 32], 0);
    let (note, _) = owned_note(&keys, 0);
    let spent_status = |store: &FileBackedShieldedStore| {
        store
            .get_note(id, &note.nullifier)
            .unwrap()
            .map(|n| n.is_spent)
    };
    assert_eq!(spent_status(&store), None);
    store.save_note(id, &note).unwrap();
    assert_eq!(spent_status(&store), Some(false));
    store.mark_spent(id, &note.nullifier).unwrap();
    assert_eq!(spent_status(&store), Some(true));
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

#[tokio::test]
async fn should_leave_tree_and_cursors_untouched_when_rebuild_reset_fails() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tree.sqlite");
    let (coordinator, id) = inconsistent_coordinator(&path).await;
    // Fail the LAST statement of the reset, after every tree table was
    // already emptied: only a single transaction can undo those deletes.
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER reject_height_reset BEFORE DELETE ON shielded_tree_sync_height
        BEGIN SELECT RAISE(FAIL, 'injected reset failure'); END;",
    )
    .unwrap();

    let result = coordinator.rebuild_shielded_tree().await;

    assert!(
        matches!(result, Err(PlatformWalletError::ShieldedStoreError(_))),
        "the injected failure must surface: {result:?}"
    );
    {
        let store = coordinator.store().read().await;
        assert_eq!(store.tree_size().unwrap(), 3, "live tree must be untouched");
        assert_eq!(
            store.last_synced_note_index(id).unwrap(),
            2,
            "the cursor must not be rewound over an intact tree"
        );
    }
    assert_eq!(
        FileBackedShieldedStore::open_file_view(&path, 100)
            .unwrap()
            .tree_size()
            .unwrap(),
        3,
        "on-disk tree must be untouched"
    );
    conn.execute_batch("DROP TRIGGER reject_height_reset;")
        .unwrap();
    // The next pass reports the same verdict, so the host can retry.
    let summary = coordinator.sync(false, &CancellationToken::new()).await;
    assert!(
        matches!(
            summary.wallet_results.get(&id.wallet_id),
            Some(WalletShieldedOutcome::TreeInconsistent {
                local_leaf_count: 3,
                chain_leaf_count: 2,
            })
        ),
        "a failed rebuild must leave the inconsistency detectable, got {:?}",
        summary.wallet_results.get(&id.wallet_id)
    );
    coordinator.rebuild_shielded_tree().await.unwrap();
    assert_eq!(coordinator.store().read().await.tree_size().unwrap(), 0);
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

#[tokio::test]
async fn should_keep_known_receipt_discovery_height_when_rescanning() {
    let dir = tempfile::tempdir().unwrap();
    let mut store =
        FileBackedShieldedStore::open_path(dir.path().join("tree.sqlite"), 100).unwrap();
    let keys = OrchardKeySet::from_seed(&[42; 32], Network::Testnet, 0).unwrap();
    let id = SubwalletId::new([42; 32], 0);
    let (mut known, known_wire) = owned_note(&keys, 0);
    known.block_height = 7;
    let (fresh, fresh_wire) = owned_note(&keys, 1);
    // The known receipt already has an activity row; the tree is empty and
    // the cursor at zero, as after a rebuild.
    store.save_note(id, &known).unwrap();
    let store = Arc::new(RwLock::new(store));

    // SDK mock responses are proven at height 0.
    let result = sync_notes_across(
        &sdk_with_notes(vec![known_wire, fresh_wire]).await,
        &store,
        &StoreEpoch::default().watch(),
        &[(id, keys.viewing_keys())],
        None,
        None,
        &CancellationToken::new(),
    )
    .await
    .unwrap()
    .finished();

    let heights = |notes: &[ShieldedNote]| -> BTreeMap<[u8; 32], u64> {
        notes.iter().map(|n| (n.cmx, n.block_height)).collect()
    };
    let expected = BTreeMap::from([(known.cmx, 7), (fresh.cmx, 0)]);
    assert_eq!(
        heights(&result.changeset.notes_saved[&id]),
        expected,
        "the persisted changeset must keep the known receipt's height"
    );
    let notes = store.read().await.get_all_notes(id).unwrap();
    assert_eq!(heights(&notes), expected);
    let derived = derive_activity_from_scan_data(
        &ScanDeriveInput {
            notes,
            outgoing: Vec::new(),
            own_addresses: Vec::new(),
        },
        &BTreeMap::from([(known.cmx, [1; 32])]),
    );
    assert_eq!(
        derived
            .new_entries
            .iter()
            .map(|entry| entry.note_cmxs.clone())
            .collect::<Vec<_>>(),
        vec![vec![fresh.cmx]],
        "the new receipt must get its own history entry"
    );
}

#[tokio::test]
async fn should_checkpoint_leaves_kept_from_a_pass_whose_checkpoint_failed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tree.sqlite");
    let store = Arc::new(RwLock::new(
        FileBackedShieldedStore::open_path(&path, 100).unwrap(),
    ));
    let keys = OrchardKeySet::from_seed(&[42; 32], Network::Testnet, 0).unwrap();
    let id = SubwalletId::new([42; 32], 0);
    let (note, wire) = owned_note(&keys, 0);
    let sdk = sdk_with_notes(vec![wire]).await;
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER reject_checkpoint BEFORE INSERT ON commitment_tree_checkpoints
        BEGIN SELECT RAISE(FAIL, 'injected checkpoint failure'); END;",
    )
    .unwrap();
    let subwallets = [(id, keys.viewing_keys())];

    let failed = sync_notes_across(
        &sdk,
        &store,
        &StoreEpoch::default().watch(),
        &subwallets,
        None,
        None,
        &CancellationToken::new(),
    )
    .await;
    assert!(
        matches!(
            failed,
            Err(PlatformWalletError::ShieldedTreeUpdateFailed(_))
        ),
        "the injected checkpoint failure must surface: {failed:?}"
    );
    assert_eq!(
        store.read().await.tree_size().unwrap(),
        1,
        "appended leaves outlive the failed checkpoint"
    );
    conn.execute_batch("DROP TRIGGER reject_checkpoint;")
        .unwrap();

    sync_notes_across(
        &sdk,
        &store,
        &StoreEpoch::default().watch(),
        &subwallets,
        None,
        None,
        &CancellationToken::new(),
    )
    .await
    .unwrap();

    let store = store.read().await;
    assert_eq!(store.get_unspent_notes(id).unwrap().len(), 1);
    assert!(
        store.witness_at_depth(note.position, 0).unwrap().is_some(),
        "the retried pass must checkpoint the tree so the note can be spent"
    );
}

/// Keeps every shielded changeset handed to the host.
#[derive(Default)]
struct CapturingPersister {
    shielded: std::sync::Mutex<Vec<ShieldedChangeSet>>,
}

impl PlatformWalletPersistence for CapturingPersister {
    fn store(
        &self,
        _wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        if let Some(shielded) = changeset.shielded {
            self.shielded.lock().unwrap().push(shielded);
        }
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

#[tokio::test]
async fn should_save_notes_and_spends_but_withhold_checkpoint_and_cursor_when_tree_is_inconsistent()
{
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tree.sqlite");
    let keys = OrchardKeySet::from_seed(&[42; 32], Network::Testnet, 0).unwrap();
    let id = SubwalletId::new([42; 32], 0);
    let (first, first_wire) = owned_note(&keys, 0);
    let (second, second_wire) = owned_note(&keys, 1);
    // Received at position 2, past the cursor, by the action spending `first`.
    let (third, third_wire) = owned_note_spending(&keys, 2, first.nullifier);
    // Four local leaves against three on chain; checkpointed only up to 2.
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
    let coordinator = Arc::new(NetworkShieldedCoordinator::new(
        sdk_with_notes(vec![first_wire, second_wire, third_wire]).await,
        Network::Testnet,
        path.clone(),
        store,
    ));
    let host = Arc::new(CapturingPersister::default());
    coordinator
        .register_wallet(
            id.wallet_id,
            BTreeMap::from([(0, keys.viewing_keys())]),
            WalletPersister::new(id.wallet_id, Arc::clone(&host) as _),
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
        "the host must still be told to rebuild, got {:?}",
        summary.wallet_results
    );
    {
        let store = coordinator.store().read().await;
        let received = store.get_note(id, &third.nullifier).unwrap();
        assert!(
            received.is_some_and(|n| !n.is_spent),
            "the incoming note must be saved"
        );
        assert!(
            store.is_note_spent(id, &first.nullifier).unwrap(),
            "the scanned spend must be applied"
        );
        assert_eq!(
            store.last_synced_note_index(id).unwrap(),
            2,
            "the cursor must not advance over an inconsistent tree"
        );
        assert!(
            store.witness_at_depth(third.position, 0).unwrap().is_none(),
            "the inconsistent tree must not be checkpointed"
        );
    }
    let delivered = std::mem::take(&mut *host.shielded.lock().unwrap());
    assert!(
        delivered.iter().any(|cs| cs
            .notes_saved
            .get(&id)
            .is_some_and(|notes| notes.iter().any(|n| n.nullifier == third.nullifier))),
        "the host must get the incoming note"
    );
    assert!(
        delivered.iter().any(|cs| cs
            .nullifiers_spent
            .get(&id)
            .is_some_and(|spent| spent.contains(&first.nullifier))),
        "the host must get the spend"
    );
    assert!(
        delivered.iter().all(|cs| cs.synced_indices.is_empty()),
        "the host must not get an advanced cursor"
    );

    coordinator.rebuild_shielded_tree().await.unwrap();
    let summary = coordinator.sync(true, &CancellationToken::new()).await;
    assert_eq!(summary.error_count(), 0, "{:?}", summary.wallet_results);
    let store = coordinator.store().read().await;
    assert_eq!(store.tree_size().unwrap(), 3);
    assert_eq!(store.last_synced_note_index(id).unwrap(), 3);
    let mut nullifiers: Vec<_> = store
        .get_all_notes(id)
        .unwrap()
        .iter()
        .map(|n| (n.nullifier, n.is_spent))
        .collect();
    nullifiers.sort();
    let mut expected = vec![
        (first.nullifier, true),
        (second.nullifier, false),
        (third.nullifier, false),
    ];
    expected.sort();
    assert_eq!(nullifiers, expected, "the rebuild must not duplicate notes");
    assert!(store.witness_at_depth(third.position, 0).unwrap().is_some());
}
