use super::*;
use crate::test_support::{prelude::*, RecordingPersister, WipeCountingPersistence};

use crate::wallet::shielded::{
    activity::{
        compute_activity_id, ShieldedActivityEntry, ShieldedActivityKind, ShieldedDirection,
    },
    keys::OrchardKeySet,
    note_selection::compute_token_purchase_from_pool_fee,
    operations::{
        record_pending_private_document_create, record_pending_token_purchase,
        settle_affected_state_spend, shielded_actions, PrivateDocumentPurpose,
    },
    prover::CachedOrchardProver,
    store::{InMemoryShieldedStore, PendingRedrive, PrivateContactPayment, ShieldedNote},
    sync::{sync_notes_from_stream, ShieldedSyncSummary, SyncNotesResult},
};
use dash_sdk::platform::shielded::{
    notes_sync::types::{DecryptedNote, ShieldedChunkBatch},
    try_decrypt_note,
};
use dpp::{
    address_funds::OrchardAddress,
    platform_value::Identifier,
    serialization::PlatformSerializable,
    shielded::{
        builder::{
            build_private_document_create_from_shielded_pool_transition,
            build_token_purchase_from_shielded_pool_transition, ShieldedFeePayer, SpendableNote,
        },
        compute_private_document_create_from_shielded_pool_fee, SerializedAction,
    },
    state_transition::{
        shield_from_identity_transition::v0::ShieldFromIdentityTransitionV0,
        shielded_transfer_transition::v0::ShieldedTransferTransitionV0,
        token_purchase_from_shielded_pool_transition::accessors::TokenPurchaseFromShieldedPoolTransitionAccessorsV0,
        StateTransition,
    },
    tokens::calculate_token_id,
};
use drive_proof_verifier::types::ShieldedEncryptedNote;
use grovedb_commitment_tree::{
    DashMemo, Domain, ExtractedNoteCommitment, Note, NoteValue, Nullifier, OrchardDomain,
    RandomSeed, Rho, ValueCommitTrapdoor, ValueCommitment,
};
use rand::{rngs::OsRng, RngCore};

fn encrypted_identity_action(keys: &AccountViewingKeys) -> SerializedAction {
    let recipient = keys.default_address;
    let ovk = keys.outgoing_viewing_key.clone();
    let value_credits = 1_000;
    let memo = [0; 36];
    let mut rng = OsRng;

    let (nf, rho) = loop {
        let mut b = [0u8; 32];
        rng.fill_bytes(&mut b);
        if let (Some(nf), Some(rho)) = (
            Nullifier::from_bytes(&b).into_option(),
            Rho::from_bytes(&b).into_option(),
        ) {
            break (nf, rho);
        }
    };
    let rseed = loop {
        let mut b = [0u8; 32];
        rng.fill_bytes(&mut b);
        if let Some(rseed) = RandomSeed::from_bytes(b, &rho).into_option() {
            break rseed;
        }
    };
    let value = NoteValue::from_raw(value_credits);
    let note = Note::from_parts(recipient, value, rho, rseed)
        .into_option()
        .unwrap();
    let cmx = ExtractedNoteCommitment::from(note.commitment());

    let rcv = loop {
        let mut b = [0u8; 32];
        rng.fill_bytes(&mut b);
        if let Some(rcv) = ValueCommitTrapdoor::from_bytes(b).into_option() {
            break rcv;
        }
    };
    let cv = ValueCommitment::derive(value - NoteValue::from_raw(0), rcv);

    let ne = grovedb_commitment_tree::OrchardNoteEncryption::<DashMemo>::new(Some(ovk), note, memo);
    let epk = OrchardDomain::<DashMemo>::epk_bytes(ne.epk());
    let enc = ne.encrypt_note_plaintext();
    let out = ne.encrypt_outgoing_plaintext(&cv, &cmx, &mut rng);

    let mut encrypted_note = Vec::with_capacity(216);
    encrypted_note.extend_from_slice(&epk.0);
    encrypted_note.extend_from_slice(enc.as_ref());
    encrypted_note.extend_from_slice(&out);
    assert_eq!(encrypted_note.len(), 216);

    SerializedAction {
        cmx: cmx.to_bytes(),
        nullifier: nf.to_bytes(),
        cv_net: cv.to_bytes(),
        rk: [0; 32],
        spend_auth_sig: [0; 64],
        encrypted_note,
    }
}

fn identity_guard(keys: &AccountViewingKeys) -> (PendingRedrive, Vec<[u8; 32]>) {
    let actions = vec![
        encrypted_identity_action(keys),
        encrypted_identity_action(keys),
    ];
    let cmxs: Vec<_> = actions.iter().map(|action| action.cmx).collect();
    let transition: StateTransition = ShieldFromIdentityTransitionV0 {
        identity_id: [0x42; 32].into(),
        amount: 2_000,
        actions,
        anchor: [1; 32],
        proof: vec![],
        binding_signature: [0; 64],
        nonce: 7,
        user_fee_increase: 0,
        signature_public_key_id: 1,
        signature: BinaryData::new(vec![]),
    }
    .into();
    (
        PendingRedrive {
            identity_nonce_finalized: true,
            ..fixtures::redrive(
                compute_activity_id(&cmxs),
                [1; 32],
                vec![],
                transition.serialize_to_bytes().unwrap(),
            )
        },
        cmxs,
    )
}

#[tokio::test]
async fn should_require_scoped_acknowledgement_and_preserve_unknown_recovery_across_restart() {
    use super::super::activity::{ShieldedActivityEntry, ShieldedActivityKind, ShieldedDirection};
    use crate::changeset::{ShieldedSubwalletStartState, ShieldedSyncStartState};
    let dir = temp_dir("explicit_recovery");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let id = SubwalletId::new([0x11; 32], 0);
    let keys = coordinator.accounts.read().await[&id].clone();
    let (mut guard, cmxs) = identity_guard(&keys);
    guard.identity_nonce_finalized = false; // nonce can still execute
    let entry = ShieldedActivityEntry {
        direction: ShieldedDirection::In,
        note_cmxs: cmxs.clone(),
        ..fixtures::outgoing(
            guard.activity_id,
            ShieldedActivityKind::ShieldFromIdentity {
                identity_id: [0x42; 32],
            },
            2_000,
        )
    };
    {
        let mut store = coordinator.store.write().await;
        store.arm_redrive(id, guard.clone()).unwrap();
        store.save_activity(id, &entry).unwrap();
    }
    let listed = coordinator
        .identity_debit_recovery_records(id.wallet_id)
        .await
        .unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(
        (listed[0].identity_id, listed[0].nonce, listed[0].amount),
        (Some([0x42; 32]), Some(7), Some(2_000))
    );
    assert_eq!(listed[0].status, IdentityDebitRecoveryStatus::Retrying);
    for (wallet, account, activity, ack) in [
        (id.wallet_id, 0, guard.activity_id, false),
        ([0x99; 32], 0, guard.activity_id, true),
        (id.wallet_id, 1, guard.activity_id, true),
        (id.wallet_id, 0, [0x99; 32], true),
    ] {
        assert_matches!(
            coordinator
                .abandon_identity_debit(wallet, account, activity, ack)
                .await,
            Err(PlatformWalletError::InvalidParameter(_))
        );
        assert_eq!(
            coordinator.store.read().await.pending_redrives(id).unwrap(),
            vec![guard.clone()]
        );
    }
    for _ in 0..2 {
        coordinator
            .abandon_identity_debit(id.wallet_id, 0, guard.activity_id, true)
            .await
            .unwrap();
    }
    let archived = coordinator
        .store
        .read()
        .await
        .pending_redrives(id)
        .unwrap()
        .remove(0);
    assert!(archived.identity_user_abandoned);
    assert_eq!(archived.st_bytes, guard.st_bytes);
    assert!(!archived.identity_nonce_finalized);
    assert_eq!(
        coordinator
            .store
            .read()
            .await
            .get_activity_by_entry_id(id, &entry.id)
            .unwrap()
            .unwrap()
            .status,
        ShieldedActivityStatus::Unknown
    );
    coordinator
        .register_wallet(
            id.wallet_id,
            BTreeMap::new(),
            WalletPersister::new(id.wallet_id, Arc::new(NoPlatformPersistence)),
        )
        .await
        .unwrap();
    assert_eq!(
        coordinator.store.read().await.pending_redrives(id).unwrap(),
        vec![archived.clone()]
    );
    let path = coordinator.db_path.clone();
    drop(coordinator);
    let restarted = NetworkShieldedCoordinator::new(
        fixtures::mock_sdk(),
        Network::Testnet,
        path.clone(),
        fixtures::open_store(&path),
    );
    assert_eq!(
        restarted
            .identity_debit_recovery_records(id.wallet_id)
            .await
            .unwrap()[0]
            .status,
        IdentityDebitRecoveryStatus::Unknown
    );
    restarted
        .register_wallet(
            id.wallet_id,
            BTreeMap::from([(0, keys.clone())]),
            WalletPersister::new(id.wallet_id, Arc::new(NoPlatformPersistence)),
        )
        .await
        .unwrap();
    let snapshot = ShieldedSyncStartState {
        per_subwallet: BTreeMap::from([(
            id,
            ShieldedSubwalletStartState {
                activity: vec![entry.clone()],
                ..Default::default()
            },
        )]),
        ..Default::default()
    };
    restarted
        .restore_for_wallet(id.wallet_id, &snapshot)
        .await
        .unwrap();
    assert_eq!(
        restarted
            .store
            .read()
            .await
            .get_activity_by_entry_id(id, &entry.id)
            .unwrap()
            .unwrap()
            .status,
        ShieldedActivityStatus::Unknown
    );
    {
        let mut store = restarted.store.write().await;
        for (position, cmx) in cmxs.into_iter().enumerate() {
            let mut note = test_note([position as u8; 32], position as u64, false);
            note.cmx = cmx;
            store.save_note(id, &note).unwrap();
        }
    }
    restarted
        .derive_activity_into_changeset(&[(id, keys)], &mut ShieldedChangeSet::default())
        .await
        .unwrap();
    assert!(restarted
        .identity_debit_recovery_records(id.wallet_id)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        restarted
            .store
            .read()
            .await
            .get_activity_by_entry_id(id, &entry.id)
            .unwrap()
            .unwrap()
            .status,
        ShieldedActivityStatus::Confirmed
    );
    drop(restarted);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn should_reject_identity_debit_disguised_as_note_spend_by_damaged_metadata() {
    let dir = temp_dir("identity_nullifier_corruption");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let id = SubwalletId::new([0x11; 32], 0);
    let keys = coordinator.accounts.read().await[&id].clone();
    let (mut guard, _) = identity_guard(&keys);
    guard.identity_nonce_finalized = false;
    coordinator
        .store
        .write()
        .await
        .arm_redrive(id, guard.clone())
        .unwrap();
    let path = coordinator.db_path.clone();
    drop(coordinator);
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute(
        "UPDATE shielded_pending_spends SET nullifiers = zeroblob(32)",
        [],
    )
    .unwrap();
    let result = FileBackedShieldedStore::open_path(&path, 100);
    assert!(matches!(
        result,
        Err(
            super::super::file_store::FileShieldedStoreError::RecoveryCorrupted {
                account_index: Some(0),
                ..
            }
        )
    ));
    let persisted: Vec<u8> = conn
        .query_row("SELECT st_bytes FROM shielded_pending_spends", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(persisted, guard.st_bytes);
    drop(conn);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn should_surface_damaged_signed_recovery_and_allow_explicit_unknown_without_keys() {
    let dir = temp_dir("damaged_signed_recovery");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let id = SubwalletId::new([0x11; 32], 0);
    let keys = coordinator.accounts.read().await[&id].clone();
    let (mut guard, _) = identity_guard(&keys);
    guard.st_bytes = vec![0xff; 5];
    coordinator
        .store
        .write()
        .await
        .arm_redrive(id, guard.clone())
        .unwrap();
    let path = coordinator.db_path.clone();
    drop(coordinator);
    let restarted = NetworkShieldedCoordinator::new(
        fixtures::mock_sdk(),
        Network::Testnet,
        path.clone(),
        fixtures::open_store(&path),
    );
    assert_matches!(
        restarted
            .register_wallet(
                id.wallet_id,
                BTreeMap::from([(0, keys)]),
                WalletPersister::new(id.wallet_id, Arc::new(NoPlatformPersistence))
            )
            .await,
        Err(PlatformWalletError::ShieldedRecoveryCorrupted {
            account_index: Some(0),
            ..
        })
    );
    let records = restarted
        .identity_debit_recovery_records(id.wallet_id)
        .await
        .unwrap();
    assert_eq!(records[0].identity_id, None);
    assert_eq!(records[0].activity_id, guard.activity_id);
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch("CREATE TRIGGER reject_recovery BEFORE INSERT ON shielded_pending_spends BEGIN SELECT RAISE(FAIL, 'injected failure'); END;").unwrap();
    assert!(restarted
        .abandon_identity_debit(id.wallet_id, 0, guard.activity_id, true)
        .await
        .is_err());
    assert_eq!(
        restarted.store.read().await.pending_redrives(id).unwrap(),
        vec![guard.clone()]
    );
    conn.execute_batch("DROP TRIGGER reject_recovery;").unwrap();
    restarted
        .abandon_identity_debit(id.wallet_id, 0, guard.activity_id, true)
        .await
        .unwrap();
    assert_eq!(
        restarted
            .identity_debit_recovery_records(id.wallet_id)
            .await
            .unwrap()[0]
            .status,
        IdentityDebitRecoveryStatus::Unknown
    );
    drop(conn);
    drop(restarted);
    let reopened = fixtures::open_store(&path);
    let archived = reopened.pending_redrives(id).unwrap().remove(0);
    assert!(archived.identity_user_abandoned);
    assert_eq!(archived.st_bytes, guard.st_bytes);
    drop(reopened);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn should_reject_unobservable_identity_debit_keys_after_restart() {
    let dir = temp_dir("guard_key_restart");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let id = SubwalletId::new([0x11; 32], 0);
    let keys = coordinator.accounts.read().await[&id].clone();
    let (guard, _) = identity_guard(&keys);
    coordinator
        .store()
        .write()
        .await
        .arm_redrive(id, guard.clone())
        .unwrap();
    let path = coordinator.db_path.clone();
    drop(coordinator);
    let store = fixtures::open_store(&path);
    let restarted =
        NetworkShieldedCoordinator::new(fixtures::mock_sdk(), Network::Testnet, path, store);
    let persister = WalletPersister::new(id.wallet_id, Arc::new(NoPlatformPersistence));
    let wrong_keys = fixtures::orchard_keys(&[0x99; 64], 0).viewing_keys();
    assert_matches!(
        restarted
            .register_wallet(
                id.wallet_id,
                BTreeMap::from([(0, wrong_keys)]),
                persister.clone()
            )
            .await,
        Err(PlatformWalletError::ShieldedRecoveryKeysRequired {
            account_index: 0,
            ..
        })
    );
    assert!(restarted.registered_subwallets().await.is_empty());
    assert_eq!(
        restarted.store().read().await.pending_redrives(id).unwrap(),
        vec![guard.clone()]
    );
    let mut corrupt_guard = guard.clone();
    corrupt_guard.activity_id = [0; 32];
    assert!(identity_redrive_output_cmxs(&corrupt_guard, &keys).is_err());
    restarted
        .register_wallet(id.wallet_id, BTreeMap::from([(0, keys)]), persister)
        .await
        .unwrap();
    assert_eq!(restarted.registered_subwallets().await, vec![id]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_reconcile_identity_debit_outputs_without_live_activity_in_merged_scan() {
    let dir = temp_dir("guard_merged_scan");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let id = SubwalletId::new([0x11; 32], 0);
    let keys = coordinator.accounts.read().await[&id].clone();
    let (guard, cmxs) = identity_guard(&keys);
    let unrelated = encrypted_identity_action(&keys).cmx;
    let subwallets = vec![(id, keys)];
    {
        let mut store = coordinator.store().write().await;
        store.arm_redrive(id, guard.clone()).unwrap();
        for (position, cmx) in [unrelated, cmxs[0]].into_iter().enumerate() {
            let mut note = test_note([position as u8; 32], position as u64, false);
            note.cmx = cmx;
            store.save_note(id, &note).unwrap();
        }
    }
    let mut changeset = ShieldedChangeSet::default();
    coordinator
        .derive_activity_into_changeset(&subwallets, &mut changeset)
        .await
        .unwrap();
    {
        let mut store = coordinator.store().write().await;
        assert_eq!(store.pending_redrives(id).unwrap(), vec![guard.clone()]);
        let entries = store.get_activity(id, 0, usize::MAX).unwrap();
        assert_eq!(entries.len(), 1);
        assert_ne!(entries[0].id, guard.activity_id);
        let mut note = test_note([2; 32], 2, false);
        note.cmx = cmxs[1];
        store.save_note(id, &note).unwrap();
    }
    for _ in 0..2 {
        coordinator
            .derive_activity_into_changeset(&subwallets, &mut changeset)
            .await
            .unwrap();
        assert!(coordinator
            .store()
            .read()
            .await
            .pending_redrives(id)
            .unwrap()
            .is_empty());
    }
    let path = coordinator.db_path.clone();
    drop(coordinator);
    let reopened = fixtures::open_store(&path);
    assert!(reopened.pending_redrives(id).unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

fn pending_purchase_row(spent: [u8; 32], change: [u8; 32]) -> ShieldedActivityEntry {
    ShieldedActivityEntry {
        fee: Some(100),
        counterparty: Some(vec![0x44; 32]),
        note_cmxs: vec![change],
        spent_nullifiers: vec![spent],
        ..fixtures::outgoing(
            compute_activity_id(&[change]),
            ShieldedActivityKind::TokenPurchase,
            1_000,
        )
    }
}

const PURCHASE_INPUT_NF: [u8; 32] = [0xA1; 32];
const PURCHASE_CHANGE_CMX: [u8; 32] = [0xC1; 32];

async fn coordinator_with_pending_purchase(
    dir: &std::path::Path,
) -> (
    NetworkShieldedCoordinator,
    SubwalletId,
    AccountViewingKeys,
    ShieldedActivityEntry,
) {
    let coordinator = coordinator_with_one_wallet(dir).await;
    let id = SubwalletId::new([0x11; 32], 0);
    let keys = coordinator.accounts.read().await[&id].clone();
    let row = pending_purchase_row(PURCHASE_INPUT_NF, PURCHASE_CHANGE_CMX);
    {
        let mut store = coordinator.store().write().await;
        let mut input = test_note(PURCHASE_INPUT_NF, 0, false);
        input.cmx = [0xA2; 32];
        store.save_note(id, &input).unwrap();
        store.save_activity(id, &row).unwrap();
    }
    (coordinator, id, keys, row)
}

async fn row_status(
    coordinator: &NetworkShieldedCoordinator,
    id: SubwalletId,
    entry_id: &[u8; 32],
) -> ShieldedActivityStatus {
    coordinator
        .store()
        .read()
        .await
        .get_activity_by_entry_id(id, entry_id)
        .unwrap()
        .unwrap()
        .status
}

#[tokio::test]
async fn should_confirm_a_pending_spend_whose_own_change_the_scan_found() {
    let dir = temp_dir("own_landing");
    let (coordinator, id, keys, row) = coordinator_with_pending_purchase(&dir).await;
    {
        let mut store = coordinator.store().write().await;
        store.mark_spent(id, &PURCHASE_INPUT_NF).unwrap();
        let mut change = test_note([0xC2; 32], 1, false);
        change.cmx = PURCHASE_CHANGE_CMX;
        change.value = 0;
        store.save_note(id, &change).unwrap();
    }
    coordinator
        .derive_activity_into_changeset(&[(id, keys)], &mut ShieldedChangeSet::default())
        .await
        .unwrap();
    assert_eq!(
        row_status(&coordinator, id, &row.id).await,
        ShieldedActivityStatus::Confirmed
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_keep_a_landed_spend_pending_until_a_later_pass_reads_its_change() {
    let dir = temp_dir("change_a_pass_later");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let id = SubwalletId::new([0x11; 32], 0);
    let views = coordinator.accounts.read().await[&id].clone();
    let keys = fixtures::orchard_keys(&[0x42u8; 64], 0);

    let mut rng = OsRng;
    let (rho, rseed) = loop {
        let mut b = [0u8; 32];
        rng.fill_bytes(&mut b);
        let Some(rho) = Rho::from_bytes(&b).into_option() else {
            continue;
        };
        rng.fill_bytes(&mut b);
        if let Some(rseed) = RandomSeed::from_bytes(b, &rho).into_option() {
            break (rho, rseed);
        }
    };
    let change = Note::from_parts(keys.default_address, NoteValue::from_raw(400), rho, rseed)
        .into_option()
        .unwrap();
    let change_cmx = ExtractedNoteCommitment::from(change.commitment()).to_bytes();

    let mut recipient_cmx = [0u8; 32];
    recipient_cmx[0] = 7;
    let action = |nullifier: [u8; 32], cmx: [u8; 32]| SerializedAction {
        nullifier,
        rk: [2; 32],
        cmx,
        encrypted_note: vec![4; 216],
        cv_net: [5; 32],
        spend_auth_sig: [6; 64],
    };
    let padding_nullifier = [0xD0; 32];
    let transition: StateTransition = ShieldedTransferTransitionV0 {
        actions: vec![
            action(PURCHASE_INPUT_NF, recipient_cmx),
            action(padding_nullifier, change_cmx),
        ],
        value_balance: 0,
        anchor: [0x52; 32],
        proof: vec![],
        binding_signature: [0; 64],
    }
    .into();
    let row = pending_purchase_row(PURCHASE_INPUT_NF, change_cmx);
    {
        let mut store = coordinator.store().write().await;
        let mut input = test_note(PURCHASE_INPUT_NF, 0, false);
        input.cmx = [0xA2; 32];
        store.save_note(id, &input).unwrap();
        store.save_activity(id, &row).unwrap();
        store.mark_pending(id, &PURCHASE_INPUT_NF).unwrap();
        store
            .set_pending_spend(id, &PURCHASE_INPUT_NF, [0x52; 32], row.id, Some(5))
            .unwrap();
        store
            .arm_redrive(
                id,
                PendingRedrive {
                    anchor_height: Some(5),
                    ..fixtures::redrive(
                        row.id,
                        [0x52; 32],
                        vec![PURCHASE_INPUT_NF],
                        transition.serialize_to_bytes().unwrap(),
                    )
                },
            )
            .unwrap();
    }

    let wire = |nullifier: [u8; 32], cmx: [u8; 32]| ShieldedEncryptedNote {
        cmx: cmx.to_vec(),
        nullifier: nullifier.to_vec(),
        cv_net: vec![],
        encrypted_note: vec![],
    };
    let subwallets = [(id, views)];
    let cancel = CancellationToken::new();
    let epoch = StoreEpoch::default();
    let watch = epoch.watch();
    let pass = |batch: ShieldedChunkBatch| {
        sync_notes_from_stream(
            coordinator.store(),
            &watch,
            &subwallets,
            None,
            &cancel,
            move |_, _| futures::stream::iter([Ok(batch)]),
        )
    };

    pass(ShieldedChunkBatch {
        start_index: 0,
        notes: vec![wire(PURCHASE_INPUT_NF, recipient_cmx)],
        decrypted: vec![],
        block_height: 200,
        is_partial: true,
        total_count: 1,
    })
    .await
    .unwrap();
    coordinator
        .derive_activity_into_changeset(&subwallets, &mut ShieldedChangeSet::default())
        .await
        .unwrap();
    assert_eq!(
        row_status(&coordinator, id, &row.id).await,
        ShieldedActivityStatus::Pending
    );
    assert!(coordinator
        .store()
        .read()
        .await
        .get_all_notes(id)
        .unwrap()
        .iter()
        .any(|note| note.nullifier == PURCHASE_INPUT_NF && note.is_spent));

    pass(ShieldedChunkBatch {
        start_index: 0,
        notes: vec![
            wire(PURCHASE_INPUT_NF, recipient_cmx),
            wire(padding_nullifier, change_cmx),
        ],
        decrypted: vec![DecryptedNote {
            position: 1,
            note: change,
            address: keys.default_address,
            nullifier: change.nullifier(&keys.full_viewing_key).to_bytes(),
            cmx: change_cmx,
        }],
        block_height: 201,
        is_partial: true,
        total_count: 2,
    })
    .await
    .unwrap();
    coordinator
        .derive_activity_into_changeset(&subwallets, &mut ShieldedChangeSet::default())
        .await
        .unwrap();
    assert_eq!(
        row_status(&coordinator, id, &row.id).await,
        ShieldedActivityStatus::Confirmed
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_confirm_a_built_token_purchase_from_its_fee_bundle_change() {
    let dir = temp_dir("built_purchase");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let views = coordinator.accounts.read().await[&id].clone();
    let keys = fixtures::orchard_keys(&[0x42u8; 64], 0);
    let own = OrchardAddress::from_raw_bytes(&keys.default_address.to_raw_address_bytes()).unwrap();
    let platform_version = PlatformVersion::latest();
    let price = 1_000_000;
    let fee = compute_token_purchase_from_pool_fee(2, platform_version).unwrap();

    let mut rng = OsRng;
    let (rho, rseed) = loop {
        let mut b = [0u8; 32];
        rng.fill_bytes(&mut b);
        let Some(rho) = Rho::from_bytes(&b).into_option() else {
            continue;
        };
        rng.fill_bytes(&mut b);
        if let Some(rseed) = RandomSeed::from_bytes(b, &rho).into_option() {
            break (rho, rseed);
        }
    };
    let input = Note::from_parts(
        keys.default_address,
        NoteValue::from_raw(price + fee),
        rho,
        rseed,
    )
    .into_option()
    .unwrap();
    let input_cmx = ExtractedNoteCommitment::from(input.commitment());
    let input_nf = input.nullifier(&keys.full_viewing_key).to_bytes();
    let input_row = ShieldedNote {
        block_height: 100,
        ..fixtures::note(input_cmx.to_bytes(), input_nf, price + fee, vec![0u8; 115])
    };
    let merkle_path = {
        let mut store = coordinator.store().write().await;
        store
            .append_commitment(&input_cmx.to_bytes(), true)
            .unwrap();
        store.checkpoint_tree(1).unwrap();
        store.save_note(id, &input_row).unwrap();
        store.witness(0).unwrap().unwrap()
    };
    let anchor = merkle_path.root(input_cmx);

    let data_contract_id = identifier(0x44);
    let token_id = Identifier::from(calculate_token_id(&data_contract_id.to_buffer(), 0));
    let prover = CachedOrchardProver::new();
    let (transition, fee_used) = build_token_purchase_from_shielded_pool_transition(
        token_id,
        data_contract_id,
        0,
        &own,
        &keys.full_viewing_key,
        10,
        price,
        [0u8; 36],
        ShieldedFeePayer {
            spends: vec![SpendableNote {
                note: input,
                merkle_path,
            }],
            change_address: &own,
            fvk: &keys.full_viewing_key,
            ask: &keys.spend_auth_key,
            anchor,
        },
        &&prover,
        platform_version,
    )
    .unwrap();
    assert_eq!(fee_used, fee);
    let StateTransition::TokenPurchaseFromShieldedPool(purchase) = &transition else {
        panic!("a token purchase");
    };

    let wire = |action: &SerializedAction| ShieldedEncryptedNote {
        cmx: action.cmx.to_vec(),
        nullifier: action.nullifier.to_vec(),
        cv_net: action.cv_net.to_vec(),
        encrypted_note: action.encrypted_note.clone(),
    };
    let decrypted = |actions: &[SerializedAction]| -> Vec<(SerializedAction, Note)> {
        actions
            .iter()
            .filter_map(|action| {
                try_decrypt_note(&views.prepared_ivk, &wire(action))
                    .map(|(note, _)| (action.clone(), note))
            })
            .collect()
    };
    let token_outputs = decrypted(purchase.token_actions());
    let fee_outputs = decrypted(purchase.fee_actions());
    assert_eq!(token_outputs.len(), 1);
    assert_eq!(token_outputs[0].1.value().inner(), 10);
    assert_eq!(fee_outputs.len(), 1);
    assert_eq!(fee_outputs[0].1.value().inner(), 0);
    let change_cmx = fee_outputs[0].0.cmx;
    assert_ne!(token_outputs[0].0.cmx, change_cmx);

    let row = record_pending_token_purchase(
        coordinator.store(),
        None,
        wallet_id,
        id,
        &views,
        token_id,
        price,
        fee_used,
        &transition,
        std::slice::from_ref(&input_row),
    )
    .await
    .unwrap();
    assert_eq!(row.note_cmxs, vec![change_cmx]);
    assert_eq!(row.status, ShieldedActivityStatus::Pending);

    {
        let mut store = coordinator.store().write().await;
        for (position, (action, note)) in (1u64..).zip(fee_outputs.iter()) {
            store
                .save_note(
                    id,
                    &ShieldedNote {
                        position,
                        cmx: action.cmx,
                        nullifier: note.nullifier(&keys.full_viewing_key).to_bytes(),
                        block_height: 200,
                        is_spent: false,
                        value: note.value().inner(),
                        note_data: vec![0u8; 115],
                    },
                )
                .unwrap();
        }
        for action in purchase.fee_actions() {
            store.mark_spent(id, &action.nullifier).unwrap();
        }
        assert!(store
            .get_all_notes(id)
            .unwrap()
            .iter()
            .any(|note| note.nullifier == input_nf && note.is_spent));
    }
    coordinator
        .derive_activity_into_changeset(&[(id, views)], &mut ShieldedChangeSet::default())
        .await
        .unwrap();
    assert_eq!(
        row_status(&coordinator, id, &row.id).await,
        ShieldedActivityStatus::Confirmed
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_record_a_private_document_create_under_its_own_kind_with_its_fee() {
    let dir = temp_dir("private_document_activity");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let views = coordinator.accounts.read().await[&id].clone();
    let keys = fixtures::orchard_keys(&[0x42u8; 64], 0);
    let own = OrchardAddress::from_raw_bytes(&keys.default_address.to_raw_address_bytes()).unwrap();
    let platform_version = PlatformVersion::latest();
    let entry = BinaryData::new(vec![1; 589]);
    let fee = compute_private_document_create_from_shielded_pool_fee(
        2,
        1,
        entry.len() as u32,
        platform_version,
    )
    .unwrap();
    let change = 5_000;

    let mut rng = OsRng;
    let (rho, rseed) = loop {
        let mut b = [0u8; 32];
        rng.fill_bytes(&mut b);
        let Some(rho) = Rho::from_bytes(&b).into_option() else {
            continue;
        };
        rng.fill_bytes(&mut b);
        if let Some(rseed) = RandomSeed::from_bytes(b, &rho).into_option() {
            break (rho, rseed);
        }
    };
    let input = Note::from_parts(
        keys.default_address,
        NoteValue::from_raw(fee + change),
        rho,
        rseed,
    )
    .into_option()
    .unwrap();
    let input_cmx = ExtractedNoteCommitment::from(input.commitment());
    let input_nf = input.nullifier(&keys.full_viewing_key).to_bytes();
    let input_row = ShieldedNote {
        block_height: 100,
        ..fixtures::note(input_cmx.to_bytes(), input_nf, fee + change, vec![0u8; 115])
    };
    let merkle_path = {
        let mut store = coordinator.store().write().await;
        store
            .append_commitment(&input_cmx.to_bytes(), true)
            .unwrap();
        store.checkpoint_tree(1).unwrap();
        store.save_note(id, &input_row).unwrap();
        store.witness(0).unwrap().unwrap()
    };
    let anchor = merkle_path.root(input_cmx);

    let data_contract_id = identifier(0x44);
    let prover = CachedOrchardProver::new();
    let (transition, fee_used) = build_private_document_create_from_shielded_pool_transition(
        vec![SpendableNote {
            note: input,
            merkle_path,
        }],
        data_contract_id,
        "note".to_string(),
        vec![entry],
        &own,
        &keys.full_viewing_key,
        &keys.spend_auth_key,
        anchor,
        &&prover,
        platform_version,
    )
    .unwrap();
    assert_eq!(fee_used, fee);

    let wire = |action: &SerializedAction| ShieldedEncryptedNote {
        cmx: action.cmx.to_vec(),
        nullifier: action.nullifier.to_vec(),
        cv_net: action.cv_net.to_vec(),
        encrypted_note: action.encrypted_note.clone(),
    };
    let outputs: Vec<(SerializedAction, Note)> = shielded_actions(&transition)
        .iter()
        .filter_map(|action| {
            try_decrypt_note(&views.prepared_ivk, &wire(action))
                .map(|(note, _)| (action.clone(), note))
        })
        .collect();
    assert_eq!(outputs.len(), 1);
    assert_eq!(outputs[0].1.value().inner(), change);
    let change_cmx = outputs[0].0.cmx;

    let document_row = record_pending_private_document_create(
        coordinator.store(),
        None,
        wallet_id,
        id,
        &views,
        data_contract_id,
        PrivateDocumentPurpose::Entry,
        fee_used,
        &transition,
        std::slice::from_ref(&input_row),
    )
    .await
    .unwrap();
    assert_eq!(
        document_row.kind,
        ShieldedActivityKind::PrivateDocumentCreate
    );
    assert_eq!(document_row.direction, ShieldedDirection::Out);
    assert_eq!(document_row.amount, fee);
    assert_eq!(document_row.fee, Some(fee));
    assert_eq!(document_row.counterparty, Some(data_contract_id.to_vec()));
    assert_eq!(document_row.memo, None);
    assert_eq!(document_row.status, ShieldedActivityStatus::Pending);
    assert_eq!(document_row.note_cmxs, vec![change_cmx]);
    assert_eq!(document_row.spent_nullifiers, vec![input_nf]);

    let recipient = identifier(0x77);
    let row = record_pending_private_document_create(
        coordinator.store(),
        None,
        wallet_id,
        id,
        &views,
        data_contract_id,
        PrivateDocumentPurpose::ContactRequest {
            sender: identifier(0x66),
            recipient,
            account_reference: Some(3),
        },
        fee_used,
        &transition,
        std::slice::from_ref(&input_row),
    )
    .await
    .unwrap();
    assert_eq!(row.kind, ShieldedActivityKind::PrivateContactRequest);
    assert_eq!(row.direction, ShieldedDirection::Out);
    assert_eq!(row.amount, fee);
    assert_eq!(row.fee, Some(fee));
    assert_eq!(row.counterparty, Some(recipient.to_vec()));
    assert_eq!(row.id, document_row.id);

    {
        let mut store = coordinator.store().write().await;
        for (position, (action, note)) in (1u64..).zip(outputs.iter()) {
            store
                .save_note(
                    id,
                    &ShieldedNote {
                        position,
                        cmx: action.cmx,
                        nullifier: note.nullifier(&keys.full_viewing_key).to_bytes(),
                        block_height: 200,
                        is_spent: false,
                        value: note.value().inner(),
                        note_data: vec![0u8; 115],
                    },
                )
                .unwrap();
        }
        store.mark_spent(id, &input_nf).unwrap();
    }
    coordinator
        .derive_activity_into_changeset(&[(id, views)], &mut ShieldedChangeSet::default())
        .await
        .unwrap();
    let rows = coordinator
        .store()
        .read()
        .await
        .get_activity(id, 0, usize::MAX)
        .unwrap();
    assert!(
        rows.iter()
            .all(|row| row.kind != ShieldedActivityKind::ShieldedSpend),
        "the scan adds no reconstructed row: {rows:?}"
    );
    let spend_rows: Vec<&ShieldedActivityEntry> = rows
        .iter()
        .filter(|row| row.note_cmxs.contains(&change_cmx))
        .collect();
    assert_eq!(spend_rows.len(), 1, "one row for the spend: {rows:?}");
    assert_eq!(spend_rows[0].id, row.id);
    assert_eq!(spend_rows[0].status, ShieldedActivityStatus::Confirmed);
    assert_eq!(
        spend_rows[0].kind,
        ShieldedActivityKind::PrivateContactRequest
    );
    assert_eq!(spend_rows[0].amount, fee);
    assert_eq!(spend_rows[0].fee, Some(fee));
    assert_eq!(spend_rows[0].counterparty, Some(recipient.to_vec()));
    let _ = std::fs::remove_dir_all(&dir);
}

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("shielded_coordinator_test_{tag}_{nanos}"))
}

async fn coordinator_with_one_wallet(dir: &std::path::Path) -> NetworkShieldedCoordinator {
    coordinator_with_one_wallet_persisting_to(dir, Arc::new(NoPlatformPersistence)).await
}

/// [`coordinator_with_one_wallet`], with the wallet's changesets going to
/// `persistence`.
async fn coordinator_with_one_wallet_persisting_to(
    dir: &std::path::Path,
    persistence: Arc<dyn PlatformWalletPersistence>,
) -> NetworkShieldedCoordinator {
    coordinator_with_one_wallet_built(dir, dash_sdk::Sdk::new_mock(), persistence).await
}

async fn coordinator_with_one_wallet_on(
    dir: &std::path::Path,
    sdk: dash_sdk::Sdk,
) -> NetworkShieldedCoordinator {
    coordinator_with_one_wallet_built(dir, sdk, Arc::new(NoPlatformPersistence)).await
}

/// The fixture behind [`coordinator_with_one_wallet`] and its variants.
async fn coordinator_with_one_wallet_built(
    dir: &std::path::Path,
    sdk: dash_sdk::Sdk,
    persistence: Arc<dyn PlatformWalletPersistence>,
) -> NetworkShieldedCoordinator {
    std::fs::create_dir_all(dir).unwrap();
    let db_path = dir.join("tree.sqlite");
    let store = fixtures::open_store(&db_path);
    let coordinator =
        NetworkShieldedCoordinator::new(Arc::new(sdk), Network::Testnet, db_path, store);

    let wallet_id: WalletId = [0x11; 32];
    let views = fixtures::orchard_keys(&[0x42u8; 64], 0).viewing_keys();
    let mut account_views = BTreeMap::new();
    account_views.insert(0u32, views);
    let persister = WalletPersister::new(wallet_id, persistence);
    coordinator
        .register_wallet(wallet_id, account_views, persister)
        .await
        .unwrap();
    coordinator
}

#[tokio::test]
async fn should_settle_a_token_pool_spend_from_how_it_was_signed_and_its_record_went() {
    use super::super::store::PendingRedrive;
    use super::super::token_pool::{insert_note_for_test, insert_watch, TokenPoolNote};

    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Record {
        NeverSaved,
        FeeAnchorPruned,
        FeeNoteSpent,
    }
    use ShieldedActivityStatus::{Failed, Pending};
    let kinds = [
        ShieldedActivityKind::TokenShieldedTransfer,
        ShieldedActivityKind::TokenUnshield {
            identity_id: Some([0x5E; 32]),
        },
    ];
    for ((signed_bound, record, token_spent, network, settled, held), kind) in [
        (false, Record::NeverSaved, 0, 14, Failed, false),
        (false, Record::NeverSaved, 0, 15, Failed, false),
        (false, Record::FeeAnchorPruned, 0, 14, Pending, true),
        (false, Record::FeeAnchorPruned, 0, 15, Failed, false),
        (false, Record::FeeAnchorPruned, 2, 15, Pending, false),
        (false, Record::FeeNoteSpent, 2, 14, Pending, false),
        (false, Record::FeeNoteSpent, 0, 14, Pending, true),
        (false, Record::FeeNoteSpent, 0, 15, Failed, false),
        (false, Record::FeeAnchorPruned, 1, 14, Failed, false),
        (false, Record::FeeNoteSpent, 1, 15, Failed, false),
        (true, Record::FeeAnchorPruned, 0, 15, Failed, false),
        (true, Record::FeeAnchorPruned, 2, 15, Failed, false),
        (true, Record::FeeNoteSpent, 2, 15, Pending, false),
        (true, Record::FeeNoteSpent, 1, 15, Failed, false),
        (true, Record::FeeNoteSpent, 0, 15, Failed, false),
    ]
    .into_iter()
    .flat_map(|case| kinds.clone().map(move |kind| (case, kind)))
    {
        let case = format!(
            "kind {}, signed bound {signed_bound}, {record:?}, token notes spent \
             {token_spent}, scan at {network}",
            kind.tag()
        );
        let dir = temp_dir(&format!(
            "token_spend_settle_{}_{signed_bound}_{record:?}_{token_spent}_{network}",
            kind.tag()
        ));
        let sdk = dash_sdk::Sdk::new_mock();
        sdk.mock_verified_protocol_version(15).unwrap();
        let coordinator = coordinator_with_one_wallet_on(&dir, sdk).await;
        let id = SubwalletId::new([0x11; 32], 0);
        let subwallets: Vec<(SubwalletId, AccountViewingKeys)> = coordinator
            .accounts
            .read()
            .await
            .iter()
            .map(|(id, views)| (*id, views.clone()))
            .collect();
        let token = ShieldedTokenPoolWatch {
            token_id: identifier(0x77),
            data_contract_id: identifier(0x66),
            token_contract_position: 0,
        };
        let fee_nf = [0xF1u8; 32];
        let pruned_anchor = [0xF2u8; 32];
        let row = ShieldedActivityEntry {
            kind: kind.clone(),
            ..pending_purchase_row(fee_nf, [0xF3; 32])
        };
        {
            let mut store = coordinator.store().write().await;
            store.save_note(id, &test_note(fee_nf, 0, false)).unwrap();
            store.save_activity(id, &row).unwrap();
            store
                .with_token_pool_conn(|conn| {
                    insert_watch(conn, id.wallet_id, &token)?;
                    conn.execute(
                        "INSERT INTO shielded_token_pool_scans \
                         (token_id, pool_note_count, scanned_height, \
                          scanned_protocol_version) VALUES (?1, 1, 10, ?2)",
                        rusqlite::params![token.token_id.as_slice(), network],
                    )
                    .unwrap();
                    for position in 0..2u8 {
                        insert_note_for_test(
                            conn,
                            &TokenPoolNote {
                                id,
                                token_id: token.token_id,
                                position: u64::from(position),
                                cmx: [1 + position; 32],
                                nullifier: [2 + position; 32],
                                value: 5,
                                note_data: vec![0; 115],
                                block_height: 1,
                                is_spent: position < token_spent,
                                reserved_by: Some(row.id),
                            },
                        )?;
                    }
                    conn.execute(
                        "UPDATE shielded_token_pool_notes SET signed_bound = ?1",
                        rusqlite::params![signed_bound],
                    )
                    .unwrap();
                    Ok(())
                })
                .unwrap();
            if record != Record::NeverSaved {
                store.mark_pending(id, &fee_nf).unwrap();
                store
                    .set_pending_spend(id, &fee_nf, pruned_anchor, row.id, Some(10))
                    .unwrap();
                store
                    .arm_redrive(
                        id,
                        PendingRedrive {
                            anchor_height: Some(10),
                            ..fixtures::redrive(row.id, pruned_anchor, vec![fee_nf], vec![0])
                        },
                    )
                    .unwrap();
            }
            if record == Record::FeeNoteSpent {
                store.mark_spent(id, &fee_nf).unwrap();
            }
        }

        if record == Record::FeeAnchorPruned {
            coordinator
                .release_stranded_spends(
                    vec![(id, (fee_nf, pruned_anchor, Some(row.id), Some(10)))],
                    PrunedAnchorEvidence {
                        recorded: &HashSet::new(),
                        height: 10,
                        scan_covered_height: Some(10),
                        heightless: None,
                    },
                )
                .await;
            assert_eq!(
                row_status(&coordinator, id, &row.id).await,
                Pending,
                "{case}: the fee anchor's pruning alone settles nothing"
            );
        }
        assert!(
            coordinator
                .store()
                .read()
                .await
                .pending_redrives(id)
                .unwrap()
                .is_empty(),
            "{case}: no saved record is left"
        );

        coordinator
            .release_orphaned_token_reservations(
                &subwallets,
                &BTreeSet::from([token.token_id]),
                Some(10),
            )
            .await;
        assert_eq!(
            row_status(&coordinator, id, &row.id).await,
            settled,
            "{case}"
        );
        let holds: i64 = coordinator
            .store()
            .read()
            .await
            .with_token_pool_conn(|conn| {
                Ok(conn
                    .query_row(
                        "SELECT COUNT(*) FROM shielded_token_pool_notes \
                         WHERE reserved_by IS NOT NULL",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap())
            })
            .unwrap();
        assert_eq!(holds > 0, held, "{case}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[tokio::test]
async fn should_keep_the_height_a_fee_note_was_seen_spent_at_before_dropping_its_record() {
    use super::super::store::PendingRedrive;
    use super::super::token_pool::{
        insert_note_for_test, insert_watch, raise_sweep_height, TokenPoolNote,
    };

    let dir = temp_dir("token_spend_floor_before_record_drop");
    let sdk = dash_sdk::Sdk::new_mock();
    sdk.mock_verified_protocol_version(15).unwrap();
    let coordinator = coordinator_with_one_wallet_on(&dir, sdk).await;
    let id = SubwalletId::new([0x11; 32], 0);
    let subwallets: Vec<(SubwalletId, AccountViewingKeys)> = coordinator
        .accounts
        .read()
        .await
        .iter()
        .map(|(id, views)| (*id, views.clone()))
        .collect();
    let token = ShieldedTokenPoolWatch {
        token_id: identifier(0x77),
        data_contract_id: identifier(0x66),
        token_contract_position: 0,
    };
    let fee_nf = [0xF1u8; 32];
    let row = ShieldedActivityEntry {
        kind: ShieldedActivityKind::TokenShieldedTransfer,
        ..pending_purchase_row(fee_nf, [0xF3; 32])
    };
    let scan_token_pool = |height: i64, spent: bool| {
        move |conn: &mut rusqlite::Connection| {
            conn.execute(
                "INSERT INTO shielded_token_pool_scans \
                 (token_id, pool_note_count, scanned_height, scanned_protocol_version) \
                 VALUES (?1, 1, ?2, 15) ON CONFLICT(token_id) DO UPDATE SET \
                 scanned_height = excluded.scanned_height",
                rusqlite::params![token.token_id.as_slice(), height],
            )
            .unwrap();
            conn.execute(
                "UPDATE shielded_token_pool_notes SET spent = ?1",
                rusqlite::params![spent],
            )
            .unwrap();
            Ok(())
        }
    };
    {
        let mut store = coordinator.store().write().await;
        store.save_note(id, &test_note(fee_nf, 0, false)).unwrap();
        store.save_activity(id, &row).unwrap();
        store
            .with_token_pool_conn(|conn| {
                insert_watch(conn, id.wallet_id, &token)?;
                insert_note_for_test(
                    conn,
                    &TokenPoolNote {
                        id,
                        token_id: token.token_id,
                        position: 0,
                        cmx: [1; 32],
                        nullifier: [2; 32],
                        value: 5,
                        note_data: vec![0; 115],
                        block_height: 1,
                        is_spent: false,
                        reserved_by: Some(row.id),
                    },
                )?;
                conn.execute("UPDATE shielded_token_pool_notes SET signed_bound = 1", [])
                    .unwrap();
                scan_token_pool(10, false)(conn)
            })
            .unwrap();
        store.mark_pending(id, &fee_nf).unwrap();
        store
            .arm_redrive(
                id,
                PendingRedrive {
                    anchor_height: Some(10),
                    ..fixtures::redrive(row.id, [0xF2; 32], vec![fee_nf], vec![0])
                },
            )
            .unwrap();
        store.note_spend_scan_height(11).unwrap();
        store.mark_spent(id, &fee_nf).unwrap();
        assert!(store.pending_redrives(id).unwrap().is_empty());
    }
    let holds = || async {
        coordinator
            .store()
            .read()
            .await
            .with_token_pool_conn(|conn| {
                Ok(conn
                    .query_row(
                        "SELECT COUNT(*) FROM shielded_token_pool_notes \
                         WHERE reserved_by IS NOT NULL",
                        [],
                        |row| row.get::<_, i64>(0),
                    )
                    .unwrap())
            })
            .unwrap()
    };

    coordinator
        .release_orphaned_token_reservations(
            &subwallets,
            &BTreeSet::from([token.token_id]),
            Some(10),
        )
        .await;
    assert_eq!(
        row_status(&coordinator, id, &row.id).await,
        ShieldedActivityStatus::Pending
    );
    assert_eq!(holds().await, 1);

    let reopened = FileBackedShieldedStore::open_file_view(dir.join("tree.sqlite"), 100).unwrap();
    assert_eq!(
        reopened
            .with_token_pool_conn(|conn| raise_sweep_height(conn, 0))
            .unwrap(),
        11
    );
    drop(reopened);

    coordinator
        .store()
        .read()
        .await
        .with_token_pool_conn(scan_token_pool(11, true))
        .unwrap();
    coordinator
        .release_orphaned_token_reservations(
            &subwallets,
            &BTreeSet::from([token.token_id]),
            Some(10),
        )
        .await;
    assert_eq!(
        row_status(&coordinator, id, &row.id).await,
        ShieldedActivityStatus::Pending
    );
    assert_eq!(holds().await, 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_settle_a_transfer_whose_token_note_another_spend_used() {
    use super::super::store::PendingRedrive;
    use super::super::token_pool::{insert_note_for_test, insert_watch, TokenPoolNote};

    let dir = temp_dir("token_transfer_competing_spend");
    let sdk = dash_sdk::Sdk::new_mock();
    sdk.mock_verified_protocol_version(15).unwrap();
    let coordinator = coordinator_with_one_wallet_on(&dir, sdk).await;
    let id = SubwalletId::new([0x11; 32], 0);
    let subwallets: Vec<(SubwalletId, AccountViewingKeys)> = coordinator
        .accounts
        .read()
        .await
        .iter()
        .map(|(id, views)| (*id, views.clone()))
        .collect();
    let token = ShieldedTokenPoolWatch {
        token_id: identifier(0x77),
        data_contract_id: identifier(0x66),
        token_contract_position: 0,
    };
    let fee_nf = [0xF1u8; 32];
    let pruned_anchor = [0xF2u8; 32];
    let row = ShieldedActivityEntry {
        kind: ShieldedActivityKind::TokenShieldedTransfer,
        ..pending_purchase_row(fee_nf, [0xF3; 32])
    };
    {
        let mut store = coordinator.store().write().await;
        store.save_note(id, &test_note(fee_nf, 0, false)).unwrap();
        store.save_activity(id, &row).unwrap();
        store
            .with_token_pool_conn(|conn| {
                insert_watch(conn, id.wallet_id, &token)?;
                conn.execute(
                    "INSERT INTO shielded_token_pool_scans \
                     (token_id, pool_note_count, scanned_height, scanned_protocol_version) \
                     VALUES (?1, 1, 10, 15)",
                    rusqlite::params![token.token_id.as_slice()],
                )
                .unwrap();
                insert_note_for_test(
                    conn,
                    &TokenPoolNote {
                        id,
                        token_id: token.token_id,
                        position: 0,
                        cmx: [1; 32],
                        nullifier: [2; 32],
                        value: 5,
                        note_data: vec![0; 115],
                        block_height: 1,
                        is_spent: true,
                        reserved_by: Some(row.id),
                    },
                )?;
                conn.execute("UPDATE shielded_token_pool_notes SET signed_bound = 1", [])
                    .unwrap();
                Ok(())
            })
            .unwrap();
        store.mark_pending(id, &fee_nf).unwrap();
        store
            .set_pending_spend(id, &fee_nf, pruned_anchor, row.id, Some(10))
            .unwrap();
        store
            .arm_redrive(
                id,
                PendingRedrive {
                    anchor_height: Some(10),
                    ..fixtures::redrive(row.id, pruned_anchor, vec![fee_nf], vec![0])
                },
            )
            .unwrap();
    }
    let unwatch = || coordinator.unwatch_token_pool(id.wallet_id, token.token_id);
    assert_matches!(
        unwatch().await,
        Err(PlatformWalletError::TokenShieldedPoolSpendPending { .. })
    );

    coordinator
        .release_orphaned_token_reservations(
            &subwallets,
            &BTreeSet::from([token.token_id]),
            Some(10),
        )
        .await;
    assert_eq!(
        row_status(&coordinator, id, &row.id).await,
        ShieldedActivityStatus::Pending
    );

    coordinator
        .release_stranded_spends(
            vec![(id, (fee_nf, pruned_anchor, Some(row.id), Some(10)))],
            PrunedAnchorEvidence {
                recorded: &HashSet::new(),
                height: 10,
                scan_covered_height: Some(10),
                heightless: None,
            },
        )
        .await;
    coordinator
        .release_orphaned_token_reservations(
            &subwallets,
            &BTreeSet::from([token.token_id]),
            Some(10),
        )
        .await;
    assert_eq!(
        row_status(&coordinator, id, &row.id).await,
        ShieldedActivityStatus::Failed
    );
    unwatch().await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_keep_the_credit_height_from_a_pass_with_no_token_pool_scanned() {
    use super::super::token_pool::{insert_note_for_test, insert_watch, TokenPoolNote};

    let dir = temp_dir("token_sweep_floor");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let id = SubwalletId::new([0x11; 32], 0);
    let subwallets: Vec<(SubwalletId, AccountViewingKeys)> = coordinator
        .accounts
        .read()
        .await
        .iter()
        .map(|(id, views)| (*id, views.clone()))
        .collect();
    let token = ShieldedTokenPoolWatch {
        token_id: identifier(0x77),
        data_contract_id: identifier(0x66),
        token_contract_position: 0,
    };
    let record_scan = |height: i64| {
        move |conn: &mut rusqlite::Connection| {
            conn.execute(
                "INSERT INTO shielded_token_pool_scans \
                 (token_id, pool_note_count, scanned_height, scanned_protocol_version) \
                 VALUES (?1, 1, ?2, 15) ON CONFLICT(token_id) DO UPDATE SET \
                 scanned_height = excluded.scanned_height",
                rusqlite::params![token.token_id.as_slice(), height],
            )
            .unwrap();
            Ok(())
        }
    };
    coordinator
        .store()
        .read()
        .await
        .with_token_pool_conn(|conn| {
            insert_watch(conn, id.wallet_id, &token)?;
            record_scan(100)(conn)?;
            insert_note_for_test(
                conn,
                &TokenPoolNote {
                    id,
                    token_id: token.token_id,
                    position: 0,
                    cmx: [1; 32],
                    nullifier: [2; 32],
                    value: 5,
                    note_data: vec![0; 115],
                    block_height: 1,
                    is_spent: false,
                    reserved_by: Some([0xD5; 32]),
                },
            )
        })
        .unwrap();
    let reserved = || async {
        coordinator.token_pool_balances(id.wallet_id).await.unwrap()[0].reserved_balance
    };

    coordinator
        .release_orphaned_token_reservations(&subwallets, &BTreeSet::new(), Some(101))
        .await;
    coordinator
        .release_orphaned_token_reservations(
            &subwallets,
            &BTreeSet::from([token.token_id]),
            Some(100),
        )
        .await;
    assert_eq!(reserved().await, 5);

    coordinator
        .store()
        .read()
        .await
        .with_token_pool_conn(record_scan(101))
        .unwrap();
    coordinator
        .release_orphaned_token_reservations(
            &subwallets,
            &BTreeSet::from([token.token_id]),
            Some(100),
        )
        .await;
    assert_eq!(reserved().await, 0);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A wallet purge whose token note delete fails keeps the wallet's
/// damaged-row guard, so the sweep keeps the reservation left behind; the
/// same reservation is released once nothing guards it.
#[tokio::test]
async fn should_keep_a_reservation_a_failed_wallet_purge_left_guarded() {
    use super::super::store::ShieldedStore;
    use super::super::token_pool::{insert_note_for_test, insert_watch, TokenPoolNote};

    let dir = temp_dir("token_sweep_failed_purge");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let id = SubwalletId::new([0x11; 32], 0);
    let subwallets: Vec<(SubwalletId, AccountViewingKeys)> = coordinator
        .accounts
        .read()
        .await
        .iter()
        .map(|(id, views)| (*id, views.clone()))
        .collect();
    let token = ShieldedTokenPoolWatch {
        token_id: Identifier::from([0x77; 32]),
        data_contract_id: Identifier::from([0x66; 32]),
        token_contract_position: 0,
    };
    coordinator
        .store()
        .read()
        .await
        .with_token_pool_conn(|conn| {
            insert_watch(conn, id.wallet_id, &token)?;
            conn.execute(
                "INSERT INTO shielded_token_pool_scans \
                 (token_id, pool_note_count, scanned_height, scanned_protocol_version) \
                 VALUES (?1, 1, 101, 15)",
                rusqlite::params![token.token_id.as_slice()],
            )
            .expect("scan row");
            insert_note_for_test(
                conn,
                &TokenPoolNote {
                    id,
                    token_id: token.token_id,
                    position: 0,
                    cmx: [1; 32],
                    nullifier: [2; 32],
                    value: 5,
                    note_data: vec![0; 115],
                    block_height: 1,
                    is_spent: false,
                    reserved_by: Some([0xD5; 32]),
                },
            )?;
            conn.execute_batch(
                "CREATE TRIGGER keep_token_notes BEFORE DELETE ON shielded_token_pool_notes \
                 BEGIN SELECT RAISE(ABORT, 'token notes kept'); END;",
            )
            .expect("trigger");
            Ok(())
        })
        .unwrap();
    {
        let mut store = coordinator.store().write().await;
        store.set_unloaded_note_spends_for_test(id.wallet_id, true);
        assert!(store.purge_wallet(id.wallet_id).is_err());
        assert!(store.has_unloaded_note_spends(id.wallet_id));
        store
            .with_token_pool_conn(|conn| {
                conn.execute_batch("DROP TRIGGER keep_token_notes;")
                    .expect("drop trigger");
                Ok(())
            })
            .unwrap();
    }
    let reserved = || async {
        coordinator
            .token_pool_balances(id.wallet_id)
            .await
            .expect("balances")[0]
            .reserved_balance
    };
    let scanned = BTreeSet::from([token.token_id]);
    let sweep =
        || coordinator.release_orphaned_token_reservations(&subwallets, &scanned, Some(100));

    sweep().await;
    assert_eq!(reserved().await, 5, "the guard keeps the reservation");

    coordinator
        .store()
        .write()
        .await
        .set_unloaded_note_spends_for_test(id.wallet_id, false);
    sweep().await;
    assert_eq!(reserved().await, 0, "unguarded, the same reservation goes");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_refuse_to_watch_a_token_without_a_readable_shielded_pool() {
    use dpp::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
    use dpp::data_contract::associated_token::token_configuration::v1::TokenConfigurationV1;
    use dpp::data_contract::config::DataContractConfig;
    use dpp::data_contract::v1::DataContractV1;
    use dpp::data_contract::{DataContract, TokenConfiguration};

    let contract_id = identifier(0x66);
    let platform_version = PlatformVersion::latest();
    let without_pool = DataContract::V1(DataContractV1 {
        id: contract_id,
        version: 1,
        owner_id: identifier(0x67),
        document_types: BTreeMap::new(),
        config: DataContractConfig::default_for_version(platform_version).unwrap(),
        schema_defs: None,
        created_at: None,
        updated_at: None,
        created_at_block_height: None,
        updated_at_block_height: None,
        created_at_epoch: None,
        updated_at_epoch: None,
        groups: BTreeMap::new(),
        tokens: BTreeMap::from([(
            0,
            TokenConfiguration::V1(TokenConfigurationV1::from_v0(
                TokenConfigurationV0::default_most_restrictive(),
                false,
            )),
        )]),
        keywords: vec![],
        description: None,
    });
    let dir = temp_dir("token_pool_watch_refusals");
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("tree.sqlite");
    let store = fixtures::open_store(&db_path);
    let mut sdk = dash_sdk::Sdk::new_mock();
    sdk.mock()
        .expect_fetch(contract_id, Some(without_pool))
        .await
        .unwrap();
    sdk.mock()
        .expect_fetch(identifier(0x68), None::<DataContract>)
        .await
        .unwrap();
    let coordinator =
        NetworkShieldedCoordinator::new(Arc::new(sdk), Network::Testnet, db_path, store);
    let wallet_id: WalletId = [0x11; 32];
    let views = fixtures::orchard_keys(&[0x42u8; 64], 0).viewing_keys();
    coordinator
        .register_wallet(
            wallet_id,
            BTreeMap::from([(0u32, views)]),
            WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence)),
        )
        .await
        .unwrap();

    let err = coordinator
        .watch_token_pool(wallet_id, contract_id, 0)
        .await
        .unwrap_err();
    assert_matches!(err, PlatformWalletError::TokenShieldedPoolDisabled { .. });
    let err = coordinator
        .watch_token_pool(wallet_id, identifier(0x68), 0)
        .await
        .unwrap_err();
    assert_matches!(
        err,
        PlatformWalletError::TokenConfigurationUnavailable { .. }
    );
    assert!(coordinator
        .token_pool_balances(wallet_id)
        .await
        .unwrap()
        .is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_list_a_watched_token_pool_until_the_wallet_goes() {
    let dir = temp_dir("token_pool_watch");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let watch = ShieldedTokenPoolWatch {
        token_id: Identifier::from(calculate_token_id(&[0x66; 32], 1)),
        data_contract_id: identifier(0x66),
        token_contract_position: 1,
    };

    assert_matches!(
        coordinator.record_token_pool_watch([0x99; 32], watch).await,
        Err(PlatformWalletError::ShieldedNotBound)
    );
    coordinator
        .record_token_pool_watch(wallet_id, watch)
        .await
        .unwrap();
    let rows = coordinator.token_pool_balances(wallet_id).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        (rows[0].watch, rows[0].account_index, rows[0].balance),
        (watch, 0, 0)
    );
    assert_eq!(rows[0].scanned_note_count, None);

    coordinator
        .unwatch_token_pool(wallet_id, watch.token_id)
        .await
        .unwrap();
    assert!(coordinator
        .token_pool_balances(wallet_id)
        .await
        .unwrap()
        .is_empty());

    coordinator
        .record_token_pool_watch(wallet_id, watch)
        .await
        .unwrap();
    coordinator.unregister_wallet(wallet_id).await;
    let left = coordinator
        .store()
        .read()
        .await
        .with_token_pool_conn(|conn| super::super::token_pool::watches(conn))
        .unwrap();
    assert!(left.is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn clear_success_empties_tree_and_registries() {
    let dir = temp_dir("clear_ok");
    let coordinator = coordinator_with_one_wallet(&dir).await;

    {
        let mut store = coordinator.store().write().await;
        store.append_commitment(&[7u8; 32], true).unwrap();
        assert_eq!(store.tree_size().unwrap(), 1);
    }
    assert!(!coordinator.accounts.read().await.is_empty());
    assert!(!coordinator.persisters.read().await.is_empty());

    let host = WipeCountingPersistence::default();
    coordinator.clear(&host).await.unwrap();

    assert_eq!(
        host.wipe_count(),
        1,
        "a successful clear wipes the host once"
    );
    assert_eq!(coordinator.store().read().await.tree_size().unwrap(), 0);
    assert!(coordinator.accounts.read().await.is_empty());
    assert!(coordinator.persisters.read().await.is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

/// notes, the registrations and the Clear epoch stay as they were, and
/// the host is not asked to wipe. Once the operation has returned, the
/// same Clear goes through.
#[tokio::test]
async fn should_refuse_a_clear_at_once_and_change_nothing_while_an_operation_is_admitted() {
    let dir = temp_dir("clear_refused");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let host = WipeCountingPersistence::default();
    let id = SubwalletId::new([0x11; 32], 0);
    {
        let mut store = coordinator.store().write().await;
        store.append_commitment(&[7u8; 32], true).unwrap();
        store
            .save_note(id, &test_note([0xF0; 32], 3, false))
            .unwrap();
    }
    let epoch = coordinator.clear_epoch().await;

    let operation = coordinator.admit_operation().await.expect("admitted");
    let refused = futures::poll!(std::pin::pin!(coordinator.clear(&host)));
    assert_matches!(
        refused,
        std::task::Poll::Ready(Err(PlatformWalletError::ShieldedOperationInProgress))
    );
    assert_eq!(host.wipe_count(), 0, "the host is not asked to wipe");
    {
        let store = coordinator.store().read().await;
        assert_eq!(store.tree_size().unwrap(), 1);
        assert_eq!(store.get_all_notes(id).unwrap().len(), 1);
        assert!(!store.host_wipe_pending(), "no host wipe is left pending");
    }
    assert_eq!(coordinator.registered_subwallets().await, vec![id]);
    assert!(!coordinator.persisters.read().await.is_empty());
    drop(operation);
    assert_eq!(coordinator.clear_epoch().await, epoch);

    coordinator.clear(&host).await.unwrap();
    assert_eq!(host.wipe_count(), 1);
    assert_eq!(coordinator.store().read().await.tree_size().unwrap(), 0);
    assert!(coordinator.registered_subwallets().await.is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_make_an_operation_wait_for_an_admitted_clear() {
    let dir = temp_dir("operation_behind_clear");
    let coordinator = coordinator_with_one_wallet(&dir).await;

    let admission = coordinator.try_admit_clear().unwrap();
    let mut operation = std::pin::pin!(coordinator.admit_operation());
    assert!(futures::poll!(operation.as_mut()).is_pending());
    assert!(matches!(
        coordinator.try_admit_clear(),
        Err(PlatformWalletError::ShieldedOperationInProgress)
    ));

    admission
        .clear(&WipeCountingPersistence::default())
        .await
        .unwrap();
    operation.await.unwrap();

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_admit_a_clear_while_only_a_plain_admission_is_held() {
    let dir = temp_dir("clear_behind_plain_admission");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let host = WipeCountingPersistence::default();

    let pass = coordinator.admit().await.unwrap();
    let mut clear = std::pin::pin!(coordinator.clear(&host));
    assert!(futures::poll!(clear.as_mut()).is_pending());
    assert_eq!(host.wipe_count(), 0);

    drop(pass);
    clear.await.unwrap();
    assert_eq!(host.wipe_count(), 1);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn clear_resets_the_persisted_on_disk_store_not_just_memory() {
    let dir = temp_dir("clear_ondisk");
    let db_path = dir.join("tree.sqlite");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let id = SubwalletId::new(wallet_id, 0);

    {
        let mut store = coordinator.store().write().await;
        for i in 0..8u8 {
            store.append_commitment(&[i + 1; 32], true).unwrap();
        }
        store.checkpoint_tree(8).unwrap();
        store.set_last_synced_note_index(id, 8).unwrap();
        assert_eq!(store.tree_size().unwrap(), 8);
        assert_eq!(store.last_synced_note_index(id).unwrap(), 8);
    }

    coordinator
        .clear(&WipeCountingPersistence::default())
        .await
        .unwrap();

    let reopened = FileBackedShieldedStore::open_file_view(&db_path, 100).unwrap();
    assert_eq!(reopened.tree_size().unwrap(), 0);
    assert_eq!(reopened.last_synced_note_index(id).unwrap(), 0);
    drop(reopened);

    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[tokio::test]
async fn clear_failure_preserves_registries() {
    let dir = temp_dir("clear_err");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let guard_id = SubwalletId::new([0x11; 32], 0);
    let identity_guard = fixtures::redrive([0x31; 32], [0x32; 32], vec![], vec![0x33; 64]);
    coordinator
        .store()
        .write()
        .await
        .arm_redrive(guard_id, identity_guard.clone())
        .unwrap();
    assert!(!coordinator.accounts.read().await.is_empty());
    assert!(!coordinator.persisters.read().await.is_empty());
    assert!(coordinator.is_wallet_registered(guard_id.wallet_id).await);

    std::fs::remove_dir_all(&dir).unwrap();

    let host = WipeCountingPersistence::default();
    let result = coordinator.clear(&host).await;
    assert!(result.is_err());
    assert_eq!(host.wipe_count(), 0);
    assert!(!coordinator.accounts.read().await.is_empty());
    assert!(!coordinator.persisters.read().await.is_empty());
    assert!(
        !coordinator.is_wallet_registered(guard_id.wallet_id).await,
        "the wallet is scanned on, and pays again only once it is bound again"
    );
    assert_eq!(
        coordinator
            .store()
            .read()
            .await
            .pending_redrives(guard_id)
            .expect("identity guard after failed clear"),
        vec![identity_guard]
    );
}

#[cfg(unix)]
#[tokio::test]
async fn clear_failure_still_invalidates_hydration_and_snapshots() {
    let dir = temp_dir("clear_err_hydration");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];

    coordinator.mark_hydrated(wallet_id, true).await;
    coordinator
        .store()
        .write()
        .await
        .set_last_synced_note_index(SubwalletId::new(wallet_id, 0), 0)
        .unwrap();
    let epoch_before = coordinator.clear_epoch().await;

    // Break the tree reset's reopen. The subwallet purge must not run
    // after this failure.
    std::fs::remove_dir_all(&dir).unwrap();

    let result = coordinator.clear(&WipeCountingPersistence::default()).await;
    assert!(result.is_err());
    assert_eq!(
        coordinator.local_balance_snapshot(wallet_id).await.unwrap(),
        ShieldedLocalBalanceState::RestoreIncomplete
    );
    assert!(!coordinator.is_hydrated(wallet_id).await);
    assert_ne!(coordinator.clear_epoch().await, epoch_before);
}

#[tokio::test]
async fn release_stranded_spends_no_op_without_anchored_reservation() {
    let dir = temp_dir("release_noop");
    let coordinator = coordinator_with_one_wallet(&dir).await;

    let subwallets = vec![(
        SubwalletId::new([0x11; 32], 0),
        fixtures::orchard_keys(&[0x42u8; 64], 0).viewing_keys(),
    )];

    let prefetched = coordinator.prefetch_stranded_release(&subwallets).await;
    assert!(prefetched.is_none());

    let _ = std::fs::remove_dir_all(&dir);
}

fn test_note(
    nullifier: [u8; 32],
    position: u64,
    is_spent: bool,
) -> crate::wallet::shielded::ShieldedNote {
    crate::wallet::shielded::ShieldedNote {
        position,
        cmx: [0x2A; 32],
        nullifier,
        block_height: 100,
        is_spent,
        value: 1_000,
        note_data: vec![0u8; 115],
    }
}

/// A sync pass's scan results for one wallet, with a saved recovery
/// record beside them: the notes and watermark the pass saved, the
/// changeset it would hand off, and the record.
async fn scanned_by_a_pass(
    coordinator: &NetworkShieldedCoordinator,
    id: SubwalletId,
) -> ShieldedChangeSet {
    let note = test_note([0x31; 32], 4, false);
    let mut store = coordinator.store().write().await;
    store
        .arm_redrive(
            id,
            PendingRedrive {
                activity_id: [0x32; 32],
                anchor: [0x33; 32],
                nullifiers: vec![[0x34; 32]],
                st_bytes: vec![0xAB; 96],
                attempts: 0,
                identity_nonce_finalized: false,
                identity_user_abandoned: false,
                anchor_height: None,
                spend_context: None,
            },
        )
        .unwrap();
    store.save_note(id, &note).unwrap();
    store.set_last_synced_note_index(id, 5).unwrap();
    let mut changeset = ShieldedChangeSet::default();
    changeset.record_note(id, note);
    changeset.record_synced_index(id, 5);
    changeset
}

/// A pass whose wallet was released before its handoff drops what it
/// scanned for that wallet and keeps its saved recovery record, so a
/// later bind hydrates from the host and rescans the notes the host
/// never received instead of resuming past them.
#[tokio::test]
async fn should_drop_the_scan_results_of_a_wallet_released_before_the_handoff() {
    let dir = temp_dir("handoff_released");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let id = SubwalletId::new([0x11; 32], 0);
    let changeset = scanned_by_a_pass(&coordinator, id).await;

    coordinator.release_wallet(id.wallet_id).await;
    let watch = coordinator.store_epoch.watch();
    let discarded = coordinator.queue_pass_changeset(&watch, changeset).await;

    assert_eq!(discarded, BTreeSet::from([id.wallet_id]));
    let store = coordinator.store().read().await;
    assert_eq!(store.last_synced_note_index(id).unwrap(), 0);
    assert!(store.get_all_notes(id).unwrap().is_empty());
    assert_eq!(store.pending_redrives(id).unwrap().len(), 1);
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A pass whose wallet was removed before its handoff hands the host
/// nothing of what the removal purged, and reports the wallet as one
/// whose results it discarded.
#[tokio::test]
async fn should_discard_the_scan_results_of_a_wallet_removed_before_the_handoff() {
    let dir = temp_dir("handoff_removed");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let id = SubwalletId::new([0x11; 32], 0);
    let watch = coordinator.store_epoch.watch();
    let changeset = scanned_by_a_pass(&coordinator, id).await;

    coordinator.unregister_wallet(id.wallet_id).await;
    let discarded = coordinator.queue_pass_changeset(&watch, changeset).await;

    assert_eq!(discarded, BTreeSet::from([id.wallet_id]));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A pass whose wallet dropped an account in a re-bind before the handoff
/// hands the replacement persister only the accounts that kept their
/// state, and reports the wallet as one it did not hand the whole pass
/// for: the counts and amounts it computed include the dropped account.
#[tokio::test]
async fn should_discard_a_wallet_that_dropped_an_account_before_the_handoff() {
    let dir = temp_dir("handoff_dropped_account");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let account = |index| SubwalletId::new(wallet_id, index);
    let register = |accounts: &'static [u32], host: Arc<RoundRecordingPersistence>| {
        let account_views: BTreeMap<u32, AccountViewingKeys> = accounts
            .iter()
            .map(|account| {
                let views =
                    OrchardKeySet::from_seed(&[0x42u8; 64], dashcore::Network::Testnet, *account)
                        .expect("derive viewing keys")
                        .viewing_keys();
                (*account, views)
            })
            .collect();
        coordinator.register_wallet(
            wallet_id,
            account_views,
            WalletPersister::new(wallet_id, host),
        )
    };
    register(&[0, 1], Arc::new(RoundRecordingPersistence::default()))
        .await
        .unwrap();
    let watch = coordinator.store_epoch.watch();
    let received = test_note([0xB7; 32], 3, false);
    let mut pass = ShieldedChangeSet::default();
    {
        let mut store = coordinator.store().write().await;
        store.save_note(account(1), &received).unwrap();
        for index in [0, 1] {
            store
                .set_last_synced_note_index(account(index), 4096)
                .unwrap();
            pass.record_synced_index(account(index), 4096);
        }
        pass.record_note(account(1), received);
    }

    let replacement = Arc::new(RoundRecordingPersistence::default());
    register(&[0], Arc::clone(&replacement)).await.unwrap();
    let discarded = coordinator.queue_pass_changeset(&watch, pass).await;

    assert_eq!(discarded, BTreeSet::from([wallet_id]));
    let rounds = replacement.0.lock().unwrap();
    let [round] = rounds.as_slice() else {
        panic!(
            "the replacement host receives one round, got {}",
            rounds.len()
        );
    };
    assert_eq!(round.synced_indices.get(&account(0)), Some(&4096));
    assert!(!round.synced_indices.contains_key(&account(1)));
    assert!(round.notes_saved.is_empty());
    drop(rounds);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A note the dropped scan results proved spent is not offered again when
/// a later bind restores the host's copy of it, still unspent because the
/// host never received that spend: it stays out of selection until a
/// scan marks it spent again.
#[tokio::test]
async fn should_withhold_a_note_the_dropped_scan_proved_spent_until_it_is_marked_spent_again() {
    let dir = temp_dir("handoff_spent");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let id = SubwalletId::new([0x11; 32], 0);
    let note = test_note([0x41; 32], 7, false);
    let mut store = coordinator.store().write().await;
    store.save_note(id, &note).unwrap();
    assert!(store.mark_spent(id, &note.nullifier).unwrap());

    store.forget_wallet_scan(id.wallet_id);
    // The rebind's restore: the host's copy, unspent.
    store.save_note(id, &note).unwrap();

    assert!(store.get_unspent_notes(id).unwrap().is_empty());
    assert!(
        store.mark_spent(id, &note.nullifier).unwrap(),
        "the next scan marks the restored copy spent, for the host this time"
    );
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A wallet still registered at the handoff has the pass's notes and
/// watermark handed to its host in one changeset, and keeps its scan
/// results.
#[tokio::test]
async fn should_hand_the_scan_results_of_a_registered_wallet_to_its_host() {
    let dir = temp_dir("handoff_registered");
    let host = Arc::new(RecordingPersister::new());
    let coordinator = coordinator_with_one_wallet_persisting_to(
        &dir,
        Arc::clone(&host) as Arc<dyn PlatformWalletPersistence>,
    )
    .await;
    let id = SubwalletId::new([0x11; 32], 0);
    let changeset = scanned_by_a_pass(&coordinator, id).await;

    let watch = coordinator.store_epoch.watch();
    let discarded = coordinator.queue_pass_changeset(&watch, changeset).await;

    assert!(discarded.is_empty());
    {
        let stored = host.stored();
        let [(wallet_id, handed)] = stored.as_slice() else {
            panic!("the host receives one changeset, got {}", stored.len());
        };
        assert_eq!(*wallet_id, id.wallet_id);
        let shielded = handed.shielded.as_ref().expect("a shielded changeset");
        let notes = shielded.notes_saved.get(&id).expect("the scanned note");
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].nullifier, [0x31; 32]);
        assert_eq!(shielded.synced_indices.get(&id), Some(&5));
    }
    let store = coordinator.store().read().await;
    assert_eq!(store.last_synced_note_index(id).unwrap(), 5);
    assert_eq!(store.get_all_notes(id).unwrap().len(), 1);
    assert_eq!(store.pending_redrives(id).unwrap().len(), 1);
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A pass reports a wallet whose scan results it discarded as skipped,
/// and leaves the other wallets' results as they were.
#[test]
fn should_report_a_wallet_whose_scan_results_were_discarded_as_skipped() {
    let synced = || {
        WalletShieldedOutcome::Ok(ShieldedSyncSummary {
            notes_result: SyncNotesResult::default(),
            newly_spent_per_account: BTreeMap::new(),
            balances: BTreeMap::from([(0, 1_000)]),
            is_cooldown_skip: false,
        })
    };
    let (released, kept): (WalletId, WalletId) = ([0x11; 32], [0x22; 32]);
    let mut summary = ShieldedSyncPassSummary::default();
    summary.wallet_results.insert(released, synced());
    summary.wallet_results.insert(kept, synced());

    skip_discarded_wallets(&mut summary, &BTreeSet::from([released]));

    assert!(summary.wallet_results[&released].is_skipped());
    assert!(summary.wallet_results[&kept].is_ok());
}

#[tokio::test]
async fn restore_with_stale_snapshot_does_not_rewind_watermark_or_clobber_notes() {
    use crate::changeset::{ShieldedSubwalletStartState, ShieldedSyncStartState};

    let dir = temp_dir("stale_restore");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let id = SubwalletId::new(wallet_id, 0);

    let fresh_nf = [0xF1; 32];
    {
        let mut store = coordinator.store().write().await;
        store
            .save_note(id, &test_note(fresh_nf, 2246, false))
            .unwrap();
        store.set_last_synced_note_index(id, 2248).unwrap();
    }

    let mut snapshot = ShieldedSyncStartState::default();
    snapshot.per_subwallet.insert(
        id,
        ShieldedSubwalletStartState {
            last_synced_index: 2046,
            ..Default::default()
        },
    );

    coordinator
        .restore_for_wallet(wallet_id, &snapshot)
        .await
        .unwrap();

    let store = coordinator.store().read().await;
    assert_eq!(store.last_synced_note_index(id).unwrap(), 2248);
    let unspent = store.get_unspent_notes(id).unwrap();
    assert_eq!(unspent.len(), 1);
    assert_eq!(unspent[0].nullifier, fresh_nf);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn restore_does_not_resurrect_a_spent_note() {
    use crate::changeset::{ShieldedSubwalletStartState, ShieldedSyncStartState};

    let dir = temp_dir("no_resurrect");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let id = SubwalletId::new(wallet_id, 0);

    let nf = [0xD0; 32];
    {
        let mut store = coordinator.store().write().await;
        store.save_note(id, &test_note(nf, 5, false)).unwrap();
        assert!(store.mark_spent(id, &nf).unwrap());
    }

    let new_nf = [0xD1; 32];
    let mut snapshot = ShieldedSyncStartState::default();
    snapshot.per_subwallet.insert(
        id,
        ShieldedSubwalletStartState {
            notes: vec![test_note(nf, 5, false), test_note(new_nf, 6, false)],
            ..Default::default()
        },
    );

    coordinator
        .restore_for_wallet(wallet_id, &snapshot)
        .await
        .unwrap();

    let store = coordinator.store().read().await;
    let unspent = store.get_unspent_notes(id).unwrap();
    assert_eq!(unspent.len(), 1);
    assert_eq!(unspent[0].nullifier, new_nf);
    assert_eq!(store.get_all_notes(id).unwrap().len(), 2);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_invalidate_in_flight_sync_snapshots_on_conflicting_lifecycle_changes() {
    use crate::changeset::{ShieldedSubwalletStartState, ShieldedSyncStartState};

    let dir = temp_dir("store_epoch");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let other_wallet: WalletId = [0x22; 32];
    let views = |account| fixtures::orchard_keys(&[0x42u8; 64], account).viewing_keys();
    let coordinator = &coordinator;
    let register = |wallet: WalletId, accounts: &[u32]| {
        let account_views: BTreeMap<u32, AccountViewingKeys> =
            accounts.iter().map(|a| (*a, views(*a))).collect();
        coordinator.register_wallet(
            wallet,
            account_views,
            WalletPersister::new(wallet, Arc::new(NoPlatformPersistence)),
        )
    };
    let restore = |wallet: WalletId, account: u32| async move {
        let snapshot = ShieldedSyncStartState {
            per_subwallet: BTreeMap::from([(
                SubwalletId::new(wallet, account),
                ShieldedSubwalletStartState {
                    has_sync_state: true,
                    last_synced_index: 4096,
                    ..Default::default()
                },
            )]),
            ..Default::default()
        };
        coordinator.restore_for_wallet(wallet, &snapshot).await
    };
    let pass = vec![(SubwalletId::new(wallet_id, 0), views(0))];

    let watch = coordinator.store_epoch.watch();
    register(wallet_id, &[0]).await.unwrap();
    assert!(watch.still_current(&pass));
    register(wallet_id, &[0, 1]).await.unwrap();
    assert!(watch.still_current(&pass));
    restore(wallet_id, 7).await.unwrap();
    assert!(watch.still_current(&pass));
    register(other_wallet, &[0]).await.unwrap();
    restore(other_wallet, 0).await.unwrap();
    coordinator.unregister_wallet(other_wallet).await;
    assert!(watch.still_current(&pass));

    register(wallet_id, &[0]).await.unwrap();
    assert!(!watch.still_current(&pass));

    let watch = coordinator.store_epoch.watch();
    restore(wallet_id, 0).await.unwrap();
    assert!(!watch.still_current(&pass));

    let watch = coordinator.store_epoch.watch();
    coordinator.unregister_wallet(wallet_id).await;
    assert!(!watch.still_current(&pass));

    let watch = coordinator.store_epoch.watch();
    coordinator
        .clear(&WipeCountingPersistence::default())
        .await
        .unwrap();
    assert!(!watch.still_current(&[]));

    let _ = std::fs::remove_dir_all(&dir);
}

/// Records the shielded part of every changeset queued to it, running
/// `on_store` (if set) as each one arrives.
#[derive(Default)]
struct RoundRecordingPersistence(
    std::sync::Mutex<Vec<ShieldedChangeSet>>,
    std::sync::Mutex<Option<Box<dyn FnMut() + Send>>>,
);

impl PlatformWalletPersistence for RoundRecordingPersistence {
    fn store(
        &self,
        _wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        if let Some(on_store) = self.1.lock().unwrap().as_mut() {
            on_store();
        }
        self.0
            .lock()
            .unwrap()
            .push(changeset.shielded.unwrap_or_default());
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(Default::default())
    }
}

#[tokio::test]
async fn should_not_queue_a_completed_pass_to_state_purged_after_its_commit() {
    use crate::changeset::{ShieldedSubwalletStartState, ShieldedSyncStartState};

    let dir = temp_dir("fan_out_after_lifecycle");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let views = |account| fixtures::orchard_keys(&[0x42u8; 64], account).viewing_keys();
    let account = |index| SubwalletId::new(wallet_id, index);
    let rebind = |accounts: &'static [u32]| {
        let coordinator = &coordinator;
        async move {
            let recorder = Arc::new(RoundRecordingPersistence::default());
            let account_views: BTreeMap<u32, AccountViewingKeys> =
                accounts.iter().map(|a| (*a, views(*a))).collect();
            coordinator
                .register_wallet(
                    wallet_id,
                    account_views,
                    WalletPersister::new(wallet_id, recorder.clone()),
                )
                .await
                .unwrap();
            recorder
        }
    };
    let queue_pass = |epoch, scanned: &'static [u32]| {
        let coordinator = &coordinator;
        async move {
            let mut cs = ShieldedChangeSet::default();
            for index in scanned {
                cs.record_synced_index(account(*index), 4096);
            }
            coordinator.queue_pass_changeset(&epoch, cs).await;
        }
    };
    let delivered = |recorder: &RoundRecordingPersistence| -> Vec<BTreeMap<SubwalletId, u64>> {
        let rounds = recorder.0.lock().unwrap();
        rounds.iter().map(|cs| cs.synced_indices.clone()).collect()
    };

    let old = rebind(&[0, 1]).await;
    let epoch = coordinator.store_epoch.watch();
    let replacement = rebind(&[0]).await;
    queue_pass(epoch, &[0, 1]).await;
    assert!(delivered(&old).is_empty());
    assert_eq!(
        delivered(&replacement),
        vec![BTreeMap::from([(account(0), 4096)])]
    );

    let epoch = coordinator.store_epoch.watch();
    let snapshot = ShieldedSyncStartState {
        per_subwallet: BTreeMap::from([(
            account(0),
            ShieldedSubwalletStartState {
                has_sync_state: true,
                last_synced_index: 1024,
                ..Default::default()
            },
        )]),
        ..Default::default()
    };
    coordinator
        .restore_for_wallet(wallet_id, &snapshot)
        .await
        .unwrap();
    queue_pass(epoch, &[0]).await;
    assert_eq!(
        delivered(&replacement).last(),
        Some(&BTreeMap::from([(account(0), 4096)]))
    );

    let epoch = coordinator.store_epoch.watch();
    coordinator.unregister_wallet(wallet_id).await;
    let same_keys = rebind(&[0]).await;
    queue_pass(epoch, &[0]).await;
    assert!(delivered(&same_keys).is_empty());

    let epoch = coordinator.store_epoch.watch();
    coordinator
        .clear(&WipeCountingPersistence::default())
        .await
        .unwrap();
    let after_clear = rebind(&[0]).await;
    queue_pass(epoch, &[0]).await;
    assert!(delivered(&after_clear).is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_queue_a_pass_to_a_dropped_account_kept_for_its_spend() {
    use crate::wallet::shielded::store::PendingRedrive;

    let dir = temp_dir("fan_out_after_kept_drop");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let views = |account| fixtures::orchard_keys(&[0x42u8; 64], account).viewing_keys();
    let account = |index| SubwalletId::new(wallet_id, index);
    let register = |accounts: &'static [u32], recorder: Arc<RoundRecordingPersistence>| {
        let account_views: BTreeMap<u32, AccountViewingKeys> =
            accounts.iter().map(|a| (*a, views(*a))).collect();
        coordinator.register_wallet(
            wallet_id,
            account_views,
            WalletPersister::new(wallet_id, recorder),
        )
    };
    register(&[0, 1], Arc::new(RoundRecordingPersistence::default()))
        .await
        .unwrap();

    let epoch = coordinator.store_epoch.watch();
    let received = test_note([0xB1; 32], 3, false);
    let mut pass = ShieldedChangeSet::default();
    {
        let mut store = coordinator.store().write().await;
        store.save_note(account(1), &received).unwrap();
        for index in [0, 1] {
            store
                .set_last_synced_note_index(account(index), 4096)
                .unwrap();
            pass.record_synced_index(account(index), 4096);
        }
        pass.record_note(account(1), received.clone());
    }

    let fan_out = coordinator.fan_out.lock().await;
    let replacement = Arc::new(RoundRecordingPersistence::default());
    let rebind = register(&[0], replacement.clone());
    futures::pin_mut!(rebind);
    assert!(futures::poll!(rebind.as_mut()).is_pending());
    coordinator
        .store()
        .try_write()
        .expect("the re-bind must release the store before waiting for fan-out")
        .arm_redrive(
            account(1),
            PendingRedrive {
                anchor_height: Some(1),
                ..fixtures::redrive([0xA1; 32], [0xA2; 32], vec![[0xC1; 32]], vec![0])
            },
        )
        .unwrap();
    drop(fan_out);
    rebind.await.unwrap();
    assert_eq!(
        coordinator
            .store()
            .read()
            .await
            .last_synced_note_index(account(1))
            .unwrap(),
        4096
    );
    coordinator.queue_pass_changeset(&epoch, pass).await;

    let rounds = replacement.0.lock().unwrap();
    assert!(
        rounds.iter().any(
            |round| round.notes_saved.get(&account(1)).is_some_and(|notes| notes
                .iter()
                .any(|note| note.nullifier == received.nullifier))
        ),
        "the kept account's receipt reaches the host: {rounds:?}"
    );
    assert!(
        rounds
            .iter()
            .any(|round| round.synced_indices.get(&account(1)) == Some(&4096)),
        "the kept account's watermark reaches the host: {rounds:?}"
    );
    drop(rounds);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_queue_a_pass_to_a_dropped_account_whose_purge_failed() {
    let dir = temp_dir("fan_out_after_failed_purge");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let views = |account| fixtures::orchard_keys(&[0x42u8; 64], account).viewing_keys();
    let account = |index| SubwalletId::new(wallet_id, index);
    let register = |accounts: &'static [u32], recorder: Arc<RoundRecordingPersistence>| {
        let account_views: BTreeMap<u32, AccountViewingKeys> =
            accounts.iter().map(|a| (*a, views(*a))).collect();
        coordinator.register_wallet(
            wallet_id,
            account_views,
            WalletPersister::new(wallet_id, recorder),
        )
    };
    register(&[0, 1], Arc::new(RoundRecordingPersistence::default()))
        .await
        .unwrap();

    let epoch = coordinator.store_epoch.watch();
    let received = test_note([0xB2; 32], 3, false);
    let mut pass = ShieldedChangeSet::default();
    {
        let mut store = coordinator.store().write().await;
        store.save_note(account(1), &received).unwrap();
        for index in [0, 1] {
            store
                .set_last_synced_note_index(account(index), 4096)
                .unwrap();
            pass.record_synced_index(account(index), 4096);
        }
        pass.record_note(account(1), received.clone());
    }

    let conn = rusqlite::Connection::open(dir.join("tree.sqlite")).unwrap();
    conn.execute_batch("ALTER TABLE shielded_pending_spends RENAME TO unavailable_pending_spends;")
        .unwrap();
    let replacement = Arc::new(RoundRecordingPersistence::default());
    let rebound = register(&[0], replacement.clone()).await;
    conn.execute_batch("ALTER TABLE unavailable_pending_spends RENAME TO shielded_pending_spends;")
        .unwrap();
    rebound.unwrap();
    assert_eq!(
        coordinator
            .store()
            .read()
            .await
            .last_synced_note_index(account(1))
            .unwrap(),
        4096
    );
    coordinator.queue_pass_changeset(&epoch, pass).await;

    let rounds = replacement.0.lock().unwrap();
    assert!(
        rounds.iter().any(
            |round| round.notes_saved.get(&account(1)).is_some_and(|notes| notes
                .iter()
                .any(|note| note.nullifier == received.nullifier))
        ),
        "the unpurged account's receipt reaches the host: {rounds:?}"
    );
    assert!(
        rounds
            .iter()
            .any(|round| round.synced_indices.get(&account(1)) == Some(&4096)),
        "the unpurged account's watermark reaches the host: {rounds:?}"
    );
    drop(rounds);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_not_queue_old_key_state_to_a_rekeyed_account_whose_purge_failed() {
    let dir = temp_dir("fan_out_after_failed_rekey_purge");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let views = |seed: u8, account| fixtures::orchard_keys(&[seed; 64], account).viewing_keys();
    let account = |index| SubwalletId::new(wallet_id, index);
    let register = |seed_of_account_1: u8, recorder: Arc<RoundRecordingPersistence>| {
        let account_views: BTreeMap<u32, AccountViewingKeys> =
            [(0, views(0x42, 0)), (1, views(seed_of_account_1, 1))]
                .into_iter()
                .collect();
        coordinator.register_wallet(
            wallet_id,
            account_views,
            WalletPersister::new(wallet_id, recorder),
        )
    };
    register(0x42, Arc::new(RoundRecordingPersistence::default()))
        .await
        .unwrap();

    let epoch = coordinator.store_epoch.watch();
    let received = test_note([0xB3; 32], 3, false);
    let mut pass = ShieldedChangeSet::default();
    {
        let mut store = coordinator.store().write().await;
        store.save_note(account(1), &received).unwrap();
        store.set_last_synced_note_index(account(1), 4096).unwrap();
        pass.record_synced_index(account(1), 4096);
        pass.record_note(account(1), received.clone());
    }

    let conn = rusqlite::Connection::open(dir.join("tree.sqlite")).unwrap();
    conn.execute_batch("ALTER TABLE shielded_pending_spends RENAME TO unavailable_pending_spends;")
        .unwrap();
    let replacement = Arc::new(RoundRecordingPersistence::default());
    let rebound = register(0x43, replacement.clone()).await;
    conn.execute_batch("ALTER TABLE unavailable_pending_spends RENAME TO shielded_pending_spends;")
        .unwrap();
    rebound.unwrap();
    assert_eq!(
        coordinator
            .store()
            .read()
            .await
            .last_synced_note_index(account(1))
            .unwrap(),
        4096
    );
    coordinator.queue_pass_changeset(&epoch, pass).await;

    let rounds = replacement.0.lock().unwrap();
    assert!(
        !rounds
            .iter()
            .any(|round| round.notes_saved.contains_key(&account(1))
                || round.synced_indices.contains_key(&account(1))),
        "the old key's receipt and watermark must not reach the replacement persister: {rounds:?}"
    );
    drop(rounds);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_not_let_a_pass_revert_a_spend_finalized_after_its_commit() {
    let dir = temp_dir("fan_out_after_spend");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let recorder = Arc::new(RoundRecordingPersistence::default());
    let views = fixtures::orchard_keys(&[0x42u8; 64], 0).viewing_keys();
    coordinator
        .register_wallet(
            wallet_id,
            BTreeMap::from([(0, views)]),
            WalletPersister::new(wallet_id, recorder.clone()),
        )
        .await
        .unwrap();
    let (before, during) = (
        test_note([0xA1; 32], 7, false),
        test_note([0xA2; 32], 8, false),
    );
    let epoch = coordinator.store_epoch.watch();
    let mut pass = ShieldedChangeSet::default();
    for note in [&before, &during] {
        coordinator
            .store()
            .write()
            .await
            .save_note(id, note)
            .unwrap();
        pass.record_note(id, note.clone());
    }

    coordinator
        .store()
        .write()
        .await
        .mark_spent(id, &before.nullifier)
        .unwrap();
    let store = Arc::clone(coordinator.store());
    let nullifier = during.nullifier;
    *recorder.1.lock().unwrap() = Some(Box::new(move || {
        if let Ok(mut store) = store.try_write() {
            store.mark_spent(id, &nullifier).unwrap();
        }
    }));
    coordinator.queue_pass_changeset(&epoch, pass).await;

    let rounds = recorder.0.lock().unwrap();
    let spent =
        |nullifier: &[u8; 32]| {
            rounds.iter().rev().find_map(|round| {
                round
                    .nullifiers_spent
                    .get(&id)
                    .is_some_and(|spent| spent.contains(nullifier))
                    .then_some(true)
                    .or_else(|| {
                        round.notes_saved.get(&id)?.iter().find_map(|note| {
                            (note.nullifier == *nullifier).then_some(note.is_spent)
                        })
                    })
            })
        };
    assert_eq!(spent(&before.nullifier), Some(true));
    assert_eq!(spent(&during.nullifier), Some(true));
    drop(rounds);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_keep_a_note_spent_when_its_spend_reaches_the_host_before_its_receipt() {
    let dir = temp_dir("spend_before_receipt");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let recorder = Arc::new(RoundRecordingPersistence::default());
    let views = fixtures::orchard_keys(&[0x42u8; 64], 0).viewing_keys();
    coordinator
        .register_wallet(
            wallet_id,
            BTreeMap::from([(0, views)]),
            WalletPersister::new(wallet_id, recorder.clone()),
        )
        .await
        .unwrap();

    let note = test_note([0xA3; 32], 9, false);
    let epoch = coordinator.store_epoch.watch();
    coordinator
        .store()
        .write()
        .await
        .save_note(id, &note)
        .unwrap();
    let mut pass = ShieldedChangeSet::default();
    pass.record_note(id, note.clone());

    super::super::operations::mark_notes_spent(
        coordinator.store(),
        Some(&WalletPersister::new(wallet_id, recorder.clone())),
        wallet_id,
        id,
        std::slice::from_ref(&note),
    )
    .await
    .unwrap();
    coordinator.queue_pass_changeset(&epoch, pass).await;

    let rounds = recorder.0.lock().unwrap();
    assert!(rounds.len() >= 2);
    let mut host: BTreeMap<[u8; 32], bool> = BTreeMap::new();
    for round in &rounds[..2] {
        for saved in round.notes_saved.get(&id).into_iter().flatten() {
            *host.entry(saved.nullifier).or_default() |= saved.is_spent;
        }
        for nullifier in round.nullifiers_spent.get(&id).into_iter().flatten() {
            if let Some(spent) = host.get_mut(nullifier) {
                *spent = true;
            }
        }
    }
    assert_eq!(host.get(&note.nullifier), Some(&true));
    drop(rounds);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_save_the_current_note_not_the_selection_copy_when_a_spend_confirms() {
    let dir = temp_dir("spend_saves_current_note");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let recorder = Arc::new(RoundRecordingPersistence::default());

    let selected = test_note([0xA4; 32], 10, false);
    let rescanned = ShieldedNote {
        block_height: selected.block_height + 50,
        ..selected.clone()
    };
    {
        let mut store = coordinator.store().write().await;
        store.save_note(id, &selected).unwrap();
        store.save_note(id, &rescanned).unwrap();
    }
    super::super::operations::mark_notes_spent(
        coordinator.store(),
        Some(&WalletPersister::new(wallet_id, recorder.clone())),
        wallet_id,
        id,
        std::slice::from_ref(&selected),
    )
    .await
    .unwrap();

    let rounds = recorder.0.lock().unwrap();
    let saved = rounds[0].notes_saved.get(&id).unwrap();
    assert_eq!(saved.len(), 1);
    assert!(saved[0].is_spent);
    assert_eq!(saved[0].block_height, rescanned.block_height);
    drop(rounds);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_keep_writers_but_not_readers_out_during_a_spend_round() {
    let dir = temp_dir("spend_round_under_read_guard");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let recorder = Arc::new(RoundRecordingPersistence::default());

    let note = test_note([0xA5; 32], 11, false);
    coordinator
        .store()
        .write()
        .await
        .save_note(id, &note)
        .unwrap();
    let store = Arc::clone(coordinator.store());
    let during_round = Arc::new(std::sync::Mutex::new(None));
    let observed = Arc::clone(&during_round);
    *recorder.1.lock().unwrap() = Some(Box::new(move || {
        observed
            .lock()
            .unwrap()
            .get_or_insert((store.try_write().is_ok(), store.try_read().is_ok()));
    }));
    super::super::operations::mark_notes_spent(
        coordinator.store(),
        Some(&WalletPersister::new(wallet_id, recorder.clone())),
        wallet_id,
        id,
        std::slice::from_ref(&note),
    )
    .await
    .unwrap();

    let (writer_got_in, reader_got_in) = during_round.lock().unwrap().unwrap();
    assert!(!writer_got_in);
    assert!(reader_got_in);
    assert_eq!(recorder.0.lock().unwrap().len(), 1);

    let _ = std::fs::remove_dir_all(&dir);
}

/// Clear must not wipe the host while a spend's round is still on its way
/// to it. Clear has the host delete its shielded rows before it returns,
/// and the round carries the whole note, so landing after that deletion
/// would put the deleted note back. The round here is held up in the host
/// (as one waiting on the persister's round lock would be) while Clear
/// runs.
#[tokio::test]
async fn should_not_let_a_delayed_spend_round_recreate_a_note_after_clear() {
    let dir = temp_dir("spend_round_vs_clear");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let recorder = Arc::new(RoundRecordingPersistence::default());

    let note = test_note([0xA6; 32], 12, false);
    coordinator
        .store()
        .write()
        .await
        .save_note(id, &note)
        .unwrap();
    let (parked_tx, parked_rx) = tokio::sync::oneshot::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let mut park = Some((parked_tx, release_rx));
    *recorder.1.lock().unwrap() = Some(Box::new(move || {
        if let Some((parked, release)) = park.take() {
            let _ = parked.send(());
            let _ = release.recv();
        }
    }));
    let spend = {
        let store = Arc::clone(coordinator.store());
        let persister = WalletPersister::new(wallet_id, recorder.clone());
        let note = note.clone();
        std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap()
                .block_on(super::super::operations::mark_notes_spent(
                    &store,
                    Some(&persister),
                    wallet_id,
                    id,
                    std::slice::from_ref(&note),
                ))
        })
    };
    tokio::time::timeout(Duration::from_secs(5), parked_rx)
        .await
        .expect("timed out waiting for the spend's host round")
        .unwrap();

    // Clear wipes the host's rows before it returns; the host notes how
    // many rounds had landed when its wipe ran.
    let landed_at_wipe = Arc::new(std::sync::Mutex::new(Vec::new()));
    let host = {
        let rounds = Arc::clone(&recorder);
        let landed_at_wipe = Arc::clone(&landed_at_wipe);
        RecordingPersister::new()
            .attesting(crate::changeset::PersistenceCapabilities::SHIELDED_STATE_WIPE)
            .on_wipe(move || {
                let landed = rounds.0.lock().unwrap().len();
                landed_at_wipe.lock().unwrap().push(landed);
            })
    };
    let clear = coordinator.clear(&host);
    tokio::pin!(clear);
    match tokio::time::timeout(Duration::from_millis(200), clear.as_mut()).await {
        Ok(cleared) => {
            cleared.unwrap();
            release_tx.send(()).unwrap();
        }
        Err(_) => {
            // Clear is still waiting, with the round held up in the host:
            // it must not have wiped the host yet, or the round lands on
            // the wiped rows whatever Clear waits for afterwards.
            assert_eq!(
                host.wipe_count(),
                0,
                "the host was wiped while the spend's round was still on its way"
            );
            release_tx.send(()).unwrap();
            clear.await.unwrap();
        }
    }
    assert_eq!(host.wipe_count(), 1);
    let wiped_at = landed_at_wipe.lock().unwrap()[0];
    spend.join().unwrap().unwrap();

    {
        let rounds = recorder.0.lock().unwrap();
        assert_eq!(rounds.len(), 1);
        assert!(rounds[0].notes_saved.contains_key(&id));
        let recreated: Vec<_> = rounds[wiped_at..]
            .iter()
            .filter_map(|round| round.notes_saved.get(&id))
            .flatten()
            .collect();
        assert!(recreated.is_empty());
    }
    assert!(coordinator
        .store()
        .read()
        .await
        .get_note(id, &note.nullifier)
        .unwrap()
        .is_none());

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn changed_set_reregister_keeps_retained_account_state_and_purges_dropped() {
    let dir = temp_dir("reg_partial_purge");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let keep = SubwalletId::new(wallet_id, 0);
    let drop_id = SubwalletId::new(wallet_id, 1);

    let views0 = fixtures::orchard_keys(&[0x42u8; 64], 0).viewing_keys();
    let views1 = fixtures::orchard_keys(&[0x42u8; 64], 1).viewing_keys();
    let persister = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));
    let mut both = BTreeMap::new();
    both.insert(0u32, views0.clone());
    both.insert(1u32, views1);
    coordinator
        .register_wallet(wallet_id, both, persister.clone())
        .await
        .unwrap();
    {
        let mut store = coordinator.store().write().await;
        store
            .save_note(keep, &test_note([0xA0; 32], 10, false))
            .unwrap();
        store.set_last_synced_note_index(keep, 500).unwrap();
        store
            .save_note(drop_id, &test_note([0xB0; 32], 11, false))
            .unwrap();
        store.set_last_synced_note_index(drop_id, 500).unwrap();
    }

    let mut only0 = BTreeMap::new();
    only0.insert(0u32, views0);
    coordinator
        .register_wallet(wallet_id, only0, persister)
        .await
        .unwrap();

    let store = coordinator.store().read().await;
    assert_eq!(store.get_unspent_notes(keep).unwrap().len(), 1);
    assert_eq!(store.last_synced_note_index(keep).unwrap(), 500);
    assert!(store.get_all_notes(drop_id).unwrap().is_empty());
    assert_eq!(store.last_synced_note_index(drop_id).unwrap(), 0);
    drop(store);
    assert!(coordinator.persisters.read().await.contains_key(&wallet_id));

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn rekeyed_account_state_is_purged_on_reregister() {
    let dir = temp_dir("reg_rekey_purge");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let id = SubwalletId::new(wallet_id, 0);

    {
        let mut store = coordinator.store().write().await;
        store
            .save_note(id, &test_note([0xC0; 32], 3, false))
            .unwrap();
        store.set_last_synced_note_index(id, 42).unwrap();
    }

    let rekeyed = fixtures::orchard_keys(&[0x99u8; 64], 0).viewing_keys();
    let mut views = BTreeMap::new();
    views.insert(0u32, rekeyed);
    let persister = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));
    coordinator
        .register_wallet(wallet_id, views, persister)
        .await
        .unwrap();

    let store = coordinator.store().read().await;
    assert!(store.get_all_notes(id).unwrap().is_empty());
    assert_eq!(store.last_synced_note_index(id).unwrap(), 0);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_reject_rekey_without_replacing_keys_or_purging_guarded_notes() {
    let dir = temp_dir("reg_rekey_identity_guard");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let old_views = coordinator.accounts.read().await.get(&id).unwrap().clone();
    let identity_guard = fixtures::redrive([0x71; 32], [0x72; 32], vec![], vec![0x73; 64]);
    coordinator
        .store()
        .write()
        .await
        .arm_redrive(id, identity_guard.clone())
        .unwrap();

    let rekeyed = fixtures::orchard_keys(&[0x99u8; 64], 0).viewing_keys();
    let mut views = BTreeMap::new();
    views.insert(0u32, rekeyed.clone());
    {
        let mut store = coordinator.store().write().await;
        store
            .save_note(id, &test_note([0xC0; 32], 3, false))
            .unwrap();
        store.set_last_synced_note_index(id, 77).unwrap();
    }
    let persister = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));
    coordinator
        .register_wallet(wallet_id, views, persister)
        .await
        .unwrap_err();

    assert_eq!(
        coordinator
            .accounts
            .read()
            .await
            .get(&id)
            .unwrap()
            .to_fvk_bytes(),
        old_views.to_fvk_bytes()
    );
    assert_eq!(
        coordinator
            .store()
            .read()
            .await
            .pending_redrives(id)
            .unwrap(),
        vec![identity_guard.clone()]
    );

    assert_eq!(
        coordinator
            .store()
            .read()
            .await
            .last_synced_note_index(id)
            .unwrap(),
        77
    );
    coordinator
        .store()
        .write()
        .await
        .clear_redrive(id, &identity_guard.activity_id)
        .unwrap();
    coordinator
        .register_wallet(
            wallet_id,
            BTreeMap::from([(0, rekeyed.clone())]),
            WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence)),
        )
        .await
        .unwrap();
    assert_eq!(
        coordinator
            .accounts
            .read()
            .await
            .get(&id)
            .unwrap()
            .to_fvk_bytes(),
        rekeyed.to_fvk_bytes()
    );
    assert_eq!(
        coordinator
            .store()
            .read()
            .await
            .last_synced_note_index(id)
            .unwrap(),
        0
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_reject_omitting_guarded_account_including_after_restart() {
    let dir = temp_dir("reg_omitted_guard");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id = [0x11; 32];
    let id = SubwalletId::new(wallet_id, 0);
    coordinator
        .store()
        .write()
        .await
        .arm_redrive(
            id,
            super::super::store::PendingRedrive {
                identity_nonce_finalized: true,
                ..fixtures::redrive([0x71; 32], [0x72; 32], vec![], vec![0x73; 64])
            },
        )
        .unwrap();
    let views = fixtures::orchard_keys(&[0x42; 64], 1).viewing_keys();
    let registration = BTreeMap::from([(1, views)]);
    let persister = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));
    assert!(coordinator
        .register_wallet(wallet_id, registration.clone(), persister.clone())
        .await
        .is_err());
    assert_eq!(coordinator.registered_subwallets().await, vec![id]);
    let path = coordinator.db_path.clone();
    drop(coordinator);
    let store = fixtures::open_store(&path);
    let restarted =
        NetworkShieldedCoordinator::new(fixtures::mock_sdk(), Network::Testnet, path, store);
    assert!(restarted
        .register_wallet(wallet_id, registration, persister)
        .await
        .is_err());
    assert!(restarted.registered_subwallets().await.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn hydration_flag_follows_registration_lifecycle() {
    let dir = temp_dir("hydration_flag");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];

    assert!(!coordinator.is_hydrated(wallet_id).await);
    coordinator.mark_hydrated(wallet_id, true).await;
    assert!(coordinator.is_hydrated(wallet_id).await);

    let views0 = fixtures::orchard_keys(&[0x42u8; 64], 0).viewing_keys();
    let persister = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));
    let mut same = BTreeMap::new();
    same.insert(0u32, views0.clone());
    coordinator
        .register_wallet(wallet_id, same.clone(), persister.clone())
        .await
        .unwrap();
    assert!(coordinator.is_hydrated(wallet_id).await);

    let views1 = fixtures::orchard_keys(&[0x42u8; 64], 1).viewing_keys();
    let mut expanded = same.clone();
    expanded.insert(1u32, views1);
    coordinator
        .register_wallet(wallet_id, expanded, persister.clone())
        .await
        .unwrap();
    assert!(!coordinator.is_hydrated(wallet_id).await);

    coordinator.mark_hydrated(wallet_id, true).await;
    coordinator.unregister_wallet(wallet_id).await;
    assert!(!coordinator.is_hydrated(wallet_id).await);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn restore_skips_a_snapshot_produced_under_a_different_viewing_key() {
    use crate::changeset::{ShieldedSubwalletStartState, ShieldedSyncStartState};

    let dir = temp_dir("restore_rekeyed");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let id = SubwalletId::new(wallet_id, 0);

    let old_key = fixtures::orchard_keys(&[0x99u8; 64], 0).viewing_keys();
    let mut snapshot = ShieldedSyncStartState::default();
    snapshot.per_subwallet.insert(
        id,
        ShieldedSubwalletStartState {
            notes: vec![test_note([0xD0; 32], 7, false)],
            last_synced_index: 5_000,
            ..Default::default()
        },
    );
    snapshot
        .viewing_keys
        .insert(id, old_key.to_fvk_bytes().to_vec());

    coordinator
        .restore_for_wallet(wallet_id, &snapshot)
        .await
        .unwrap();

    {
        let store = coordinator.store().read().await;
        assert!(store.get_all_notes(id).unwrap().is_empty());
        assert_eq!(store.last_synced_note_index(id).unwrap(), 0);
    }

    let current_key = fixtures::orchard_keys(&[0x42u8; 64], 0).viewing_keys();
    snapshot
        .viewing_keys
        .insert(id, current_key.to_fvk_bytes().to_vec());
    coordinator
        .restore_for_wallet(wallet_id, &snapshot)
        .await
        .unwrap();

    let store = coordinator.store().read().await;
    assert_eq!(store.get_all_notes(id).unwrap().len(), 1);
    assert_eq!(store.last_synced_note_index(id).unwrap(), 5_000);
    drop(store);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn install_transaction_blocks_unregister_until_it_commits() {
    let dir = temp_dir("install_excludes_unregister");
    let coordinator = Arc::new(coordinator_with_one_wallet(&dir).await);
    let wallet_id: WalletId = [0x11; 32];

    let admission = coordinator.admit().await.unwrap();
    let install = admission.begin_install(wallet_id).await;
    let remover = {
        let coordinator = Arc::clone(&coordinator);
        tokio::spawn(async move { coordinator.unregister_wallet(wallet_id).await })
    };

    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!coordinator.registered_subwallets().await.is_empty());

    drop(install);
    remover.await.unwrap();
    assert!(coordinator.registered_subwallets().await.is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

/// The store keeps the number of every identity account a wallet has had
/// registered: through a Clear, which wipes the host's viewing key rows,
/// and across a reopen. A removal of the wallet drops them.
#[tokio::test]
async fn should_keep_identity_accounts_through_a_clear_and_drop_them_with_the_wallet() {
    let dir = temp_dir("identity_accounts_kept");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let tip = crate::shielded_identity_account_index(7).expect("a tip account");
    let views = |account: u32| {
        OrchardKeySet::from_seed(&[0u8; 64], dashcore::Network::Testnet, account)
            .expect("derive keys")
            .viewing_keys()
    };
    assert!(coordinator
        .kept_identity_accounts(wallet_id)
        .await
        .is_empty());
    coordinator
        .register_wallet(
            wallet_id,
            BTreeMap::from([(0u32, views(0)), (tip, views(tip))]),
            WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence)),
        )
        .await
        .expect("register with a tip account");
    let kept = BTreeSet::from([tip]);
    assert_eq!(coordinator.kept_identity_accounts(wallet_id).await, kept);

    coordinator
        .clear(&WipeCountingPersistence::default())
        .await
        .expect("clear");
    assert_eq!(coordinator.kept_identity_accounts(wallet_id).await, kept);
    let reopened = || {
        FileBackedShieldedStore::open_file_view(coordinator.db_path(), 100)
            .expect("reopen the store")
            .kept_identity_accounts()
            .clone()
    };
    assert_eq!(
        reopened(),
        BTreeMap::from([(wallet_id, kept)]),
        "the next process reads them from the store"
    );

    coordinator.unregister_wallet(wallet_id).await;
    assert!(coordinator
        .kept_identity_accounts(wallet_id)
        .await
        .is_empty());
    assert!(reopened().is_empty(), "a removed wallet's are dropped");

    let _ = std::fs::remove_dir_all(&dir);
}

/// A bind dropped while its registration waited for the account registry
/// leaves the wallet unbound: a payment is admitted only for a wallet
/// whose accounts a sync pass reads, and those were never installed.
#[tokio::test]
async fn should_leave_a_wallet_unbound_when_its_registration_is_dropped_midway() {
    let dir = temp_dir("register_dropped");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    coordinator
        .clear(&WipeCountingPersistence::default())
        .await
        .expect("clear");
    assert!(!coordinator.is_wallet_registered(wallet_id).await);

    let views = OrchardKeySet::from_seed(&[0u8; 64], dashcore::Network::Testnet, 0)
        .expect("derive keys")
        .viewing_keys();
    let persister = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));
    {
        // A sync pass reads the registry: the registration waits for it.
        let pass = coordinator.accounts.read().await;
        let mut registration = std::pin::pin!(coordinator.register_wallet(
            wallet_id,
            BTreeMap::from([(0u32, views)]),
            persister,
        ));
        assert!(
            futures::poll!(registration.as_mut()).is_pending(),
            "the registration waits for the account registry"
        );
        drop(pass);
    }

    assert!(coordinator.registered_subwallets().await.is_empty());
    assert!(
        !coordinator.is_wallet_registered(wallet_id).await,
        "no payment is admitted for a wallet whose accounts were never installed"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Clear must wait for an in-flight install transaction, purge and
/// host wipe included. The admission is taken before the store reset so
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn clear_waits_for_an_in_flight_install_transaction() {
    let dir = temp_dir("clear_vs_install");
    let coordinator = Arc::new(coordinator_with_one_wallet(&dir).await);
    let wallet_id: WalletId = [0x11; 32];
    let id = SubwalletId::new(wallet_id, 0);
    {
        let mut store = coordinator.store().write().await;
        store
            .save_note(id, &test_note([0xF0; 32], 3, false))
            .unwrap();
    }

    let admission = coordinator.admit().await.unwrap();
    let install = admission.begin_install(wallet_id).await;
    let host = Arc::new(WipeCountingPersistence::default());
    let clearer = {
        let coordinator = Arc::clone(&coordinator);
        let host = Arc::clone(&host);
        tokio::spawn(async move { coordinator.clear(&*host).await })
    };

    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!coordinator.registered_subwallets().await.is_empty());
    assert_eq!(
        coordinator
            .store()
            .read()
            .await
            .get_all_notes(id)
            .unwrap()
            .len(),
        1
    );

    assert_eq!(
        host.wipe_count(),
        0,
        "nor may the host wipe run mid-install"
    );

    drop(install);
    drop(admission);
    clearer.await.unwrap().unwrap();
    assert_eq!(host.wipe_count(), 1);
    assert!(coordinator.registered_subwallets().await.is_empty());
    assert!(coordinator
        .store()
        .read()
        .await
        .get_all_notes(id)
        .unwrap()
        .is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn should_wait_for_an_in_flight_sync_pass_on_clear() {
    let dir = temp_dir("clear_vs_sync");
    let coordinator = Arc::new(coordinator_with_one_wallet(&dir).await);

    let pass = coordinator.sync_pass.lock().await;
    let clearer = {
        let coordinator = Arc::clone(&coordinator);
        tokio::spawn(async move { coordinator.clear(&WipeCountingPersistence::default()).await })
    };

    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!coordinator.registered_subwallets().await.is_empty());

    drop(pass);
    clearer.await.unwrap().unwrap();
    assert!(coordinator.registered_subwallets().await.is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn should_recheck_the_cooldown_after_waiting_for_the_pass_in_flight() {
    let dir = temp_dir("cooldown_after_pass");
    let coordinator = Arc::new(coordinator_with_one_wallet(&dir).await);

    let pass = coordinator.sync_pass.lock().await;
    let waiter = {
        let coordinator = Arc::clone(&coordinator);
        tokio::spawn(async move { coordinator.sync(false, &CancellationToken::new()).await })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    *coordinator.last_caught_up_at.lock().unwrap() = Some(Instant::now());
    drop(pass);

    let summary = waiter.await.unwrap();
    assert!(summary.wallet_results.values().all(|outcome| matches!(
        outcome,
        WalletShieldedOutcome::Ok(s) if s.is_cooldown_skip
    )));
    assert!(!summary.wallet_results.is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn wallet_registration_matches_detects_identical_rebind() {
    let dir = temp_dir("reg_match");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];

    let same_views = fixtures::orchard_keys(&[0x42u8; 64], 0).viewing_keys();
    let mut same = BTreeMap::new();
    same.insert(0u32, same_views.clone());
    assert!(
        coordinator
            .wallet_registration_matches(wallet_id, &same)
            .await
    );

    assert!(
        !coordinator
            .wallet_registration_matches([0x99; 32], &same)
            .await
    );

    let extra_views = fixtures::orchard_keys(&[0x42u8; 64], 1).viewing_keys();
    let mut extra = same.clone();
    extra.insert(1u32, extra_views.clone());
    assert!(
        !coordinator
            .wallet_registration_matches(wallet_id, &extra)
            .await
    );

    let mut different_key = BTreeMap::new();
    different_key.insert(0u32, extra_views);
    assert!(
        !coordinator
            .wallet_registration_matches(wallet_id, &different_key)
            .await
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn release_stranded_spends_releases_pruned_and_retains_recorded() {
    let dir = temp_dir("release_paths");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let id = SubwalletId::new([0x11; 32], 0);

    let pruned_nf = [0xAAu8; 32];
    let pruned_anchor = [0xABu8; 32];
    let pruned_act = [0xACu8; 32];
    let live_nf = [0xBAu8; 32];
    let live_anchor = [0xBBu8; 32];
    let live_act = [0xBCu8; 32];
    {
        let mut store = coordinator.store.write().await;
        store.mark_pending(id, &pruned_nf).unwrap();
        store
            .set_pending_spend(id, &pruned_nf, pruned_anchor, pruned_act, Some(10))
            .unwrap();
        store.mark_pending(id, &live_nf).unwrap();
        store
            .set_pending_spend(id, &live_nf, live_anchor, live_act, Some(10))
            .unwrap();
    }

    let snapshot = vec![
        (id, (pruned_nf, pruned_anchor, Some(pruned_act), Some(10))),
        (id, (live_nf, live_anchor, Some(live_act), Some(10))),
    ];
    let recorded: HashSet<[u8; 32]> = [live_anchor].into_iter().collect();

    coordinator
        .release_stranded_spends(
            snapshot,
            PrunedAnchorEvidence {
                recorded: &recorded,
                height: 10,
                scan_covered_height: Some(10),
                heightless: None,
            },
        )
        .await;

    let remaining = coordinator
        .store
        .read()
        .await
        .stale_pending_spends(id)
        .unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].0, live_nf);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_report_no_completion_and_clear_the_cooldown_when_the_scan_stops_at_a_gap() {
    use drive_proof_verifier::types::{ShieldedEncryptedNotes, ShieldedEncryptedNotesQuery};

    let mut sdk = dash_sdk::Sdk::new_mock();
    let count = 2048
        * u32::from(
            sdk.version()
                .drive_abci
                .query
                .shielded_queries
                .max_query_chunks,
        );
    let opaque = |n: u8| {
        let mut cmx = [0u8; 32];
        cmx[0] = n;
        ShieldedEncryptedNote {
            cmx: cmx.to_vec(),
            nullifier: vec![0xAA; 32],
            cv_net: vec![],
            encrypted_note: vec![],
        }
    };
    for chunk in 0..16u64 {
        let notes = match chunk {
            0 => vec![opaque(1), opaque(2)],
            1 => vec![opaque(3)],
            _ => Vec::new(),
        };
        sdk.mock()
            .expect_fetch(
                ShieldedEncryptedNotesQuery {
                    start_index: u64::from(count) * chunk,
                    count,
                },
                Some(ShieldedEncryptedNotes {
                    notes,
                    total_count: u64::from(count) + 1,
                }),
            )
            .await
            .unwrap();
    }
    let dir = temp_dir("gap_pass");
    let coordinator = coordinator_with_one_wallet_on(&dir, sdk).await;
    let id = SubwalletId::new([0x11; 32], 0);
    *coordinator.last_caught_up_at.lock().unwrap() = Some(Instant::now());

    let summary = coordinator.sync(true, &CancellationToken::new()).await;

    assert!(
        summary.wallet_results.is_empty(),
        "a pass that stopped at a gap reports no completion: {summary:?}"
    );
    assert!(coordinator.last_caught_up_at.lock().unwrap().is_none());
    let store = coordinator.store.read().await;
    assert_eq!(store.tree_size().unwrap(), 2);
    assert_eq!(store.last_synced_note_index(id).unwrap(), 0);
    drop(store);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_fail_an_expired_spend_s_row_before_a_waiting_result_can_confirm_it() {
    let dir = temp_dir("expiry_handoff");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let anchor = [0xABu8; 32];
    let row = ShieldedActivityEntry {
        fee: Some(10),
        note_cmxs: vec![[0x7C; 32]],
        spent_nullifiers: vec![[0xA1; 32], [0xA2; 32]],
        ..fixtures::outgoing(
            [0xAC; 32],
            ShieldedActivityKind::IdentityTopUp {
                identity_id: [0x33; 32],
            },
            1_500,
        )
    };
    let notes: Vec<ShieldedNote> = (100u64..)
        .zip(&row.spent_nullifiers)
        .map(|(position, nullifier)| ShieldedNote {
            position,
            cmx: [0x2A; 32],
            nullifier: *nullifier,
            block_height: 5,
            is_spent: false,
            value: 1_000,
            note_data: vec![0u8; 115],
        })
        .collect();
    {
        let mut store = coordinator.store.write().await;
        store.save_activity(id, &row).unwrap();
        for note in &notes {
            store.save_note(id, note).unwrap();
            store.mark_pending(id, &note.nullifier).unwrap();
            store
                .set_pending_spend(id, &note.nullifier, anchor, row.id, Some(10))
                .unwrap();
        }
    }
    let snapshot = notes
        .iter()
        .map(|note| (id, (note.nullifier, anchor, Some(row.id), Some(10))))
        .collect();
    let recorded: HashSet<[u8; 32]> = HashSet::new();
    let entry = Some(row.clone());

    let held = coordinator.store.read().await;
    let mut release = Box::pin(coordinator.release_stranded_spends(
        snapshot,
        PrunedAnchorEvidence {
            recorded: &recorded,
            height: 20,
            scan_covered_height: Some(20),
            heightless: None,
        },
    ));
    assert!(futures::poll!(&mut release).is_pending());
    let mut settlement = Box::pin(settle_affected_state_spend(
        &coordinator.store,
        None,
        wallet_id,
        id,
        &entry,
        &notes,
        "identity top up from shielded pool",
    ));
    assert!(futures::poll!(&mut settlement).is_pending());
    drop(held);
    let ((), settled) = futures::join!(release, settlement);

    assert_matches!(
        settled,
        Err(PlatformWalletError::ShieldedSpendNotExecuted { .. })
    );
    let store = coordinator.store.read().await;
    assert_eq!(
        store
            .get_activity_by_entry_id(id, &row.id)
            .unwrap()
            .unwrap()
            .status,
        ShieldedActivityStatus::Failed
    );
    let stored_notes = store.get_all_notes(id).unwrap();
    for selected in &notes {
        assert!(
            stored_notes
                .iter()
                .any(|note| note.nullifier == selected.nullifier && note.is_spent),
            "the result proves note {} spent",
            hex::encode(selected.nullifier)
        );
    }
    drop(store);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_release_a_stranded_spend_only_once_the_scan_covers_the_anchor_set() {
    use super::super::activity::{ShieldedActivityEntry, ShieldedActivityKind};
    use crate::wallet::shielded::ShieldedNote;
    use drive_proof_verifier::types::{
        NoParamQuery, ShieldedAnchors, ShieldedEncryptedNotes, ShieldedEncryptedNotesQuery,
    };

    const SET_HEIGHT: u64 = 50;
    let mut sdk = dash_sdk::Sdk::new_mock();
    let count = 2048
        * u32::from(
            sdk.version()
                .drive_abci
                .query
                .shielded_queries
                .max_query_chunks,
        );
    for chunk in 0..16 {
        sdk.mock()
            .expect_fetch(
                ShieldedEncryptedNotesQuery {
                    start_index: u64::from(count) * chunk,
                    count,
                },
                Some(ShieldedEncryptedNotes {
                    notes: Vec::new(),
                    total_count: 0,
                }),
            )
            .await
            .unwrap();
    }
    sdk.mock()
        .expect_fetch(NoParamQuery {}, Some(ShieldedAnchors(vec![[0xEE; 32]])))
        .await
        .unwrap();
    sdk.mock()
        .set_response_height_of::<ShieldedAnchors>(SET_HEIGHT)
        .set_response_height_of::<ShieldedEncryptedNotes>(SET_HEIGHT - 1);

    let dir = temp_dir("release_scan_below_set");
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("tree.sqlite");
    let coordinator = NetworkShieldedCoordinator::new(
        Arc::new(sdk.clone()),
        Network::Testnet,
        db_path.clone(),
        fixtures::open_store(&db_path),
    );
    let wallet_id: WalletId = [0x11; 32];
    let views = fixtures::orchard_keys(&[0x42u8; 64], 0).viewing_keys();
    coordinator
        .register_wallet(
            wallet_id,
            BTreeMap::from([(0u32, views)]),
            WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence)),
        )
        .await
        .unwrap();
    let id = SubwalletId::new(wallet_id, 0);
    let spends = [
        ([0x21; 32], [0x22; 32], [0x23; 32], SET_HEIGHT - 5),
        ([0x31; 32], [0x32; 32], [0x33; 32], SET_HEIGHT + 1),
    ];
    {
        let mut store = coordinator.store().write().await;
        for (index, (nullifier, anchor, activity, anchor_height)) in spends.iter().enumerate() {
            let note = ShieldedNote {
                position: index as u64,
                ..fixtures::note([0x40 + index as u8; 32], *nullifier, 1_000, vec![0u8; 115])
            };
            store.save_note(id, &note).unwrap();
            store.mark_pending(id, nullifier).unwrap();
            store
                .set_pending_spend(id, nullifier, *anchor, *activity, Some(*anchor_height))
                .unwrap();
            store
                .arm_redrive(
                    id,
                    PendingRedrive {
                        anchor_height: Some(*anchor_height),
                        ..fixtures::redrive(*activity, *anchor, vec![*nullifier], vec![0xDE, 0xAD])
                    },
                )
                .unwrap();
            store
                .save_activity(
                    id,
                    &ShieldedActivityEntry {
                        spent_nullifiers: vec![*nullifier],
                        ..fixtures::outgoing(*activity, ShieldedActivityKind::Unshield, 900)
                    },
                )
                .unwrap();
        }
    }
    let state = |store: &FileBackedShieldedStore, nullifier: [u8; 32], activity: [u8; 32]| {
        let reserved = !store
            .get_unspent_notes(id)
            .unwrap()
            .iter()
            .any(|note| note.nullifier == nullifier);
        let saved = store
            .pending_redrives(id)
            .unwrap()
            .iter()
            .any(|record| record.activity_id == activity);
        let status = store
            .get_activity_by_entry_id(id, &activity)
            .unwrap()
            .map(|entry| entry.status);
        (reserved, saved, status)
    };
    let held = (true, true, Some(ShieldedActivityStatus::Pending));

    coordinator.sync(true, &CancellationToken::new()).await;
    {
        let store = coordinator.store().read().await;
        for (nullifier, _, activity, _) in &spends {
            assert_eq!(state(&store, *nullifier, *activity), held);
        }
    }

    sdk.mock()
        .set_response_height_of::<ShieldedEncryptedNotes>(SET_HEIGHT);
    coordinator.sync(true, &CancellationToken::new()).await;
    let store = coordinator.store().read().await;
    assert_eq!(
        state(&store, spends[0].0, spends[0].2),
        (false, false, Some(ShieldedActivityStatus::Failed))
    );
    assert_eq!(state(&store, spends[1].0, spends[1].2), held);
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_release_a_heightless_reservation_only_after_a_set_held_its_anchor() {
    let dir = temp_dir("release_heightless");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let id = SubwalletId::new([0x11; 32], 0);
    let nullifier = [0x51; 32];
    let anchor = [0x52; 32];
    let activity = [0x53; 32];
    {
        let mut store = coordinator.store.write().await;
        store.mark_pending(id, &nullifier).unwrap();
        store
            .set_pending_spend(id, &nullifier, anchor, activity, None)
            .unwrap();
        store
            .arm_redrive(
                id,
                fixtures::redrive(activity, anchor, vec![nullifier], vec![0xDE, 0xAD]),
            )
            .unwrap();
    }
    let stale = |coordinator: &NetworkShieldedCoordinator| {
        let store = coordinator.store.clone();
        async move { store.read().await.stale_pending_spends(id).unwrap() }
    };
    let release = |recorded: HashSet<[u8; 32]>, height: u64| {
        let snapshot_store = coordinator.store.clone();
        let coordinator = &coordinator;
        async move {
            let snapshot: Vec<(SubwalletId, StalePendingSpend)> = snapshot_store
                .read()
                .await
                .stale_pending_spends(id)
                .unwrap()
                .into_iter()
                .map(|entry| (id, entry))
                .collect();
            coordinator
                .release_stranded_spends(
                    snapshot,
                    PrunedAnchorEvidence {
                        recorded: &recorded,
                        height,
                        scan_covered_height: Some(height),
                        heightless: None,
                    },
                )
                .await;
        }
    };

    release(HashSet::new(), 10).await;
    assert_eq!(
        stale(&coordinator).await,
        vec![(nullifier, anchor, Some(activity), None)]
    );
    release(HashSet::from([anchor]), 20).await;
    assert_eq!(
        stale(&coordinator).await,
        vec![(nullifier, anchor, Some(activity), Some(20))],
    );
    let reopened = FileBackedShieldedStore::open_file_view(dir.join("tree.sqlite"), 100).unwrap();
    assert_eq!(
        reopened.pending_redrives(id).unwrap()[0].anchor_height,
        Some(20)
    );
    drop(reopened);
    release(HashSet::new(), 30).await;
    assert!(stale(&coordinator).await.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_release_a_reopened_heightless_reservation_only_once_the_pool_reached_its_tree() {
    const TREE: u64 = 4;
    const H: u64 = 10;
    let dir = temp_dir("release_reopened_heightless");
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("tree.sqlite");
    let id = SubwalletId::new([0x11; 32], 0);
    let (nullifier, anchor, activity) = ([0x61; 32], [0x62; 32], [0x63; 32]);
    {
        let mut store = fixtures::open_store(&db_path);
        for leaf in 0..TREE {
            store
                .append_commitment(&[leaf as u8 + 1; 32], true)
                .unwrap();
        }
        store.mark_pending(id, &nullifier).unwrap();
        store
            .arm_redrive(
                id,
                fixtures::redrive(activity, anchor, vec![nullifier], vec![0xDE, 0xAD]),
            )
            .unwrap();
    }
    let coordinator = NetworkShieldedCoordinator::new(
        fixtures::mock_sdk(),
        Network::Testnet,
        db_path.clone(),
        fixtures::open_store(&db_path),
    );
    let stale = || async {
        coordinator
            .store
            .read()
            .await
            .stale_pending_spends(id)
            .unwrap()
    };
    assert_eq!(
        stale().await,
        vec![(nullifier, anchor, Some(activity), None)]
    );
    let recorded = HashSet::new();
    let cases = [
        (
            H - 1,
            H - 1,
            Some((TREE - 1, H - 1)),
            false,
            "a block behind",
        ),
        (H, H, None, false, "no pool count"),
        (
            H,
            H,
            Some((TREE - 1, H)),
            false,
            "the pool short of the tree",
        ),
        (
            H,
            H,
            Some((TREE, H + 1)),
            false,
            "the pool proved above the set",
        ),
        (H, H - 1, Some((TREE, H)), false, "the scan below the set"),
        (H, H, Some((TREE, H - 1)), true, "proven"),
    ];
    for (set_height, covered, pool, released, case) in cases {
        let snapshot: Vec<(SubwalletId, StalePendingSpend)> =
            stale().await.into_iter().map(|entry| (id, entry)).collect();
        let heightless = {
            let store = coordinator.store.read().await;
            let (tree_bound, anchor_floors) =
                heightless_tree_bounds(&*store, &snapshot, &[]).unwrap();
            assert_eq!(tree_bound, TREE);
            pool.map(|(pool_leaves, pool_height)| HeightlessAnchorEvidence {
                tree_bound,
                pool_leaves,
                pool_height,
                anchor_floors,
            })
        };
        coordinator
            .release_stranded_spends(
                snapshot,
                PrunedAnchorEvidence {
                    recorded: &recorded,
                    height: set_height,
                    scan_covered_height: Some(covered),
                    heightless: heightless.as_ref(),
                },
            )
            .await;
        assert_eq!(stale().await.is_empty(), released, "{case}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn should_bound_a_heightless_anchor_s_tree_by_the_notes_spent_on_it() {
    let (anchor, other, dated) = ([0x51; 32], [0x52; 32], [0x53; 32]);
    let wallet_id = [0x11; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let note = |position: u64, nullifier: u8| ShieldedNote {
        position,
        ..fixtures::note([nullifier; 32], [nullifier; 32], 1, vec![])
    };
    let mut store = InMemoryShieldedStore::new();
    for (position, nullifier) in [(3, 0x61), (8, 0x62), (20, 0x63)] {
        store.save_note(id, &note(position, nullifier)).unwrap();
    }
    let stale = vec![
        (id, ([0x61; 32], anchor, None, None)),
        (id, ([0x64; 32], other, None, None)),
        (id, ([0x63; 32], dated, None, Some(5))),
    ];
    let journal = vec![(
        wallet_id,
        PrivatePaymentRecord {
            account_index: 0,
            activity_id: [0x71; 32],
            anchor,
            anchor_height: None,
            commitment: [0x72; 32],
            payment: PrivateContactPayment {
                sender: [1; 32],
                recipient: [2; 32],
                account_reference: 0,
            },
            nullifiers: vec![[0x62; 32], [0x65; 32]],
            entry_hash: None,
            store_position: None,
        },
    )];
    let floors = heightless_anchor_floors(&store, &stale, &journal);
    assert_eq!(floors, BTreeMap::from([(anchor, 9)]));
    let evidence = |pool_leaves| HeightlessAnchorEvidence {
        tree_bound: 6,
        pool_leaves,
        pool_height: 10,
        anchor_floors: floors.clone(),
    };
    assert!(!evidence(8).recorded_by(&anchor, 10));
    assert!(evidence(9).recorded_by(&anchor, 10));
    assert!(!evidence(5).recorded_by(&other, 10));
    assert!(evidence(6).recorded_by(&other, 10));
    assert!(!evidence(9).recorded_by(&anchor, 9));
}

#[tokio::test]
async fn should_skip_network_and_cooldown_when_cancelled_before_scan() {
    let dir = temp_dir("cancel_before_scan");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let cancel = CancellationToken::new();
    cancel.cancel();

    let summary = coordinator.sync(true, &cancel).await;

    assert!(summary.is_empty());
    assert!(coordinator.last_caught_up_at.lock().unwrap().is_none());
    assert_eq!(coordinator.store().read().await.tree_size().unwrap(), 0);

    let _ = std::fs::remove_dir_all(&dir);
}

async fn sdk_with_recorded_anchors(anchors: &[[u8; 32]]) -> dash_sdk::Sdk {
    let mut sdk = dash_sdk::Sdk::new_mock();
    sdk.mock()
        .expect_fetch(
            dash_sdk::query_types::NoParamQuery {},
            Some(dash_sdk::query_types::ShieldedAnchors(anchors.to_vec())),
        )
        .await
        .unwrap();
    sdk
}

#[tokio::test]
async fn should_report_nothing_when_cancelled_inside_cooldown() {
    let dir = temp_dir("cancel_inside_cooldown");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    *coordinator.last_caught_up_at.lock().unwrap() = Some(std::time::Instant::now());
    let cancel = CancellationToken::new();
    cancel.cancel();

    let summary = coordinator.sync(false, &cancel).await;

    assert!(summary.is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_populate_the_spend_cache_from_the_stranded_release_fetch() {
    let dir = temp_dir("release_populates_cache");
    let anchor = [0x5Bu8; 32];
    let coordinator =
        coordinator_with_one_wallet_on(&dir, sdk_with_recorded_anchors(&[anchor]).await).await;
    let id = SubwalletId::new([0x11; 32], 0);
    {
        let mut store = coordinator.store.write().await;
        store.mark_pending(id, &[0xAA; 32]).unwrap();
        store
            .set_pending_spend(id, &[0xAA; 32], [0xAB; 32], [0xAC; 32], Some(0))
            .unwrap();
    }
    let tree_size = coordinator.store.read().await.tree_size().unwrap();
    let subwallets = vec![(id, fixtures::orchard_keys(&[0x42u8; 64], 0).viewing_keys())];
    coordinator.anchor_cache().insert(
        Arc::new([[0xAB; 32]].into_iter().collect()),
        coordinator.anchor_cache().stamp(),
        tree_size,
        100,
    );

    let evidence = coordinator
        .prefetch_stranded_release(&subwallets)
        .await
        .unwrap();

    let recorded = &evidence.recorded;
    assert_eq!(evidence.stale.len(), 1);
    assert!(recorded.contains(&anchor));
    assert!(!recorded.contains(&[0xAB; 32]));
    let cached = coordinator.anchor_cache().get(tree_size).unwrap();
    assert!(*cached.0 == *recorded && cached.1 == evidence.recorded_height);

    coordinator
        .release_stranded_spends(
            evidence.stale,
            PrunedAnchorEvidence {
                recorded,
                height: evidence.recorded_height,
                scan_covered_height: Some(evidence.recorded_height),
                heightless: evidence.heightless.as_ref(),
            },
        )
        .await;
    assert!(coordinator
        .store
        .read()
        .await
        .stale_pending_spends(id)
        .unwrap()
        .is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_invalidate_the_recorded_anchor_cache_on_clear() {
    let dir = temp_dir("clear_anchor_cache");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    coordinator.anchor_cache().insert(
        Arc::new([[0x5C; 32]].into_iter().collect()),
        coordinator.anchor_cache().stamp(),
        0,
        100,
    );

    coordinator
        .clear(&WipeCountingPersistence::default())
        .await
        .unwrap();

    assert!(coordinator.anchor_cache().get(0).is_none());
    let _ = std::fs::remove_dir_all(&dir);
}
