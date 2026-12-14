use super::*;
use dpp::state_transition::shielded_transfer_transition::v0::ShieldedTransferTransitionV0;

/// Unique temp path for a test tree (no `tempfile` dev-dep).
fn temp_tree_path(tag: &str) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("shielded_tree_test_{tag}_{nanos}.sqlite"))
}

/// The pending host wipe mark survives a reopen, and so does clearing it.
#[test]
fn should_keep_the_host_wipe_mark_across_a_reopen() {
    let path = temp_tree_path("host_wipe_mark");
    let mut store = FileBackedShieldedStore::open_path(&path, 100).unwrap();
    assert!(!store.host_wipe_pending(), "a new store has none");
    store.set_host_wipe_pending(true).unwrap();
    drop(store);
    let mut store = FileBackedShieldedStore::open_path(&path, 100).unwrap();
    assert!(store.host_wipe_pending());
    store.reset_commitment_tree().unwrap();
    store.purge_all_subwallets().unwrap();
    assert!(store.host_wipe_pending(), "a reset keeps the mark");
    store.set_host_wipe_pending(false).unwrap();
    drop(store);
    let store = FileBackedShieldedStore::open_path(&path, 100).unwrap();
    assert!(!store.host_wipe_pending());
    drop(store);
    let _ = std::fs::remove_file(&path);
}

/// A [`PendingRedrive`] survives a store reopen — record, attempt
/// counter, AND the note reservations its nullifiers carry — and is
/// deleted (durably) when one of its nullifiers resolves.
#[test]
fn redrive_roundtrip_rehydration_and_resolution() {
    let path = temp_tree_path("redrive_roundtrip");
    let id = SubwalletId::new([7u8; 32], 0);
    let redrive = PendingRedrive {
        activity_id: [1u8; 32],
        anchor: [2u8; 32],
        nullifiers: vec![[3u8; 32], [4u8; 32]],
        st_bytes: vec![0xAB; 96],
        attempts: 0,
        identity_nonce_finalized: false,
        identity_user_abandoned: false,
        spend_context: None,
        anchor_height: None,
    };
    {
        let mut store = FileBackedShieldedStore::open_path(&path, 100).expect("open");
        store.arm_redrive(id, redrive.clone()).expect("arm");
        assert_eq!(
            store
                .bump_redrive_attempts(id, &redrive.activity_id)
                .expect("bump"),
            1
        );
    }
    {
        // Reopen: record + attempts + reservations all rehydrated.
        let store = FileBackedShieldedStore::open_path(&path, 100).expect("reopen");
        let got = store.pending_redrives(id).expect("pending_redrives");
        assert_eq!(got.len(), 1, "record survives reopen");
        assert_eq!(got[0].attempts, 1, "attempt counter persists");
        assert_eq!(got[0].st_bytes, redrive.st_bytes, "transition bytes intact");
        assert_eq!(
            store.stale_pending_spends(id).expect("stale").len(),
            2,
            "both nullifier reservations rehydrated from the record"
        );
    }
    {
        // Resolving one nullifier (release path) durably drops the row.
        let mut store = FileBackedShieldedStore::open_path(&path, 100).expect("reopen 2");
        assert!(store.clear_pending(id, &[3u8; 32]).expect("clear"));
        assert!(store.pending_redrives(id).expect("redrives").is_empty());
    }
    {
        let store = FileBackedShieldedStore::open_path(&path, 100).expect("reopen 3");
        assert!(
            store.pending_redrives(id).expect("redrives").is_empty(),
            "deletion persisted across reopen"
        );
        assert!(
            store.stale_pending_spends(id).expect("stale").is_empty(),
            "no reservations rehydrate once the record is gone"
        );
    }
    let _ = std::fs::remove_file(&path);
}

/// The private contact request a record pays for is saved with it: it
/// survives a reopen and an attempt bump, is listed only joined with its
/// live record, and goes with the record. A record armed without one is
/// not listed.
#[test]
fn should_keep_a_private_contact_payment_with_its_record_across_reopen() {
    let path = temp_tree_path("private_contact_payment");
    let wallet_id = [0x5A; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let record = |activity: u8, nullifier: u8| PendingRedrive {
        activity_id: [activity; 32],
        anchor: [2u8; 32],
        nullifiers: vec![[nullifier; 32]],
        st_bytes: vec![0xAB; 96],
        attempts: 0,
        identity_nonce_finalized: false,
        identity_user_abandoned: false,
        spend_context: None,
        anchor_height: None,
    };
    let payment = PrivateContactPayment {
        sender: [0xB1; 32],
        recipient: [0xA1; 32],
        account_reference: 0x1000_0005,
    };
    {
        let mut store = FileBackedShieldedStore::open_path(&path, 100).expect("open");
        store
            .arm_private_contact_payment(
                id,
                record(1, 3),
                payment,
                &[PrivatePaymentEntry::for_commitment([0xC1; 32])],
                0,
                None,
            )
            .expect("arm the payment");
        store.arm_redrive(id, record(4, 6)).expect("arm a spend");
        store.bump_redrive_attempts(id, &[1u8; 32]).expect("bump");
    }
    {
        let mut store = FileBackedShieldedStore::open_path(&path, 100).expect("reopen");
        let listed = store
            .private_contact_redrives_for_wallet(wallet_id)
            .expect("listed");
        assert_eq!(listed.len(), 1, "only the payment: {listed:?}");
        assert_eq!(listed[0].0.activity_id, [1u8; 32]);
        assert_eq!(listed[0].0.attempts, 1);
        assert_eq!(listed[0].1, payment);
        assert!(store
            .private_contact_redrives_for_wallet([0x5B; 32])
            .expect("another wallet")
            .is_empty());
        assert!(store.clear_pending(id, &[3u8; 32]).expect("clear"));
        assert!(store
            .private_contact_redrives_for_wallet(wallet_id)
            .expect("listed")
            .is_empty());
        assert!(
            store.private_contact_payments.is_empty(),
            "the association goes with its record"
        );
    }
    {
        let store = FileBackedShieldedStore::open_path(&path, 100).expect("reopen 2");
        assert!(store
            .private_contact_redrives_for_wallet(wallet_id)
            .expect("listed")
            .is_empty());
        assert_eq!(store.pending_redrives(id).expect("redrives").len(), 1);
    }
    let _ = std::fs::remove_file(&path);
}

/// A private contact request association goes with its record on every
/// path that drops the record: a resolved spend, a cleared redrive, and
/// the purges.
#[test]
fn should_drop_a_private_contact_payment_with_its_record() {
    let path = temp_tree_path("private_contact_payment_eviction");
    let wallet_id = [0x5C; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let other = SubwalletId::new([0x5D; 32], 0);
    let record = |activity: u8, nullifier: u8| PendingRedrive {
        activity_id: [activity; 32],
        anchor: [2u8; 32],
        nullifiers: vec![[nullifier; 32]],
        st_bytes: vec![0xAB; 96],
        attempts: 0,
        identity_nonce_finalized: false,
        identity_user_abandoned: false,
        spend_context: None,
        anchor_height: None,
    };
    let payment = PrivateContactPayment {
        sender: [0xB1; 32],
        recipient: [0xA1; 32],
        account_reference: 5,
    };
    let mut store = FileBackedShieldedStore::open_path(&path, 100).expect("open");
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
            .expect("armed");
    };

    let note = ShieldedNote {
        position: 0,
        cmx: [1; 32],
        nullifier: [11; 32],
        block_height: 1,
        is_spent: false,
        value: 1,
        note_data: vec![],
    };
    store.save_note(id, &note).expect("a note");
    arm(&mut store, id, 1, 11);
    store.mark_spent(id, &[11; 32]).expect("spent");
    assert!(store.private_contact_payments.is_empty(), "resolved spend");

    arm(&mut store, id, 2, 12);
    store.clear_redrive(id, &[2; 32]).expect("cleared");
    assert!(store.private_contact_payments.is_empty(), "cleared redrive");

    arm(&mut store, id, 3, 13);
    arm(&mut store, other, 4, 14);
    store.purge_subwallet(id).expect("purged");
    assert_eq!(
        store
            .private_contact_payments
            .keys()
            .copied()
            .collect::<Vec<_>>(),
        vec![(other, [4; 32])],
        "subwallet purge"
    );
    arm(&mut store, id, 5, 15);
    store.purge_wallet(wallet_id).expect("purged");
    assert_eq!(
        store
            .private_contact_payments
            .keys()
            .copied()
            .collect::<Vec<_>>(),
        vec![(other, [4; 32])],
        "wallet purge"
    );
    store.purge_all_subwallets().expect("purged");
    assert!(store.private_contact_payments.is_empty(), "every subwallet");
    drop(store);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn identity_debit_guard_with_no_nullifiers_survives_reopen() {
    let path = temp_tree_path("identity_debit_guard");
    let id = SubwalletId::new([9u8; 32], 4);
    let redrive = PendingRedrive {
        activity_id: [1u8; 32],
        anchor: [2u8; 32],
        nullifiers: vec![],
        st_bytes: vec![0xAB; 96],
        attempts: 0,
        identity_nonce_finalized: false,
        identity_user_abandoned: false,
        spend_context: None,
        anchor_height: None,
    };
    {
        let mut store = FileBackedShieldedStore::open_path(&path, 100).expect("open");
        store.arm_redrive(id, redrive.clone()).expect("arm");
    }
    {
        let store = FileBackedShieldedStore::open_path(&path, 100).expect("reopen");
        assert_eq!(
            store.pending_redrives(id).expect("pending redrives"),
            vec![redrive],
            "identity debit guard must survive process restart"
        );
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
        let mut store = FileBackedShieldedStore::open_path(&path, 100).unwrap();
        let mut record = store.pending_redrives(id).unwrap().remove(0);
        assert!(
            !record.identity_nonce_finalized,
            "legacy records must remain retryable"
        );
        assert!(
            !record.identity_user_abandoned,
            "legacy guards require explicit recovery"
        );
        assert_eq!(
            record.spend_context, None,
            "legacy records carry no protocol context"
        );
        record.identity_nonce_finalized = true;
        record.identity_user_abandoned = true;
        store.arm_redrive(id, record).unwrap();
    }
    {
        let store = FileBackedShieldedStore::open_path(&path, 100).unwrap();
        let records = store.pending_redrives(id).unwrap();
        assert_eq!(
            records.len(),
            1,
            "parked payment must retain its durable guard"
        );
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
        let mut store = FileBackedShieldedStore::open_path(&path, 100).unwrap();
        store
            .arm_redrive(
                SubwalletId::new([1; 32], 2),
                PendingRedrive {
                    activity_id: [2; 32],
                    anchor: [3; 32],
                    nullifiers: vec![],
                    st_bytes: vec![4; 32],
                    attempts: 0,
                    identity_nonce_finalized: false,
                    identity_user_abandoned: false,
                    spend_context: None,
                    anchor_height: None,
                },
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
        assert!(matches!(
            crate::error::PlatformWalletError::from(error),
            crate::error::PlatformWalletError::ShieldedRecoveryCorrupted { .. }
        ));
        let count: u32 = conn
            .query_row("SELECT COUNT(*) FROM shielded_pending_spends", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, 1, "failed open must preserve damaged row");
        drop(conn);
        let _ = std::fs::remove_file(path);
    }
}

/// The protocol context a spend saves with its record survives a reopen, in the stored
/// form of every fee model a spend checks, and a context that does not read keeps its
/// note-spend row without loading it, so recovery never re-broadcasts it unchecked.
#[test]
fn should_keep_a_spends_protocol_context_across_a_reopen() {
    use super::super::note_selection::ShieldedFeeKind;
    use dpp::state_transition::shielded_transfer_transition::v0::ShieldedTransferTransitionV0;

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
        activity_id: [activity; 32],
        anchor: [0x53; 32],
        nullifiers: vec![[activity ^ 0xFF; 32]],
        st_bytes: transition.serialize_to_bytes().unwrap(),
        attempts: 0,
        identity_nonce_finalized: false,
        identity_user_abandoned: false,
        spend_context,
        anchor_height: Some(5),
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
        let mut store = FileBackedShieldedStore::open_path(&path, 100).unwrap();
        for redrive in &saved {
            store.arm_redrive(id, redrive.clone()).unwrap();
        }
    }
    let store = FileBackedShieldedStore::open_path(&path, 100).unwrap();
    let mut got = store.pending_redrives(id).unwrap();
    got.sort_by_key(|redrive| redrive.activity_id);
    assert_eq!(got, saved);
    drop(store);

    // A context of another format, or one that is cut short, is not read.
    for damaged in ["x'02000000000000000000000000000000000000000000'", "x'01'"] {
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute(
                &format!("UPDATE shielded_pending_spends SET spend_context = {damaged}"),
                [],
            )
            .unwrap();
        let mut store = FileBackedShieldedStore::open_path(&path, 100).unwrap();
        assert!(
            store.pending_redrives(id).unwrap().is_empty(),
            "{damaged}: not loaded, so never re-broadcast unchecked"
        );
        // The host restores its notes from a snapshot after the open: the ones the
        // unreadable records spend stay reserved, out of selection and the balance.
        for record in &saved {
            store
                .save_note(
                    id,
                    &ShieldedNote {
                        position: u64::from(record.activity_id[0]),
                        cmx: [record.activity_id[0]; 32],
                        nullifier: record.nullifiers[0],
                        block_height: 1,
                        is_spent: false,
                        value: 10,
                        note_data: vec![],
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
        let store = FileBackedShieldedStore::open_path(&path, 100).unwrap();
        assert!(store.pending_redrives(id).unwrap().is_empty());
        let rows: u32 = rusqlite::Connection::open(&path)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM shielded_pending_spends", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(rows, saved.len() as u32, "{damaged}: the rows are kept");
    }
    // A quarantined record resolves as an armed one does: the scan seeing its
    // nullifier drops the row, after a scan cleanup too.
    let mut store = FileBackedShieldedStore::open_path(&path, 100).unwrap();
    store.forget_wallet_scan(id.wallet_id);
    store
        .save_note(
            id,
            &ShieldedNote {
                position: 0,
                cmx: [1; 32],
                nullifier: saved[0].nullifiers[0],
                block_height: 1,
                is_spent: false,
                value: 10,
                note_data: vec![],
            },
        )
        .unwrap();
    store.mark_spent(id, &saved[0].nullifiers[0]).unwrap();
    let rows: u32 = rusqlite::Connection::open(&path)
        .unwrap()
        .query_row("SELECT COUNT(*) FROM shielded_pending_spends", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(rows, saved.len() as u32 - 1, "the resolved row is dropped");
    let _ = std::fs::remove_file(&path);
}

/// A saved payment's private contact request association that does not
/// read back fails restoring its wallet's reservations, rather than losing
/// the pair it holds: a non-null value that does not decode on a record
/// that loads, which is kept, and one carried by a damaged note-spend
/// record retained without being loaded. SQL NULL stays a record with no
/// association, and the wallet restores again once the record goes.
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
        activity_id: [0x11; 32],
        anchor: [0x52; 32],
        nullifiers: vec![[0x13; 32]],
        st_bytes: note_transition.serialize_to_bytes().unwrap(),
        attempts: 0,
        identity_nonce_finalized: false,
        identity_user_abandoned: false,
        spend_context: None,
        // As a spend saved by this build keeps it.
        anchor_height: Some(5),
    };
    let payment = PrivateContactPayment {
        sender: [0xB1; 32],
        recipient: [0xA1; 32],
        account_reference: 5,
    };
    let arm = || {
        let mut store = FileBackedShieldedStore::open_path(&path, 100).unwrap();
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
    let mut store = FileBackedShieldedStore::open_path(&path, 100).unwrap();
    assert!(unreadable(&store), "an association that does not decode");
    assert_eq!(store.pending_redrives(id).unwrap(), vec![record.clone()]);
    assert!(store
        .private_contact_redrives_for_wallet([0x6B; 32])
        .unwrap()
        .is_empty());
    store.clear_redrive(id, &record.activity_id).unwrap();
    assert!(
        store
            .private_contact_redrives_for_wallet(wallet_id)
            .unwrap()
            .is_empty(),
        "the record went"
    );
    drop(store);

    arm();
    set("anchor = x'01'");
    let store = FileBackedShieldedStore::open_path(&path, 100).unwrap();
    assert!(store.pending_redrives(id).unwrap().is_empty(), "not loaded");
    assert!(unreadable(&store), "a damaged record carrying one");
    drop(store);

    set(
        "anchor = x'5252525252525252525252525252525252525252525252525252525252525252', \
             private_contact_payment = NULL",
    );
    let store = FileBackedShieldedStore::open_path(&path, 100).unwrap();
    assert_eq!(store.pending_redrives(id).unwrap(), vec![record]);
    assert!(
        store
            .private_contact_redrives_for_wallet(wallet_id)
            .unwrap()
            .is_empty(),
        "no association"
    );
    drop(store);
    let _ = std::fs::remove_file(path);
}

#[test]
fn should_skip_only_damaged_rows_proven_to_spend_shielded_notes() {
    use dpp::state_transition::shielded_transfer_transition::v0::ShieldedTransferTransitionV0;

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
        let guard = PendingRedrive {
            activity_id: [0x61; 32],
            anchor: [0x71; 32],
            nullifiers: vec![],
            st_bytes: vec![0x81; 32],
            attempts: 0,
            identity_nonce_finalized: false,
            identity_user_abandoned: false,
            spend_context: None,
            anchor_height: None,
        };
        {
            let mut store = FileBackedShieldedStore::open_path(&path, 100).unwrap();
            store
                .arm_redrive(
                    note_id,
                    PendingRedrive {
                        activity_id: [0x21; 32],
                        anchor: [0x51; 32],
                        nullifiers: vec![[0x91; 32]],
                        st_bytes: note_transition.serialize_to_bytes().unwrap(),
                        attempts: 0,
                        identity_nonce_finalized: false,
                        identity_user_abandoned: false,
                        spend_context: None,
                        anchor_height: None,
                    },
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
        assert_eq!(
            count, 2,
            "damaged note row must remain available for repair"
        );
        drop(store);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }
}

#[test]
fn should_fail_closed_when_identity_debit_has_note_spend_metadata() {
    use dpp::platform_value::BinaryData;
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
        let mut store = FileBackedShieldedStore::open_path(&path, 100).unwrap();
        store
            .arm_redrive(
                id,
                PendingRedrive {
                    activity_id: [0xD1; 32],
                    anchor: [0xC1; 32],
                    nullifiers: vec![],
                    st_bytes: transition.serialize_to_bytes().unwrap(),
                    attempts: 0,
                    identity_nonce_finalized: false,
                    identity_user_abandoned: false,
                    spend_context: None,
                    anchor_height: None,
                },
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
    assert_eq!(count, 1, "identity guard must remain durable");
    drop(conn);
    let _ = std::fs::remove_file(path);
}

#[test]
fn should_fail_closed_for_note_spend_bytes_with_trailing_data() {
    use dpp::state_transition::shielded_transfer_transition::v0::ShieldedTransferTransitionV0;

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
        let mut store = FileBackedShieldedStore::open_path(&path, 100).unwrap();
        store
            .arm_redrive(
                id,
                PendingRedrive {
                    activity_id: [0xD2; 32],
                    anchor: [0xF1; 32],
                    nullifiers: vec![[0xC2; 32]],
                    st_bytes,
                    attempts: 0,
                    identity_nonce_finalized: false,
                    identity_user_abandoned: false,
                    spend_context: None,
                    anchor_height: None,
                },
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
    assert_eq!(count, 1, "ambiguous row must remain durable");
    drop(conn);
    let _ = std::fs::remove_file(path);
}

#[test]
fn should_keep_retry_state_when_persisting_nonce_finality_fails() {
    let path = temp_tree_path("redrive_park_failure");
    let id = SubwalletId::new([0x91; 32], 2);
    let record = PendingRedrive {
        activity_id: [0x12; 32],
        anchor: [0x23; 32],
        nullifiers: vec![],
        st_bytes: vec![0x34; 24],
        attempts: 0,
        identity_nonce_finalized: false,
        identity_user_abandoned: false,
        spend_context: None,
        anchor_height: None,
    };
    {
        let mut store = FileBackedShieldedStore::open_path(&path, 100).unwrap();
        store.arm_redrive(id, record.clone()).unwrap();
        store.pending_conn.lock().unwrap().execute_batch("CREATE TRIGGER reject_redrive_insert BEFORE INSERT ON shielded_pending_spends BEGIN SELECT RAISE(FAIL, 'injected insert failure'); END;").unwrap();
        let mut parked = record.clone();
        parked.identity_nonce_finalized = true;
        assert!(store.arm_redrive(id, parked).is_err());
        assert_eq!(store.pending_redrives(id).unwrap(), vec![record.clone()]);
    }
    let store = FileBackedShieldedStore::open_path(&path, 100).unwrap();
    assert_eq!(store.pending_redrives(id).unwrap(), vec![record]);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn clear_redrive_sql_failure_keeps_memory_and_durable_guard() {
    let path = temp_tree_path("clear_redrive_failure");
    let id = SubwalletId::new([0x91; 32], 2);
    let redrive = PendingRedrive {
        activity_id: [0x12; 32],
        anchor: [0x23; 32],
        nullifiers: vec![],
        st_bytes: vec![0x34; 24],
        attempts: 0,
        identity_nonce_finalized: false,
        identity_user_abandoned: false,
        spend_context: None,
        anchor_height: None,
    };
    {
        let mut store = FileBackedShieldedStore::open_path(&path, 100).expect("open");
        store.arm_redrive(id, redrive.clone()).expect("arm");
        store
            .pending_conn
            .lock()
            .expect("pending_conn mutex")
            .execute_batch(
                "CREATE TRIGGER reject_redrive_delete \
                     BEFORE DELETE ON shielded_pending_spends \
                     BEGIN SELECT RAISE(FAIL, 'injected delete failure'); END;",
            )
            .expect("install failure trigger");

        assert!(
            store.clear_redrive(id, &redrive.activity_id).is_err(),
            "the injected durable delete failure must surface"
        );
        assert_eq!(
            store.pending_redrives(id).expect("memory guard"),
            vec![redrive.clone()],
            "a failed durable delete must leave the live process guarded"
        );
    }
    {
        let store = FileBackedShieldedStore::open_path(&path, 100).expect("reopen");
        assert_eq!(
            store.pending_redrives(id).expect("durable guard"),
            vec![redrive],
            "the guard must also rehydrate after the failed delete"
        );
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn account_purge_durably_retains_identity_guard_only() {
    let path = temp_tree_path("purge_subwallet_identity_guard");
    let wallet_id = [0xA4; 32];
    let id = SubwalletId::new(wallet_id, 8);
    let identity_guard = PendingRedrive {
        activity_id: [0x15; 32],
        anchor: [0x26; 32],
        nullifiers: vec![],
        st_bytes: vec![0x37; 24],
        attempts: 5,
        identity_nonce_finalized: false,
        identity_user_abandoned: false,
        spend_context: None,
        anchor_height: None,
    };
    let note_spend = PendingRedrive {
        activity_id: [0x48; 32],
        anchor: [0x59; 32],
        nullifiers: vec![[0x6A; 32]],
        st_bytes: vec![0x7B; 24],
        attempts: 1,
        identity_nonce_finalized: false,
        identity_user_abandoned: false,
        spend_context: None,
        anchor_height: None,
    };
    {
        let mut store = FileBackedShieldedStore::open_path(&path, 100).expect("open");
        store
            .arm_redrive(id, identity_guard.clone())
            .expect("arm identity");
        store.arm_redrive(id, note_spend).expect("arm spend");
        store.purge_subwallet(id).expect("purge account");
        assert_eq!(
            store.pending_redrives(id).expect("retained guard"),
            vec![identity_guard.clone()]
        );
    }
    {
        let store = FileBackedShieldedStore::open_path(&path, 100).expect("reopen");
        assert_eq!(
            store
                .pending_redrives_for_wallet(wallet_id)
                .expect("wallet guards"),
            vec![(id, identity_guard)],
            "only the wallet-wide identity guard may survive account removal"
        );
    }
    let _ = std::fs::remove_file(&path);
}

/// Purging a wallet (or all subwallets) must also delete its durable
/// redrive rows — otherwise a Clear / unregister leaves stale rows
/// that rehydrate ghost reservations on the next open. And
/// `reset_commitment_tree` must NOT touch them: a redrive is
/// broadcast state, not tree state, and a tree resync doesn't
/// invalidate an in-flight transition.
#[test]
fn purge_clears_durable_redrive_rows_but_tree_reset_does_not() {
    let path = temp_tree_path("purge_redrive");
    let id_a = SubwalletId::new([0xA1; 32], 0);
    let id_b = SubwalletId::new([0xB2; 32], 0);
    let redrive = |activity: u8, nf: u8| PendingRedrive {
        activity_id: [activity; 32],
        anchor: [0x22; 32],
        nullifiers: vec![[nf; 32]],
        st_bytes: vec![0xCD; 32],
        attempts: 0,
        identity_nonce_finalized: false,
        identity_user_abandoned: false,
        spend_context: None,
        anchor_height: None,
    };

    // purge_wallet is scoped: it drops A's rows, keeps B's.
    {
        let mut store = FileBackedShieldedStore::open_path(&path, 100).expect("open");
        store.arm_redrive(id_a, redrive(0x01, 0x0A)).expect("arm a");
        store.arm_redrive(id_b, redrive(0x02, 0x0B)).expect("arm b");

        // reset_commitment_tree leaves BOTH redrives intact.
        store.reset_commitment_tree().expect("reset tree");
        assert_eq!(store.pending_redrives(id_a).expect("a").len(), 1);
        assert_eq!(store.pending_redrives(id_b).expect("b").len(), 1);

        store.purge_wallet(id_a.wallet_id).expect("purge a");
        assert!(
            store.pending_redrives(id_a).expect("a").is_empty(),
            "purge_wallet dropped A's durable redrive rows"
        );
        assert_eq!(
            store.pending_redrives(id_b).expect("b").len(),
            1,
            "purge_wallet is scoped — B's rows survive"
        );
    }
    // The deletion is durable across reopen; B still rehydrates.
    {
        let store = FileBackedShieldedStore::open_path(&path, 100).expect("reopen");
        assert!(store.pending_redrives(id_a).expect("a").is_empty());
        assert_eq!(store.pending_redrives(id_b).expect("b").len(), 1);
    }
    // purge_all_subwallets drops everything, durably.
    {
        let mut store = FileBackedShieldedStore::open_path(&path, 100).expect("reopen 2");
        store.purge_all_subwallets().expect("purge all");
        assert!(store.pending_redrives(id_b).expect("b").is_empty());
    }
    {
        let store = FileBackedShieldedStore::open_path(&path, 100).expect("reopen 3");
        assert!(store.pending_redrives(id_b).expect("b").is_empty());
    }
    let _ = std::fs::remove_file(&path);
}

fn count_rows(store: &FileBackedShieldedStore, table: &str) -> i64 {
    store
        .pending_conn
        .lock()
        .unwrap()
        .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .expect("count")
}

fn seed_wallet_rows(
    store: &mut FileBackedShieldedStore,
    id: SubwalletId,
    accounts: &BTreeSet<u32>,
) {
    store
        .arm_redrive(
            id,
            PendingRedrive {
                activity_id: [0x01; 32],
                anchor: [0x22; 32],
                nullifiers: vec![[0x0C; 32]],
                st_bytes: vec![0xCD; 32],
                attempts: 0,
                identity_nonce_finalized: false,
                identity_user_abandoned: false,
                spend_context: None,
                anchor_height: None,
            },
        )
        .expect("arm");
    store
        .keep_identity_accounts(id.wallet_id, accounts)
        .expect("keep");
    store
        .confirm_tip_recipient(id.wallet_id, "alice", &([0x11; 32], [0x22; 43]))
        .expect("recipient");
    store
        .pending_conn
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO shielded_token_pool_notes \
             (wallet_id, account_index, token_id, position, cmx, nullifier, value, \
              note_data, block_height) \
             VALUES (?1, ?2, ?3, 0, ?4, ?5, ?6, ?7, 10)",
            rusqlite::params![
                id.wallet_id.as_slice(),
                id.account_index,
                [0x7Au8; 32].as_slice(),
                [0x01u8; 32].as_slice(),
                [0x0Du8; 32].as_slice(),
                500u64.to_le_bytes().as_slice(),
                [0u8; 115].as_slice(),
            ],
        )
        .expect("token note");
}

/// An account purge or a Clear's purge whose token pool step fails deletes
/// nothing: the recovery row and kept identity accounts stay on disk and in
/// memory. A wallet purge deletes them from disk before its token pool
/// step, reports that step's failure, and keeps them in memory.
#[test]
fn should_keep_every_recovery_row_when_a_purge_fails_part_way() {
    let path = temp_tree_path("purge_fails_part_way");
    let id = SubwalletId::new([0xC3; 32], 0);
    let identity_accounts = BTreeSet::from([0x4000_0002]);
    {
        let mut store = FileBackedShieldedStore::open_path(&path, 100).expect("open");
        seed_wallet_rows(&mut store, id, &identity_accounts);
        store
            .pending_conn
            .lock()
            .unwrap()
            .execute("DROP TABLE shielded_token_pool_notes", [])
            .expect("drop");

        assert!(store.purge_subwallet(id).is_err());
        assert!(store.purge_all_subwallets().is_err());
        assert_eq!(store.pending_redrives(id).expect("redrives").len(), 1);
        assert_eq!(
            store.kept_identity_accounts().get(&id.wallet_id),
            Some(&identity_accounts)
        );
        assert_eq!(count_rows(&store, "shielded_pending_spends"), 1);
        assert_eq!(count_rows(&store, "shielded_identity_accounts"), 1);
        assert_eq!(count_rows(&store, "shielded_tip_recipients"), 1);

        assert!(store.purge_wallet(id.wallet_id).is_err());
        assert_eq!(store.pending_redrives(id).expect("redrives").len(), 1);
        assert_eq!(
            store.kept_identity_accounts().get(&id.wallet_id),
            Some(&identity_accounts)
        );
        assert_eq!(count_rows(&store, "shielded_pending_spends"), 0);
        assert_eq!(count_rows(&store, "shielded_identity_accounts"), 0);
        assert_eq!(count_rows(&store, "shielded_tip_recipients"), 0);
    }
    let _ = std::fs::remove_file(&path);
}

/// A wallet purge whose cleanup of the pools no wallet watches fails still
/// deletes the removed wallet's private rows, its token notes included,
/// and reports the failure.
#[test]
fn should_drop_a_removed_wallets_private_rows_when_the_pool_cleanup_fails() {
    let path = temp_tree_path("purge_pool_cleanup_fails");
    let id = SubwalletId::new([0xC4; 32], 0);
    {
        let mut store = FileBackedShieldedStore::open_path(&path, 100).expect("open");
        seed_wallet_rows(&mut store, id, &BTreeSet::from([0x4000_0002]));
        assert_eq!(count_rows(&store, "shielded_token_pool_notes"), 1);
        store
            .pending_conn
            .lock()
            .unwrap()
            .execute("DROP TABLE shielded_token_pool_leaves", [])
            .expect("drop");

        assert!(store.purge_wallet(id.wallet_id).is_err());
        assert!(store.pending_redrives(id).expect("redrives").is_empty());
        assert_eq!(store.kept_identity_accounts().get(&id.wallet_id), None);
    }
    let conn = rusqlite::Connection::open(&path).expect("reopen");
    for table in [
        "shielded_pending_spends",
        "shielded_identity_accounts",
        "shielded_tip_recipients",
        "shielded_token_pool_notes",
    ] {
        let rows: i64 = conn
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .expect("count");
        assert_eq!(rows, 0, "the removed wallet's {table} rows are gone");
    }
    let _ = std::fs::remove_file(&path);
}

/// A re-save of a stale unspent copy must not offer a spent note again.
#[test]
fn should_keep_a_note_spent_when_a_stale_copy_is_re_saved() {
    let path = temp_tree_path("stale_resave_keeps_spent");
    let id = SubwalletId::new([0x9; 32], 0);
    let nf = [0x3B; 32];
    let stale = ShieldedNote {
        position: 0,
        cmx: [0x1; 32],
        nullifier: nf,
        block_height: 10,
        is_spent: false,
        value: 500,
        note_data: vec![0u8; 115],
    };
    let mut store = FileBackedShieldedStore::open_path(&path, 100).expect("open");
    store.save_note(id, &stale).expect("save");
    assert!(store.mark_spent(id, &nf).expect("mark spent"));
    store.save_note(id, &stale).expect("re-save");
    assert!(store.is_note_spent(id, &nf).expect("read"));
    assert!(store.get_unspent_notes(id).expect("read").is_empty());
    drop(store);
    let _ = std::fs::remove_file(&path);
}

/// `mark_spent` must resolve a rehydrated redrive even for a note
/// that is restored ALREADY spent (its transition landed in a prior
/// session) — the durable SQLite row must be deleted too, not just
/// the in-memory record, or it resurrects the reservation on the
/// next open.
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
        // Restored from disk ALREADY spent.
        is_spent: true,
        value: 500,
        note_data: vec![0u8; 115],
    };
    {
        let mut store = FileBackedShieldedStore::open_path(&path, 100).expect("open");
        store.save_note(id, &note).expect("save");
        store
            .arm_redrive(
                id,
                PendingRedrive {
                    activity_id: [0x7; 32],
                    anchor: [0x22; 32],
                    nullifiers: vec![nf],
                    st_bytes: vec![0xEF; 32],
                    attempts: 0,
                    identity_nonce_finalized: false,
                    identity_user_abandoned: false,
                    spend_context: None,
                    anchor_height: None,
                },
            )
            .expect("arm");

        // Already-spent → returns false, but STILL resolves the redrive.
        let newly = store.mark_spent(id, &nf).expect("mark_spent");
        assert!(!newly, "note was already spent, so not newly spent");
        assert!(
            store.pending_redrives(id).expect("redrives").is_empty(),
            "the redrive must be dropped from memory even on the already-spent path"
        );
    }
    {
        // And the durable row was deleted — nothing rehydrates.
        let store = FileBackedShieldedStore::open_path(&path, 100).expect("reopen");
        assert!(
            store.pending_redrives(id).expect("redrives").is_empty(),
            "the SQLite redrive row was mirrored-deleted, not left to rehydrate"
        );
    }
    let _ = std::fs::remove_file(&path);
}

/// Guards against the "Shielded Merkle witness unavailable"
/// spend failure on a multi-wallet shared tree.
///
/// Invariant: the shared commitment tree marks EVERY position
/// (`append_commitment(.., true)`); per-wallet ownership is
/// tracked separately in the notes store. Appending a commitment
/// as `Ephemeral` unless the owning wallet's IVK recognizes it in
/// that very sync pass is wrong: with multiple wallets sharing
/// one tree and binding at different times, a note appended
/// before its owner binds stays Ephemeral forever — shardtree has
/// no retroactive marking — so the balance shows but the spend
/// fails to build a witness (on disk: every position
/// un-witnessable, missing internal nodes at `Level(2) index 0` /
/// `Level(1) index 2`).
///
/// This test asserts
/// that a fully-marked tree witnesses every position —
/// including the rightmost (frontier) leaf whose sibling
/// doesn't exist yet — across a persist + reload cycle (the
/// cross-session round-trip a real wallet does between sync
/// and spend).
#[test]
fn all_marked_tree_witnesses_every_position_after_reload() {
    let path = temp_tree_path("all_marked");
    let mut store = FileBackedShieldedStore::open_path(&path, 100).unwrap();

    // Mirror the real failing wallet's tree shape: 6
    // commitments, single checkpoint at the tip. The fix
    // marks ALL of them regardless of ownership.
    const N: u64 = 6;
    for i in 0..N {
        let mut cmx = [0u8; 32];
        cmx[0] = (i as u8) + 1; // distinct non-zero leaves
        store.append_commitment(&cmx, true).unwrap();
    }
    store.checkpoint_tree(N as u32).unwrap();

    // Persist to SQLite and reopen — the wallet builds the
    // tree in one app session and witnesses it (at spend
    // time) in a later one.
    drop(store);
    let store = FileBackedShieldedStore::open_path(&path, 100).unwrap();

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

/// `tree_size()` is the append gate the multi-subwallet sync
/// relies on to stay idempotent (it appends only positions
/// `>= tree_size`). If the count were wrong — or didn't survive
/// the persist + reload the wallet does between sessions — a
/// re-fetch from a chunk boundary would double-append and
/// corrupt the tree ("Anchor not found in the recorded anchors
/// tree" on the next spend). This asserts the count is exact
/// from empty, after appends, and across a reopen.
#[test]
fn tree_size_tracks_leaf_count_across_reload() {
    let path = temp_tree_path("tree_size");
    let mut store = FileBackedShieldedStore::open_path(&path, 100).unwrap();

    assert_eq!(store.tree_size().unwrap(), 0, "empty tree has size 0");

    const N: u64 = 6;
    for i in 0..N {
        let mut cmx = [0u8; 32];
        cmx[0] = (i as u8) + 1;
        store.append_commitment(&cmx, true).unwrap();
        assert_eq!(
            store.tree_size().unwrap(),
            i + 1,
            "size must equal leaves appended so far"
        );
    }
    store.checkpoint_tree(N as u32).unwrap();

    drop(store);
    let store = FileBackedShieldedStore::open_path(&path, 100).unwrap();

    let size = store.tree_size().unwrap();
    let _ = std::fs::remove_file(&path);

    assert_eq!(
        size, N,
        "tree size must survive persist + reload — the append gate \
             reads it on cold start to avoid re-appending existing leaves"
    );
}

/// `reset_commitment_tree()` must empty the shared tree back to
/// zero leaves so the host's "Clear" action becomes a true cold
/// rebuild: after a reset, `tree_size()` is 0, a fresh append
/// starts at position 0, and the emptied state survives a
/// persist + reload (the on-disk tables are genuinely wiped, not
/// just the in-memory frontier). Without this, Clear rewinds the
/// per-subwallet watermark to 0 but leaves the tree at its full
/// size, so every re-downloaded position is gate-skipped and the
/// "Checked" progress bar stalls.
#[test]
fn reset_commitment_tree_empties_and_allows_reappend_from_zero() {
    let path = temp_tree_path("reset");
    let mut store = FileBackedShieldedStore::open_path(&path, 100).unwrap();

    // Build a non-trivial tree.
    const N: u64 = 6;
    for i in 0..N {
        let mut cmx = [0u8; 32];
        cmx[0] = (i as u8) + 1;
        store.append_commitment(&cmx, true).unwrap();
    }
    store.checkpoint_tree(N as u32).unwrap();
    assert_eq!(
        store.tree_size().unwrap(),
        N,
        "precondition: tree holds N leaves before reset"
    );

    // Reset wipes it back to empty.
    store.reset_commitment_tree().unwrap();
    assert_eq!(
        store.tree_size().unwrap(),
        0,
        "tree_size must be 0 immediately after reset"
    );

    // A fresh append starts at position 0 again and the count
    // climbs from there — the cold-rebuild contract Clear relies on.
    let mut cmx = [0u8; 32];
    cmx[0] = 42;
    store.append_commitment(&cmx, true).unwrap();
    assert_eq!(
        store.tree_size().unwrap(),
        1,
        "first post-reset append must land at position 0 (size 1)"
    );
    store.checkpoint_tree(1).unwrap();

    // The emptied + re-appended state must survive persist +
    // reload, proving the reset wiped the on-disk tables rather
    // than only the in-memory frontier.
    drop(store);
    let store = FileBackedShieldedStore::open_path(&path, 100).unwrap();
    let size = store.tree_size().unwrap();
    let _ = std::fs::remove_file(&path);

    assert_eq!(
        size, 1,
        "post-reset tree state (1 leaf) must survive persist + reload, \
             confirming reset cleared the SQLite tree tables"
    );
}

/// Durability regression guard for the "Clear did nothing after a
/// force-stop" bug: `reset_commitment_tree` must land the emptied
/// tables in the MAIN database file, not merely in the `-wal` file of
/// the store's own connections.
///
/// The store runs `synchronous=NORMAL` in WAL mode and keeps multiple
/// connections open, so SQLite's last-connection-close auto-checkpoint
/// never fires on the transient reset connection — without an explicit
/// checkpoint the DELETEs live only in the WAL. On Android the Clear
/// button is routinely followed by a force-stop (SIGKILL, no graceful
/// close, no checkpoint), which discards those WAL frames and reopens
/// the OLD full tree (the 771/771 symptom).
///
/// This test proves the fix WITHOUT dropping the store (a graceful drop
/// would checkpoint and mask the bug — exactly what the prior test's
/// `drop(store)` did): it opens an INDEPENDENT read-only connection that
/// deliberately does NOT attach the `-wal` (`?immutable=1`), so it can
/// only see rows already written to the main db file. If the reset left
/// the shard rows in the WAL, this connection would still see the old
/// leaves; seeing zero proves the checkpoint flushed them to the main db,
/// where they survive any later process death.
#[test]
fn reset_commitment_tree_flushes_to_main_db_file_not_just_wal() {
    let path = temp_tree_path("reset_durable");
    let mut store = FileBackedShieldedStore::open_path(&path, 100).unwrap();

    // Build a non-trivial tree and checkpoint it (durably, via the
    // normal append path).
    const N: u64 = 6;
    for i in 0..N {
        let mut cmx = [0u8; 32];
        cmx[0] = (i as u8) + 1;
        store.append_commitment(&cmx, true).unwrap();
    }
    store.checkpoint_tree(N as u32).unwrap();
    assert_eq!(store.tree_size().unwrap(), N);

    // Reset. The store's connections stay open (mirroring a live
    // process that hasn't been force-stopped yet).
    store.reset_commitment_tree().unwrap();
    assert_eq!(store.tree_size().unwrap(), 0);

    // Independent immutable connection: reads ONLY the main .sqlite
    // file, ignoring any `-wal`. `immutable=1` tells SQLite the file
    // won't change and there is no live WAL to consult, so a shard row
    // visible here is one the checkpoint flushed into the main db.
    let uri = format!("file:{}?immutable=1", path.display());
    let main_only = rusqlite::Connection::open_with_flags(
        &uri,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_URI,
    )
    .expect("open main-db-only connection");
    let shard_rows: i64 = main_only
        .query_row("SELECT COUNT(*) FROM commitment_tree_shards", [], |r| {
            r.get(0)
        })
        .expect("count shard rows in main db");
    drop(main_only);
    let _ = std::fs::remove_file(&path);

    assert_eq!(
        shard_rows, 0,
        "reset must checkpoint the emptied tables into the MAIN db file; \
             a non-zero count means the DELETEs sit only in the WAL and a \
             force-stop before checkpoint would resurrect the old tree"
    );
}

/// Reproduces the shielded **withdrawal-never-lands** root cause (TestFlight
/// report B): the wallet builds a spend against its depth-0 (current) tree
/// root, but that root is a *Platform-recorded* anchor only when the tree
/// sits exactly on a block boundary.
///
/// - The spend anchor is `witness(pos, 0).root(cmx)`, which equals
///   `tree_anchor()` (both depth-0; see the comment on `witness`). This test
///   asserts that equality directly.
/// - The wallet syncs commitments by index-chunk (`CHUNK_SIZE = 2048` in
///   `sync.rs`), **not** by block, so its tree routinely stops mid-block.
/// - drive records **one anchor per block** (`record_anchor_if_changed` at
///   block-processing-end) and `validate_anchor_exists` rejects any anchor
///   it never recorded (`InvalidAnchorError`).
///
/// So a mid-block depth-0 anchor is rejected every attempt — repeatable,
/// never lands, funds untouched. The team already names this failure at the
/// `tree_size` test above ("Anchor not found in the recorded anchors").
#[test]
fn depth0_spend_anchor_mid_block_is_not_a_recorded_block_boundary_anchor() {
    use grovedb_commitment_tree::ExtractedNoteCommitment;

    let path = temp_tree_path("anchor_midblock");
    let mut store = FileBackedShieldedStore::open_path(&path, 100).unwrap();

    let cmx = |b: u8| {
        let mut c = [0u8; 32];
        c[0] = b;
        c
    };

    // Two blocks of commitments. drive records ONE anchor per block, at
    // block-processing-end (after ALL of that block's commitments):
    //   block 1 = commitments 1..=3  -> recorded anchor at tree size 3
    //   block 2 = commitments 4..=6  -> recorded anchor at tree size 6
    for b in 1..=3u8 {
        store.append_commitment(&cmx(b), true).unwrap();
    }
    store.checkpoint_tree(3).unwrap();
    let recorded_after_block1 = store.tree_anchor().unwrap();

    // The index-chunk sync appends block 2's commitments incrementally; a
    // chunk/stream boundary that lands mid-block (the common case — a
    // 2048-leaf chunk rarely ends on a block boundary) leaves the wallet at
    // tree size 4, and it checkpoints there (sync.rs checkpoints at the
    // post-append leaf count). Its depth-0 anchor is now the root at size 4
    // — a state drive never recorded.
    store.append_commitment(&cmx(4), true).unwrap();
    store.checkpoint_tree(4).unwrap();
    let wallet_depth0_mid_block = store.tree_anchor().unwrap();

    // The spend path uses exactly this anchor: `extract_spends_and_recorded_anchor`
    // builds it as `witness(pos, 0).root(cmx)`. Pin that it equals the
    // mid-block `tree_anchor()`.
    let cmx0 = ExtractedNoteCommitment::from_bytes(&cmx(1))
        .into_option()
        .expect("valid cmx");
    let spend_anchor = store
        .witness(0)
        .unwrap()
        .expect("witness for marked position 0")
        .root(cmx0)
        .to_bytes();
    assert_eq!(
        spend_anchor, wallet_depth0_mid_block,
        "the spend anchor (depth-0 witness root) must equal the mid-block tree_anchor"
    );

    // Finish block 2. drive records the anchor at tree size 6.
    store.append_commitment(&cmx(5), true).unwrap();
    store.append_commitment(&cmx(6), true).unwrap();
    store.checkpoint_tree(6).unwrap();
    let recorded_after_block2 = store.tree_anchor().unwrap();

    let _ = std::fs::remove_file(&path);

    // drive's recorded anchor set is {block1, block2}. The wallet's mid-block
    // spend anchor is neither -> `validate_anchor_exists` rejects it with
    // InvalidAnchorError, and the withdrawal never lands.
    assert_ne!(
        wallet_depth0_mid_block, recorded_after_block1,
        "mid-block spend anchor must differ from block 1's recorded anchor"
    );
    assert_ne!(
        wallet_depth0_mid_block, recorded_after_block2,
        "mid-block spend anchor must differ from block 2's recorded anchor"
    );
    assert_ne!(
        recorded_after_block1, recorded_after_block2,
        "the two block-boundary anchors differ (the tree grew), so drive's \
             recorded set is exactly these two and the mid-block anchor is outside it"
    );
}

/// A type 29 transition paying for one entry whose commitment is
/// `[commitment; 32]`, with placeholder actions, serialized.
fn private_document_create_bytes(commitment: u8) -> Vec<u8> {
    use dpp::platform_value::BinaryData;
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
        dpp::prelude::Identifier::from([0x44; 32]),
        "privateContactRequest".to_string(),
        vec![BinaryData::new(entry)],
        vec![action.clone(), action],
        0,
        [7; 32],
        vec![8; 64],
        [9; 64],
        PlatformVersion::latest(),
    )
    .expect("a type 29 transition")
    .serialize_to_bytes()
    .expect("serializes")
}

/// The recovery tables commit at `synchronous=FULL`, so a record saved
/// before a broadcast survives a power loss; the commitment tree's
/// connection keeps `NORMAL`.
#[test]
fn should_commit_recovery_records_at_full_sync() {
    let path = temp_tree_path("recovery_full_sync");
    let store = FileBackedShieldedStore::open_path(&path, 100).expect("open");
    let synchronous = |conn: &rusqlite::Connection| {
        conn.pragma_query_value(None, "synchronous", |row| row.get::<_, i64>(0))
            .expect("synchronous")
    };
    let recovery = store.pending_conn.lock().expect("pending_conn mutex");
    assert_eq!(synchronous(&recovery), 2, "FULL");
    drop(recovery);
    let tree = FileBackedShieldedStore::open_tuned_connection(&path).expect("tree conn");
    assert_eq!(synchronous(&tree), 1, "NORMAL");
    let _ = std::fs::remove_file(&path);
}

/// A journal record is saved with its payment's redrive record, and
/// outlives it: no note release, purge or reopen removes it, only a
/// discharge does. The journal it was saved in reads as open.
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
    let redrive = PendingRedrive {
        activity_id: [0x21; 32],
        anchor: [0x22; 32],
        nullifiers: vec![[0x23; 32], [0x24; 32]],
        st_bytes: private_document_create_bytes(0xC3),
        attempts: 0,
        identity_nonce_finalized: false,
        identity_user_abandoned: false,
        spend_context: None,
        anchor_height: None,
    };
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
    let mut store = FileBackedShieldedStore::open_path(&path, 100).expect("open");
    assert!(!store
        .private_payment_journal_open(wallet_id)
        .expect("open?"));
    for nullifier in &redrive.nullifiers {
        store.mark_pending(id, nullifier).expect("reserved");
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
        .expect("armed");
    assert!(store
        .private_payment_journal_open(wallet_id)
        .expect("open?"));
    assert_eq!(
        store.private_payment_journal(wallet_id).expect("journal"),
        vec![expected.clone()]
    );
    // A note release drops the redrive record, not the journal record.
    assert!(store.clear_pending(id, &[0x23; 32]).expect("released"));
    assert!(store.pending_redrives(id).expect("records").is_empty());
    store.purge_subwallet(id).expect("account purge");
    store.purge_wallet(wallet_id).expect("wallet purge");
    store.purge_all_subwallets().expect("purge all");
    drop(store);
    let mut store = FileBackedShieldedStore::open_path(&path, 100).expect("reopened");
    assert!(store
        .private_payment_journal_open(wallet_id)
        .expect("open?"));
    assert_eq!(
        store.private_payment_journal(wallet_id).expect("journal"),
        vec![expected]
    );
    assert!(store
        .private_payment_journal([0x5B; 32])
        .expect("another wallet's")
        .is_empty());
    assert!(store
        .discharge_private_payment(wallet_id, &[0xC3; 32])
        .expect("discharged"));
    drop(store);
    let store = FileBackedShieldedStore::open_path(&path, 100).expect("reopened");
    assert!(store
        .private_payment_journal(wallet_id)
        .expect("journal")
        .is_empty());
    let _ = std::fs::remove_file(&path);
}

/// The connection the durable records are written through syncs to the
/// drive itself on Apple platforms (`fullfsync`), not only to the OS, with
/// `synchronous=FULL`.
#[test]
fn should_open_the_recovery_connection_with_full_syncs() {
    let path = temp_tree_path("recovery_pragmas");
    let conn = FileBackedShieldedStore::open_recovery_connection(&path).expect("the connection");
    let fullfsync: i64 = conn
        .pragma_query_value(None, "fullfsync", |row| row.get(0))
        .expect("fullfsync");
    let synchronous: i64 = conn
        .pragma_query_value(None, "synchronous", |row| row.get(0))
        .expect("synchronous");
    assert_eq!(fullfsync, 1);
    assert_eq!(synchronous, 2, "FULL");
    drop(conn);
    let _ = std::fs::remove_file(&path);
}

/// The bound on the trees that anchors named without their heights came
/// from is the largest tree the store has held: none for a store that
/// held no tree when it was opened, kept as it was at open while the tree
/// grows, and after a reset emptied the tree and a smaller one grew, the
/// size the reset kept first.
#[test]
fn should_bound_heightless_anchors_by_the_largest_tree_the_store_held() {
    let path = temp_tree_path("largest_tree");
    let append = |store: &mut FileBackedShieldedStore, leaves: u8| {
        for leaf in 0..leaves {
            store
                .append_commitment(&[leaf + 1; 32], true)
                .expect("appended");
        }
    };
    let mut store = FileBackedShieldedStore::open_path(&path, 100).expect("open");
    assert_eq!(store.legacy_anchor_tree_bound(), None, "no tree at open");
    append(&mut store, 3);
    assert_eq!(store.legacy_anchor_tree_bound(), None, "as it was at open");
    store.reset_commitment_tree().expect("reset");
    append(&mut store, 1);
    drop(store);
    let mut store = FileBackedShieldedStore::open_path(&path, 100).expect("reopened");
    assert_eq!(store.tree_size().expect("size"), 1);
    assert_eq!(
        store.legacy_anchor_tree_bound(),
        Some(3),
        "the tree the reset emptied"
    );
    append(&mut store, 4);
    drop(store);
    let store = FileBackedShieldedStore::open_path(&path, 100).expect("reopened again");
    assert_eq!(
        store.legacy_anchor_tree_bound(),
        Some(5),
        "the tree as reopened"
    );
    let _ = std::fs::remove_file(&path);
}

/// A never-delivered spend's saved record and its journal records are
/// retired by one durable write: after it, a reopened store holds
/// neither. A write that fails part way, here at the journal's delete,
/// removes neither, and one whose re-broadcast was claimed is refused and
/// keeps both; so after any reopen, the transition the redrive pass could
/// broadcast and the journal record that holds its pair stay together.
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
        let redrive = PendingRedrive {
            activity_id: [0x31; 32],
            anchor: [0x32; 32],
            nullifiers: vec![[0x33; 32]],
            st_bytes: private_document_create_bytes(0xC4),
            attempts: 0,
            identity_nonce_finalized: false,
            identity_user_abandoned: false,
            spend_context: None,
            anchor_height: None,
        };
        let mut store = FileBackedShieldedStore::open_path(&path, 100).expect("open");
        store.mark_pending(id, &[0x33; 32]).expect("reserved");
        store
            .arm_private_contact_payment(
                id,
                redrive.clone(),
                payment,
                &[PrivatePaymentEntry::for_commitment(commitment)],
                0,
                None,
            )
            .expect("armed");
        match case {
            "write fails" => store
                .pending_conn
                .lock()
                .expect("pending_conn mutex")
                .execute_batch(
                    "CREATE TRIGGER reject_journal_delete BEFORE DELETE ON \
                         shielded_private_payment_journal BEGIN SELECT RAISE(FAIL, \
                         'injected delete failure'); END;",
                )
                .expect("trigger"),
            "re-broadcast claimed" => {
                assert_eq!(
                    store
                        .bump_redrive_attempts(id, &redrive.activity_id)
                        .expect("claimed"),
                    1
                );
            }
            _ => {}
        }
        let retired = store.retire_undelivered_spend(id, &redrive.activity_id, &[commitment]);
        match case {
            "retired" => assert!(retired.expect("retired"), "{case}"),
            "write fails" => assert!(retired.is_err(), "{case}: {retired:?}"),
            _ => assert!(!retired.expect("refused"), "{case}"),
        }
        let kept = case != "retired";
        let both = |store: &FileBackedShieldedStore| {
            (
                store.pending_redrives(id).expect("records").len(),
                store
                    .private_payment_journal(wallet_id)
                    .expect("journal")
                    .len(),
            )
        };
        let expected = if kept { (1, 1) } else { (0, 0) };
        assert_eq!(both(&store), expected, "{case}: in memory");
        drop(store);
        let reopened = FileBackedShieldedStore::open_path(&path, 100).expect("reopened");
        assert_eq!(both(&reopened), expected, "{case}: reopened");
        drop(reopened);
        let _ = std::fs::remove_file(&path);
    }
}

/// A journal record that does not read back stays, and fails reading
/// its wallet's journal, or every wallet's when its wallet does not read
/// either; the store still opens.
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
            let mut store = FileBackedShieldedStore::open_path(&path, 100).expect("open");
            store
                .arm_private_contact_payment(
                    id,
                    PendingRedrive {
                        activity_id: [0x31; 32],
                        anchor: [0x32; 32],
                        nullifiers: vec![[0x33; 32]],
                        st_bytes: private_document_create_bytes(0xD4),
                        attempts: 0,
                        identity_nonce_finalized: false,
                        identity_user_abandoned: false,
                        spend_context: None,
                        anchor_height: None,
                    },
                    payment,
                    &[PrivatePaymentEntry::for_commitment([0xD4; 32])],
                    0,
                    None,
                )
                .expect("armed");
            store
                .pending_conn
                .lock()
                .expect("pending_conn mutex")
                .execute(damage, [])
                .expect("damaged");
        }
        let store = FileBackedShieldedStore::open_path(&path, 100).expect("still opens");
        assert!(
            matches!(
                store.private_payment_journal(wallet_id),
                Err(FileShieldedStoreError::RecoveryCorrupted { .. })
            ),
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
            .expect("pending_conn mutex")
            .query_row(
                "SELECT count(*) FROM shielded_private_payment_journal",
                [],
                |row| row.get(0),
            )
            .expect("count");
        assert_eq!(rows, 1, "{damage}: the record stays");
        let _ = std::fs::remove_file(&path);
    }
}

/// A private document create (type 29) is a note spend: a recovery row
/// for one with damaged metadata is retained and skipped, its wallet
/// flagged so its legacy payments do not restore, and the shared store
/// still opens for every wallet.
#[test]
fn should_retain_and_skip_a_damaged_private_document_payment_row() {
    let path = temp_tree_path("damaged_private_document_row");
    let wallet_id = [0x7A; 32];
    let id = SubwalletId::new(wallet_id, 0);
    {
        let mut store = FileBackedShieldedStore::open_path(&path, 100).expect("open");
        store
            .arm_redrive(
                id,
                PendingRedrive {
                    activity_id: [0x41; 32],
                    anchor: [0x42; 32],
                    nullifiers: vec![[0x43; 32]],
                    st_bytes: private_document_create_bytes(0xE5),
                    attempts: 0,
                    identity_nonce_finalized: false,
                    identity_user_abandoned: false,
                    spend_context: None,
                    anchor_height: None,
                },
            )
            .expect("armed");
        store
            .pending_conn
            .lock()
            .expect("pending_conn mutex")
            .execute("UPDATE shielded_pending_spends SET anchor = x'01'", [])
            .expect("damaged");
    }
    let store = FileBackedShieldedStore::open_path(&path, 100).expect("still opens");
    assert!(store.pending_redrives(id).expect("records").is_empty());
    assert!(matches!(
        store.private_contact_redrives_for_wallet(wallet_id),
        Err(FileShieldedStoreError::RecoveryCorrupted { .. })
    ));
    assert!(store
        .private_contact_redrives_for_wallet([0x7B; 32])
        .is_ok());
    let _ = std::fs::remove_file(&path);
}

/// Every method that can change what `local_account_balance` returns
/// raises the balance change signal: notes saved, spent marks, pending
/// reservations taken and cleared in each of their forms, saved spend
/// records (which carry reservations), the scan watermark and the
/// balance provenance, and every purge. The signal is raised by the
/// per-subwallet map itself on any mutable access, so a method added
/// later that changes that state raises it too.
#[test]
fn should_raise_the_balance_change_signal_on_every_balance_mutation() {
    let path = temp_tree_path("balance_signal");
    let mut store = FileBackedShieldedStore::open_path(&path, 100).expect("open");
    let mut changes = store.balance_change_signal().subscribe();
    changes.borrow_and_update();
    let id = SubwalletId::new([0x31; 32], 0);
    let note = |n: u8, value: u64| ShieldedNote {
        position: u64::from(n),
        cmx: [n; 32],
        nullifier: [n; 32],
        block_height: 1,
        is_spent: false,
        value,
        note_data: vec![n; 115],
    };
    let redrive = |activity: u8, nullifier: u8| PendingRedrive {
        spend_context: None,
        activity_id: [activity; 32],
        anchor: [2u8; 32],
        nullifiers: vec![[nullifier; 32]],
        st_bytes: vec![0xAB; 96],
        attempts: 0,
        identity_nonce_finalized: false,
        identity_user_abandoned: false,
        anchor_height: None,
    };
    let mut assert_raised = |name: &str| {
        assert!(
            changes.has_changed().expect("signal open"),
            "{name} must raise the balance change signal"
        );
        changes.borrow_and_update();
    };

    store.save_note(id, &note(1, 100)).expect("save");
    assert_raised("save_note");
    store.mark_pending(id, &[1; 32]).expect("mark pending");
    assert_raised("mark_pending");
    store.clear_pending(id, &[1; 32]).expect("clear pending");
    assert_raised("clear_pending");
    store
        .mark_pending_by(id, &[1; 32], 9)
        .expect("mark pending by");
    assert_raised("mark_pending_by");
    store
        .set_pending_spend(id, &[1; 32], [2; 32], [3; 32], None)
        .expect("set pending spend");
    assert_raised("set_pending_spend");
    store
        .note_anchor_recorded(id, &[2; 32], 5)
        .expect("note anchor recorded");
    assert_raised("note_anchor_recorded");
    store
        .clear_pending_reserved_by(id, &[1; 32], 9)
        .expect("clear pending reserved by");
    assert_raised("clear_pending_reserved_by");
    store.arm_redrive(id, redrive(4, 1)).expect("arm");
    assert_raised("arm_redrive");
    store.bump_redrive_attempts(id, &[4; 32]).expect("bump");
    assert_raised("bump_redrive_attempts");
    store.clear_redrive(id, &[4; 32]).expect("clear redrive");
    assert_raised("clear_redrive");
    store.arm_redrive(id, redrive(5, 1)).expect("arm again");
    assert_raised("arm_redrive");
    assert!(store
        .retire_undelivered_spend(id, &[5; 32], &[])
        .expect("retire"));
    assert_raised("retire_undelivered_spend");
    store.mark_spent(id, &[1; 32]).expect("mark spent");
    assert_raised("mark_spent");
    store.set_last_synced_note_index(id, 7).expect("watermark");
    assert_raised("set_last_synced_note_index");
    store.restore_balance_metadata(id, 9, true, false);
    assert_raised("restore_balance_metadata");
    store.purge_subwallet(id).expect("purge subwallet");
    assert_raised("purge_subwallet");
    store.save_note(id, &note(2, 50)).expect("save");
    assert_raised("save_note");
    store.purge_wallet(id.wallet_id).expect("purge wallet");
    assert_raised("purge_wallet");
    store.save_note(id, &note(3, 50)).expect("save");
    assert_raised("save_note");
    store.purge_all_subwallets().expect("purge all");
    assert_raised("purge_all_subwallets");

    // Reads leave it alone.
    let _ = store.local_account_balance(id).expect("balance");
    let _ = store.get_unspent_notes(id).expect("notes");
    assert!(!changes.has_changed().expect("signal open"));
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

/// The store refused an open of `path` because a live store owns it.
fn assert_already_open<T>(result: Result<T, FileShieldedStoreError>, path: &Path) {
    match result {
        Err(FileShieldedStoreError::AlreadyOpen { path: refused }) => {
            assert_eq!(refused, path)
        }
        Err(other) => panic!("expected AlreadyOpen, got {other}"),
        Ok(_) => panic!("a second open of a live store must be refused"),
    }
}

/// A fresh directory for tests that need several paths side by side.
fn temp_store_dir(tag: &str) -> PathBuf {
    let dir = temp_tree_path(tag).with_extension("d");
    std::fs::create_dir(&dir).expect("create test dir");
    dir
}

/// `path` spelled relative to the current directory.
fn relative_to_cwd(path: &Path) -> PathBuf {
    let cwd = std::env::current_dir().expect("current dir");
    let mut relative = PathBuf::new();
    for _ in cwd.components().skip(1) {
        relative.push("..");
    }
    relative.join(path.strip_prefix("/").expect("absolute path"))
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

/// The lock file is created readable by its owner only, so another local
/// user cannot hold its lock and keep the wallet out.
#[test]
#[cfg(unix)]
fn should_create_the_lock_file_private_to_its_owner() {
    use std::os::unix::fs::PermissionsExt;
    let path = temp_tree_path("store_lock_mode");
    let store = FileBackedShieldedStore::open_path(&path, 100).expect("open");
    let mut lock_path = path.as_os_str().to_owned();
    lock_path.push(".lock");
    let mode = std::fs::metadata(&lock_path)
        .expect("the lock file")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    drop(store);
    remove_store_files(&path);
}

/// One live store per file. Reservations live in the store, so a second
/// store would offer a note the first reserved for an in-flight spend:
/// it is refused while the first lives, and the file opens again once
/// the first is dropped, with the reservation its saved record carries.
#[test]
fn should_refuse_a_second_open_of_a_live_store() {
    let path = temp_tree_path("store_owner_lock");
    let id = SubwalletId::new([0xDF; 32], 0);
    let note = ShieldedNote {
        position: 0,
        cmx: [0xF3; 32],
        nullifier: [0xF4; 32],
        block_height: 1,
        is_spent: false,
        value: 1_000,
        note_data: vec![],
    };
    let redrive = PendingRedrive {
        spend_context: None,
        activity_id: [0x74; 32],
        anchor: [0x75; 32],
        nullifiers: vec![note.nullifier],
        st_bytes: vec![0xAB; 96],
        attempts: 0,
        identity_nonce_finalized: false,
        identity_user_abandoned: false,
        anchor_height: Some(1),
    };
    let mut first = FileBackedShieldedStore::open_path(&path, 100).expect("open");
    assert_already_open(FileBackedShieldedStore::open_path(&path, 100), &path);

    first.save_note(id, &note).unwrap();
    assert!(first.mark_pending(id, &note.nullifier).unwrap());
    first.arm_redrive(id, redrive).unwrap();
    assert!(first.get_unspent_notes(id).unwrap().is_empty());
    assert_already_open(FileBackedShieldedStore::open_path(&path, 100), &path);
    assert!(matches!(
        PlatformWalletError::from(FileShieldedStoreError::AlreadyOpen { path: path.clone() }),
        PlatformWalletError::ShieldedStoreError(message)
            if message.contains(&path.display().to_string())
    ));

    drop(first);
    let mut second = FileBackedShieldedStore::open_path(&path, 100).expect("opens once dropped");
    second.save_note(id, &note).unwrap();
    assert!(
        second.get_unspent_notes(id).unwrap().is_empty(),
        "the reopened store restores the reservation from the saved record"
    );
    drop(second);
    remove_store_files(&path);
}

/// A symlink to the database file would take a second lock on the same
/// database, so it is refused, whether the real file is live, idle or
/// not created yet, and the refusal leaves no lock or file behind.
#[cfg(unix)]
#[test]
fn should_refuse_a_symlinked_database_file() {
    let dir = temp_store_dir("db_file_symlink");
    let real = dir.join("real.sqlite");
    let alias = dir.join("alias.sqlite");
    std::os::unix::fs::symlink(&real, &alias).unwrap();

    assert_symlink_refused(FileBackedShieldedStore::open_path(&alias, 100), &alias);
    assert!(!real.exists(), "a refused open creates nothing");
    assert!(!dir.join("alias.sqlite.lock").exists());

    let live = FileBackedShieldedStore::open_path(&real, 100).expect("open");
    assert_symlink_refused(FileBackedShieldedStore::open_path(&alias, 100), &alias);
    assert!(matches!(
        PlatformWalletError::from(FileShieldedStoreError::DatabasePathIsSymlink {
            path: alias.clone()
        }),
        PlatformWalletError::ShieldedStoreError(message)
            if message.contains(&alias.display().to_string())
    ));
    drop(live);

    assert_symlink_refused(FileBackedShieldedStore::open_path(&alias, 100), &alias);
    let reopened = FileBackedShieldedStore::open_path(&real, 100)
        .expect("a refused alias leaves no lock behind");
    drop(reopened);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The canonical path, a path through a symlinked directory and a
/// relative path all name one database, so each is refused while
/// another spelling's store lives.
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
        let live = FileBackedShieldedStore::open_path(first, 100).expect("open");
        assert_already_open(FileBackedShieldedStore::open_path(second, 100), second);
        drop(live);
    }
    assert!(
        canonical.exists(),
        "created through the canonical directory"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A store keeps using the file it opened: re-pointing the directory
/// link it was opened through doesn't move its later connections.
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
    assert!(
        !other_dir.join("db.sqlite").exists(),
        "the reset must reconnect to the file the store opened"
    );
    drop(store);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// An open that fails after taking the lock releases it, so the path
/// opens once the cause is gone.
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
    let store = FileBackedShieldedStore::open_path(&path, 100)
        .expect("a failed open must not keep the lock");
    drop(store);
    remove_store_files(&path);
}
