use super::*;
use crate::test_support::prelude::*;
use dpp::state_transition::shielded_transfer_transition::v0::ShieldedTransferTransitionV0;

fn temp_tree_path(tag: &str) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("shielded_tree_test_{tag}_{nanos}.sqlite"))
}

#[test]
fn redrive_roundtrip_rehydration_and_resolution() {
    let path = temp_tree_path("redrive_roundtrip");
    let id = SubwalletId::new([7u8; 32], 0);
    let redrive = fixtures::redrive(
        [1u8; 32],
        [2u8; 32],
        vec![[3u8; 32], [4u8; 32]],
        vec![0xAB; 96],
    );
    {
        let mut store = fixtures::open_store(&path);
        store.arm_redrive(id, redrive.clone()).unwrap();
        assert_eq!(
            store
                .bump_redrive_attempts(id, &redrive.activity_id)
                .unwrap(),
            1
        );
    }
    {
        let store = fixtures::open_store(&path);
        let got = store.pending_redrives(id).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].attempts, 1);
        assert_eq!(got[0].st_bytes, redrive.st_bytes);
        assert_eq!(store.stale_pending_spends(id).unwrap().len(), 2);
    }
    {
        let mut store = fixtures::open_store(&path);
        assert!(store.clear_pending(id, &[3u8; 32]).unwrap());
        assert!(store.pending_redrives(id).unwrap().is_empty());
    }
    {
        let store = fixtures::open_store(&path);
        assert!(store.pending_redrives(id).unwrap().is_empty());
        assert!(store.stale_pending_spends(id).unwrap().is_empty());
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn should_keep_a_private_contact_payment_with_its_record_across_reopen() {
    let path = temp_tree_path("private_contact_payment");
    let wallet_id = [0x5A; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let record = |activity: u8, nullifier: u8| {
        fixtures::redrive(
            [activity; 32],
            [2u8; 32],
            vec![[nullifier; 32]],
            vec![0xAB; 96],
        )
    };
    let payment = PrivateContactPayment {
        sender: [0xB1; 32],
        recipient: [0xA1; 32],
        account_reference: 0x1000_0005,
    };
    {
        let mut store = fixtures::open_store(&path);
        store
            .arm_private_contact_payment(
                id,
                record(1, 3),
                payment,
                &[PrivatePaymentEntry::for_commitment([0xC1; 32])],
                0,
                None,
            )
            .unwrap();
        store.arm_redrive(id, record(4, 6)).unwrap();
        store.bump_redrive_attempts(id, &[1u8; 32]).unwrap();
    }
    {
        let mut store = fixtures::open_store(&path);
        let listed = store
            .private_contact_redrives_for_wallet(wallet_id)
            .unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].0.activity_id, [1u8; 32]);
        assert_eq!(listed[0].0.attempts, 1);
        assert_eq!(listed[0].1, payment);
        assert!(store
            .private_contact_redrives_for_wallet([0x5B; 32])
            .unwrap()
            .is_empty());
        assert!(store.clear_pending(id, &[3u8; 32]).unwrap());
        assert!(store
            .private_contact_redrives_for_wallet(wallet_id)
            .unwrap()
            .is_empty());
        assert!(store.private_contact_payments.is_empty());
    }
    {
        let store = fixtures::open_store(&path);
        assert!(store
            .private_contact_redrives_for_wallet(wallet_id)
            .unwrap()
            .is_empty());
        assert_eq!(store.pending_redrives(id).unwrap().len(), 1);
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn should_drop_a_private_contact_payment_with_its_record() {
    let path = temp_tree_path("private_contact_payment_eviction");
    let wallet_id = [0x5C; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let other = SubwalletId::new([0x5D; 32], 0);
    let record = |activity: u8, nullifier: u8| {
        fixtures::redrive(
            [activity; 32],
            [2u8; 32],
            vec![[nullifier; 32]],
            vec![0xAB; 96],
        )
    };
    let payment = PrivateContactPayment {
        sender: [0xB1; 32],
        recipient: [0xA1; 32],
        account_reference: 5,
    };
    let mut store = fixtures::open_store(&path);
    let arm = |store: &mut FileBackedShieldedStore, id, activity, nullifier| {
        store
            .arm_private_contact_payment(
                id,
                record(activity, nullifier),
                payment,
                &[PrivatePaymentEntry::for_commitment([activity; 32])],
                0,
                None,
            )
            .unwrap();
    };

    let note = fixtures::note([1; 32], [11; 32], 1, vec![]);
    store.save_note(id, &note).unwrap();
    arm(&mut store, id, 1, 11);
    store.mark_spent(id, &[11; 32]).unwrap();
    assert!(store.private_contact_payments.is_empty());

    arm(&mut store, id, 2, 12);
    store.clear_redrive(id, &[2; 32]).unwrap();
    assert!(store.private_contact_payments.is_empty());

    arm(&mut store, id, 3, 13);
    arm(&mut store, other, 4, 14);
    store.purge_subwallet(id).unwrap();
    assert_eq!(
        store
            .private_contact_payments
            .keys()
            .copied()
            .collect::<Vec<_>>(),
        vec![(other, [4; 32])]
    );
    arm(&mut store, id, 5, 15);
    store.purge_wallet(wallet_id).unwrap();
    assert_eq!(
        store
            .private_contact_payments
            .keys()
            .copied()
            .collect::<Vec<_>>(),
        vec![(other, [4; 32])]
    );
    store.purge_all_subwallets().unwrap();
    assert!(store.private_contact_payments.is_empty());
    drop(store);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn identity_debit_guard_with_no_nullifiers_survives_reopen() {
    let path = temp_tree_path("identity_debit_guard");
    let id = SubwalletId::new([9u8; 32], 4);
    let redrive = fixtures::redrive([1u8; 32], [2u8; 32], vec![], vec![0xAB; 96]);
    {
        let mut store = fixtures::open_store(&path);
        store.arm_redrive(id, redrive.clone()).unwrap();
    }
    {
        let store = fixtures::open_store(&path);
        assert_eq!(store.pending_redrives(id).unwrap(), vec![redrive]);
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn should_upgrade_old_redrive_schema_and_preserve_finalized_guard_on_reopen() {
    let path = temp_tree_path("redrive_schema_upgrade");
    let id = SubwalletId::new([0x91; 32], 2);
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE shielded_pending_spends (
            wallet_id BLOB NOT NULL, account_index INTEGER NOT NULL,
            activity_id BLOB NOT NULL, anchor BLOB NOT NULL, nullifiers BLOB NOT NULL,
            st_bytes BLOB NOT NULL, attempts INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY(wallet_id, account_index, activity_id));",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO shielded_pending_spends VALUES (?1, 2, ?2, ?3, ?4, ?5, 0)",
            rusqlite::params![
                id.wallet_id.as_slice(),
                [0x12u8; 32].as_slice(),
                [0x23u8; 32].as_slice(),
                Vec::<u8>::new(),
                vec![0x34u8; 24]
            ],
        )
        .unwrap();
    }
    {
        let mut store = fixtures::open_store(&path);
        let mut record = store.pending_redrives(id).unwrap().remove(0);
        assert!(!record.identity_nonce_finalized);
        assert!(!record.identity_user_abandoned);
        assert_eq!(record.spend_context, None);
        record.identity_nonce_finalized = true;
        record.identity_user_abandoned = true;
        store.arm_redrive(id, record).unwrap();
    }
    {
        let store = fixtures::open_store(&path);
        let records = store.pending_redrives(id).unwrap();
        assert_eq!(records.len(), 1);
        assert!(records[0].identity_nonce_finalized);
        assert!(records[0].identity_user_abandoned);
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn should_reject_corrupt_recovery_metadata_without_discarding_durable_rows() {
    for corruption in [
        "wallet_id = x'01'",
        "activity_id = x'01'",
        "anchor = x'01'",
        "nullifiers = x'01'",
        "account_index = -1",
        "st_bytes = 'not a blob'",
        "identity_nonce_finalized = 2",
        "identity_user_abandoned = -1",
        "identity_user_abandoned = 1, nullifiers = zeroblob(32)",
    ] {
        let path = temp_tree_path("corrupt_recovery_metadata");
        let mut store = fixtures::open_store(&path);
        store
            .arm_redrive(
                SubwalletId::new([1; 32], 2),
                fixtures::redrive([2; 32], [3; 32], vec![], vec![4; 32]),
            )
            .unwrap();
        drop(store);
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute(
            &format!("UPDATE shielded_pending_spends SET {corruption}"),
            [],
        )
        .unwrap();
        let error = match FileBackedShieldedStore::open_path(&path, 100) {
            Ok(_) => panic!("must reject {corruption}"),
            Err(error) => error,
        };
        assert_matches!(
            crate::error::PlatformWalletError::from(error),
            crate::error::PlatformWalletError::ShieldedRecoveryCorrupted { .. }
        );
        let count: u32 = conn
            .query_row("SELECT COUNT(*) FROM shielded_pending_spends", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, 1);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }
}

#[test]
fn should_keep_a_spends_protocol_context_across_a_reopen() {
    use super::super::note_selection::ShieldedFeeKind;

    let path = temp_tree_path("spend_context");
    let id = SubwalletId::new([0x6C; 32], 0);
    let transition: StateTransition = ShieldedTransferTransitionV0 {
        actions: vec![],
        value_balance: 1_000,
        anchor: [0x53; 32],
        proof: vec![],
        binding_signature: [0; 64],
    }
    .into();
    let record = |activity: u8, spend_context| PendingRedrive {
        anchor_height: Some(5),
        spend_context,
        ..fixtures::redrive(
            [activity; 32],
            [0x53; 32],
            vec![[activity ^ 0xFF; 32]],
            transition.serialize_to_bytes().unwrap(),
        )
    };
    let kinds = [
        ShieldedFeeKind::Base,
        ShieldedFeeKind::Unshield,
        ShieldedFeeKind::Withdrawal,
        ShieldedFeeKind::IdentityTopUp,
        ShieldedFeeKind::IdentityCreate { num_keys: 3 },
    ];
    let saved: Vec<PendingRedrive> = kinds
        .into_iter()
        .enumerate()
        .map(|(i, fee_kind)| {
            record(
                i as u8 + 1,
                Some(SpendContext {
                    operation_version: 13,
                    network_version: (i % 2 == 0).then_some(14),
                    fee_kind,
                    planned_fee: 168_934_000 + i as u64,
                }),
            )
        })
        .collect();
    {
        let mut store = fixtures::open_store(&path);
        for redrive in &saved {
            store.arm_redrive(id, redrive.clone()).unwrap();
        }
    }
    let store = fixtures::open_store(&path);
    let mut got = store.pending_redrives(id).unwrap();
    got.sort_by_key(|redrive| redrive.activity_id);
    assert_eq!(got, saved);
    drop(store);

    for damaged in ["x'02000000000000000000000000000000000000000000'", "x'01'"] {
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute(
                &format!("UPDATE shielded_pending_spends SET spend_context = {damaged}"),
                [],
            )
            .unwrap();
        let mut store = fixtures::open_store(&path);
        assert!(
            store.pending_redrives(id).unwrap().is_empty(),
            "{damaged}: not loaded, so never re-broadcast unchecked"
        );
        for record in &saved {
            store
                .save_note(
                    id,
                    &ShieldedNote {
                        position: u64::from(record.activity_id[0]),
                        ..fixtures::note(
                            [record.activity_id[0]; 32],
                            record.nullifiers[0],
                            10,
                            vec![],
                        )
                    },
                )
                .unwrap();
        }
        assert!(
            store.get_unspent_notes(id).unwrap().is_empty(),
            "{damaged}: the notes of an unresolved spend are not selectable"
        );
        assert_eq!(
            store.spendable_balance(id).unwrap(),
            0,
            "{damaged}: nor spendable"
        );
        assert_eq!(
            store.stale_pending_spends(id).unwrap().len(),
            saved.len(),
            "{damaged}: the prune backstop can still release them"
        );
        drop(store);
        let store = fixtures::open_store(&path);
        assert!(store.pending_redrives(id).unwrap().is_empty());
        let rows: u32 = rusqlite::Connection::open(&path)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM shielded_pending_spends", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(rows, saved.len() as u32, "{damaged}: the rows are kept");
    }
    let mut store = fixtures::open_store(&path);
    store
        .save_note(
            id,
            &fixtures::note([1; 32], saved[0].nullifiers[0], 10, vec![]),
        )
        .unwrap();
    store.mark_spent(id, &saved[0].nullifiers[0]).unwrap();
    let rows: u32 = rusqlite::Connection::open(&path)
        .unwrap()
        .query_row("SELECT COUNT(*) FROM shielded_pending_spends", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(rows, saved.len() as u32 - 1);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn should_fail_restoring_a_wallet_whose_saved_association_does_not_read() {
    let path = temp_tree_path("unreadable_private_contact_payment");
    let wallet_id = [0x6A; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let note_transition: StateTransition = ShieldedTransferTransitionV0 {
        actions: vec![],
        value_balance: 1_000,
        anchor: [0x52; 32],
        proof: vec![],
        binding_signature: [0; 64],
    }
    .into();
    let record = PendingRedrive {
        anchor_height: Some(5),
        ..fixtures::redrive(
            [0x11; 32],
            [0x52; 32],
            vec![[0x13; 32]],
            note_transition.serialize_to_bytes().unwrap(),
        )
    };
    let payment = PrivateContactPayment {
        sender: [0xB1; 32],
        recipient: [0xA1; 32],
        account_reference: 5,
    };
    let arm = || {
        let mut store = fixtures::open_store(&path);
        store
            .arm_private_contact_payment(
                id,
                record.clone(),
                payment,
                &[PrivatePaymentEntry::for_commitment([0xC2; 32])],
                0,
                None,
            )
            .unwrap();
    };
    let set = |assignment: &str| {
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute(
                &format!("UPDATE shielded_pending_spends SET {assignment}"),
                [],
            )
            .unwrap();
    };
    let unreadable = |store: &FileBackedShieldedStore| {
        matches!(
            store.private_contact_redrives_for_wallet(wallet_id),
            Err(FileShieldedStoreError::RecoveryCorrupted { .. })
        )
    };

    arm();
    set("private_contact_payment = x'01'");
    let mut store = fixtures::open_store(&path);
    assert!(unreadable(&store));
    assert_eq!(store.pending_redrives(id).unwrap(), vec![record.clone()]);
    assert!(store
        .private_contact_redrives_for_wallet([0x6B; 32])
        .unwrap()
        .is_empty());
    store.clear_redrive(id, &record.activity_id).unwrap();
    assert!(store
        .private_contact_redrives_for_wallet(wallet_id)
        .unwrap()
        .is_empty());
    drop(store);

    arm();
    set("anchor = x'01'");
    let store = fixtures::open_store(&path);
    assert!(store.pending_redrives(id).unwrap().is_empty());
    assert!(unreadable(&store));
    drop(store);

    set(
        "anchor = x'5252525252525252525252525252525252525252525252525252525252525252', \
         private_contact_payment = NULL",
    );
    let store = fixtures::open_store(&path);
    assert_eq!(store.pending_redrives(id).unwrap(), vec![record]);
    assert!(store
        .private_contact_redrives_for_wallet(wallet_id)
        .unwrap()
        .is_empty());
    drop(store);
    let _ = std::fs::remove_file(path);
}

#[test]
fn should_skip_only_damaged_rows_proven_to_spend_shielded_notes() {
    for corruption in [
        "wallet_id = x'01'",
        "activity_id = x'01'",
        "anchor = x'01'",
        "nullifiers = x'01'",
        "account_index = -1",
        "attempts = -1",
        "identity_nonce_finalized = 2",
        "identity_user_abandoned = -1",
        "identity_user_abandoned = 1, nullifiers = zeroblob(32)",
    ] {
        let path = temp_tree_path("damaged_note_spend_recovery");
        let note_id = SubwalletId::new([0x31; 32], 2);
        let guard_id = SubwalletId::new([0x41; 32], 3);
        let note_transition: StateTransition = ShieldedTransferTransitionV0 {
            actions: vec![],
            value_balance: 1_000,
            anchor: [0x51; 32],
            proof: vec![],
            binding_signature: [0; 64],
        }
        .into();
        let guard = fixtures::redrive([0x61; 32], [0x71; 32], vec![], vec![0x81; 32]);
        {
            let mut store = fixtures::open_store(&path);
            store
                .arm_redrive(
                    note_id,
                    fixtures::redrive(
                        [0x21; 32],
                        [0x51; 32],
                        vec![[0x91; 32]],
                        note_transition.serialize_to_bytes().unwrap(),
                    ),
                )
                .unwrap();
            store.arm_redrive(guard_id, guard.clone()).unwrap();
        }
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute(
            &format!("UPDATE shielded_pending_spends SET {corruption} WHERE wallet_id = ?1"),
            [note_id.wallet_id.as_slice()],
        )
        .unwrap();

        let store = FileBackedShieldedStore::open_path(&path, 100)
            .unwrap_or_else(|error| panic!("must tolerate {corruption}: {error}"));
        assert!(store.pending_redrives(note_id).unwrap().is_empty());
        assert!(store.stale_pending_spends(note_id).unwrap().is_empty());
        assert_eq!(store.pending_redrives(guard_id).unwrap(), vec![guard]);
        let count: u32 = conn
            .query_row("SELECT COUNT(*) FROM shielded_pending_spends", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, 2);
        drop(store);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }
}

#[test]
fn should_fail_closed_when_identity_debit_has_note_spend_metadata() {
    use dpp::state_transition::shield_from_identity_transition::v0::ShieldFromIdentityTransitionV0;

    let path = temp_tree_path("identity_debit_note_metadata");
    let id = SubwalletId::new([0xA1; 32], 4);
    let transition: StateTransition = ShieldFromIdentityTransitionV0 {
        identity_id: [0xB1; 32].into(),
        amount: 1_000,
        actions: vec![],
        anchor: [0xC1; 32],
        proof: vec![],
        binding_signature: [0; 64],
        nonce: 7,
        user_fee_increase: 0,
        signature_public_key_id: 1,
        signature: BinaryData::new(vec![]),
    }
    .into();
    {
        let mut store = fixtures::open_store(&path);
        store
            .arm_redrive(
                id,
                fixtures::redrive(
                    [0xD1; 32],
                    [0xC1; 32],
                    vec![],
                    transition.serialize_to_bytes().unwrap(),
                ),
            )
            .unwrap();
    }
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute(
        "UPDATE shielded_pending_spends SET nullifiers = zeroblob(32)",
        [],
    )
    .unwrap();
    assert!(matches!(
        FileBackedShieldedStore::open_path(&path, 100),
        Err(FileShieldedStoreError::RecoveryCorrupted { .. })
    ));
    let count: u32 = conn
        .query_row("SELECT COUNT(*) FROM shielded_pending_spends", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(count, 1);
    drop(conn);
    let _ = std::fs::remove_file(path);
}

#[test]
fn should_fail_closed_for_note_spend_bytes_with_trailing_data() {
    let path = temp_tree_path("note_spend_trailing_data");
    let id = SubwalletId::new([0xE1; 32], 5);
    let transition: StateTransition = ShieldedTransferTransitionV0 {
        actions: vec![],
        value_balance: 1_000,
        anchor: [0xF1; 32],
        proof: vec![],
        binding_signature: [0; 64],
    }
    .into();
    let mut st_bytes = transition.serialize_to_bytes().unwrap();
    st_bytes.push(0xFF);
    {
        let mut store = fixtures::open_store(&path);
        store
            .arm_redrive(
                id,
                fixtures::redrive([0xD2; 32], [0xF1; 32], vec![[0xC2; 32]], st_bytes),
            )
            .unwrap();
    }
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute("UPDATE shielded_pending_spends SET wallet_id = x'01'", [])
        .unwrap();
    assert!(matches!(
        FileBackedShieldedStore::open_path(&path, 100),
        Err(FileShieldedStoreError::RecoveryCorrupted { .. })
    ));
    let count: u32 = conn
        .query_row("SELECT COUNT(*) FROM shielded_pending_spends", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(count, 1);
    drop(conn);
    let _ = std::fs::remove_file(path);
}

#[test]
fn should_keep_retry_state_when_persisting_nonce_finality_fails() {
    let path = temp_tree_path("redrive_park_failure");
    let id = SubwalletId::new([0x91; 32], 2);
    let record = fixtures::redrive([0x12; 32], [0x23; 32], vec![], vec![0x34; 24]);
    {
        let mut store = fixtures::open_store(&path);
        store.arm_redrive(id, record.clone()).unwrap();
        store.pending_conn.lock().unwrap().execute_batch("CREATE TRIGGER reject_redrive_insert BEFORE INSERT ON shielded_pending_spends BEGIN SELECT RAISE(FAIL, 'injected insert failure'); END;").unwrap();
        let mut parked = record.clone();
        parked.identity_nonce_finalized = true;
        assert!(store.arm_redrive(id, parked).is_err());
        assert_eq!(store.pending_redrives(id).unwrap(), vec![record.clone()]);
    }
    let store = fixtures::open_store(&path);
    assert_eq!(store.pending_redrives(id).unwrap(), vec![record]);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn clear_redrive_sql_failure_keeps_memory_and_durable_guard() {
    let path = temp_tree_path("clear_redrive_failure");
    let id = SubwalletId::new([0x91; 32], 2);
    let redrive = fixtures::redrive([0x12; 32], [0x23; 32], vec![], vec![0x34; 24]);
    {
        let mut store = fixtures::open_store(&path);
        store.arm_redrive(id, redrive.clone()).unwrap();
        store
            .pending_conn
            .lock()
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER reject_redrive_delete \
                 BEFORE DELETE ON shielded_pending_spends \
                 BEGIN SELECT RAISE(FAIL, 'injected delete failure'); END;",
            )
            .unwrap();

        assert!(store.clear_redrive(id, &redrive.activity_id).is_err());
        assert_eq!(store.pending_redrives(id).unwrap(), vec![redrive.clone()]);
    }
    {
        let store = fixtures::open_store(&path);
        assert_eq!(store.pending_redrives(id).unwrap(), vec![redrive]);
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn account_purge_durably_retains_identity_guard_only() {
    let path = temp_tree_path("purge_subwallet_identity_guard");
    let wallet_id = [0xA4; 32];
    let id = SubwalletId::new(wallet_id, 8);
    let identity_guard = PendingRedrive {
        attempts: 5,
        ..fixtures::redrive([0x15; 32], [0x26; 32], vec![], vec![0x37; 24])
    };
    let note_spend = PendingRedrive {
        attempts: 1,
        ..fixtures::redrive([0x48; 32], [0x59; 32], vec![[0x6A; 32]], vec![0x7B; 24])
    };
    {
        let mut store = fixtures::open_store(&path);
        store.arm_redrive(id, identity_guard.clone()).unwrap();
        store.arm_redrive(id, note_spend).unwrap();
        store.purge_subwallet(id).unwrap();
        assert_eq!(
            store.pending_redrives(id).unwrap(),
            vec![identity_guard.clone()]
        );
    }
    {
        let store = fixtures::open_store(&path);
        assert_eq!(
            store.pending_redrives_for_wallet(wallet_id).unwrap(),
            vec![(id, identity_guard)]
        );
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn purge_clears_durable_redrive_rows_but_tree_reset_does_not() {
    let path = temp_tree_path("purge_redrive");
    let id_a = SubwalletId::new([0xA1; 32], 0);
    let id_b = SubwalletId::new([0xB2; 32], 0);
    let redrive = |activity: u8, nf: u8| {
        fixtures::redrive([activity; 32], [0x22; 32], vec![[nf; 32]], vec![0xCD; 32])
    };

    {
        let mut store = fixtures::open_store(&path);
        store.arm_redrive(id_a, redrive(0x01, 0x0A)).unwrap();
        store.arm_redrive(id_b, redrive(0x02, 0x0B)).unwrap();

        store.reset_commitment_tree().unwrap();
        assert_eq!(store.pending_redrives(id_a).unwrap().len(), 1);
        assert_eq!(store.pending_redrives(id_b).unwrap().len(), 1);

        store.purge_wallet(id_a.wallet_id).unwrap();
        assert!(store.pending_redrives(id_a).unwrap().is_empty());
        assert_eq!(store.pending_redrives(id_b).unwrap().len(), 1);
    }
    {
        let store = fixtures::open_store(&path);
        assert!(store.pending_redrives(id_a).unwrap().is_empty());
        assert_eq!(store.pending_redrives(id_b).unwrap().len(), 1);
    }
    {
        let mut store = fixtures::open_store(&path);
        store.purge_all_subwallets().unwrap();
        assert!(store.pending_redrives(id_b).unwrap().is_empty());
    }
    {
        let store = fixtures::open_store(&path);
        assert!(store.pending_redrives(id_b).unwrap().is_empty());
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn should_keep_a_note_spent_when_a_stale_copy_is_re_saved() {
    let path = temp_tree_path("stale_resave_keeps_spent");
    let id = SubwalletId::new([0x9; 32], 0);
    let nf = [0x3B; 32];
    let stale = ShieldedNote {
        block_height: 10,
        ..fixtures::note([0x1; 32], nf, 500, vec![0u8; 115])
    };
    let mut store = fixtures::open_store(&path);
    store.save_note(id, &stale).unwrap();
    assert!(store.mark_spent(id, &nf).unwrap());
    store.save_note(id, &stale).unwrap();
    assert!(store.is_note_spent(id, &nf).unwrap());
    assert!(store.get_unspent_notes(id).unwrap().is_empty());
    drop(store);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn mark_spent_on_restored_spent_note_clears_durable_redrive() {
    let path = temp_tree_path("mark_spent_idempotent");
    let id = SubwalletId::new([0x9; 32], 0);
    let nf = [0x3A; 32];
    let note = ShieldedNote {
        position: 0,
        cmx: [0x1; 32],
        nullifier: nf,
        block_height: 10,
        is_spent: true,
        value: 500,
        note_data: vec![0u8; 115],
    };
    {
        let mut store = fixtures::open_store(&path);
        store.save_note(id, &note).unwrap();
        store
            .arm_redrive(
                id,
                fixtures::redrive([0x7; 32], [0x22; 32], vec![nf], vec![0xEF; 32]),
            )
            .unwrap();

        let newly = store.mark_spent(id, &nf).unwrap();
        assert!(!newly);
        assert!(store.pending_redrives(id).unwrap().is_empty());
    }
    {
        let store = fixtures::open_store(&path);
        assert!(store.pending_redrives(id).unwrap().is_empty());
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn all_marked_tree_witnesses_every_position_after_reload() {
    let path = temp_tree_path("all_marked");
    let mut store = fixtures::open_store(&path);

    const N: u64 = 6;
    for i in 0..N {
        let mut cmx = [0u8; 32];
        cmx[0] = (i as u8) + 1; // distinct non-zero leaves
        store.append_commitment(&cmx, true).unwrap();
    }
    store.checkpoint_tree(N as u32).unwrap();

    drop(store);
    let store = fixtures::open_store(&path);

    let mut failures = Vec::new();
    for pos in 0..N {
        match store.witness(pos) {
            Ok(Some(_)) => {}
            Ok(None) => failures.push(format!("position {pos}: witness returned None")),
            Err(e) => failures.push(format!("position {pos}: {e}")),
        }
    }

    let _ = std::fs::remove_file(&path);

    assert!(
        failures.is_empty(),
        "every position in a fully-marked tree must be witnessable, but: {failures:?}"
    );
}

#[test]
fn tree_size_tracks_leaf_count_across_reload() {
    let path = temp_tree_path("tree_size");
    let mut store = fixtures::open_store(&path);

    assert_eq!(store.tree_size().unwrap(), 0);

    const N: u64 = 6;
    for i in 0..N {
        let mut cmx = [0u8; 32];
        cmx[0] = (i as u8) + 1;
        store.append_commitment(&cmx, true).unwrap();
        assert_eq!(store.tree_size().unwrap(), i + 1);
    }
    store.checkpoint_tree(N as u32).unwrap();

    drop(store);
    let store = fixtures::open_store(&path);

    let size = store.tree_size().unwrap();
    let _ = std::fs::remove_file(&path);

    assert_eq!(size, N);
}

#[test]
fn reset_commitment_tree_empties_and_allows_reappend_from_zero() {
    let path = temp_tree_path("reset");
    let mut store = fixtures::open_store(&path);

    const N: u64 = 6;
    for i in 0..N {
        let mut cmx = [0u8; 32];
        cmx[0] = (i as u8) + 1;
        store.append_commitment(&cmx, true).unwrap();
    }
    store.checkpoint_tree(N as u32).unwrap();
    assert_eq!(store.tree_size().unwrap(), N);

    store.reset_commitment_tree().unwrap();
    assert_eq!(store.tree_size().unwrap(), 0);

    let mut cmx = [0u8; 32];
    cmx[0] = 42;
    store.append_commitment(&cmx, true).unwrap();
    assert_eq!(store.tree_size().unwrap(), 1);
    store.checkpoint_tree(1).unwrap();

    drop(store);
    let store = fixtures::open_store(&path);
    let size = store.tree_size().unwrap();
    let _ = std::fs::remove_file(&path);

    assert_eq!(size, 1);
}

#[test]
fn reset_commitment_tree_flushes_to_main_db_file_not_just_wal() {
    let path = temp_tree_path("reset_durable");
    let mut store = fixtures::open_store(&path);

    const N: u64 = 6;
    for i in 0..N {
        let mut cmx = [0u8; 32];
        cmx[0] = (i as u8) + 1;
        store.append_commitment(&cmx, true).unwrap();
    }
    store.checkpoint_tree(N as u32).unwrap();
    assert_eq!(store.tree_size().unwrap(), N);

    store.reset_commitment_tree().unwrap();
    assert_eq!(store.tree_size().unwrap(), 0);

    let uri = format!("file:{}?immutable=1", path.display());
    let main_only = rusqlite::Connection::open_with_flags(
        &uri,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_URI,
    )
    .unwrap();
    let shard_rows: i64 = main_only
        .query_row("SELECT COUNT(*) FROM commitment_tree_shards", [], |r| {
            r.get(0)
        })
        .unwrap();
    drop(main_only);
    let _ = std::fs::remove_file(&path);

    assert_eq!(shard_rows, 0);
}

#[test]
fn depth0_spend_anchor_mid_block_is_not_a_recorded_block_boundary_anchor() {
    use grovedb_commitment_tree::ExtractedNoteCommitment;

    let path = temp_tree_path("anchor_midblock");
    let mut store = fixtures::open_store(&path);

    let cmx = |b: u8| {
        let mut c = [0u8; 32];
        c[0] = b;
        c
    };

    for b in 1..=3u8 {
        store.append_commitment(&cmx(b), true).unwrap();
    }
    store.checkpoint_tree(3).unwrap();
    let recorded_after_block1 = store.tree_anchor().unwrap();

    store.append_commitment(&cmx(4), true).unwrap();
    store.checkpoint_tree(4).unwrap();
    let wallet_depth0_mid_block = store.tree_anchor().unwrap();

    let cmx0 = ExtractedNoteCommitment::from_bytes(&cmx(1))
        .into_option()
        .unwrap();
    let spend_anchor = store.witness(0).unwrap().unwrap().root(cmx0).to_bytes();
    assert_eq!(spend_anchor, wallet_depth0_mid_block);

    store.append_commitment(&cmx(5), true).unwrap();
    store.append_commitment(&cmx(6), true).unwrap();
    store.checkpoint_tree(6).unwrap();
    let recorded_after_block2 = store.tree_anchor().unwrap();

    let _ = std::fs::remove_file(&path);

    assert_ne!(wallet_depth0_mid_block, recorded_after_block1);
    assert_ne!(wallet_depth0_mid_block, recorded_after_block2);
    assert_ne!(recorded_after_block1, recorded_after_block2);
}

fn private_document_create_bytes(commitment: u8) -> Vec<u8> {
    use dpp::shielded::SerializedAction;
    use dpp::state_transition::private_document_create_from_shielded_pool_transition::methods::PrivateDocumentCreateFromShieldedPoolTransitionMethodsV0;
    use dpp::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;
    use dpp::version::PlatformVersion;

    let action = SerializedAction {
        nullifier: [1; 32],
        rk: [2; 32],
        cmx: [3; 32],
        encrypted_note: vec![4; 216],
        cv_net: [5; 32],
        spend_auth_sig: [6; 64],
    };
    let mut entry = vec![commitment; 32];
    entry.extend_from_slice(&[0; 557]);
    PrivateDocumentCreateFromShieldedPoolTransition::try_from_bundle(
        Identifier::from([0x44; 32]),
        "privateContactRequest".to_string(),
        vec![BinaryData::new(entry)],
        vec![action.clone(), action],
        0,
        [7; 32],
        vec![8; 64],
        [9; 64],
        PlatformVersion::latest(),
    )
    .unwrap()
    .serialize_to_bytes()
    .unwrap()
}

#[test]
fn should_commit_recovery_records_at_full_sync() {
    let path = temp_tree_path("recovery_full_sync");
    let store = fixtures::open_store(&path);
    let synchronous = |conn: &rusqlite::Connection| {
        conn.pragma_query_value(None, "synchronous", |row| row.get::<_, i64>(0))
            .unwrap()
    };
    let recovery = store.pending_conn.lock().unwrap();
    assert_eq!(synchronous(&recovery), 2);
    drop(recovery);
    let tree = FileBackedShieldedStore::open_tuned_connection(&path).unwrap();
    assert_eq!(synchronous(&tree), 1);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn should_keep_a_journal_record_until_it_is_discharged() {
    let path = temp_tree_path("journal_lifecycle");
    let wallet_id = [0x5A; 32];
    let id = SubwalletId::new(wallet_id, 1);
    let payment = PrivateContactPayment {
        sender: [0xB1; 32],
        recipient: [0xA1; 32],
        account_reference: 7,
    };
    let redrive = fixtures::redrive(
        [0x21; 32],
        [0x22; 32],
        vec![[0x23; 32], [0x24; 32]],
        private_document_create_bytes(0xC3),
    );
    let expected = PrivatePaymentRecord {
        account_index: 1,
        activity_id: redrive.activity_id,
        anchor: redrive.anchor,
        anchor_height: Some(0),
        commitment: [0xC3; 32],
        payment,
        nullifiers: redrive.nullifiers.clone(),
        entry_hash: Some([0; 32]),
        store_position: None,
    };
    let mut store = fixtures::open_store(&path);
    assert!(!store
        .private_payment_journal_open(wallet_id)
        .expect("open?"));
    for nullifier in &redrive.nullifiers {
        store.mark_pending(id, nullifier).unwrap();
    }
    store
        .arm_private_contact_payment(
            id,
            redrive.clone(),
            payment,
            &[PrivatePaymentEntry::for_commitment([0xC3; 32])],
            0,
            None,
        )
        .unwrap();
    assert!(store
        .private_payment_journal_open(wallet_id)
        .expect("open?"));
    assert_eq!(
        store.private_payment_journal(wallet_id).unwrap(),
        vec![expected.clone()]
    );
    assert!(store.clear_pending(id, &[0x23; 32]).unwrap());
    assert!(store.pending_redrives(id).unwrap().is_empty());
    store.purge_subwallet(id).unwrap();
    store.purge_wallet(wallet_id).unwrap();
    store.purge_all_subwallets().unwrap();
    drop(store);
    let mut store = fixtures::open_store(&path);
    assert!(store
        .private_payment_journal_open(wallet_id)
        .expect("open?"));
    assert_eq!(
        store.private_payment_journal(wallet_id).unwrap(),
        vec![expected]
    );
    assert!(store
        .private_payment_journal([0x5B; 32])
        .expect("another wallet's")
        .is_empty());
    assert!(store
        .discharge_private_payment(wallet_id, &[0xC3; 32])
        .unwrap());
    drop(store);
    let store = fixtures::open_store(&path);
    assert!(store.private_payment_journal(wallet_id).unwrap().is_empty());
    let _ = std::fs::remove_file(&path);
}

#[test]
fn should_open_the_recovery_connection_with_full_syncs() {
    let path = temp_tree_path("recovery_pragmas");
    let conn = FileBackedShieldedStore::open_recovery_connection(&path).unwrap();
    let fullfsync: i64 = conn
        .pragma_query_value(None, "fullfsync", |row| row.get(0))
        .unwrap();
    let synchronous: i64 = conn
        .pragma_query_value(None, "synchronous", |row| row.get(0))
        .unwrap();
    assert_eq!(fullfsync, 1);
    assert_eq!(synchronous, 2);
    drop(conn);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn should_bound_heightless_anchors_by_the_largest_tree_the_store_held() {
    let path = temp_tree_path("largest_tree");
    let append = |store: &mut FileBackedShieldedStore, leaves: u8| {
        for leaf in 0..leaves {
            store.append_commitment(&[leaf + 1; 32], true).unwrap();
        }
    };
    let mut store = fixtures::open_store(&path);
    assert_eq!(store.legacy_anchor_tree_bound(), None);
    append(&mut store, 3);
    assert_eq!(store.legacy_anchor_tree_bound(), None);
    store.reset_commitment_tree().unwrap();
    append(&mut store, 1);
    drop(store);
    let mut store = fixtures::open_store(&path);
    assert_eq!(store.tree_size().unwrap(), 1);
    assert_eq!(store.legacy_anchor_tree_bound(), Some(3));
    append(&mut store, 4);
    drop(store);
    let store = fixtures::open_store(&path);
    assert_eq!(store.legacy_anchor_tree_bound(), Some(5));
    let _ = std::fs::remove_file(&path);
}

#[test]
fn should_retire_an_undelivered_spend_with_its_journal_records_in_one_write() {
    let payment = PrivateContactPayment {
        sender: [0xB1; 32],
        recipient: [0xA1; 32],
        account_reference: 7,
    };
    let commitment = [0xC4; 32];
    for case in ["retired", "write fails", "re-broadcast claimed"] {
        let path = temp_tree_path("retire_undelivered");
        let wallet_id = [0x5C; 32];
        let id = SubwalletId::new(wallet_id, 0);
        let redrive = fixtures::redrive(
            [0x31; 32],
            [0x32; 32],
            vec![[0x33; 32]],
            private_document_create_bytes(0xC4),
        );
        let mut store = fixtures::open_store(&path);
        store.mark_pending(id, &[0x33; 32]).unwrap();
        store
            .arm_private_contact_payment(
                id,
                redrive.clone(),
                payment,
                &[PrivatePaymentEntry::for_commitment(commitment)],
                0,
                None,
            )
            .unwrap();
        match case {
            "write fails" => store
                .pending_conn
                .lock()
                .unwrap()
                .execute_batch(
                    "CREATE TRIGGER reject_journal_delete BEFORE DELETE ON \
                     shielded_private_payment_journal BEGIN SELECT RAISE(FAIL, \
                     'injected delete failure'); END;",
                )
                .unwrap(),
            "re-broadcast claimed" => {
                assert_eq!(
                    store
                        .bump_redrive_attempts(id, &redrive.activity_id)
                        .unwrap(),
                    1
                );
            }
            _ => {}
        }
        let retired = store.retire_undelivered_spend(id, &redrive.activity_id, &[commitment]);
        match case {
            "retired" => assert!(retired.unwrap(), "{case}"),
            "write fails" => assert!(retired.is_err(), "{case}: {retired:?}"),
            _ => assert!(!retired.unwrap(), "{case}"),
        }
        let kept = case != "retired";
        let both = |store: &FileBackedShieldedStore| {
            (
                store.pending_redrives(id).unwrap().len(),
                store.private_payment_journal(wallet_id).unwrap().len(),
            )
        };
        let expected = if kept { (1, 1) } else { (0, 0) };
        assert_eq!(both(&store), expected, "{case}: in memory");
        drop(store);
        let reopened = fixtures::open_store(&path);
        assert_eq!(both(&reopened), expected, "{case}: reopened");
        drop(reopened);
        let _ = std::fs::remove_file(&path);
    }
}

#[test]
fn should_fail_reading_a_journal_whose_record_does_not_read() {
    for (damage, other_wallet_reads) in [
        (
            "UPDATE shielded_private_payment_journal SET record = x'01'",
            true,
        ),
        (
            "UPDATE shielded_private_payment_journal SET commitment = x'02'",
            true,
        ),
        (
            "UPDATE shielded_private_payment_journal SET wallet_id = x'03'",
            false,
        ),
    ] {
        let path = temp_tree_path("journal_damage");
        let wallet_id = [0x6A; 32];
        let id = SubwalletId::new(wallet_id, 0);
        let payment = PrivateContactPayment {
            sender: [0xB2; 32],
            recipient: [0xA2; 32],
            account_reference: 1,
        };
        {
            let mut store = fixtures::open_store(&path);
            store
                .arm_private_contact_payment(
                    id,
                    fixtures::redrive(
                        [0x31; 32],
                        [0x32; 32],
                        vec![[0x33; 32]],
                        private_document_create_bytes(0xD4),
                    ),
                    payment,
                    &[PrivatePaymentEntry::for_commitment([0xD4; 32])],
                    0,
                    None,
                )
                .unwrap();
            store
                .pending_conn
                .lock()
                .unwrap()
                .execute(damage, [])
                .unwrap();
        }
        let store = fixtures::open_store(&path);
        assert_matches!(
            store.private_payment_journal(wallet_id),
            Err(FileShieldedStoreError::RecoveryCorrupted { .. }),
            "{damage}"
        );
        assert_eq!(
            store.private_payment_journal([0x6B; 32]).is_ok(),
            other_wallet_reads,
            "{damage}"
        );
        let rows: i64 = store
            .pending_conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM shielded_private_payment_journal",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(rows, 1, "{damage}: the record stays");
        let _ = std::fs::remove_file(&path);
    }
}

#[test]
fn should_retain_and_skip_a_damaged_private_document_payment_row() {
    let path = temp_tree_path("damaged_private_document_row");
    let wallet_id = [0x7A; 32];
    let id = SubwalletId::new(wallet_id, 0);
    {
        let mut store = fixtures::open_store(&path);
        store
            .arm_redrive(
                id,
                fixtures::redrive(
                    [0x41; 32],
                    [0x42; 32],
                    vec![[0x43; 32]],
                    private_document_create_bytes(0xE5),
                ),
            )
            .unwrap();
        store
            .pending_conn
            .lock()
            .unwrap()
            .execute("UPDATE shielded_pending_spends SET anchor = x'01'", [])
            .unwrap();
    }
    let store = fixtures::open_store(&path);
    assert!(store.pending_redrives(id).unwrap().is_empty());
    assert_matches!(
        store.private_contact_redrives_for_wallet(wallet_id),
        Err(FileShieldedStoreError::RecoveryCorrupted { .. })
    );
    assert!(store
        .private_contact_redrives_for_wallet([0x7B; 32])
        .is_ok());
    let _ = std::fs::remove_file(&path);
}

#[test]
fn should_raise_the_balance_change_signal_on_every_balance_mutation() {
    let path = temp_tree_path("balance_signal");
    let mut store = fixtures::open_store(&path);
    let mut changes = store.balance_change_signal().subscribe();
    changes.borrow_and_update();
    let id = SubwalletId::new([0x31; 32], 0);
    let note = |n: u8, value: u64| ShieldedNote {
        position: u64::from(n),
        ..fixtures::note([n; 32], [n; 32], value, vec![n; 115])
    };
    let redrive = |activity: u8, nullifier: u8| {
        fixtures::redrive(
            [activity; 32],
            [2u8; 32],
            vec![[nullifier; 32]],
            vec![0xAB; 96],
        )
    };
    let mut assert_raised = |name: &str| {
        assert!(
            changes.has_changed().unwrap(),
            "{name} must raise the balance change signal"
        );
        changes.borrow_and_update();
    };

    store.save_note(id, &note(1, 100)).unwrap();
    assert_raised("save_note");
    store.mark_pending(id, &[1; 32]).unwrap();
    assert_raised("mark_pending");
    store.clear_pending(id, &[1; 32]).unwrap();
    assert_raised("clear_pending");
    store.mark_pending_by(id, &[1; 32], 9).unwrap();
    assert_raised("mark_pending_by");
    store
        .set_pending_spend(id, &[1; 32], [2; 32], [3; 32], None)
        .unwrap();
    assert_raised("set_pending_spend");
    store.note_anchor_recorded(id, &[2; 32], 5).unwrap();
    assert_raised("note_anchor_recorded");
    store.clear_pending_reserved_by(id, &[1; 32], 9).unwrap();
    assert_raised("clear_pending_reserved_by");
    store.arm_redrive(id, redrive(4, 1)).unwrap();
    assert_raised("arm_redrive");
    store.bump_redrive_attempts(id, &[4; 32]).unwrap();
    assert_raised("bump_redrive_attempts");
    store.clear_redrive(id, &[4; 32]).unwrap();
    assert_raised("clear_redrive");
    store.arm_redrive(id, redrive(5, 1)).unwrap();
    assert_raised("arm_redrive");
    assert!(store.retire_undelivered_spend(id, &[5; 32], &[]).unwrap());
    assert_raised("retire_undelivered_spend");
    store.mark_spent(id, &[1; 32]).unwrap();
    assert_raised("mark_spent");
    store.set_last_synced_note_index(id, 7).unwrap();
    assert_raised("set_last_synced_note_index");
    store.restore_balance_metadata(id, 9, true, false);
    assert_raised("restore_balance_metadata");
    store.purge_subwallet(id).unwrap();
    assert_raised("purge_subwallet");
    store.save_note(id, &note(2, 50)).unwrap();
    assert_raised("save_note");
    store.purge_wallet(id.wallet_id).unwrap();
    assert_raised("purge_wallet");
    store.save_note(id, &note(3, 50)).unwrap();
    assert_raised("save_note");
    store.purge_all_subwallets().unwrap();
    assert_raised("purge_all_subwallets");

    let _ = store.local_account_balance(id).unwrap();
    let _ = store.get_unspent_notes(id).unwrap();
    assert!(!changes.has_changed().unwrap());
    drop(store);
    let _ = std::fs::remove_file(&path);
}

fn remove_store_files(path: &Path) {
    for suffix in ["", "-wal", "-shm", ".lock"] {
        let mut file = path.as_os_str().to_owned();
        file.push(suffix);
        let _ = std::fs::remove_file(file);
    }
}

fn assert_already_open<T>(result: Result<T, FileShieldedStoreError>, path: &Path) {
    match result {
        Err(FileShieldedStoreError::AlreadyOpen { path: refused }) => {
            assert_eq!(refused, path)
        }
        Err(other) => panic!("expected AlreadyOpen, got {other}"),
        Ok(_) => panic!("a second open of a live store must be refused"),
    }
}

fn temp_store_dir(tag: &str) -> PathBuf {
    let dir = temp_tree_path(tag).with_extension("d");
    std::fs::create_dir(&dir).unwrap();
    dir
}

fn relative_to_cwd(path: &Path) -> PathBuf {
    let cwd = std::env::current_dir().unwrap();
    let mut relative = PathBuf::new();
    for _ in cwd.components().skip(1) {
        relative.push("..");
    }
    relative.join(path.strip_prefix("/").unwrap())
}

fn assert_symlink_refused<T>(result: Result<T, FileShieldedStoreError>, path: &Path) {
    match result {
        Err(FileShieldedStoreError::DatabasePathIsSymlink { path: refused }) => {
            assert_eq!(refused, path)
        }
        Err(other) => panic!("expected DatabasePathIsSymlink, got {other}"),
        Ok(_) => panic!("a symlinked database path must be refused"),
    }
}

#[test]
#[cfg(unix)]
fn should_create_the_lock_file_private_to_its_owner() {
    use std::os::unix::fs::PermissionsExt;
    let path = temp_tree_path("store_lock_mode");
    let store = fixtures::open_store(&path);
    let mut lock_path = path.as_os_str().to_owned();
    lock_path.push(".lock");
    let mode = std::fs::metadata(&lock_path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    drop(store);
    remove_store_files(&path);
}

#[test]
fn should_refuse_a_second_open_of_a_live_store() {
    let path = temp_tree_path("store_owner_lock");
    let id = SubwalletId::new([0xDF; 32], 0);
    let note = fixtures::note([0xF3; 32], [0xF4; 32], 1_000, vec![]);
    let redrive = PendingRedrive {
        anchor_height: Some(1),
        ..fixtures::redrive([0x74; 32], [0x75; 32], vec![note.nullifier], vec![0xAB; 96])
    };
    let mut first = fixtures::open_store(&path);
    assert_already_open(FileBackedShieldedStore::open_path(&path, 100), &path);

    first.save_note(id, &note).unwrap();
    assert!(first.mark_pending(id, &note.nullifier).unwrap());
    first.arm_redrive(id, redrive).unwrap();
    assert!(first.get_unspent_notes(id).unwrap().is_empty());
    assert_already_open(FileBackedShieldedStore::open_path(&path, 100), &path);
    assert_matches!(
        PlatformWalletError::from(FileShieldedStoreError::AlreadyOpen { path: path.clone() }),
        PlatformWalletError::ShieldedStoreError(message)
            if message.contains(&path.display().to_string()));

    drop(first);
    let mut second = fixtures::open_store(&path);
    second.save_note(id, &note).unwrap();
    assert!(second.get_unspent_notes(id).unwrap().is_empty());
    drop(second);
    remove_store_files(&path);
}

#[cfg(unix)]
#[test]
fn should_refuse_a_symlinked_database_file() {
    let dir = temp_store_dir("db_file_symlink");
    let real = dir.join("real.sqlite");
    let alias = dir.join("alias.sqlite");
    std::os::unix::fs::symlink(&real, &alias).unwrap();

    assert_symlink_refused(FileBackedShieldedStore::open_path(&alias, 100), &alias);
    assert!(!real.exists());
    assert!(!dir.join("alias.sqlite.lock").exists());

    let live = fixtures::open_store(&real);
    assert_symlink_refused(FileBackedShieldedStore::open_path(&alias, 100), &alias);
    assert_matches!(
        PlatformWalletError::from(FileShieldedStoreError::DatabasePathIsSymlink {
            path: alias.clone()
        }),
        PlatformWalletError::ShieldedStoreError(message)
            if message.contains(&alias.display().to_string()));
    drop(live);

    assert_symlink_refused(FileBackedShieldedStore::open_path(&alias, 100), &alias);
    let reopened = FileBackedShieldedStore::open_path(&real, 100).unwrap();
    drop(reopened);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[cfg(unix)]
#[test]
fn should_reach_one_lock_through_every_spelling_of_one_database() {
    let dir = temp_store_dir("db_spellings");
    let real_dir = dir.join("real");
    std::fs::create_dir(&real_dir).unwrap();
    let link_dir = dir.join("link");
    std::os::unix::fs::symlink(&real_dir, &link_dir).unwrap();
    let canonical = real_dir.canonicalize().unwrap().join("db.sqlite");
    let through_link = link_dir.join("db.sqlite");
    let relative = relative_to_cwd(&canonical);
    assert!(relative.is_relative());

    for (first, second) in [
        (&through_link, &canonical),
        (&canonical, &relative),
        (&relative, &through_link),
    ] {
        let live = fixtures::open_store(first);
        assert_already_open(FileBackedShieldedStore::open_path(second, 100), second);
        drop(live);
    }
    assert!(canonical.exists());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[cfg(unix)]
#[test]
fn should_keep_its_file_after_its_directory_link_moves() {
    let dir = temp_store_dir("db_link_moves");
    let opened_dir = dir.join("opened");
    let other_dir = dir.join("other");
    std::fs::create_dir(&opened_dir).unwrap();
    std::fs::create_dir(&other_dir).unwrap();
    let link_dir = dir.join("link");
    std::os::unix::fs::symlink(&opened_dir, &link_dir).unwrap();

    let mut store = FileBackedShieldedStore::open_path(link_dir.join("db.sqlite"), 100).unwrap();
    store.append_commitment(&[0x31; 32], true).unwrap();
    std::fs::remove_file(&link_dir).unwrap();
    std::os::unix::fs::symlink(&other_dir, &link_dir).unwrap();

    store.reset_commitment_tree().unwrap();
    assert_eq!(store.tree_size().unwrap(), 0);
    assert!(!other_dir.join("db.sqlite").exists());
    drop(store);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn should_release_its_lock_after_a_failed_open() {
    let path = temp_tree_path("failed_open_lock");
    std::fs::create_dir(&path).unwrap();
    match FileBackedShieldedStore::open_path(&path, 100) {
        Err(FileShieldedStoreError::AlreadyOpen { .. }) => {
            panic!("nothing else owns the path")
        }
        Err(_) => {}
        Ok(_) => panic!("a directory is not a database"),
    }
    std::fs::remove_dir(&path).unwrap();
    let store = FileBackedShieldedStore::open_path(&path, 100).unwrap();
    drop(store);
    remove_store_files(&path);
}

// ── Lifecycle admission (#4313) ────────────────────────────────────
//
// The fence's whole point is that it works between store INSTANCES, which
// is what a coordinator-local `tokio::sync::Mutex` cannot do: every test
// below that matters opens two `FileBackedShieldedStore`s on the same file,
// exactly as two `NetworkShieldedCoordinator`s (or two processes) would.

/// The reserved account claim records live under, mirrored here so these
/// tests exercise the real key space.
const CLAIM_ACCOUNT: u32 = u32::MAX;

fn admission_record(activity: u8) -> PendingRedrive {
    PendingRedrive {
        activity_id: [activity; 32],
        anchor: [0x0A; 32],
        nullifiers: vec![[0x0B; 32]],
        st_bytes: vec![0xCD; 64],
        attempts: 0,
        identity_index: None,
        identity_nonce_finalized: false,
        identity_user_abandoned: false,
        anchor_height: None,
        spend_context: None,
    }
}

/// A destructive barrier taken by one store instance REFUSES a claim
/// admitted through a different instance on the same file.
///
/// This is the interleaving the coordinator-local guard cannot cover: the
/// two stores share the SQLite file and nothing else.
#[test]
fn a_barrier_in_one_store_instance_refuses_a_claim_in_another() {
    let path = temp_tree_path("admission_barrier_blocks");
    let wallet_id: WalletId = [0x21; 32];
    let mut purger = FileBackedShieldedStore::open_path(&path, 8).expect("store a");
    let mut claimer = FileBackedShieldedStore::open_file_view(&path, 8).expect("store b");
    let now = 1_000_000;

    let barrier = AdmissionToken::new();
    assert_eq!(
        purger
            .begin_destructive_admission(Some(wallet_id), barrier, now, 60_000)
            .expect("barrier"),
        0,
        "no claim is in flight yet"
    );

    assert!(
        !claimer
            .begin_claim_admission(wallet_id, AdmissionToken::new(), now, 60_000)
            .expect("claim admission"),
        "a claim must be refused while another instance holds destructive admission"
    );

    // Releasing the barrier lets claims back in.
    purger
        .end_destructive_admission(barrier)
        .expect("release barrier");
    assert!(claimer
        .begin_claim_admission(wallet_id, AdmissionToken::new(), now, 60_000)
        .expect("claim admission"));

    drop((purger, claimer));
    let _ = std::fs::remove_file(&path);
}

/// The other order: a claim lease taken through one instance is COUNTED by
/// a destructive admission taken through another, so the purge waits
/// instead of deleting the record out from under an in-flight claim.
#[test]
fn a_live_claim_in_one_store_instance_is_counted_by_another() {
    let path = temp_tree_path("admission_lease_counted");
    let wallet_id: WalletId = [0x22; 32];
    let mut claimer = FileBackedShieldedStore::open_path(&path, 8).expect("store a");
    let mut purger = FileBackedShieldedStore::open_file_view(&path, 8).expect("store b");
    let now = 1_000_000;

    let lease = AdmissionToken::new();
    assert!(claimer
        .begin_claim_admission(wallet_id, lease, now, 60_000)
        .expect("claim admission"));

    assert_eq!(
        purger
            .begin_destructive_admission(Some(wallet_id), AdmissionToken::new(), now, 60_000)
            .expect("barrier"),
        1,
        "the purge must see the other instance's in-flight claim and wait"
    );

    // Once the claim releases, the next poll drains.
    claimer.end_claim_admission(lease).expect("release lease");
    assert_eq!(
        purger
            .begin_destructive_admission(Some(wallet_id), AdmissionToken::new(), now, 60_000)
            .expect("barrier refresh"),
        0
    );

    drop((claimer, purger));
    let _ = std::fs::remove_file(&path);
}

/// Arming is admitted in the SAME step as the lease re-check, and refuses —
/// writing nothing — once the lease is gone. This is the gap a separate
/// "check, then write" would leave open for a purge to slot into.
#[test]
fn arming_refuses_and_writes_nothing_once_the_lease_is_gone() {
    let path = temp_tree_path("admission_arm_refuses");
    let wallet_id: WalletId = [0x23; 32];
    let id = SubwalletId::new(wallet_id, CLAIM_ACCOUNT);
    let mut store = FileBackedShieldedStore::open_path(&path, 8).expect("store");
    let now = 1_000_000;

    let lease = AdmissionToken::new();
    assert!(store
        .begin_claim_admission(wallet_id, lease, now, 60_000)
        .expect("claim admission"));
    assert!(
        store
            .arm_redrive_under_claim(id, admission_record(0x01), lease, now, 60_000)
            .expect("arm under a live lease"),
        "a live lease must admit the record write"
    );
    assert_eq!(store.pending_redrives(id).expect("records").len(), 1);

    // Lease released (or expired): a further arm must be refused outright.
    store.end_claim_admission(lease).expect("release lease");
    assert!(
        !store
            .arm_redrive_under_claim(id, admission_record(0x02), lease, now, 60_000)
            .expect("arm without a lease"),
        "arming without a live lease must be refused"
    );
    let records = store.pending_redrives(id).expect("records");
    assert_eq!(
        records.len(),
        1,
        "the refused arm must not have written anything"
    );
    assert_eq!(records[0].activity_id, [0x01; 32]);

    // …and the refusal is durable, not just in-memory: a cold reopen sees
    // only the admitted record.
    drop(store);
    let reopened = FileBackedShieldedStore::open_path(&path, 8).expect("reopen");
    assert_eq!(reopened.pending_redrives(id).expect("records").len(), 1);
    drop(reopened);
    let _ = std::fs::remove_file(&path);
}

/// An expired lease is a LIVENESS backstop, not a hole: it never removes a
/// live claim, it only stops a holder that died from blocking wallet
/// removal forever.
#[test]
fn an_expired_lease_stops_blocking_the_purge() {
    let path = temp_tree_path("admission_lease_expiry");
    let wallet_id: WalletId = [0x24; 32];
    let mut store = FileBackedShieldedStore::open_path(&path, 8).expect("store");
    let now = 1_000_000;

    // A lease that is already dead by the time the purge looks.
    assert!(store
        .begin_claim_admission(wallet_id, AdmissionToken::new(), now, 10)
        .expect("claim admission"));
    assert_eq!(
        store
            .begin_destructive_admission(Some(wallet_id), AdmissionToken::new(), now + 5, 60_000)
            .expect("barrier while the lease is live"),
        1,
        "a lease that has not expired yet must still block"
    );
    assert_eq!(
        store
            .begin_destructive_admission(
                Some(wallet_id),
                AdmissionToken::new(),
                now + 5_000,
                60_000
            )
            .expect("barrier after the lease expired"),
        0,
        "an expired lease must be reaped so wallet removal can proceed"
    );

    drop(store);
    let _ = std::fs::remove_file(&path);
}

/// Scope: `purge_wallet`'s barrier is wallet-scoped and must not refuse
/// another wallet's claim, while `clear`'s store-wide barrier refuses both.
#[test]
fn barrier_scope_matches_the_lifecycle_operation() {
    let path = temp_tree_path("admission_scope");
    let mine: WalletId = [0x25; 32];
    let theirs: WalletId = [0x26; 32];
    let mut store = FileBackedShieldedStore::open_path(&path, 8).expect("store");
    let now = 1_000_000;

    let scoped = AdmissionToken::new();
    store
        .begin_destructive_admission(Some(mine), scoped, now, 60_000)
        .expect("scoped barrier");
    assert!(
        !store
            .begin_claim_admission(mine, AdmissionToken::new(), now, 60_000)
            .expect("own-wallet claim"),
        "a wallet-scoped barrier must refuse that wallet's claims"
    );
    let other_lease = AdmissionToken::new();
    assert!(
        store
            .begin_claim_admission(theirs, other_lease, now, 60_000)
            .expect("other-wallet claim"),
        "a wallet-scoped barrier must not refuse an unrelated wallet's claim"
    );
    store
        .end_destructive_admission(scoped)
        .expect("release scoped");
    store
        .end_claim_admission(other_lease)
        .expect("release other lease");

    // Store-wide (`clear`) refuses everything…
    let wide = AdmissionToken::new();
    store
        .begin_destructive_admission(None, wide, now, 60_000)
        .expect("store-wide barrier");
    assert!(!store
        .begin_claim_admission(mine, AdmissionToken::new(), now, 60_000)
        .expect("claim under a store-wide barrier"));
    assert!(!store
        .begin_claim_admission(theirs, AdmissionToken::new(), now, 60_000)
        .expect("claim under a store-wide barrier"));
    store.end_destructive_admission(wide).expect("release wide");

    // …and counts every wallet's claims when deciding whether to wait.
    assert!(store
        .begin_claim_admission(mine, AdmissionToken::new(), now, 60_000)
        .expect("claim"));
    assert!(store
        .begin_claim_admission(theirs, AdmissionToken::new(), now, 60_000)
        .expect("claim"));
    assert_eq!(
        store
            .begin_destructive_admission(None, AdmissionToken::new(), now, 60_000)
            .expect("store-wide barrier"),
        2,
        "clear() must wait for every wallet's in-flight claims"
    );

    drop(store);
    let _ = std::fs::remove_file(&path);
}

/// THE FINDING, end to end at the store: an armed claim record is NOT
/// deleted by a concurrent purge, because the purge cannot get past the
/// live lease — even though the purge runs through a different store
/// instance, which is precisely where the coordinator-local guard failed.
///
/// The second half shows the fence is a fence and not a lock-out: once the
/// claim releases, the purge is admitted and the record goes with it, so
/// `remove_wallet`'s full-wipe contract is unchanged.
#[test]
fn a_purge_cannot_delete_a_record_while_the_claim_that_armed_it_is_live() {
    let path = temp_tree_path("admission_end_to_end");
    let wallet_id: WalletId = [0x27; 32];
    let id = SubwalletId::new(wallet_id, CLAIM_ACCOUNT);
    let mut claimer = FileBackedShieldedStore::open_path(&path, 8).expect("claimer store");
    let mut purger = FileBackedShieldedStore::open_file_view(&path, 8).expect("purger store");
    let now = 1_000_000;

    let lease = AdmissionToken::new();
    assert!(claimer
        .begin_claim_admission(wallet_id, lease, now, 60_000)
        .expect("claim admission"));
    assert!(claimer
        .arm_redrive_under_claim(id, admission_record(0x09), lease, now, 60_000)
        .expect("arm"));

    // The purge's own admission tells it to wait — so it never calls
    // `purge_wallet`, and the record survives.
    assert_eq!(
        purger
            .begin_destructive_admission(Some(wallet_id), AdmissionToken::new(), now, 60_000)
            .expect("barrier"),
        1,
        "the purge must be told to wait, not cleared to delete"
    );
    assert_eq!(
        claimer.pending_redrives(id).expect("records").len(),
        1,
        "the in-flight claim's recovery record must still be there"
    );

    // Claim done: the purge drains and the full wipe proceeds as before.
    claimer.end_claim_admission(lease).expect("release lease");
    assert_eq!(
        purger
            .begin_destructive_admission(Some(wallet_id), AdmissionToken::new(), now, 60_000)
            .expect("barrier refresh"),
        0
    );
    purger.purge_wallet(wallet_id).expect("purge");
    drop((claimer, purger));

    let reopened = FileBackedShieldedStore::open_path(&path, 8).expect("reopen");
    assert!(
        reopened.pending_redrives(id).expect("records").is_empty(),
        "once admitted, the purge is still a FULL wipe — no reserved account is exempted"
    );
    drop(reopened);
    let _ = std::fs::remove_file(&path);
}

// ── Claim-record identity slot (#4313 5d4d6efa) ────────────────────

/// A database created before `shielded_pending_spends.identity_index`
/// existed must open, gain the column, and keep its rows — with the slot
/// reading `None` rather than a back-filled guess a resume would then
/// enforce. This store versions its schema by `CREATE TABLE IF NOT EXISTS`,
/// so a `PRAGMA table_info` probe plus `ALTER TABLE` is the matching
/// idempotent form; the second open below proves it does not re-run.
#[test]
fn a_pre_migration_database_gains_the_identity_index_column() {
    let path = temp_tree_path("pending_spends_migration");
    let id = SubwalletId::new([0x51; 32], CLAIM_ACCOUNT);

    // Build the OLD schema by hand — no identity_index column — and seed a
    // record through it, exactly as a shipped build would have left it.
    {
        let conn = Connection::open(&path).expect("raw open");
        conn.execute(
            "CREATE TABLE shielded_pending_spends (
                wallet_id     BLOB    NOT NULL,
                account_index INTEGER NOT NULL,
                activity_id   BLOB    NOT NULL,
                anchor        BLOB    NOT NULL,
                nullifiers    BLOB    NOT NULL,
                st_bytes      BLOB    NOT NULL,
                attempts      INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (wallet_id, account_index, activity_id)
            )",
            [],
        )
        .expect("old table");
        conn.execute(
            "INSERT INTO shielded_pending_spends \
             (wallet_id, account_index, activity_id, anchor, nullifiers, st_bytes, attempts) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0)",
            rusqlite::params![
                id.wallet_id.as_slice(),
                id.account_index,
                [0x99u8; 32].as_slice(),
                [0x0Au8; 32].as_slice(),
                [0x0Bu8; 32].as_slice(),
                vec![0xCDu8; 64],
            ],
        )
        .expect("old row");
    }

    let store = FileBackedShieldedStore::open_path(&path, 8).expect("migrating open");
    let records = store.pending_redrives(id).expect("records");
    assert_eq!(records.len(), 1, "the pre-migration row must survive");
    assert_eq!(records[0].activity_id, [0x99; 32]);
    assert_eq!(
        records[0].identity_index, None,
        "a record that predates the column knows no slot, and must say so"
    );
    drop(store);

    // Idempotent: opening again must not try to add the column twice.
    let reopened = FileBackedShieldedStore::open_path(&path, 8).expect("second open");
    assert_eq!(reopened.pending_redrives(id).expect("records").len(), 1);
    drop(reopened);
    let _ = std::fs::remove_file(&path);
}

/// A claim record's slot must round-trip through SQLite, not merely live in
/// the in-memory mirror: recovering it after a process restart is the only
/// reason to persist it at all.
#[test]
fn a_claim_records_identity_index_survives_a_reopen() {
    let path = temp_tree_path("pending_spends_slot_roundtrip");
    let wallet_id: WalletId = [0x52; 32];
    let id = SubwalletId::new(wallet_id, CLAIM_ACCOUNT);
    let mut store = FileBackedShieldedStore::open_path(&path, 8).expect("store");

    let mut record = admission_record(0x77);
    record.identity_index = Some(9);
    store.arm_redrive(id, record).expect("arm");
    drop(store);

    let reopened = FileBackedShieldedStore::open_path(&path, 8).expect("reopen");
    let records = reopened.pending_redrives(id).expect("records");
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].identity_index, Some(9));
    drop(reopened);
    let _ = std::fs::remove_file(&path);
}

// ── Per-invitation claim-key reservation (#4313 cr-9d0e1a44) ───────
//
// A claim LEASE is per-wallet and admits both claimants of one invitation.
// These tests cover the reservation that is per-INVITATION, and they open
// two store instances on the same file for the same reason the tests above
// do: that is precisely the interleaving the coordinator's per-FVK mutex
// cannot see.

/// THE BUG: two coordinators (or two processes) on one SQLite file both got
/// admitted for the same invitation, built transitions with DIFFERENT
/// padded identity ids, and the second `arm_redrive_under_claim` —
/// `INSERT OR REPLACE` — overwrote the first's byte-exact recovery row
/// while the first's transition was already on the wire, stranding that
/// identity forever.
///
/// Exactly one claimant may acquire the key; the loser is told who holds
/// it, and the storage layer refuses its arm outright so the winner's row
/// survives byte-for-byte.
#[test]
fn two_store_instances_cannot_both_claim_one_invitation() {
    let path = temp_tree_path("claim_key_race");
    let wallet_id: WalletId = [0x31; 32];
    let claim_key = [0xC1; 32];
    let id = SubwalletId::new(wallet_id, CLAIM_ACCOUNT);
    let mut first = FileBackedShieldedStore::open_path(&path, 8).expect("store a");
    let mut second = FileBackedShieldedStore::open_file_view(&path, 8).expect("store b");
    let now = 1_000_000;

    // Both are admitted by the per-WALLET lease — that is the point: the
    // lease is not, and was never, mutual exclusion between claimants.
    let winner = AdmissionToken::new();
    let loser = AdmissionToken::new();
    assert!(first
        .begin_claim_admission(wallet_id, winner, now, 60_000)
        .expect("first lease"));
    assert!(
        second
            .begin_claim_admission(wallet_id, loser, now, 60_000)
            .expect("second lease"),
        "the per-wallet lease admits both claimants; only the claim-key \
         reservation separates them"
    );

    // The key, however, admits exactly one.
    assert_eq!(
        first
            .reserve_one_time_claim_key(id, claim_key, winner, now, 60_000)
            .expect("first reservation")
            .reservation,
        ClaimKeyReservation::Acquired
    );
    assert_eq!(
        second
            .reserve_one_time_claim_key(id, claim_key, loser, now, 60_000)
            .expect("second reservation")
            .reservation,
        ClaimKeyReservation::Held {
            holder: winner,
            expires_at: now + 60_000,
        },
        "the loser must be handed the DURABLE row, not a fresh one of its own"
    );

    // The winner arms its byte-exact recovery record.
    let mut winning_record = admission_record(0xC1);
    winning_record.activity_id = claim_key;
    winning_record.st_bytes = vec![0xAA; 96];
    assert!(first
        .arm_redrive_under_claim(id, winning_record.clone(), winner, now, 60_000)
        .expect("winner arms"));

    // The loser's arm — the INSERT OR REPLACE that used to clobber — is
    // refused at the storage layer, even though its OWN lease is live.
    let mut losing_record = admission_record(0xC2);
    losing_record.activity_id = claim_key;
    losing_record.st_bytes = vec![0xBB; 96];
    assert!(
        !second
            .arm_redrive_under_claim(id, losing_record, loser, now, 60_000)
            .expect("loser arms"),
        "a claimant that does not hold the key must not be able to write this record"
    );

    // The winner's record is intact, byte-for-byte, on a cold reopen.
    drop((first, second));
    let reopened = FileBackedShieldedStore::open_path(&path, 8).expect("reopen");
    let records = reopened.pending_redrives(id).expect("records");
    assert_eq!(
        records.len(),
        1,
        "exactly one claim record for one invitation"
    );
    assert_eq!(records[0].activity_id, claim_key);
    assert_eq!(
        records[0].st_bytes,
        vec![0xAA; 96],
        "the winner's byte-exact transition must survive the loser's attempt"
    );
    drop(reopened);
    let _ = std::fs::remove_file(&path);
}

/// The reservation is bound to its lease for its whole life: released with
/// it, re-stamped with it, and otherwise reaped by expiry so a claimant
/// that died cannot hold an invitation hostage.
#[test]
fn a_claim_key_reservation_lives_and_dies_with_its_lease() {
    let path = temp_tree_path("claim_key_lifetime");
    let wallet_id: WalletId = [0x32; 32];
    let claim_key = [0xC3; 32];
    let id = SubwalletId::new(wallet_id, CLAIM_ACCOUNT);
    let mut store = FileBackedShieldedStore::open_path(&path, 8).expect("store");
    let now = 1_000_000;

    let first = AdmissionToken::new();
    assert!(store
        .begin_claim_admission(wallet_id, first, now, 60_000)
        .expect("lease"));
    assert_eq!(
        store
            .reserve_one_time_claim_key(id, claim_key, first, now, 60_000)
            .expect("reserve")
            .reservation,
        ClaimKeyReservation::Acquired
    );
    // Re-entry by the SAME token is idempotent, never a self-lockout.
    assert_eq!(
        store
            .reserve_one_time_claim_key(id, claim_key, first, now + 1, 60_000)
            .expect("re-enter")
            .reservation,
        ClaimKeyReservation::Acquired
    );

    // Renewing the lease carries the reservation with it, so a long claim
    // cannot lose its invitation to expiry while its lease is kept alive.
    assert!(store
        .renew_claim_admission(first, now + 30_000, 60_000)
        .expect("renew"));
    let second = AdmissionToken::new();
    assert!(store
        .begin_claim_admission(wallet_id, second, now + 70_000, 60_000)
        .expect("second lease"));
    assert!(
        !store
            .reserve_one_time_claim_key(id, claim_key, second, now + 70_000, 60_000)
            .expect("contend after renewal")
            .is_acquired(),
        "the renewed reservation must still be held past the ORIGINAL expiry"
    );

    // Releasing the lease releases the key in the same step — the next
    // claimant of this invitation must not wait out a full lease period.
    store.end_claim_admission(first).expect("release");
    assert_eq!(
        store
            .reserve_one_time_claim_key(id, claim_key, second, now + 70_000, 60_000)
            .expect("reserve after release")
            .reservation,
        ClaimKeyReservation::Acquired
    );

    // And a holder that dies without releasing ages out rather than
    // stranding the invitation forever.
    let third = AdmissionToken::new();
    assert_eq!(
        store
            .reserve_one_time_claim_key(id, claim_key, third, now + 200_000, 60_000)
            .expect("reserve after expiry")
            .reservation,
        ClaimKeyReservation::Acquired,
        "an expired reservation must be reaped"
    );

    drop(store);
    let _ = std::fs::remove_file(&path);
}

/// The claim-key gate must not touch ordinary spend redrives, which never
/// take a reservation: a different invitation's live hold is irrelevant to
/// them, and to each other.
#[test]
fn the_claim_key_gate_leaves_unreserved_redrives_alone() {
    let path = temp_tree_path("claim_key_gate_scope");
    let wallet_id: WalletId = [0x33; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let mut store = FileBackedShieldedStore::open_path(&path, 8).expect("store");
    let now = 1_000_000;

    let holder = AdmissionToken::new();
    let other = AdmissionToken::new();
    assert!(store
        .begin_claim_admission(wallet_id, holder, now, 60_000)
        .expect("holder lease"));
    assert!(store
        .begin_claim_admission(wallet_id, other, now, 60_000)
        .expect("other lease"));
    store
        .reserve_one_time_claim_key(
            SubwalletId::new(wallet_id, CLAIM_ACCOUNT),
            [0xC4; 32],
            holder,
            now,
            60_000,
        )
        .expect("reserve one invitation");

    // A redrive under a DIFFERENT activity id is unaffected by that hold.
    assert!(
        store
            .arm_redrive_under_claim(id, admission_record(0xD1), other, now, 60_000)
            .expect("unrelated redrive"),
        "an unreserved activity id must still arm normally"
    );

    drop(store);
    let _ = std::fs::remove_file(&path);
}

/// A pending-claim row armed by store A must come back to store B the
/// moment B acquires the released reservation — read from SQLITE inside
/// the reservation's own transaction, never from B's startup-hydrated
/// mirror (#4313 review finding r3767229122).
///
/// This is the exact sequence the reviewer described. A arms a claim,
/// returns `ShieldedBroadcastUnconfirmed` (record kept, reservation
/// released) and B takes the freed key. Before the fix B's mirror — loaded
/// once when B opened, which was BEFORE A armed anything — reported no
/// record, so B built a SECOND transition with a different padded identity
/// id and replaced A's row. If A's transition had executed, its randomized
/// id was then unrecoverable forever.
#[test]
fn a_peer_stores_pending_claim_row_comes_back_with_the_reservation() {
    let path = temp_tree_path("claim_row_handover");
    let wallet_id: WalletId = [0x34; 32];
    let claim_key = [0xC7; 32];
    let id = SubwalletId::new(wallet_id, CLAIM_ACCOUNT);
    let mut a = FileBackedShieldedStore::open_path(&path, 8).expect("store a");
    // B opens BEFORE A arms anything: its mirror is hydrated now and never
    // again, which is precisely the staleness this test exists to defeat.
    let mut b = FileBackedShieldedStore::open_file_view(&path, 8).expect("store b");
    let now = 1_000_000;

    // ---- A: lease, reserve, arm, release ----
    let a_token = AdmissionToken::new();
    assert!(a
        .begin_claim_admission(wallet_id, a_token, now, 60_000)
        .expect("a lease"));
    let a_out = a
        .reserve_one_time_claim_key(id, claim_key, a_token, now, 60_000)
        .expect("a reserve");
    assert_eq!(a_out.reservation, ClaimKeyReservation::Acquired);
    assert!(
        a_out.pending.is_none(),
        "a fresh invitation has no record to resume"
    );

    let mut record = admission_record(0xC7);
    record.activity_id = claim_key;
    record.st_bytes = vec![0xA7; 128];
    record.identity_index = Some(9);
    assert!(a
        .arm_redrive_under_claim(id, record.clone(), a_token, now, 60_000)
        .expect("a arms"));
    // The ShieldedBroadcastUnconfirmed shape: the RECORD is deliberately
    // kept (its retry needs the declared id) while the lease and its
    // reservation are released.
    a.end_claim_admission(a_token).expect("a releases");

    // ---- The precondition: B's mirror is blind to A's row ----
    assert!(
        b.pending_redrives(id).expect("b mirror").is_empty(),
        "precondition: B's startup-hydrated mirror cannot see A's row — if this \
         ever starts passing by itself the mirror changed, and the assertion \
         below is no longer testing what it claims"
    );

    // ---- B: acquires the freed key and MUST be handed A's row ----
    let b_token = AdmissionToken::new();
    assert!(b
        .begin_claim_admission(wallet_id, b_token, now + 1, 60_000)
        .expect("b lease"));
    let b_out = b
        .reserve_one_time_claim_key(id, claim_key, b_token, now + 1, 60_000)
        .expect("b reserve");
    assert_eq!(
        b_out.reservation,
        ClaimKeyReservation::Acquired,
        "A released, so the key is B's to take"
    );
    let resumed = b_out
        .pending
        .expect("B must RESUME A's durable row, not find None and arm a fresh one");
    assert_eq!(
        resumed.st_bytes,
        vec![0xA7; 128],
        "A's byte-exact transition — the only handle on its padded identity id — \
         must survive into B's resume"
    );
    assert_eq!(resumed.identity_index, Some(9));
    assert_eq!(resumed.activity_id, claim_key);
    assert_eq!(resumed.anchor, record.anchor);
    assert_eq!(resumed.nullifiers, record.nullifiers);

    // The handover also folds the row into B's mirror, so the rest of B's
    // claim (attempt bumps, finalize/clear) agrees with disk.
    assert_eq!(
        b.pending_redrives(id).expect("b mirror after").len(),
        1,
        "the resumed row must be visible to B's own later reads"
    );

    drop((a, b));
    let _ = std::fs::remove_file(&path);
}

/// The recovery connection runs at `synchronous=FULL`; the commitment
/// tree's stays at `NORMAL` (#4313 review finding file_store.rs:107).
///
/// The asymmetry is the point. A claim record's `st_bytes` carry a
/// randomized padded identity id that exists nowhere else, and it is
/// broadcast immediately after the commit — so a commit that returns
/// before the WAL is on disk can lose an identity permanently. Every row
/// in the tree, by contrast, is chain-authenticated and rebuildable by
/// re-running sync, and fsync'ing per `append_commitment` is what made a
/// 1M-leaf build take minutes instead of seconds.
#[test]
fn the_recovery_connection_is_fsync_durable_and_the_tree_connection_is_not() {
    let path = temp_tree_path("pending_conn_sync_level");
    let store = FileBackedShieldedStore::open_path(&path, 8).expect("store");

    // 2 == FULL in SQLite's `synchronous` encoding (0 OFF, 1 NORMAL,
    // 2 FULL, 3 EXTRA).
    let recovery: i32 = store
        .pending_conn
        .lock()
        .expect("pending_conn mutex")
        .pragma_query_value(None, "synchronous", |row| row.get(0))
        .expect("read recovery synchronous");
    assert_eq!(
        recovery, 2,
        "the claim-recovery connection must be synchronous=FULL: its row is \
         unreconstructable once the transition it describes is on the wire"
    );

    let tree = FileBackedShieldedStore::open_tuned_connection(&path).expect("tree conn");
    let tree_level: i32 = tree
        .pragma_query_value(None, "synchronous", |row| row.get(0))
        .expect("read tree synchronous");
    assert_eq!(
        tree_level, 1,
        "the commitment-tree connection must stay NORMAL — paying an fsync per \
         appended cmx is the cost this split exists to avoid"
    );

    drop(tree);
    drop(store);
    let _ = std::fs::remove_file(&path);
}

/// Two openers racing the `identity_index` migration must both succeed
/// (#4313 review finding file_store.rs:206).
///
/// Probe-then-ALTER used to be two steps, so two processes opening one file
/// could both read "absent", and the loser's `open_path` failed outright
/// with `duplicate column name`. Both guards are pinned here: the
/// sequential double-open (which the `BEGIN IMMEDIATE` orders), and the
/// classification of the duplicate-column rejection as benign.
#[test]
fn the_identity_index_migration_tolerates_a_racing_opener() {
    let path = temp_tree_path("identity_index_migration_race");

    // A pre-#4313 database: the old table shape, with no identity_index.
    {
        let conn = rusqlite::Connection::open(&path).expect("legacy conn");
        conn.execute(
            "CREATE TABLE shielded_pending_spends (
                wallet_id      BLOB    NOT NULL,
                account_index  INTEGER NOT NULL,
                activity_id    BLOB    NOT NULL,
                anchor         BLOB    NOT NULL,
                nullifiers     BLOB    NOT NULL,
                st_bytes       BLOB    NOT NULL,
                attempts       INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (wallet_id, account_index, activity_id)
            )",
            [],
        )
        .expect("legacy table");
    }

    let first = FileBackedShieldedStore::open_path(&path, 8).expect("first open migrates");
    let second = FileBackedShieldedStore::open_file_view(&path, 8)
        .expect("a second open must not fail on the column the first one added");
    drop((first, second));

    // The tolerated error is genuinely recognised — the belt to the
    // BEGIN IMMEDIATE braces. Matched on SQLite's real message rather than
    // a hand-written string.
    let conn = rusqlite::Connection::open(&path).expect("probe conn");
    let err = conn
        .execute(
            "ALTER TABLE shielded_pending_spends ADD COLUMN identity_index INTEGER",
            [],
        )
        .expect_err("the column exists by now, so this must be rejected");
    assert!(
        FileBackedShieldedStore::is_duplicate_column(&err),
        "the duplicate-column rejection must be classified benign, got: {err}"
    );
    drop(conn);
    let _ = std::fs::remove_file(&path);
}
