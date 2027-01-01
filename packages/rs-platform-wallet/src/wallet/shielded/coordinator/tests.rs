use super::*;
use crate::test_support::{prelude::*, RecordingPersister};

use crate::wallet::shielded::{
    activity::{
        compute_activity_id, ShieldedActivityEntry, ShieldedActivityKind, ShieldedDirection,
    },
    dispatch::tests::RecordingHook,
    note_selection::compute_token_purchase_from_pool_fee,
    operations::{
        record_activity_status_by_id, record_charged_fee, record_pending_private_document_create,
        record_pending_token_purchase, settle_affected_state_spend, settle_shield_row,
        shielded_actions, PrivateDocumentPurpose,
    },
    prover::CachedOrchardProver,
    store::{InMemoryShieldedStore, PendingRedrive, PrivateContactPayment, ShieldedNote, TipStage},
    sync::sync_notes_from_stream,
    tip_payment::ShieldedTipSource,
    tip_recipients::payer_key,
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
        archive_fee::private_document_create_fee,
        builder::pricing::PoolSpend,
        builder::{
            build_private_document_create_from_shielded_pool_transition,
            build_token_purchase_from_shielded_pool_transition, ShieldedFeePayer, SpendableNote,
        },
        SerializedAction,
    },
    state_transition::{
        shield_from_identity_transition::v0::ShieldFromIdentityTransitionV0,
        shielded_transfer_transition::v0::ShieldedTransferTransitionV0,
        split_form::StateTransitionForm,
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
        .derive_activity_into_changeset(
            &[(id, keys)],
            &BTreeMap::new(),
            &BTreeMap::new(),
            &mut ShieldedChangeSet::default(),
        )
        .await;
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
            let mut note = test_note([position as u8 + 1; 32], position as u64, false);
            note.cmx = cmx;
            store.save_note(id, &note).unwrap();
        }
    }
    let mut changeset = ShieldedChangeSet::default();
    coordinator
        .derive_activity_into_changeset(
            &subwallets,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &mut changeset,
        )
        .await;
    {
        let mut store = coordinator.store().write().await;
        assert_eq!(store.pending_redrives(id).unwrap(), vec![guard.clone()]);
        let entries = store.get_activity(id, 0, usize::MAX).unwrap();
        assert_eq!(entries.len(), 2);
        for cmx in [unrelated, cmxs[0]] {
            let receipt_id = compute_activity_id(&[cmx]);
            assert_ne!(receipt_id, guard.activity_id);
            assert!(entries.iter().any(|entry| entry.id == receipt_id));
        }
        let mut note = test_note([3; 32], 2, false);
        note.cmx = cmxs[1];
        store.save_note(id, &note).unwrap();
    }
    for _ in 0..2 {
        coordinator
            .derive_activity_into_changeset(
                &subwallets,
                &BTreeMap::new(),
                &BTreeMap::new(),
                &mut changeset,
            )
            .await;
        let store = coordinator.store().read().await;
        assert!(store.pending_redrives(id).unwrap().is_empty());
        let entries = store.get_activity(id, 0, usize::MAX).unwrap();
        assert_eq!(entries.len(), 3);
        for cmx in [unrelated, cmxs[0], cmxs[1]] {
            assert!(entries
                .iter()
                .any(|entry| entry.id == compute_activity_id(&[cmx])));
        }
    }
    let path = coordinator.db_path.clone();
    drop(coordinator);
    let reopened = fixtures::open_store(&path);
    assert!(reopened.pending_redrives(id).unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_save_a_dated_receipt_when_retiring_an_identity_debit_guard_fails() {
    let dir = temp_dir("guard_clear_fails");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let id = SubwalletId::new([0x11; 32], 0);
    let keys = coordinator.accounts.read().await[&id].clone();
    let (guard, cmxs) = identity_guard(&keys);
    let receipt = encrypted_identity_action(&keys).cmx;
    let subwallets = vec![(id, keys)];
    // The identity-funded shield's live row, still Pending.
    let live = ShieldedActivityEntry {
        id: guard.activity_id,
        kind: ShieldedActivityKind::ShieldFromIdentity {
            identity_id: [0x42; 32],
        },
        direction: ShieldedDirection::In,
        amount: 2_000,
        fee: None,
        counterparty: None,
        memo: None,
        block_height: None,
        status: ShieldedActivityStatus::Pending,
        created_at_ms: 1,
        min_note_position: None,
        note_cmxs: cmxs.clone(),
        spent_nullifiers: Vec::new(),
    };
    {
        let mut store = coordinator.store().write().await;
        store.arm_redrive(id, guard.clone()).unwrap();
        store.save_activity(id, &live).unwrap();
        for (position, cmx) in [cmxs[0], cmxs[1], receipt].into_iter().enumerate() {
            // Nullifiers other than the zero rho of `test_note`'s data,
            // so no note reads as the change of another.
            let mut note = test_note([position as u8 + 1; 32], position as u64, false);
            note.cmx = cmx;
            store.save_note(id, &note).unwrap();
        }
    }
    let seen: BTreeMap<SubwalletId, Vec<FirstSeen>> = [(
        id,
        vec![FirstSeen {
            from_position: 0,
            at_ms: 1_234,
        }],
    )]
    .into();
    let db = rusqlite::Connection::open(&coordinator.db_path).unwrap();
    db.execute_batch(
        "CREATE TRIGGER reject_guard_clear BEFORE DELETE ON shielded_pending_spends \
         BEGIN SELECT RAISE(FAIL, 'injected delete failure'); END;",
    )
    .unwrap();

    // The guard's outputs are all observed but its clear fails: the
    // receipt still gets its dated row in this pass's changeset.
    let mut changeset = ShieldedChangeSet::default();
    let saved = coordinator
        .derive_activity_into_changeset(&subwallets, &seen, &BTreeMap::new(), &mut changeset)
        .await;
    // The debit's own row waits, so the subwallet is not done yet.
    assert!(!saved.contains(&id));
    let row = coordinator
        .store()
        .read()
        .await
        .get_activity_by_entry_id(id, &compute_activity_id(&[receipt]))
        .unwrap()
        .expect("the receipt's row");
    assert_eq!(row.created_at_ms, 1_234);
    assert!(changeset.activity_entries[&id]
        .iter()
        .any(|entry| entry.id == row.id));
    assert_eq!(
        coordinator
            .store()
            .read()
            .await
            .pending_redrives(id)
            .unwrap(),
        vec![guard.clone()]
    );
    // The debit's row waits for its guard to be retired.
    assert_eq!(
        row_status(&coordinator, id, &guard.activity_id).await,
        ShieldedActivityStatus::Pending
    );

    // The next pass retires the guard, then confirms the row.
    db.execute_batch("DROP TRIGGER reject_guard_clear").unwrap();
    coordinator
        .derive_activity_into_changeset(&subwallets, &seen, &BTreeMap::new(), &mut changeset)
        .await;
    assert!(coordinator
        .store()
        .read()
        .await
        .pending_redrives(id)
        .unwrap()
        .is_empty());
    assert_eq!(
        row_status(&coordinator, id, &guard.activity_id).await,
        ShieldedActivityStatus::Confirmed
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_hold_back_a_lost_identity_debits_outputs_until_its_guard_is_retired() {
    let dir = temp_dir("guard_clear_fails_lost_row");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let id = SubwalletId::new([0x11; 32], 0);
    let keys = coordinator.accounts.read().await[&id].clone();
    let (guard, cmxs) = identity_guard(&keys);
    let receipt = encrypted_identity_action(&keys).cmx;
    let subwallets = vec![(id, keys)];
    {
        let mut store = coordinator.store().write().await;
        // The host lost the debit's live row.
        store.arm_redrive(id, guard.clone()).unwrap();
        for (position, cmx) in [cmxs[0], cmxs[1], receipt].into_iter().enumerate() {
            let mut note = test_note([position as u8 + 1; 32], position as u64, false);
            note.cmx = cmx;
            store.save_note(id, &note).unwrap();
        }
    }
    let seen: BTreeMap<SubwalletId, Vec<FirstSeen>> = [(
        id,
        vec![FirstSeen {
            from_position: 0,
            at_ms: 1_234,
        }],
    )]
    .into();
    let db = rusqlite::Connection::open(&coordinator.db_path).unwrap();
    db.execute_batch(
        "CREATE TRIGGER reject_guard_clear BEFORE DELETE ON shielded_pending_spends \
         BEGIN SELECT RAISE(FAIL, 'injected delete failure'); END;",
    )
    .unwrap();
    let rows_holding = |rows: &[ShieldedActivityEntry], cmx: [u8; 32]| {
        rows.iter()
            .filter(|row| row.note_cmxs.contains(&cmx))
            .count()
    };

    let mut changeset = ShieldedChangeSet::default();
    coordinator
        .derive_activity_into_changeset(&subwallets, &seen, &BTreeMap::new(), &mut changeset)
        .await;
    let rows = coordinator
        .store()
        .read()
        .await
        .get_activity(id, 0, usize::MAX)
        .unwrap();
    assert_eq!(rows_holding(&rows, cmxs[0]), 0, "{rows:?}");
    assert_eq!(rows_holding(&rows, cmxs[1]), 0, "{rows:?}");
    assert_eq!(rows_holding(&rows, receipt), 1, "{rows:?}");

    db.execute_batch("DROP TRIGGER reject_guard_clear").unwrap();
    coordinator
        .derive_activity_into_changeset(&subwallets, &seen, &BTreeMap::new(), &mut changeset)
        .await;
    assert!(coordinator
        .store()
        .read()
        .await
        .pending_redrives(id)
        .unwrap()
        .is_empty());
    let rows = coordinator
        .store()
        .read()
        .await
        .get_activity(id, 0, usize::MAX)
        .unwrap();
    assert_eq!(rows_holding(&rows, cmxs[0]), 1, "{rows:?}");
    assert_eq!(rows_holding(&rows, cmxs[1]), 1, "{rows:?}");
    assert!(
        rows.iter().all(|row| row.created_at_ms == 1_234),
        "dated by the sighting kept while they waited: {rows:?}"
    );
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
        .derive_activity_into_changeset(
            &[(id, keys)],
            &BTreeMap::new(),
            &BTreeMap::new(),
            &mut ShieldedChangeSet::default(),
        )
        .await;
    assert_eq!(
        row_status(&coordinator, id, &row.id).await,
        ShieldedActivityStatus::Confirmed
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A tip whose record went when a restore brought its note back spent is
/// undecided. The scan finding its own change proves it executed, so it is
/// confirmed, also when its row reads confirmed already; a tip staged after it
/// is another payment and stays as it is.
#[tokio::test]
async fn should_confirm_an_undecided_tip_whose_own_change_the_scan_found() {
    for (case, row_confirmed) in [("pending_row", false), ("confirmed_row", true)] {
        let dir = temp_dir(&format!("undecided_tip_{case}"));
        let (coordinator, id, keys, row) = coordinator_with_pending_purchase(&dir).await;
        let payer = payer_key(ShieldedTipSource::Account(0));
        let stage = |byte: u8| TipStage {
            payer: payer.clone(),
            label: "a11ce".to_string(),
            recipient: ([byte; 32], [byte; 43]),
        };
        let (paid, later) = (stage(5), stage(6));
        {
            let mut store = coordinator.store().write().await;
            if row_confirmed {
                let mut confirmed = row.clone();
                confirmed.status = ShieldedActivityStatus::Confirmed;
                confirmed.block_height = Some(7);
                store.save_activity(id, &confirmed).unwrap();
            }
            let record = fixtures::redrive(row.id, [0x52; 32], vec![PURCHASE_INPUT_NF], vec![1]);
            store.arm_tip_redrive(id, record, &paid).unwrap();
            store.mark_spent(id, &PURCHASE_INPUT_NF).unwrap();
            assert_eq!(
                store
                    .staged_tip_recipients(id.wallet_id, &payer, "a11ce")
                    .unwrap(),
                vec![(paid.recipient, false)],
                "{case}: a note seen spent decides nothing"
            );
            let record = fixtures::redrive([0xE1; 32], [0x52; 32], vec![[0xE2; 32]], vec![1]);
            store.arm_tip_redrive(id, record, &later).unwrap();
        }
        let derive = || async {
            coordinator
                .derive_activity_into_changeset(
                    &[(id, keys.clone())],
                    &BTreeMap::new(),
                    &BTreeMap::new(),
                    &mut ShieldedChangeSet::default(),
                )
                .await
        };

        derive().await;
        assert_eq!(
            coordinator
                .store()
                .read()
                .await
                .confirmed_tip_recipient(id.wallet_id, &payer, "a11ce")
                .unwrap(),
            None,
            "{case}: no output of its own seen yet"
        );

        let mut change = test_note([0xC2; 32], 1, false);
        change.cmx = PURCHASE_CHANGE_CMX;
        change.value = 0;
        coordinator
            .store()
            .write()
            .await
            .save_note(id, &change)
            .unwrap();
        derive().await;
        let store = coordinator.store().read().await;
        assert_eq!(
            store
                .confirmed_tip_recipient(id.wallet_id, &payer, "a11ce")
                .unwrap(),
            Some(paid.recipient),
            "{case}"
        );
        assert_eq!(
            store
                .staged_tip_recipients(id.wallet_id, &payer, "a11ce")
                .unwrap(),
            vec![(later.recipient, true)],
            "{case}: the later tip is still in flight"
        );
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// A tip whose recipient cannot be confirmed holds back only its own row: a payment found later in
/// the same pass is still confirmed, the subwallet is not reported saved, and the next pass
/// confirms the tip.
#[tokio::test]
async fn should_hold_back_only_an_undecided_tip_whose_recipient_cannot_be_confirmed() {
    let dir = temp_dir("undecided_tip_refused");
    let (coordinator, id, keys, row) = coordinator_with_pending_purchase(&dir).await;
    let payer = payer_key(ShieldedTipSource::Account(0));
    let paid = TipStage {
        payer: payer.clone(),
        label: "a11ce".to_string(),
        recipient: ([5; 32], [5; 43]),
    };
    let later = pending_purchase_row([0xA5; 32], [0xC5; 32]);
    {
        let mut store = coordinator.store().write().await;
        let record = fixtures::redrive(row.id, [0x52; 32], vec![PURCHASE_INPUT_NF], vec![1]);
        store.arm_tip_redrive(id, record, &paid).unwrap();
        store.mark_spent(id, &PURCHASE_INPUT_NF).unwrap();
        store.save_activity(id, &later).unwrap();
        for (nullifier, cmx, height) in [
            ([0xC2; 32], PURCHASE_CHANGE_CMX, 100),
            ([0xC6; 32], later.note_cmxs[0], 200),
        ] {
            let mut change = test_note(nullifier, height, false);
            change.cmx = cmx;
            change.block_height = height;
            store.save_note(id, &change).unwrap();
        }
    }
    let db = rusqlite::Connection::open(dir.join("tree.sqlite")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER refuse_confirm BEFORE INSERT ON shielded_tip_recipients \
         BEGIN SELECT RAISE(ABORT, 'confirm refused'); END",
    )
    .unwrap();
    let subwallets = [(id, keys)];
    let derive = || async {
        coordinator
            .derive_activity_into_changeset(
                &subwallets,
                &BTreeMap::new(),
                &BTreeMap::new(),
                &mut ShieldedChangeSet::default(),
            )
            .await
    };

    assert!(derive().await.is_empty(), "the tip is retried next pass");
    assert_eq!(
        row_status(&coordinator, id, &row.id).await,
        ShieldedActivityStatus::Pending
    );
    assert_eq!(
        row_status(&coordinator, id, &later.id).await,
        ShieldedActivityStatus::Confirmed
    );
    let confirmed = || async {
        coordinator
            .store()
            .read()
            .await
            .confirmed_tip_recipient(id.wallet_id, &payer, "a11ce")
            .unwrap()
    };
    assert_eq!(confirmed().await, None);

    db.execute_batch("DROP TRIGGER refuse_confirm").unwrap();
    assert!(derive().await.contains(&id));
    assert_eq!(confirmed().await, Some(paid.recipient));
    assert_eq!(
        row_status(&coordinator, id, &row.id).await,
        ShieldedActivityStatus::Confirmed
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_hold_back_a_stored_row_holding_an_unretired_debits_output() {
    let dir = temp_dir("guard_clear_fails_stored_row");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let id = SubwalletId::new([0x11; 32], 0);
    let keys = coordinator.accounts.read().await[&id].clone();
    let (guard, cmxs) = identity_guard(&keys);
    let subwallets = vec![(id, keys)];
    // A Pending row under another id than the debit's holds one of its
    // outputs: the scan's cluster confirms it.
    let other = ShieldedActivityEntry {
        id: [0x77; 32],
        kind: ShieldedActivityKind::ShieldFromIdentity {
            identity_id: [0x42; 32],
        },
        direction: ShieldedDirection::In,
        amount: 1_000,
        fee: None,
        counterparty: None,
        memo: None,
        block_height: None,
        status: ShieldedActivityStatus::Pending,
        created_at_ms: 1,
        min_note_position: None,
        note_cmxs: vec![cmxs[0]],
        spent_nullifiers: Vec::new(),
    };
    {
        let mut store = coordinator.store().write().await;
        store.arm_redrive(id, guard.clone()).unwrap();
        store.save_activity(id, &other).unwrap();
        for (position, cmx) in cmxs.iter().enumerate() {
            let mut note = test_note([position as u8 + 1; 32], position as u64, false);
            note.cmx = *cmx;
            store.save_note(id, &note).unwrap();
        }
    }
    let db = rusqlite::Connection::open(&coordinator.db_path).unwrap();
    db.execute_batch(
        "CREATE TRIGGER reject_guard_clear BEFORE DELETE ON shielded_pending_spends \
         BEGIN SELECT RAISE(FAIL, 'injected delete failure'); END;",
    )
    .unwrap();

    // The debit's guard is not retired: the row holding its output is
    // neither confirmed nor sent to the host, and the subwallet waits.
    let mut changeset = ShieldedChangeSet::default();
    let saved = coordinator
        .derive_activity_into_changeset(
            &subwallets,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &mut changeset,
        )
        .await;
    assert!(!saved.contains(&id));
    assert_eq!(
        row_status(&coordinator, id, &other.id).await,
        ShieldedActivityStatus::Pending
    );
    assert!(changeset
        .activity_entries
        .get(&id)
        .is_none_or(|entries| entries.iter().all(|entry| entry.id != other.id)));

    // Once the guard is retired, the next pass confirms it.
    db.execute_batch("DROP TRIGGER reject_guard_clear").unwrap();
    coordinator
        .derive_activity_into_changeset(
            &subwallets,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &mut changeset,
        )
        .await;
    assert_eq!(
        row_status(&coordinator, id, &other.id).await,
        ShieldedActivityStatus::Confirmed
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_derive_again_when_a_live_row_changes_ownership_before_the_write() {
    use super::super::activity::FirstSeen;
    use super::super::store::ShieldedOutgoingNote;

    let dir = temp_dir("ownership_changed_before_write");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let id = SubwalletId::new([0x11; 32], 0);
    let keys = coordinator.accounts.read().await[&id].clone();
    let subwallets = vec![(id, keys)];
    let row = |tag: u8, cmx: [u8; 32]| ShieldedActivityEntry {
        id: [tag; 32],
        kind: ShieldedActivityKind::ShieldFromIdentity {
            identity_id: [0x42; 32],
        },
        direction: ShieldedDirection::In,
        amount: 1_000,
        fee: None,
        counterparty: None,
        memo: None,
        block_height: None,
        status: ShieldedActivityStatus::Pending,
        created_at_ms: 1,
        min_note_position: None,
        note_cmxs: vec![cmx],
        spent_nullifiers: Vec::new(),
    };
    // One batch after a completed scan: a note a stored row owns, a payment
    // no row owns, and an outgoing note no row owns yet, which makes the
    // payment look like part of an unrecorded operation.
    let owned_cmx = [0xA0; 32];
    let payment_cmx = [0xA1; 32];
    let outgoing_cmx = [0xB0; 32];
    {
        let mut store = coordinator.store().write().await;
        store.save_activity(id, &row(0x70, owned_cmx)).unwrap();
        let mut owned = test_note([0x01; 32], 0, false);
        owned.cmx = owned_cmx;
        store.save_note(id, &owned).unwrap();
        let mut payment = test_note([0x02; 32], 1, false);
        payment.cmx = payment_cmx;
        payment.value = 500;
        store.save_note(id, &payment).unwrap();
        store
            .record_outgoing_note(
                id,
                &ShieldedOutgoingNote {
                    cmx: outgoing_cmx,
                    recipient: vec![0x09; 43],
                    value: 300,
                    memo: Vec::new(),
                    block_height: 100,
                },
            )
            .unwrap();
    }
    // A live recorder saves the outgoing note's row after the derivation
    // read the store and before it writes.
    *coordinator.before_derivation_write.lock().unwrap() = Some(Box::new(move |store| {
        store.save_activity(id, &row(0x71, outgoing_cmx)).unwrap();
    }));
    let first_seen = BTreeMap::from([(
        id,
        vec![FirstSeen {
            from_position: 0,
            at_ms: 5_000,
        }],
    )]);

    let mut changeset = ShieldedChangeSet::default();
    let saved = coordinator
        .derive_activity_into_changeset(&subwallets, &first_seen, &BTreeMap::new(), &mut changeset)
        .await;

    // The payment is no longer next to an unowned note: it gets its dated
    // row in this pass, and only then are its sightings done with.
    assert!(saved.contains(&id));
    let rows = coordinator
        .store()
        .read()
        .await
        .get_activity(id, 0, usize::MAX)
        .unwrap();
    let payment = rows
        .iter()
        .find(|entry| entry.note_cmxs == vec![payment_cmx])
        .unwrap_or_else(|| panic!("no row for the payment in {rows:?}"));
    assert_eq!(payment.kind, ShieldedActivityKind::Received);
    assert_eq!(payment.created_at_ms, 5_000);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_not_report_a_subwallet_saved_when_retiring_a_confirmed_entrys_redrive_fails() {
    let dir = temp_dir("confirmed_redrive_clear_fails");
    let (coordinator, id, keys, row) = coordinator_with_pending_purchase(&dir).await;
    {
        let mut store = coordinator.store().write().await;
        store.mark_spent(id, &PURCHASE_INPUT_NF).unwrap();
        let mut change = test_note([0xC2; 32], 1, false);
        change.cmx = PURCHASE_CHANGE_CMX;
        change.value = 0;
        store.save_note(id, &change).unwrap();
        store
            .arm_redrive(
                id,
                fixtures::redrive(row.id, [1; 32], vec![[0xB1; 32]], vec![1]),
            )
            .unwrap();
    }
    let db = rusqlite::Connection::open(&coordinator.db_path).unwrap();
    db.execute_batch(
        "CREATE TRIGGER reject_redrive_clear BEFORE DELETE ON shielded_pending_spends \
         BEGIN SELECT RAISE(FAIL, 'injected delete failure'); END;",
    )
    .unwrap();

    let saved = coordinator
        .derive_activity_into_changeset(
            &[(id, keys)],
            &BTreeMap::new(),
            &BTreeMap::new(),
            &mut ShieldedChangeSet::default(),
        )
        .await;
    // The confirmation waits for a later pass, so the subwallet is not
    // done and keeps its sightings.
    assert!(!saved.contains(&id));
    assert_eq!(
        row_status(&coordinator, id, &row.id).await,
        ShieldedActivityStatus::Pending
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
        .derive_activity_into_changeset(
            &subwallets,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &mut ShieldedChangeSet::default(),
        )
        .await;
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
        .derive_activity_into_changeset(
            &subwallets,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &mut ShieldedChangeSet::default(),
        )
        .await;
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
    let flat = compute_token_purchase_from_pool_fee(2, platform_version).unwrap();
    let fee = PoolSpend::Purchase {
        actions: 2,
        position: 0,
        count: 10,
        price,
    }
    .quote(
        2,
        flat,
        price.into(),
        StateTransitionForm::Legacy,
        platform_version,
    )
    .unwrap()
    .fee;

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
        id,
        &views,
        token_id,
        price,
        fee_used,
        &transition,
        std::slice::from_ref(&input_row),
    )
    .await
    .unwrap()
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
        .derive_activity_into_changeset(
            &[(id, views)],
            &BTreeMap::new(),
            &BTreeMap::new(),
            &mut ShieldedChangeSet::default(),
        )
        .await;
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
    let fee =
        private_document_create_fee(2, "note", 1, entry.len() as u32, platform_version).unwrap();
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
        id,
        &views,
        data_contract_id,
        PrivateDocumentPurpose::Entry,
        fee_used,
        &transition,
        std::slice::from_ref(&input_row),
    )
    .await
    .unwrap()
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
    .unwrap()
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
        .derive_activity_into_changeset(
            &[(id, views)],
            &BTreeMap::new(),
            &BTreeMap::new(),
            &mut ShieldedChangeSet::default(),
        )
        .await;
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
    coordinator_with_one_wallet_on(dir, dash_sdk::Sdk::new_mock()).await
}

async fn coordinator_with_one_wallet_on(
    dir: &std::path::Path,
    sdk: dash_sdk::Sdk,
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
    let persister = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));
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
                    &coordinator.epoch_watch(),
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
                &coordinator.epoch_watch(),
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
            &coordinator.epoch_watch(),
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
            &coordinator.epoch_watch(),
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
            &coordinator.epoch_watch(),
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
            &coordinator.epoch_watch(),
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
            &coordinator.epoch_watch(),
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
        .release_orphaned_token_reservations(
            &coordinator.epoch_watch(),
            &subwallets,
            &BTreeSet::new(),
            Some(101),
        )
        .await;
    coordinator
        .release_orphaned_token_reservations(
            &coordinator.epoch_watch(),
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
            &coordinator.epoch_watch(),
            &subwallets,
            &BTreeSet::from([token.token_id]),
            Some(100),
        )
        .await;
    assert_eq!(reserved().await, 0);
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

/// A wallet scanned up to `position` over a tree of `position` leaves, holding one spent and one
/// unspent note and an unresolved spend, whose host is `recorder`.
async fn scanned_wallet(
    coordinator: &NetworkShieldedCoordinator,
    wallet_id: WalletId,
    position: u8,
    recorder: &Arc<RecordingPersistence>,
) -> (SubwalletId, PendingRedrive) {
    let views = fixtures::orchard_keys(&[wallet_id[0]; 64], 0).viewing_keys();
    coordinator
        .register_wallet(
            wallet_id,
            BTreeMap::from([(0, views)]),
            WalletPersister::new(wallet_id, recorder.clone()),
        )
        .await
        .unwrap();
    let id = SubwalletId::new(wallet_id, 0);
    let unresolved = fixtures::redrive([wallet_id[0]; 32], [0x32; 32], vec![], vec![0x33; 64]);
    let mut store = coordinator.store().write().await;
    for leaf in store.tree_size().unwrap()..u64::from(position) {
        store
            .append_commitment(&[leaf as u8 + 1; 32], true)
            .unwrap();
    }
    store.checkpoint_tree(u32::from(position)).unwrap();
    store
        .save_note(id, &test_note([wallet_id[0]; 32], 0, false))
        .unwrap();
    store
        .save_note(id, &test_note([wallet_id[0] + 1; 32], 1, false))
        .unwrap();
    store.mark_spent(id, &[wallet_id[0] + 1; 32]).unwrap();
    store.arm_redrive(id, unresolved.clone()).unwrap();
    store
        .set_last_synced_note_index(id, u64::from(position))
        .unwrap();
    (id, unresolved)
}

#[tokio::test]
async fn should_restart_the_scan_of_every_wallet_and_delete_nothing() {
    let dir = temp_dir("restart_scan");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let hosts = [
        Arc::new(RecordingPersistence::default()),
        Arc::new(RecordingPersistence::default()),
    ];
    let wallets = [
        scanned_wallet(&coordinator, [0x11; 32], 8, &hosts[0]).await,
        scanned_wallet(&coordinator, [0x22; 32], 8, &hosts[1]).await,
    ];
    coordinator.mark_hydrated([0x11; 32], true).await;
    coordinator.anchor_cache().insert(
        Arc::new([[0x5C; 32]].into_iter().collect()),
        coordinator.anchor_cache().stamp(),
        0,
        100,
    );
    *coordinator.last_caught_up_at.lock().unwrap() = Some(Instant::now());
    let registered = coordinator.registered_subwallets().await;

    coordinator.restart_scan().await.unwrap();

    {
        let store = coordinator.store().read().await;
        assert_eq!(store.tree_size().unwrap(), 0);
        for ((id, unresolved), host) in wallets.iter().zip(&hosts) {
            assert_eq!(store.last_synced_note_index(*id).unwrap(), 0);
            assert_eq!(store.get_all_notes(*id).unwrap().len(), 2);
            assert_eq!(store.get_unspent_notes(*id).unwrap().len(), 1);
            assert_eq!(
                store.pending_redrives(*id).unwrap(),
                vec![unresolved.clone()]
            );
            let rounds = host.0.lock().unwrap();
            assert_eq!(rounds.len(), 1);
            assert_eq!(rounds[0].synced_indices, BTreeMap::from([(*id, 0)]));
        }
    }
    assert_eq!(coordinator.registered_subwallets().await, registered);
    assert!(coordinator.is_hydrated([0x11; 32]).await);
    assert!(coordinator.anchor_cache().get(0).is_none());
    assert!(coordinator.last_caught_up_at.lock().unwrap().is_none());

    let reopened = FileBackedShieldedStore::open_file_view(dir.join("tree.sqlite"), 100).unwrap();
    assert_eq!(reopened.tree_size().unwrap(), 0);
    drop(reopened);
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[tokio::test]
async fn should_rewind_the_positions_when_the_tree_cannot_be_emptied() {
    let dir = temp_dir("restart_scan_tree_error");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let host = Arc::new(RecordingPersistence::default());
    let (id, unresolved) = scanned_wallet(&coordinator, [0x11; 32], 8, &host).await;
    // Break the tree reset's reopen.
    std::fs::remove_dir_all(&dir).unwrap();

    assert!(coordinator.restart_scan().await.is_err());

    let store = coordinator.store().read().await;
    assert_eq!(store.last_synced_note_index(id).unwrap(), 0);
    assert_eq!(store.get_all_notes(id).unwrap().len(), 2);
    assert_eq!(store.pending_redrives(id).unwrap(), vec![unresolved]);
}

#[tokio::test]
async fn should_hand_the_host_the_position_again_when_a_restart_is_repeated() {
    let dir = temp_dir("restart_scan_repeated");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let host = Arc::new(RecordingPersistence::default());
    let (id, _) = scanned_wallet(&coordinator, [0x11; 32], 8, &host).await;

    coordinator.restart_scan().await.unwrap();
    coordinator.restart_scan().await.unwrap();

    let rounds = host.0.lock().unwrap();
    assert_eq!(rounds.len(), 2);
    assert_eq!(rounds[1].synced_indices, BTreeMap::from([(id, 0)]));
    drop(rounds);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_change_nothing_but_stay_due_when_a_host_refuses_the_first_position() {
    let dir = temp_dir("restart_scan_host_refuses");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let recorder = Arc::new(RecordingPersistence::default());
    let (id, _) = scanned_wallet(&coordinator, [0x11; 32], 8, &recorder).await;
    let refusing = Arc::new(RecordingPersister::new());
    let views = coordinator.accounts.read().await[&id].clone();
    coordinator
        .register_wallet(
            id.wallet_id,
            BTreeMap::from([(0, views)]),
            WalletPersister::new(id.wallet_id, refusing.clone()),
        )
        .await
        .unwrap();
    refusing.refuse_stores(Some(PersistenceErrorKind::Transient));

    assert_matches!(
        coordinator.restart_scan().await,
        Err(PlatformWalletError::PersisterStore(_))
    );
    {
        let store = coordinator.store().read().await;
        assert_eq!(store.tree_size().unwrap(), 8);
        assert_eq!(store.last_synced_note_index(id).unwrap(), 8);
        assert!(store.is_restart_due().unwrap());
    }

    refusing.refuse_stores(None);
    coordinator.restart_scan().await.unwrap();
    {
        let store = coordinator.store().read().await;
        assert_eq!(store.tree_size().unwrap(), 0);
        assert!(!store.is_restart_due().unwrap());
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A bind reads the host's rows before it installs them, so a restart can land in between.
#[tokio::test]
async fn should_not_take_a_position_read_before_a_restart_from_the_host() {
    use crate::changeset::{ShieldedSubwalletStartState, ShieldedSyncStartState};

    let dir = temp_dir("restart_scan_stale_position");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let host = Arc::new(RecordingPersistence::default());
    let (id, _) = scanned_wallet(&coordinator, [0x11; 32], 8, &host).await;
    let read_before = ShieldedSyncStartState {
        per_subwallet: BTreeMap::from([(
            id,
            ShieldedSubwalletStartState {
                has_sync_state: true,
                last_synced_index: 8,
                ..Default::default()
            },
        )]),
        ..Default::default()
    };

    coordinator.restart_scan().await.unwrap();
    coordinator
        .restore_for_wallet(id.wallet_id, &read_before)
        .await
        .unwrap();

    let store = coordinator.store().read().await;
    assert_eq!(store.last_synced_note_index(id).unwrap(), 0);
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn should_restart_the_scan_only_after_an_install_in_flight() {
    let dir = temp_dir("restart_scan_vs_install");
    let coordinator = Arc::new(coordinator_with_one_wallet(&dir).await);
    let host = Arc::new(RecordingPersistence::default());
    let (id, _) = scanned_wallet(&coordinator, [0x11; 32], 8, &host).await;

    let install = coordinator.begin_install(id.wallet_id).await;
    let restart = {
        let coordinator = Arc::clone(&coordinator);
        tokio::spawn(async move { coordinator.restart_scan().await })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(coordinator.store().read().await.tree_size().unwrap(), 8);

    drop(install);
    restart.await.unwrap().unwrap();
    assert_eq!(coordinator.store().read().await.tree_size().unwrap(), 0);
    let _ = std::fs::remove_dir_all(&dir);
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
    coordinator.restart_scan().await.unwrap();
    assert!(!watch.still_current(&[]));

    let _ = std::fs::remove_dir_all(&dir);
}

/// Records the shielded part of every changeset queued to it, running
/// `on_store` (if set) as each one arrives.
#[derive(Default)]
struct RecordingPersistence(
    std::sync::Mutex<Vec<ShieldedChangeSet>>,
    std::sync::Mutex<Option<Box<dyn FnMut() + Send>>>,
);

impl PlatformWalletPersistence for RecordingPersistence {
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
            let recorder = Arc::new(RecordingPersistence::default());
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
    let delivered = |recorder: &RecordingPersistence| -> Vec<BTreeMap<SubwalletId, u64>> {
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
    coordinator.restart_scan().await.unwrap();
    let mut found = ShieldedChangeSet::default();
    found.record_note(account(0), test_note([0xE1; 32], 3, false));
    found.record_synced_index(account(0), 4096);
    coordinator.queue_pass_changeset(&epoch, found).await;
    {
        let rounds = same_keys.0.lock().unwrap();
        let round = rounds
            .last()
            .expect("the notes the pass found are delivered");
        assert_eq!(round.notes_saved[&account(0)].len(), 1);
        assert!(
            round.synced_indices.is_empty(),
            "the position is not: the scan starts over"
        );
    }

    let epoch = coordinator.store_epoch.watch();
    coordinator.unregister_wallet(wallet_id).await;
    let purged = rebind(&[0]).await;
    coordinator.restart_scan().await.unwrap();
    queue_pass(epoch, &[0]).await;
    assert!(delivered(&purged).is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_not_queue_a_pass_to_a_wallet_whose_unregister_purge_failed() {
    let dir = temp_dir("fan_out_after_failed_unregister");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let account = SubwalletId::new(wallet_id, 0);
    let epoch = coordinator.store_epoch.watch();

    // The purge fails, so the store state stays; the delivery fence still
    // holds back the pass taken before the unregister, even from a
    // re-registration under the same keys.
    let db = rusqlite::Connection::open(&coordinator.db_path).unwrap();
    db.execute_batch("ALTER TABLE shielded_pending_spends RENAME TO unavailable_pending_spends")
        .unwrap();
    coordinator.unregister_wallet(wallet_id).await;
    db.execute_batch("ALTER TABLE unavailable_pending_spends RENAME TO shielded_pending_spends")
        .unwrap();
    let recorder = Arc::new(RecordingPersistence::default());
    coordinator
        .register_wallet(
            wallet_id,
            BTreeMap::from([(0, fixtures::orchard_keys(&[0x42u8; 64], 0).viewing_keys())]),
            WalletPersister::new(wallet_id, recorder.clone()),
        )
        .await
        .unwrap();
    let mut cs = ShieldedChangeSet::default();
    cs.record_synced_index(account, 4096);
    coordinator.queue_pass_changeset(&epoch, cs).await;
    assert!(recorder.0.lock().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_report_state_removed_only_after_a_removed_bump() {
    let dir = temp_dir("state_removed_generation");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let ours = SubwalletId::new([0x11; 32], 0);
    let sibling = SubwalletId::new([0x11; 32], 1);
    let other_wallet = SubwalletId::new([0x22; 32], 0);
    let epoch = coordinator.store_epoch.watch();
    {
        let mut store = coordinator.store().write().await;
        coordinator.store_epoch.bump_purged(&mut store, [ours]);
        coordinator
            .store_epoch
            .bump_wallet(&mut store, ours.wallet_id);
        coordinator.store_epoch.bump_all(&mut store);
    }
    // The delivery fence trips, a removal was not recorded.
    assert!(!epoch.state_kept(&ours));
    assert!(!epoch.state_removed(&ours));

    {
        let mut store = coordinator.store().write().await;
        coordinator.store_epoch.bump_removed(&mut store, [ours]);
    }
    assert!(epoch.state_removed(&ours));
    assert!(!epoch.state_removed(&sibling));

    let epoch = coordinator.store_epoch.watch();
    {
        let mut store = coordinator.store().write().await;
        coordinator
            .store_epoch
            .bump_removed_wallet(&mut store, ours.wallet_id);
    }
    assert!(epoch.state_removed(&ours));
    assert!(epoch.state_removed(&sibling));
    assert!(!epoch.state_removed(&other_wallet));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_queue_a_pass_to_a_dropped_account_kept_for_its_spend() {
    let dir = temp_dir("fan_out_after_kept_drop");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let views = |account| fixtures::orchard_keys(&[0x42u8; 64], account).viewing_keys();
    let account = |index| SubwalletId::new(wallet_id, index);
    let register = |accounts: &'static [u32], recorder: Arc<RecordingPersistence>| {
        let account_views: BTreeMap<u32, AccountViewingKeys> =
            accounts.iter().map(|a| (*a, views(*a))).collect();
        coordinator.register_wallet(
            wallet_id,
            account_views,
            WalletPersister::new(wallet_id, recorder),
        )
    };
    register(&[0, 1], Arc::new(RecordingPersistence::default()))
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
    let replacement = Arc::new(RecordingPersistence::default());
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
    let register = |accounts: &'static [u32], recorder: Arc<RecordingPersistence>| {
        let account_views: BTreeMap<u32, AccountViewingKeys> =
            accounts.iter().map(|a| (*a, views(*a))).collect();
        coordinator.register_wallet(
            wallet_id,
            account_views,
            WalletPersister::new(wallet_id, recorder),
        )
    };
    register(&[0, 1], Arc::new(RecordingPersistence::default()))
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
    let replacement = Arc::new(RecordingPersistence::default());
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
    let register = |seed_of_account_1: u8, recorder: Arc<RecordingPersistence>| {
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
    register(0x42, Arc::new(RecordingPersistence::default()))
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
    let replacement = Arc::new(RecordingPersistence::default());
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
    let recorder = Arc::new(RecordingPersistence::default());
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

/// A pass copies the row it confirms and delivers the copy later. A fee proved in between, or
/// while the host stores the copy, must be what the host is left with: no later scan finds it.
#[tokio::test]
async fn should_not_let_a_pass_erase_a_fee_proved_after_it_copied_the_row() {
    const FEE: u64 = 247_522_910;
    for (case, proved_while_stored) in [("before the delivery", false), ("during it", true)] {
        let dir = temp_dir(&format!("fee_after_copy_{proved_while_stored}"));
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let wallet_id: WalletId = [0x11; 32];
        let id = SubwalletId::new(wallet_id, 0);
        let recorder = Arc::new(RecordingPersistence::default());
        let views = fixtures::orchard_keys(&[0x42u8; 64], 0).viewing_keys();
        let persister = WalletPersister::new(wallet_id, recorder.clone());
        coordinator
            .register_wallet(wallet_id, BTreeMap::from([(0, views)]), persister.clone())
            .await
            .unwrap();
        let pending = fixtures::outgoing([0xF1; 32], ShieldedActivityKind::Shield, 1_000);
        let confirmed = with_status(&pending, ShieldedActivityStatus::Confirmed, Some(2703));
        coordinator
            .store()
            .write()
            .await
            .save_activity(id, &confirmed)
            .unwrap();
        let epoch = coordinator.store_epoch.watch();
        let mut pass = ShieldedChangeSet::default();
        pass.record_activity_entry(id, confirmed.clone());

        let paid = ShieldedActivityEntry {
            fee: Some(FEE),
            ..confirmed.clone()
        };
        if proved_while_stored {
            let store = Arc::clone(coordinator.store());
            let paid = paid.clone();
            *recorder.1.lock().unwrap() = Some(Box::new(move || {
                if let Ok(mut store) = store.try_write() {
                    store.save_activity(id, &paid).unwrap();
                }
            }));
        } else {
            let store = coordinator.store();
            record_charged_fee(store, Some(&persister), id, &pending.id, FEE).await;
        }
        coordinator.queue_pass_changeset(&epoch, pass).await;

        let rounds = recorder.0.lock().unwrap();
        let left = rounds
            .iter()
            .rev()
            .find_map(|round| round.activity_entries.get(&id)?.last())
            .unwrap();
        assert_eq!(left, &paid, "proved {case}");
        drop(rounds);

        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// A scan that confirmed a row while the host is still being given its older status would have its
/// own row overwritten there: it cannot write before the host has the older one.
#[tokio::test]
async fn should_give_the_host_an_outcome_before_a_scan_can_confirm_the_row() {
    let id = SubwalletId::new([0x11; 32], 0);
    let recorder = Arc::new(RecordingPersistence::default());
    let persister = WalletPersister::new(id.wallet_id, recorder.clone());
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let pending = fixtures::outgoing([0xF1; 32], ShieldedActivityKind::Shield, 1_000);
    store.write().await.save_activity(id, &pending).unwrap();
    let a_scan_can_write = Arc::new(std::sync::Mutex::new(None));
    *recorder.1.lock().unwrap() = Some(Box::new({
        let (store, a_scan_can_write) = (Arc::clone(&store), Arc::clone(&a_scan_can_write));
        move || *a_scan_can_write.lock().unwrap() = Some(store.try_write().is_ok())
    }));

    record_activity_status_by_id(
        &store,
        Some(&persister),
        id.wallet_id,
        id,
        &pending.id,
        ShieldedActivityStatus::Unknown,
    )
    .await;

    assert_eq!(*a_scan_can_write.lock().unwrap(), Some(false));
    assert!(store.try_write().is_ok());
}

#[tokio::test]
async fn should_keep_a_note_spent_when_its_spend_reaches_the_host_before_its_receipt() {
    let dir = temp_dir("spend_before_receipt");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let recorder = Arc::new(RecordingPersistence::default());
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
    let recorder = Arc::new(RecordingPersistence::default());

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
    let recorder = Arc::new(RecordingPersistence::default());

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
    // A Failed row the old persister refused is not sent to the replacement one.
    coordinator
        .undelivered_failed_rows
        .lock()
        .unwrap()
        .insert((id, [0xC1; 32]));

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
    assert!(coordinator
        .undelivered_failed_rows
        .lock()
        .unwrap()
        .is_empty());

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
    for leaf in 0..8u8 {
        let mut store = coordinator.store().write().await;
        store.append_commitment(&[leaf + 1; 32], true).unwrap();
    }

    let old_key = fixtures::orchard_keys(&[0x99u8; 64], 0).viewing_keys();
    let mut snapshot = ShieldedSyncStartState::default();
    snapshot.per_subwallet.insert(
        id,
        ShieldedSubwalletStartState {
            notes: vec![test_note([0xD0; 32], 7, false)],
            last_synced_index: 8,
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
    assert_eq!(store.last_synced_note_index(id).unwrap(), 8);
    drop(store);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn install_transaction_blocks_unregister_until_it_commits() {
    let dir = temp_dir("install_excludes_unregister");
    let coordinator = Arc::new(coordinator_with_one_wallet(&dir).await);
    let wallet_id: WalletId = [0x11; 32];

    let install = coordinator.begin_install(wallet_id).await;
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
            &coordinator.epoch_watch(),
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

/// The release of a spend's notes fails its row only when that tells more than the row does. A row
/// a scan confirmed stays confirmed, also the one an account's first scan derives, which has no
/// height.
#[test]
fn should_not_take_a_confirmed_row_back_when_its_notes_are_released() {
    use ShieldedActivityStatus::{Confirmed, Failed, Pending, Unknown};

    let id = SubwalletId::new([0x11; 32], 0);
    let activity_id = [0xAC; 32];
    for (status, block_height, failed) in [
        (Pending, None, true),
        (Unknown, None, true),
        (Confirmed, None, false),
        (Confirmed, Some(90), false),
    ] {
        let mut store = InMemoryShieldedStore::new();
        let row = ShieldedActivityEntry {
            status,
            block_height,
            ..fixtures::outgoing(activity_id, ShieldedActivityKind::Unshield, 2_000)
        };
        store.save_activity(id, &row).unwrap();

        let told = fail_released_spend_row(&mut store, id, &activity_id);

        let case = format!("{status:?} at {block_height:?}");
        let expected = if failed { Failed } else { status };
        let kept = store.get_activity_by_entry_id(id, &activity_id).unwrap();
        assert_eq!(kept.map(|row| row.status), Some(expected), "{case}");
        assert_eq!(
            told.map(|row| row.status),
            failed.then_some(Failed),
            "{case}"
        );
    }
}

/// A stranded reservation of an account purged or re-keyed since the snapshot's watch was taken
/// is not released by that pass: what the store keeps of it may be the old key's. (Its row is
/// failed and delivered only after the release, through the same `pass_delivery` guard that
/// `should_not_fail_a_pending_spend_of_an_account_purged_since_the_pass_began` covers.)
#[tokio::test]
async fn should_not_release_a_stranded_spend_of_an_account_purged_since_the_pass_began() {
    let dir = temp_dir("release_purged");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let id = SubwalletId::new([0x11; 32], 0);
    let nf = [0xAAu8; 32];
    let anchor = [0xABu8; 32];
    let act = [0xACu8; 32];
    {
        let mut store = coordinator.store.write().await;
        store.mark_pending(id, &nf).unwrap();
        store
            .set_pending_spend(id, &nf, anchor, act, Some(10))
            .unwrap();
    }
    let epoch = coordinator.epoch_watch();
    {
        let mut store = coordinator.store.write().await;
        coordinator.store_epoch.bump_purged(&mut store, [id]);
    }

    coordinator
        .release_stranded_spends(
            &epoch,
            vec![(id, (nf, anchor, Some(act), Some(10)))],
            PrunedAnchorEvidence {
                recorded: &HashSet::new(),
                height: 10,
                scan_covered_height: Some(10),
                heightless: None,
            },
        )
        .await;

    assert_eq!(
        coordinator
            .store
            .read()
            .await
            .stale_pending_spends(id)
            .unwrap()
            .len(),
        1
    );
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
    let epoch = coordinator.epoch_watch();
    let mut release = Box::pin(coordinator.release_stranded_spends(
        &epoch,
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
        None,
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

/// A shielded transfer's bytes, built on `anchor`.
fn transfer_bytes(anchor: [u8; 32]) -> Vec<u8> {
    StateTransition::from(ShieldedTransferTransitionV0 {
        actions: vec![],
        value_balance: 0,
        anchor,
        proof: vec![],
        binding_signature: [0; 64],
    })
    .serialize_to_bytes()
    .unwrap()
}

/// A spend saved before a crash or a cancelled send, whose hook never
/// accepted it, is held until its anchor is pruned: a sync pass whose
/// hook doesn't admit it never re-sends it, and once a set proves the
/// anchor pruned the release frees its note and drops its record, so it
/// is never sent.
#[tokio::test]
async fn should_hold_a_never_admitted_spend_until_its_anchor_is_pruned() {
    let dir = temp_dir("never_admitted");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let id = SubwalletId::new([0x11; 32], 0);
    let nullifier = [0xCAu8; 32];
    let anchor = [0xCBu8; 32];
    let activity_id = [0xCCu8; 32];
    let st_bytes = transfer_bytes(anchor);
    {
        let mut store = coordinator.store.write().await;
        store.mark_pending(id, &nullifier).expect("reserved");
        store
            .set_pending_spend(id, &nullifier, anchor, activity_id, Some(10))
            .expect("armed");
        store
            .arm_redrive(
                id,
                PendingRedrive {
                    anchor_height: Some(10),
                    ..fixtures::redrive(activity_id, anchor, vec![nullifier], st_bytes)
                },
            )
            .expect("saved");
    }
    let hook = RecordingHook::new(false);
    let pass = |recorded: HashSet<[u8; 32]>| {
        let coordinator = &coordinator;
        let hook = &hook;
        async move {
            super::super::operations::redrive_pending_spends(
                &coordinator.sdk,
                &coordinator.store,
                Some(hook),
                id,
                &recorded,
                10,
                &|| true,
                &CancellationToken::new(),
            )
            .await;
        }
    };

    pass([anchor].into_iter().collect()).await;
    assert_eq!(hook.asked().len(), 1);
    let held = coordinator
        .store
        .read()
        .await
        .pending_redrives(id)
        .expect("records");
    assert_eq!(held.len(), 1, "held while its anchor is recorded");
    assert_eq!(held[0].attempts, 0, "never sent");

    let snapshot = coordinator
        .store
        .read()
        .await
        .stale_pending_spends(id)
        .expect("stale_pending_spends")
        .into_iter()
        .map(|spend| (id, spend))
        .collect::<Vec<_>>();
    assert_eq!(snapshot.len(), 1, "its note stays reserved");
    coordinator
        .release_stranded_spends(
            &coordinator.epoch_watch(),
            snapshot,
            PrunedAnchorEvidence {
                recorded: &HashSet::new(),
                height: 10,
                scan_covered_height: Some(10),
                heightless: None,
            },
        )
        .await;
    let store = coordinator.store.read().await;
    assert!(store.stale_pending_spends(id).expect("stale").is_empty());
    assert!(store.pending_redrives(id).expect("records").is_empty());
    drop(store);

    pass([anchor].into_iter().collect()).await;
    assert_eq!(hook.asked().len(), 1, "released, it is never offered again");

    let _ = std::fs::remove_dir_all(&dir);
}

/// A sync pass asks the coordinator's hook to admit each saved note spend
/// it would re-broadcast, and sends none it refuses.
#[tokio::test]
async fn should_put_each_re_broadcast_of_a_sync_pass_to_the_coordinators_hook() {
    use drive_proof_verifier::types::{
        NoParamQuery, ShieldedAnchors, ShieldedEncryptedNotes, ShieldedEncryptedNotesQuery,
    };

    const SET_HEIGHT: u64 = 50;
    let anchor = [0xD2u8; 32];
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
            .expect("an empty chunk");
    }
    sdk.mock()
        .expect_fetch(NoParamQuery {}, Some(ShieldedAnchors(vec![anchor])))
        .await
        .expect("the anchor set");
    sdk.mock()
        .set_response_height_of::<ShieldedAnchors>(SET_HEIGHT)
        .set_response_height_of::<ShieldedEncryptedNotes>(SET_HEIGHT);

    let dir = temp_dir("pass_asks_hook");
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let db_path = dir.join("tree.sqlite");
    let coordinator = NetworkShieldedCoordinator::new(
        Arc::new(sdk),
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
        .expect("register wallet");
    let hook = Arc::new(RecordingHook::new(false));
    coordinator
        .set_shielded_dispatch(Arc::clone(&hook) as _)
        .expect("set");
    let id = SubwalletId::new(wallet_id, 0);
    let nullifier = [0xD1u8; 32];
    {
        let mut store = coordinator.store().write().await;
        store
            .save_note(
                id,
                &ShieldedNote {
                    position: 0,
                    cmx: [0xD0; 32],
                    nullifier,
                    block_height: 1,
                    is_spent: false,
                    value: 1_000,
                    note_data: vec![0u8; 115],
                },
            )
            .expect("note");
        store.mark_pending(id, &nullifier).expect("reserved");
        store
            .set_pending_spend(id, &nullifier, anchor, [0xD3; 32], Some(SET_HEIGHT - 5))
            .expect("anchored");
        store
            .arm_redrive(
                id,
                PendingRedrive {
                    anchor_height: Some(SET_HEIGHT - 5),
                    ..fixtures::redrive([0xD3; 32], anchor, vec![nullifier], transfer_bytes(anchor))
                },
            )
            .expect("record");
    }

    coordinator.sync(true, &CancellationToken::new()).await;

    assert_eq!(hook.asked().len(), 1, "asked once");
    let store = coordinator.store().read().await;
    let records = store.pending_redrives(id).expect("records");
    assert_eq!(records.len(), 1, "the record stays");
    assert_eq!(records[0].attempts, 0, "not admitted, not sent");
    assert!(
        store.get_unspent_notes(id).expect("notes").is_empty(),
        "its note stays reserved"
    );
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A record saved before records carried their anchor's height, its tries used up by a version
/// that stopped after them: the first sync pass notes the height of a set that holds the anchor,
/// and the passes from the next stretch of blocks on send the spend again.
#[tokio::test]
async fn should_send_an_old_exhausted_spend_again_in_a_later_sync_pass() {
    use crate::broadcast_outcome::test_sdks::sdk_accepting;
    use crate::wallet::shielded::rebroadcast_pace::{MAX_REBROADCASTS, REBROADCAST_REFILL_BLOCKS};
    use dash_sdk::platform::transition::broadcast_request::BroadcastRequestForStateTransition;
    use drive_proof_verifier::types::{
        NoParamQuery, ShieldedAnchors, ShieldedEncryptedNotes, ShieldedEncryptedNotesQuery,
    };

    const FIRST_HEIGHT: u64 = 50;
    let tries = u32::try_from(MAX_REBROADCASTS).unwrap();
    let anchor = [0xD2u8; 32];
    let nullifier = [0xD1u8; 32];
    let activity_id = [0xD3u8; 32];
    let transition = StateTransition::from(ShieldedTransferTransitionV0 {
        actions: vec![],
        value_balance: 0,
        anchor,
        proof: vec![],
        binding_signature: [0; 64],
    });
    let request = transition.broadcast_request_for_state_transition().unwrap();
    let id = SubwalletId::new([0x11; 32], 0);
    let dir = temp_dir("old_exhausted_spend");
    std::fs::create_dir_all(&dir).unwrap();
    {
        let mut store = fixtures::open_store(dir.join("tree.sqlite"));
        store
            .arm_redrive(
                id,
                PendingRedrive {
                    attempts: tries,
                    ..fixtures::redrive(
                        activity_id,
                        anchor,
                        vec![nullifier],
                        transition.serialize_to_bytes().unwrap(),
                    )
                },
            )
            .unwrap();
    }

    for (height, sent, attempts) in [
        (FIRST_HEIGHT, 0, tries),
        (FIRST_HEIGHT + REBROADCAST_REFILL_BLOCKS - 1, 0, tries),
        (FIRST_HEIGHT + REBROADCAST_REFILL_BLOCKS, 1, tries + 1),
    ] {
        let mut sdk = sdk_accepting(&transition);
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
            .expect_fetch(NoParamQuery {}, Some(ShieldedAnchors(vec![anchor])))
            .await
            .unwrap();
        sdk.mock().set_response_height(height);
        let coordinator = coordinator_with_one_wallet_on(&dir, sdk.clone()).await;

        coordinator.sync(true, &CancellationToken::new()).await;

        assert_eq!(
            sdk.mock().request_count(&request).await,
            sent,
            "at height {height}"
        );
        let store = coordinator.store.read().await;
        let records = store.pending_redrives(id).unwrap();
        assert_eq!(records.len(), 1, "at height {height}");
        assert_eq!(records[0].attempts, attempts, "at height {height}");
        assert_eq!(records[0].anchor_height, Some(FIRST_HEIGHT));
        assert_eq!(
            store.stale_pending_spends(id).unwrap().len(),
            1,
            "its note stays reserved"
        );
    }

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
                    &coordinator.epoch_watch(),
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
                &coordinator.epoch_watch(),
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

#[tokio::test]
async fn should_end_a_pass_cancelled_while_a_writer_holds_the_store() {
    let dir = temp_dir("cancel_while_store_held");
    let coordinator = Arc::new(coordinator_with_one_wallet(&dir).await);
    let cancel = CancellationToken::new();
    let writer = coordinator.store().write().await;

    let pass = tokio::spawn({
        let coordinator = Arc::clone(&coordinator);
        let cancel = cancel.clone();
        async move { coordinator.sync(true, &cancel).await }
    });
    tokio::task::yield_now().await;
    cancel.cancel();
    let summary = tokio::time::timeout(std::time::Duration::from_secs(5), pass)
        .await
        .expect("a cancelled pass must not wait for the store's writer")
        .unwrap();
    drop(writer);

    assert!(summary.is_empty());
    assert!(coordinator.last_caught_up_at.lock().unwrap().is_none());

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
            &coordinator.epoch_watch(),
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
async fn should_give_each_receipt_the_memo_its_sender_wrote() {
    use crate::wallet::shielded::{shielded_memo_text, tip_payment_tests};
    use dpp::shielded::ShieldedMemo;

    let dir = temp_dir("receipt_memos");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let id = SubwalletId::new([0x11; 32], 0);
    let views = coordinator.accounts.read().await[&id].clone();
    // A second wallet on the same coordinator, as two wallets of one manager are.
    let other_wallet: WalletId = [0x22; 32];
    let other_id = SubwalletId::new(other_wallet, 0);
    let other_views = fixtures::orchard_keys(&[0x99; 64], 0).viewing_keys();
    coordinator
        .register_wallet(
            other_wallet,
            BTreeMap::from([(0, other_views.clone())]),
            WalletPersister::new(other_wallet, Arc::new(NoPlatformPersistence)),
        )
        .await
        .unwrap();

    let sender = fixtures::orchard_keys(&[0x33; 64], 0).outgoing_viewing_key;
    let memo = |text: &str| ShieldedMemo::text(text).unwrap().to_bytes();
    let output = |recipient, value, text: &str| {
        let action =
            tip_payment_tests::output_with_memo(recipient, Some(sender.clone()), value, memo(text));
        ShieldedEncryptedNote {
            cmx: action.cmx.to_vec(),
            nullifier: action.nullifier.to_vec(),
            cv_net: action.cv_net.to_vec(),
            encrypted_note: action.encrypted_note,
        }
    };
    let notes = vec![
        output(views.default_address, 1_000, "to the first wallet"),
        output(other_views.default_address, 2_000, "to the other wallet"),
    ];
    // The stream hands the first subwallet's notes over decrypted, without their memos; the scan
    // decrypts the others itself.
    let (note, address) = try_decrypt_note(&views.prepared_ivk, &notes[0]).unwrap();
    let decrypted = vec![DecryptedNote {
        position: 0,
        note,
        address,
        nullifier: note.nullifier(&views.full_viewing_key).to_bytes(),
        cmx: notes[0].cmx.as_slice().try_into().unwrap(),
    }];
    let subwallets = [(id, views), (other_id, other_views)];
    let epoch = StoreEpoch::default();
    let result = sync_notes_from_stream(
        coordinator.store(),
        &epoch.watch(),
        &subwallets,
        None,
        &CancellationToken::new(),
        move |_, _| {
            futures::stream::iter([Ok(ShieldedChunkBatch {
                start_index: 0,
                notes,
                decrypted,
                block_height: 300,
                is_partial: true,
                total_count: 2,
            })])
        },
    )
    .await
    .unwrap()
    .finished();
    coordinator
        .derive_activity_into_changeset(
            &subwallets,
            &BTreeMap::new(),
            &result.received_memos,
            &mut ShieldedChangeSet::default(),
        )
        .await;

    for (subwallet, text) in [
        (id, "to the first wallet"),
        (other_id, "to the other wallet"),
    ] {
        let rows = coordinator
            .store()
            .read()
            .await
            .get_activity(subwallet, 0, usize::MAX)
            .unwrap();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].kind, ShieldedActivityKind::Received);
        assert_eq!(rows[0].memo.as_deref(), Some(&memo(text)[..]));
        assert_eq!(
            shielded_memo_text(rows[0].memo.as_deref().unwrap()).as_deref(),
            Some(text)
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

const LEFT_INPUT_NF: [u8; 32] = [0xB1; 32];
const LEFT_INPUT_CMX: [u8; 32] = [0xB2; 32];
const LEFT_CHANGE_CMX: [u8; 32] = [0xB3; 32];

/// A coordinator with one wallet whose host keeps every changeset it is handed.
async fn coordinator_with_host(
    dir: &std::path::Path,
) -> (
    NetworkShieldedCoordinator,
    Arc<crate::test_support::RecordingPersister>,
) {
    std::fs::create_dir_all(dir).unwrap();
    let db_path = dir.join("tree.sqlite");
    let store = fixtures::open_store(&db_path);
    let coordinator = NetworkShieldedCoordinator::new(
        Arc::new(dash_sdk::Sdk::new_mock()),
        Network::Testnet,
        db_path,
        store,
    );
    let wallet_id: WalletId = [0x11; 32];
    let host = Arc::new(crate::test_support::RecordingPersister::new());
    coordinator
        .register_wallet(
            wallet_id,
            BTreeMap::from([(
                0u32,
                fixtures::orchard_keys(&[0x42u8; 64], 0).viewing_keys(),
            )]),
            WalletPersister::new(wallet_id, Arc::clone(&host) as _),
        )
        .await
        .unwrap();
    (coordinator, host)
}

/// A live note-spend row left Pending, and its input note, unspent and free.
async fn coordinator_with_left_pending_spend(
    dir: &std::path::Path,
    kind: ShieldedActivityKind,
) -> (
    NetworkShieldedCoordinator,
    Arc<crate::test_support::RecordingPersister>,
    SubwalletId,
    AccountViewingKeys,
    ShieldedActivityEntry,
) {
    let (coordinator, host) = coordinator_with_host(dir).await;
    let id = SubwalletId::new([0x11; 32], 0);
    let keys = coordinator.accounts.read().await[&id].clone();
    let row = ShieldedActivityEntry {
        fee: Some(100),
        note_cmxs: vec![LEFT_CHANGE_CMX],
        spent_nullifiers: vec![LEFT_INPUT_NF],
        ..fixtures::outgoing(compute_activity_id(&[LEFT_CHANGE_CMX]), kind, 1_000)
    };
    {
        let mut store = coordinator.store().write().await;
        let mut input = test_note(LEFT_INPUT_NF, 0, false);
        input.cmx = LEFT_INPUT_CMX;
        store.save_note(id, &input).unwrap();
        store.save_activity(id, &row).unwrap();
    }
    (coordinator, host, id, keys, row)
}

/// The end of a completed sync pass whose changeset is then dropped, as a superseded pass
/// drops it: what reaches the host here reached it on its own.
async fn end_completed_pass(
    coordinator: &NetworkShieldedCoordinator,
    id: SubwalletId,
    keys: AccountViewingKeys,
) {
    end_pass_covering(coordinator, &[(id, keys)], Some(u64::MAX)).await;
}

/// [`end_completed_pass`] for a pass whose scan read the whole tree up to `covered_height`.
async fn end_pass_covering(
    coordinator: &NetworkShieldedCoordinator,
    subwallets: &[(SubwalletId, AccountViewingKeys)],
    covered_height: Option<u64>,
) {
    coordinator
        .settle_activity(
            &coordinator.epoch_watch(),
            subwallets,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &mut ShieldedChangeSet::default(),
            covered_height,
            &CancellationToken::new(),
        )
        .await;
}

/// The statuses the host took for `entry_id`, in order (a refused store is not taken).
fn host_statuses(
    host: &crate::test_support::RecordingPersister,
    id: SubwalletId,
    entry_id: &[u8; 32],
) -> Vec<ShieldedActivityStatus> {
    host.committed(&id.wallet_id)
        .into_iter()
        .flat_map(|changeset| changeset.shielded)
        .flat_map(|shielded| shielded.activity_entries.into_iter())
        .filter(|(owner, _)| *owner == id)
        .flat_map(|(_, rows)| rows)
        .filter(|row| row.id == *entry_id)
        .map(|row| row.status)
        .collect()
}

fn saved_transfer(nullifiers: Vec<[u8; 32]>, activity_id: [u8; 32]) -> PendingRedrive {
    fixtures::redrive(
        activity_id,
        [0x52; 32],
        nullifiers,
        StateTransition::from(ShieldedTransferTransitionV0 {
            actions: vec![],
            value_balance: 0,
            anchor: [0x52; 32],
            proof: vec![],
            binding_signature: [0; 64],
        })
        .serialize_to_bytes()
        .unwrap(),
    )
}

#[tokio::test]
async fn should_fail_a_pending_spend_nothing_resolves_and_tell_the_host_without_the_pass() {
    for note in ["unspent", "spent by another transition"] {
        let dir = temp_dir("left_pending_spend");
        let (coordinator, host, id, keys, row) =
            coordinator_with_left_pending_spend(&dir, ShieldedActivityKind::ShieldedSpend).await;
        if note == "spent by another transition" {
            let mut store = coordinator.store().write().await;
            store.note_spend_scan_height(20).unwrap();
            store.mark_spent(id, &LEFT_INPUT_NF).unwrap();
            let mut other = test_note([0xB8; 32], 1, false);
            other.cmx = [0xB9; 32];
            store.save_note(id, &other).unwrap();
        }

        end_completed_pass(&coordinator, id, keys.clone()).await;

        let failed = ShieldedActivityEntry {
            status: ShieldedActivityStatus::Failed,
            ..row.clone()
        };
        assert_eq!(
            coordinator
                .store()
                .read()
                .await
                .get_activity_by_entry_id(id, &row.id)
                .unwrap(),
            Some(failed),
            "{note}"
        );
        assert_eq!(
            host_statuses(&host, id, &row.id),
            vec![ShieldedActivityStatus::Failed],
            "{note}"
        );
        end_completed_pass(&coordinator, id, keys).await;
        assert_eq!(
            host_statuses(&host, id, &row.id),
            vec![ShieldedActivityStatus::Failed],
            "{note}: told once"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// A purge or re-key that lands after a pass took its epoch watch and before its sweep keeps
/// the account out of that sweep: none of the old account's rows is failed or handed to the
/// (replacement) persister. A watch taken after the purge fails the row as usual.
#[tokio::test]
async fn should_not_fail_a_pending_spend_of_an_account_purged_since_the_pass_began() {
    let dir = temp_dir("purged_pending_spend");
    let (coordinator, host, id, keys, row) =
        coordinator_with_left_pending_spend(&dir, ShieldedActivityKind::ShieldedSpend).await;

    let epoch = coordinator.epoch_watch();
    {
        let mut store = coordinator.store().write().await;
        coordinator.store_epoch.bump_purged(&mut store, [id]);
    }
    coordinator
        .fail_unresolvable_pending_spends(&epoch, &[(id, keys.clone())], Some(u64::MAX))
        .await;
    assert_eq!(
        row_status(&coordinator, id, &row.id).await,
        ShieldedActivityStatus::Pending
    );
    assert!(host_statuses(&host, id, &row.id).is_empty());

    coordinator
        .fail_unresolvable_pending_spends(&coordinator.epoch_watch(), &[(id, keys)], Some(u64::MAX))
        .await;
    assert_eq!(
        host_statuses(&host, id, &row.id),
        vec![ShieldedActivityStatus::Failed]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// An unregister drops the queued redelivery of a refused Failed row with the account's state,
/// so no later pass hands the old row to a persister registered under the same id.
#[tokio::test]
async fn should_forget_a_refused_failed_row_when_its_wallet_is_unregistered() {
    let dir = temp_dir("unregistered_failed_row");
    let (coordinator, _host, id, _keys, row) =
        coordinator_with_left_pending_spend(&dir, ShieldedActivityKind::ShieldedSpend).await;
    coordinator
        .undelivered_failed_rows
        .lock()
        .unwrap()
        .insert((id, row.id));

    coordinator.unregister_wallet(id.wallet_id).await;

    assert!(coordinator
        .undelivered_failed_rows
        .lock()
        .unwrap()
        .is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Why a left Pending spend must not be failed.
#[derive(Debug, Clone, Copy)]
enum HeldSpend {
    ChangeSeen,
    NoteSpentAndChangeSeen,
    NoteReserved,
    RecordSaved,
    NoteUnknown,
}

impl HeldSpend {
    /// The spend executed: the scan saw its change, so the row is confirmed.
    fn executed(self) -> bool {
        match self {
            Self::ChangeSeen | Self::NoteSpentAndChangeSeen => true,
            Self::NoteReserved | Self::RecordSaved | Self::NoteUnknown => false,
        }
    }
}

#[tokio::test]
async fn should_never_fail_a_pending_spend_that_executed_or_is_still_held() {
    for case in [
        HeldSpend::ChangeSeen,
        HeldSpend::NoteSpentAndChangeSeen,
        HeldSpend::NoteReserved,
        HeldSpend::RecordSaved,
        HeldSpend::NoteUnknown,
    ] {
        let dir = temp_dir("held_pending_spend");
        let (coordinator, host, id, keys, row) =
            coordinator_with_left_pending_spend(&dir, ShieldedActivityKind::ShieldedSpend).await;
        {
            let mut store = coordinator.store().write().await;
            let mut change = test_note([0xB4; 32], 1, false);
            change.cmx = LEFT_CHANGE_CMX;
            match case {
                HeldSpend::ChangeSeen => store.save_note(id, &change).unwrap(),
                HeldSpend::NoteSpentAndChangeSeen => {
                    store.mark_spent(id, &LEFT_INPUT_NF).unwrap();
                    store.save_note(id, &change).unwrap();
                }
                HeldSpend::NoteReserved => {
                    store.mark_pending(id, &LEFT_INPUT_NF).unwrap();
                }
                HeldSpend::RecordSaved => {
                    store
                        .arm_redrive(id, saved_transfer(vec![LEFT_INPUT_NF], row.id))
                        .unwrap();
                }
                HeldSpend::NoteUnknown => {
                    let mut unknown = row.clone();
                    unknown.spent_nullifiers = vec![[0xBA; 32]];
                    store.save_activity(id, &unknown).unwrap();
                }
            }
        }

        end_completed_pass(&coordinator, id, keys).await;

        let status = row_status(&coordinator, id, &row.id).await;
        assert_ne!(status, ShieldedActivityStatus::Failed, "{case:?}");
        assert!(
            !host_statuses(&host, id, &row.id).contains(&ShieldedActivityStatus::Failed),
            "{case:?}"
        );
        if case.executed() {
            assert_eq!(status, ShieldedActivityStatus::Confirmed, "{case:?}");
            let rows = coordinator
                .store()
                .read()
                .await
                .get_activity(id, 0, usize::MAX)
                .unwrap();
            let live: Vec<_> = rows.iter().filter(|r| r.created_at_ms != 0).collect();
            assert_eq!(live.len(), 1, "{case:?}: {rows:?}");
            assert!(
                rows.iter()
                    .filter(|r| r.note_cmxs.contains(&LEFT_CHANGE_CMX))
                    .count()
                    == 1,
                "{case:?}: the scan derived a second row for the live row's outputs: {rows:?}"
            );
            assert_eq!(live[0].kind, row.kind, "{case:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// The host can miss the write a release makes: the app ended before it, or the wallet had no row
/// or no persister yet. A bind then restores the host's pending row as unknown in the store only.
#[tokio::test]
async fn should_tell_the_host_on_a_pass_that_a_released_transfer_is_unknown() {
    use ShieldedActivityStatus::{Confirmed, Failed, Pending, Unknown};

    for (stored, told) in [
        (Pending, Some(Unknown)),
        (Unknown, Some(Unknown)),
        (Confirmed, None),
        (Failed, None),
    ] {
        let dir = temp_dir("released_row_told");
        let coordinator = coordinator_with_one_wallet(&dir).await;
        let id = SubwalletId::new([0x11; 32], 0);
        let keys = coordinator.accounts.read().await[&id].clone();
        let row = ShieldedActivityEntry {
            status: stored,
            ..fixtures::outgoing([0xB6; 32], ShieldedActivityKind::Sent, 1_000)
        };
        let mut record = fixtures::redrive(row.id, [0x52; 32], vec![LEFT_INPUT_NF], vec![1]);
        record.attempts = u32::MAX;
        {
            let mut store = coordinator.store().write().await;
            store.arm_redrive(id, record).unwrap();
            store.save_activity(id, &row).unwrap();
        }

        let mut changeset = ShieldedChangeSet::default();
        coordinator
            .derive_activity_into_changeset(
                &[(id, keys)],
                &BTreeMap::new(),
                &BTreeMap::new(),
                &mut changeset,
            )
            .await;

        let sent = changeset
            .activity_entries
            .get(&id)
            .and_then(|rows| rows.iter().find(|entry| entry.id == row.id))
            .map(|entry| entry.status);
        assert_eq!(sent, told, "{stored:?}");
        assert_eq!(
            row_status(&coordinator, id, &row.id).await,
            told.unwrap_or(stored)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[tokio::test]
async fn should_leave_token_pool_shield_and_abandoned_identity_rows_to_their_own_settlement() {
    let dir = temp_dir("left_token_pool_spend");
    let (coordinator, _, id, keys, row) =
        coordinator_with_left_pending_spend(&dir, ShieldedActivityKind::TokenShieldedTransfer)
            .await;
    end_completed_pass(&coordinator, id, keys).await;
    assert_eq!(
        row_status(&coordinator, id, &row.id).await,
        ShieldedActivityStatus::Pending
    );
    let _ = std::fs::remove_dir_all(&dir);

    let dir = temp_dir("left_shield_rows");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let id = SubwalletId::new([0x11; 32], 0);
    let keys = coordinator.accounts.read().await[&id].clone();
    let (mut guard, cmxs) = identity_guard(&keys);
    guard.identity_nonce_finalized = false;
    guard.identity_user_abandoned = true;
    let abandoned = ShieldedActivityEntry {
        note_cmxs: cmxs,
        ..fixtures::outgoing(
            guard.activity_id,
            ShieldedActivityKind::ShieldFromIdentity {
                identity_id: [0x42; 32],
            },
            2_000,
        )
    };
    let shield = ShieldedActivityEntry {
        note_cmxs: vec![[0xB5; 32]],
        ..fixtures::outgoing(
            compute_activity_id(&[[0xB5; 32]]),
            ShieldedActivityKind::Shield,
            1_000,
        )
    };
    {
        let mut store = coordinator.store().write().await;
        store.arm_redrive(id, guard).unwrap();
        store.save_activity(id, &abandoned).unwrap();
        store.save_activity(id, &shield).unwrap();
        store
            .save_note(id, &test_note(LEFT_INPUT_NF, 0, false))
            .unwrap();
    }
    end_completed_pass(&coordinator, id, keys).await;
    assert_eq!(
        row_status(&coordinator, id, &abandoned.id).await,
        ShieldedActivityStatus::Unknown
    );
    assert_eq!(
        row_status(&coordinator, id, &shield.id).await,
        ShieldedActivityStatus::Pending
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_fail_no_pending_spend_of_a_wallet_with_a_damaged_record() {
    let dir = temp_dir("left_pending_damaged_wallet");
    let (coordinator, _, id, _, _) =
        coordinator_with_left_pending_spend(&dir, ShieldedActivityKind::ShieldedSpend).await;
    coordinator
        .store()
        .write()
        .await
        .arm_redrive(id, saved_transfer(vec![[0xB6; 32]], [0xB7; 32]))
        .unwrap();
    drop(coordinator);
    rusqlite::Connection::open(dir.join("tree.sqlite"))
        .unwrap()
        .execute("UPDATE shielded_pending_spends SET nullifiers = x''", [])
        .unwrap();

    let (coordinator, _, id, keys, row) =
        coordinator_with_left_pending_spend(&dir, ShieldedActivityKind::ShieldedSpend).await;
    assert!(coordinator
        .store()
        .read()
        .await
        .has_unloaded_note_spends(id.wallet_id));
    end_completed_pass(&coordinator, id, keys).await;
    assert_eq!(
        row_status(&coordinator, id, &row.id).await,
        ShieldedActivityStatus::Pending
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_keep_pending_a_spend_whose_note_was_seen_spent_before_its_block_was_read_whole() {
    for live_op_waits in [false, true] {
        let dir = temp_dir("spent_before_covered");
        let (coordinator, host, id, keys, row) =
            coordinator_with_left_pending_spend(&dir, ShieldedActivityKind::ShieldedSpend).await;
        {
            let mut store = coordinator.store().write().await;
            store.note_spend_scan_height(20).unwrap();
            store.mark_spent(id, &LEFT_INPUT_NF).unwrap();
        }
        let subwallets = [(id, keys.clone())];
        for covered in [None, Some(19)] {
            end_pass_covering(&coordinator, &subwallets, covered).await;
            assert_eq!(
                row_status(&coordinator, id, &row.id).await,
                ShieldedActivityStatus::Pending,
                "covered {covered:?}"
            );
        }
        if live_op_waits {
            settle_affected_state_spend(
                coordinator.store(),
                None,
                id.wallet_id,
                id,
                &Some(row.clone()),
                &[],
                None,
                "transfer",
            )
            .await
            .expect("a live op is not told its spend did not execute");
            assert_eq!(
                row_status(&coordinator, id, &row.id).await,
                ShieldedActivityStatus::Confirmed
            );
        } else {
            end_pass_covering(&coordinator, &subwallets, Some(20)).await;
            assert_eq!(
                row_status(&coordinator, id, &row.id).await,
                ShieldedActivityStatus::Failed
            );
            assert_eq!(
                host_statuses(&host, id, &row.id),
                vec![ShieldedActivityStatus::Failed]
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// A scan that sees a spend land drops its saved record as it commits, and the host learns of the
/// spend only at the end of that pass. A stop in between leaves the host a Pending row and an
/// unspent note, with no record. A first scan answered by a node behind the spend's block sees
/// neither its nullifier nor its outputs, and must not fail it.
#[tokio::test]
async fn should_not_fail_a_landed_spend_whose_pass_stopped_before_the_host_was_told() {
    let dir = temp_dir("landed_spend_host_not_told");
    let (coordinator, _, id, _, row) =
        coordinator_with_left_pending_spend(&dir, ShieldedActivityKind::ShieldedSpend).await;
    {
        let mut store = coordinator.store().write().await;
        store
            .arm_redrive(id, saved_transfer(vec![LEFT_INPUT_NF], row.id))
            .unwrap();
        store.note_spend_scan_height(20).unwrap();
        assert!(store.mark_spent(id, &LEFT_INPUT_NF).unwrap());
    }
    drop(coordinator);

    // The restart: what the host still holds, over the same store file.
    let (coordinator, host, id, keys, row) =
        coordinator_with_left_pending_spend(&dir, ShieldedActivityKind::ShieldedSpend).await;
    {
        let store = coordinator.store().read().await;
        assert_eq!(store.pending_redrives(id).unwrap(), vec![]);
        assert_eq!(store.get_unspent_notes(id).unwrap().len(), 1);
    }
    let subwallets = [(id, keys)];
    for covered in [None, Some(19)] {
        end_pass_covering(&coordinator, &subwallets, covered).await;
        assert_eq!(
            row_status(&coordinator, id, &row.id).await,
            ShieldedActivityStatus::Pending,
            "covered {covered:?}"
        );
        assert_eq!(host_statuses(&host, id, &row.id), vec![], "{covered:?}");
    }

    let mut change = test_note([0xB4; 32], 1, false);
    change.cmx = LEFT_CHANGE_CMX;
    coordinator
        .store()
        .write()
        .await
        .save_note(id, &change)
        .unwrap();
    end_pass_covering(&coordinator, &subwallets, Some(20)).await;
    assert_eq!(
        row_status(&coordinator, id, &row.id).await,
        ShieldedActivityStatus::Confirmed
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// An executed spend whose Confirmed row the host refused keeps its saved record: the host still
/// holds the row Pending, and after a restart the record, not the reconcile, resolves it.
#[tokio::test]
async fn should_keep_an_executed_spend_s_record_until_its_confirmed_row_reaches_the_host() {
    let dir = temp_dir("confirmed_row_refused");
    let (coordinator, host, id, _, row) =
        coordinator_with_left_pending_spend(&dir, ShieldedActivityKind::ShieldedSpend).await;
    let record = saved_transfer(vec![LEFT_INPUT_NF], row.id);
    let input = {
        let mut store = coordinator.store().write().await;
        store.mark_pending(id, &LEFT_INPUT_NF).unwrap();
        store.arm_redrive(id, record.clone()).unwrap();
        store.get_note(id, &LEFT_INPUT_NF).unwrap().unwrap()
    };
    host.fail_next_store(crate::changeset::PersistenceErrorKind::Transient);
    settle_affected_state_spend(
        coordinator.store(),
        Some(&WalletPersister::new(id.wallet_id, Arc::clone(&host) as _)),
        id.wallet_id,
        id,
        &Some(row.clone()),
        std::slice::from_ref(&input),
        None,
        "identity top up from shielded pool",
    )
    .await
    .expect("the spend executed");

    assert_eq!(host_statuses(&host, id, &row.id), vec![]);
    let spent_on_host = host
        .stored_changesets()
        .into_iter()
        .flat_map(|changeset| changeset.shielded)
        .any(|shielded| shielded.nullifiers_spent.contains_key(&id));
    assert!(!spent_on_host, "the host still holds the note unspent");
    drop(coordinator);

    let (coordinator, _, id, keys, row) =
        coordinator_with_left_pending_spend(&dir, ShieldedActivityKind::ShieldedSpend).await;
    {
        let store = coordinator.store().read().await;
        assert_eq!(store.pending_redrives(id).unwrap(), vec![record]);
        assert!(store.get_unspent_notes(id).unwrap().is_empty());
    }
    end_completed_pass(&coordinator, id, keys).await;
    assert_eq!(
        row_status(&coordinator, id, &row.id).await,
        ShieldedActivityStatus::Pending
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// The spend's saved record is dropped only once its Confirmed row is stored.
#[tokio::test]
async fn should_drop_an_executed_spend_s_record_only_once_its_confirmed_row_is_on_disk() {
    for refused in [false, true] {
        let dir = temp_dir("confirmed_row_refused");
        let (coordinator, host, id, _, row) =
            coordinator_with_left_pending_spend(&dir, ShieldedActivityKind::ShieldedSpend).await;
        let record = saved_transfer(vec![LEFT_INPUT_NF], row.id);
        let input = {
            let mut store = coordinator.store().write().await;
            store.mark_pending(id, &LEFT_INPUT_NF).unwrap();
            store.arm_redrive(id, record.clone()).unwrap();
            store.get_note(id, &LEFT_INPUT_NF).unwrap().unwrap()
        };
        if refused {
            host.fail_next_store(crate::changeset::PersistenceErrorKind::Transient);
        }
        settle_affected_state_spend(
            coordinator.store(),
            Some(&WalletPersister::new(id.wallet_id, Arc::clone(&host) as _)),
            id.wallet_id,
            id,
            &Some(row.clone()),
            std::slice::from_ref(&input),
            None,
            "identity top up from shielded pool",
        )
        .await
        .expect("the spend executed");

        let confirmed_on_disk = host
            .committed(&id.wallet_id)
            .into_iter()
            .flat_map(|changeset| changeset.shielded)
            .filter_map(|shielded| shielded.activity_entries.get(&id).cloned())
            .flatten()
            .any(|kept| kept.id == row.id && kept.status == ShieldedActivityStatus::Confirmed);
        let records = coordinator
            .store()
            .read()
            .await
            .pending_redrives(id)
            .unwrap();
        assert_eq!(confirmed_on_disk, !refused);
        assert_eq!(records, if refused { vec![record] } else { vec![] });
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// The search for a row's output reads the whole commitment tree, so a row it was found for is not
/// searched for again: emptying the tree afterwards changes nothing.
#[tokio::test]
async fn should_search_the_tree_once_for_a_pending_spend_that_executed() {
    let dir = temp_dir("tree_searched_once");
    let (coordinator, host, id, keys, row) =
        coordinator_with_left_pending_spend(&dir, ShieldedActivityKind::ShieldedSpend).await;
    let mut output = LEFT_CHANGE_CMX;
    output[31] = 0;
    let row = ShieldedActivityEntry {
        note_cmxs: vec![output],
        ..row
    };
    {
        let mut store = coordinator.store().write().await;
        store.save_activity(id, &row).unwrap();
        store.append_commitment(&output, true).unwrap();
    }
    end_completed_pass(&coordinator, id, keys.clone()).await;
    coordinator
        .store()
        .write()
        .await
        .reset_commitment_tree()
        .unwrap();
    end_completed_pass(&coordinator, id, keys).await;

    assert_eq!(
        row_status(&coordinator, id, &row.id).await,
        ShieldedActivityStatus::Pending
    );
    assert_eq!(host_statuses(&host, id, &row.id), vec![]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A spend must be able to leave Unknown once a scan sees it. Only a status of a later build comes
/// with a height, and that one is not written over.
#[tokio::test]
async fn should_confirm_an_unknown_row_a_scan_sees_unless_it_has_a_height() {
    for (block_height, status) in [
        (None, ShieldedActivityStatus::Confirmed),
        (Some(90), ShieldedActivityStatus::Unknown),
    ] {
        let dir = temp_dir("unknown_row_seen");
        let (coordinator, _, id, keys, row) =
            coordinator_with_left_pending_spend(&dir, ShieldedActivityKind::ShieldedSpend).await;
        {
            let mut store = coordinator.store().write().await;
            let unknown = ShieldedActivityEntry {
                status: ShieldedActivityStatus::Unknown,
                block_height,
                ..row.clone()
            };
            store.save_activity(id, &unknown).unwrap();
            let mut change = test_note([0xB4; 32], 1, false);
            change.cmx = LEFT_CHANGE_CMX;
            store.save_note(id, &change).unwrap();
        }
        end_completed_pass(&coordinator, id, keys).await;
        assert_eq!(
            row_status(&coordinator, id, &row.id).await,
            status,
            "height {block_height:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// A bind can drop the account of a shield's row, or not have restored it yet, just as the row is
/// settled. The row is missing then, and the host still has it: only an account that is bound and
/// restored tells by a missing row that it was cleared.
#[tokio::test]
async fn should_take_a_missing_row_of_a_shield_for_a_cleared_one_only_while_its_account_is_watched()
{
    let dir = temp_dir("missing_shield_row");
    let (coordinator, host, id, _, row) =
        coordinator_with_left_pending_spend(&dir, ShieldedActivityKind::Shield).await;
    let persister = WalletPersister::new(id.wallet_id, Arc::clone(&host) as _);
    let settle = async |entry_id: [u8; 32]| {
        settle_shield_row(
            &coordinator,
            &persister,
            id,
            &entry_id,
            ShieldedActivityStatus::Failed,
        )
        .await
    };
    let cleared = [0xEE; 32];

    assert!(!settle(cleared).await, "its rows are not restored yet");
    coordinator.mark_hydrated(id.wallet_id, true).await;
    assert!(settle(cleared).await, "bound and restored: it was cleared");
    let install = coordinator.begin_install(id.wallet_id).await;
    assert!(!settle(cleared).await, "a bind is running");
    drop(install);

    let other = BTreeMap::from([(
        1u32,
        fixtures::orchard_keys(&[0x42u8; 64], 1).viewing_keys(),
    )]);
    coordinator
        .register_wallet(id.wallet_id, other, persister.clone())
        .await
        .unwrap();
    coordinator.mark_hydrated(id.wallet_id, true).await;
    assert!(!settle(row.id).await, "its account was dropped");
    assert_eq!(host_statuses(&host, id, &row.id), vec![]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A prune of a removed wallet's transfers holds the registry while it waits for the store, and a
/// wallet that is being removed waits for the registry behind it. A shield's row that is settled
/// first, with the store, waits for neither of them: it would never end, and nor would they.
#[tokio::test]
async fn should_not_wait_for_the_registry_while_it_settles_the_row_of_a_shield() {
    let dir = temp_dir("settle_beside_a_removal");
    let (coordinator, host) = coordinator_with_host(&dir).await;
    let id = SubwalletId::new([0x11; 32], 0);
    coordinator.mark_hydrated(id.wallet_id, true).await;
    let persister = WalletPersister::new(id.wallet_id, Arc::clone(&host) as _);
    let (missing, recorded) = ([0xEE; 32], HashSet::new());

    let held = coordinator.store().write().await;
    let settle = settle_shield_row(
        &coordinator,
        &persister,
        id,
        &missing,
        ShieldedActivityStatus::Failed,
    );
    let prune = coordinator.drop_transfers_pruned_by(Vec::new(), &recorded, 0);
    let removal = coordinator.unregister_wallet(id.wallet_id);
    futures::pin_mut!(settle, prune, removal);
    assert!(futures::poll!(settle.as_mut()).is_pending());
    assert!(futures::poll!(prune.as_mut()).is_pending());
    assert!(futures::poll!(removal.as_mut()).is_pending());
    drop(held);

    let (settled, (), ()) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(settle, prune, removal)
    })
    .await
    .expect("none of the three waits for another for good");

    assert!(
        !settled,
        "the account is being removed, so its row tells nothing"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// The row of a shield that was not sent is failed before the shield's record is withdrawn. A stop
/// in between leaves the record, and its bytes are sent after all: the scan that sees the note
/// confirms the row, and keeps its fee.
#[tokio::test]
async fn should_confirm_the_failed_row_of_a_shield_a_scan_sees() {
    let dir = temp_dir("failed_shield_seen");
    let (coordinator, _, id, keys, row) =
        coordinator_with_left_pending_spend(&dir, ShieldedActivityKind::Shield).await;
    {
        let mut store = coordinator.store().write().await;
        let failed = ShieldedActivityEntry {
            status: ShieldedActivityStatus::Failed,
            fee: Some(123),
            ..row.clone()
        };
        store.save_activity(id, &failed).unwrap();
        let mut note = test_note([0xB4; 32], 1, false);
        note.cmx = LEFT_CHANGE_CMX;
        store.save_note(id, &note).unwrap();
    }

    end_completed_pass(&coordinator, id, keys).await;

    let store = coordinator.store().read().await;
    let seen = store
        .get_activity_by_entry_id(id, &row.id)
        .unwrap()
        .unwrap();
    assert_eq!(
        (seen.status, seen.fee),
        (ShieldedActivityStatus::Confirmed, Some(123))
    );
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The sweep hands a Failed row over with writers kept out, so that no later status of the row
/// overtakes it, and with readers let in, so that a slow host does not hold up a balance read.
#[tokio::test]
async fn should_keep_writers_but_not_readers_out_while_the_host_takes_a_failed_row() {
    let dir = temp_dir("failed_row_under_read_guard");
    let (coordinator, _, id, keys, _) =
        coordinator_with_left_pending_spend(&dir, ShieldedActivityKind::ShieldedSpend).await;
    let recorder = Arc::new(RecordingPersistence::default());
    coordinator.persisters.write().await.insert(
        id.wallet_id,
        WalletPersister::new(id.wallet_id, recorder.clone()),
    );
    let store = Arc::clone(coordinator.store());
    let during_round = Arc::new(std::sync::Mutex::new(None));
    let observed = Arc::clone(&during_round);
    *recorder.1.lock().unwrap() = Some(Box::new(move || {
        observed
            .lock()
            .unwrap()
            .get_or_insert((store.try_write().is_ok(), store.try_read().is_ok()));
    }));

    end_completed_pass(&coordinator, id, keys).await;

    assert_eq!(*during_round.lock().unwrap(), Some((false, true)));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_send_a_failed_row_again_after_the_host_refused_it() {
    let dir = temp_dir("failed_row_refused");
    let (coordinator, host, id, keys, row) =
        coordinator_with_left_pending_spend(&dir, ShieldedActivityKind::ShieldedSpend).await;
    host.fail_next_store(crate::changeset::PersistenceErrorKind::Transient);
    end_completed_pass(&coordinator, id, keys.clone()).await;
    assert_eq!(
        row_status(&coordinator, id, &row.id).await,
        ShieldedActivityStatus::Failed
    );
    assert_eq!(host_statuses(&host, id, &row.id), vec![]);

    end_completed_pass(&coordinator, id, keys.clone()).await;
    assert_eq!(
        host_statuses(&host, id, &row.id),
        vec![ShieldedActivityStatus::Failed]
    );
    end_completed_pass(&coordinator, id, keys).await;
    assert_eq!(
        host_statuses(&host, id, &row.id),
        vec![ShieldedActivityStatus::Failed],
        "sent until taken, then not again"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_never_fail_a_change_less_send_whose_sent_output_was_recovered() {
    let dir = temp_dir("sent_output_seen");
    let (coordinator, _, id, keys, row) =
        coordinator_with_left_pending_spend(&dir, ShieldedActivityKind::ShieldedSpend).await;
    coordinator
        .store()
        .write()
        .await
        .record_outgoing_note(
            id,
            &crate::wallet::shielded::ShieldedOutgoingNote {
                cmx: LEFT_CHANGE_CMX,
                recipient: vec![0x55; 43],
                value: 900,
                memo: vec![0; 36],
                block_height: 100,
            },
        )
        .unwrap();
    // The sweep alone, without the deriver that would confirm the row first.
    coordinator
        .fail_unresolvable_pending_spends(&coordinator.epoch_watch(), &[(id, keys)], Some(u64::MAX))
        .await;
    assert_eq!(
        row_status(&coordinator, id, &row.id).await,
        ShieldedActivityStatus::Pending
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn should_sweep_every_account_whose_derivation_ran_when_another_account_s_failed() {
    let dir = temp_dir("one_derivation_failed");
    let (coordinator, _, first, first_keys, first_row) =
        coordinator_with_left_pending_spend(&dir, ShieldedActivityKind::ShieldedSpend).await;
    let wallet_id = first.wallet_id;
    let second = SubwalletId::new(wallet_id, 1);
    let second_keys = fixtures::orchard_keys(&[0x42u8; 64], 1).viewing_keys();
    coordinator
        .accounts
        .write()
        .await
        .insert(second, second_keys.clone());
    let second_row = ShieldedActivityEntry {
        spent_nullifiers: vec![[0xBC; 32]],
        ..first_row.clone()
    };
    {
        let mut store = coordinator.store().write().await;
        let mut input = test_note([0xBC; 32], 0, false);
        input.cmx = [0xBD; 32];
        store.save_note(second, &input).unwrap();
        store.save_activity(second, &second_row).unwrap();
    }
    coordinator
        .failing_derivations
        .lock()
        .unwrap()
        .insert(first);

    end_pass_covering(
        &coordinator,
        &[(first, first_keys), (second, second_keys)],
        Some(u64::MAX),
    )
    .await;

    assert_eq!(
        row_status(&coordinator, first, &first_row.id).await,
        ShieldedActivityStatus::Pending
    );
    assert_eq!(
        row_status(&coordinator, second, &second_row.id).await,
        ShieldedActivityStatus::Failed
    );
}

#[tokio::test]
async fn should_store_a_note_the_host_refused_before_the_position_that_covers_it() {
    let dir = temp_dir("refused_note");
    let coordinator = coordinator_with_one_wallet(&dir).await;
    let wallet_id: WalletId = [0x11; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let views = coordinator.accounts.read().await[&id].clone();
    let host = Arc::new(RecordingPersister::new());
    coordinator
        .register_wallet(
            wallet_id,
            BTreeMap::from([(0, views)]),
            fixtures::writer(wallet_id, &host),
        )
        .await
        .unwrap();
    host.clear_stored();
    let epoch = coordinator.store_epoch.watch();
    let note = fixtures::note([0x21; 32], [0x22; 32], 1_000, vec![]);
    let mut found = ShieldedChangeSet::default();
    found.record_note(id, note.clone());
    found.record_synced_index(id, 1);
    let mut later = ShieldedChangeSet::default();
    later.record_synced_index(id, 2);

    host.fail_next_store(PersistenceErrorKind::Transient);
    coordinator.queue_pass_changeset(&epoch, found).await;
    assert!(host.committed(&wallet_id).is_empty());
    coordinator.queue_pass_changeset(&epoch, later).await;

    let committed: Vec<ShieldedChangeSet> = host
        .committed(&wallet_id)
        .into_iter()
        .filter_map(|changeset| changeset.shielded)
        .collect();
    assert_eq!(committed.len(), 2);
    assert_eq!(
        committed[0].notes_saved[&id]
            .iter()
            .map(|saved| saved.nullifier)
            .collect::<Vec<_>>(),
        [note.nullifier]
    );
    assert_eq!(committed[1].synced_indices[&id], 2);
    let _ = std::fs::remove_dir_all(&dir);
}
