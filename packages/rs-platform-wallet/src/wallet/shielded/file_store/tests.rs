use super::*;
use crate::test_support::prelude::*;
use dpp::state_transition::shielded_transfer_transition::v0::ShieldedTransferTransitionV0;
use dpp::state_transition::unshield_transition::{v0::UnshieldTransitionV0, UnshieldTransition};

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
        assert!(store
            .set_redrive_attempts(id, &redrive.activity_id, 1)
            .unwrap());
        assert_eq!(store.redrive_attempts(id, &redrive.activity_id), Some(1));
        assert!(!store.set_redrive_attempts(id, &[9u8; 32], 1).unwrap());
        assert_eq!(store.redrive_attempts(id, &[9u8; 32]), None);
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
        store.set_redrive_attempts(id, &[1u8; 32], 1).unwrap();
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
        assert!(store.paid_contact_requests.is_empty());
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

/// The record of a payment for a contact request through a key exchange keeps the two identities
/// across a restart, is none of the older private kind, and leaves nothing in the journal. One that
/// does not read stops the wallet that holds it, and no other. A damaged one of the older kind, which
/// the journal answers for, does not.
#[test]
fn should_keep_the_two_of_a_request_through_a_key_exchange_across_reopen() {
    let path = temp_tree_path("key_exchange_request_payment");
    let wallet_id = [0x5E; 32];
    let id = SubwalletId::new(wallet_id, 3);
    let pair = ContactRequestPair {
        sender: [0xB1; 32],
        recipient: [0xA1; 32],
    };
    let record = PendingRedrive {
        anchor_height: Some(5),
        ..fixtures::redrive(
            [0x11; 32],
            [0x52; 32],
            vec![[0x13; 32]],
            private_document_create_bytes_to(
                SystemDataContract::Dashpay.id(),
                PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME,
                0xC5,
            ),
        )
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
        assert!(store
            .key_exchange_request_redrives_for_wallet([0x5F; 32])
            .unwrap()
            .is_empty());
        matches!(
            store.key_exchange_request_redrives_for_wallet(wallet_id),
            Err(FileShieldedStoreError::RecoveryCorrupted { .. })
        )
    };
    fixtures::open_store(&path)
        .arm_key_exchange_request(id, record.clone(), pair)
        .unwrap();

    let store = fixtures::open_store(&path);
    assert_eq!(
        store
            .key_exchange_request_redrives_for_wallet(wallet_id)
            .unwrap(),
        vec![(3, record.clone(), pair)]
    );
    assert!(store
        .private_contact_redrives_for_wallet(wallet_id)
        .unwrap()
        .is_empty());
    assert!(store.private_payment_journal(wallet_id).unwrap().is_empty());
    drop(store);

    set("private_contact_payment = x'01'");
    assert!(unreadable(&fixtures::open_store(&path)));
    set("attempts = -1");
    let mut store = fixtures::open_store(&path);
    assert!(unreadable(&store));
    store.purge_wallet(wallet_id).unwrap();
    assert!(!unreadable(&store));

    let older = PendingRedrive {
        st_bytes: private_document_create_bytes_to(
            SystemDataContract::Dashpay.id(),
            "privateContactRequest",
            0xC6,
        ),
        ..record
    };
    let payment = PrivateContactPayment {
        sender: pair.sender,
        recipient: pair.recipient,
        account_reference: 5,
    };
    let entry = PrivatePaymentEntry::for_commitment([0xC6; 32]);
    store
        .arm_private_contact_payment(id, older, payment, &[entry], 0, None)
        .unwrap();
    drop(store);
    for damage in ["private_contact_payment = x'01'", "attempts = -1"] {
        set(damage);
        let store = fixtures::open_store(&path);
        assert!(!unreadable(&store), "{damage}");
        assert!(store
            .private_contact_redrives_for_wallet(wallet_id)
            .is_err());
    }
    let _ = std::fs::remove_file(&path);
}

/// A rotation nobody was told of is kept across a restart, per wallet and pair, and dropped by its own
/// account reference only.
#[test]
fn should_keep_a_rotation_nobody_was_told_of_until_it_is_told() {
    let path = temp_tree_path("untold_rotations");
    let (wallet_id, other_wallet) = ([0x5A; 32], [0x5B; 32]);
    let pair = |recipient: u8| ContactRequestPair {
        sender: [0xB1; 32],
        recipient: [recipient; 32],
    };
    let store = fixtures::open_store(&path);
    for (wallet, recipient, reference) in [
        (wallet_id, 1, 0x1000_0001),
        (wallet_id, 1, 0xF000_0002),
        (wallet_id, 2, 0x1000_0003),
        (other_wallet, 1, 0x1000_0004),
    ] {
        store
            .note_untold_rotation(wallet, &pair(recipient), reference)
            .unwrap();
    }
    store
        .note_rotation_told(wallet_id, &pair(1), 0x1000_0001)
        .unwrap();
    drop(store);

    let mut store = fixtures::open_store(&path);
    let untold = |store: &FileBackedShieldedStore, wallet, recipient, reference| {
        store
            .is_rotation_untold(wallet, &pair(recipient), reference)
            .unwrap()
    };
    assert!(untold(&store, wallet_id, 1, 0xF000_0002));
    assert!(untold(&store, wallet_id, 2, 0x1000_0003));
    for (wallet, recipient, reference) in [
        (wallet_id, 1, 0x1000_0001),
        (wallet_id, 2, 0xF000_0002),
        (wallet_id, 1, 0x1000_0004),
        (other_wallet, 1, 0xF000_0002),
    ] {
        assert!(
            !untold(&store, wallet, recipient, reference),
            "{reference:#x}"
        );
    }
    let the_other_way = ContactRequestPair {
        sender: [1; 32],
        recipient: [0xB1; 32],
    };
    assert!(!store
        .is_rotation_untold(wallet_id, &the_other_way, 0xF000_0002)
        .unwrap());
    store
        .note_rotation_told(wallet_id, &pair(1), 0xF000_0002)
        .unwrap();
    assert!(!untold(&store, wallet_id, 1, 0xF000_0002));
    assert!(untold(&store, wallet_id, 2, 0x1000_0003));
    store.purge_wallet(wallet_id).unwrap();
    assert!(!untold(&store, wallet_id, 2, 0x1000_0003));
    assert!(untold(&store, other_wallet, 1, 0x1000_0004));
    drop(store);
    let _ = std::fs::remove_file(&path);
}

/// A shown code is kept across a restart, per wallet, identity and expiry, for 30 days past its expiry.
#[test]
fn should_keep_the_contact_codes_this_device_showed() {
    const DAY: u32 = 24 * 3_600;
    let path = temp_tree_path("shown_contact_codes");
    let (wallet_id, other_wallet) = ([0x5A; 32], [0x5B; 32]);
    let (owner, other_owner) = ([1; 32], [2; 32]);
    let expiry = 1_798_243_200;
    let record = |store: &FileBackedShieldedStore, wallet, owner, expiry, now: u32| {
        store
            .record_shown_contact_code(wallet, owner, expiry, &[owner[0]; 38], u64::from(now))
            .unwrap();
    };
    let store = fixtures::open_store(&path);
    for _ in 0..2 {
        record(&store, wallet_id, &owner, expiry, expiry - 3_600);
    }
    record(&store, other_wallet, &owner, expiry + 1, expiry - 3_600);
    drop(store);

    let mut store = fixtures::open_store(&path);
    let showed = |store: &FileBackedShieldedStore, wallet, owner, expiry| {
        let code = store.shown_contact_code(wallet, owner, expiry).unwrap();
        assert!(code.is_none_or(|code| code == [owner[0]; 38]));
        code.is_some()
    };
    assert!(showed(&store, wallet_id, &owner, expiry));
    assert!(
        !showed(&store, wallet_id, &other_owner, expiry),
        "another identity"
    );
    assert!(
        !showed(&store, wallet_id, &owner, expiry + 1),
        "another code"
    );
    assert!(
        !showed(&store, other_wallet, &owner, expiry),
        "another wallet"
    );

    record(&store, wallet_id, &other_owner, u32::MAX, expiry + 30 * DAY);
    assert!(showed(&store, wallet_id, &owner, expiry), "30 days later");
    record(
        &store,
        wallet_id,
        &other_owner,
        u32::MAX,
        expiry + 30 * DAY + 1,
    );
    assert!(!showed(&store, wallet_id, &owner, expiry), "after that");
    assert!(showed(&store, other_wallet, &owner, expiry + 1));
    store.purge_wallet(wallet_id).unwrap();
    assert!(!showed(&store, wallet_id, &other_owner, u32::MAX));
    drop(store);
    let _ = std::fs::remove_file(&path);
}

/// A file from before a record named the two of a request through a key exchange, and before the
/// rotations nobody was told of were kept, opens. Its spend is there, to be sent again as it is.
#[test]
fn should_open_a_file_from_before_requests_named_their_two() {
    let path = temp_tree_path("before_the_two_were_named");
    let wallet_id = [0x5F; 32];
    let id = SubwalletId::new(wallet_id, 0);
    let record = PendingRedrive {
        anchor_height: Some(5),
        ..fixtures::redrive(
            [0x11; 32],
            [0x52; 32],
            vec![[0x13; 32]],
            private_document_create_bytes_to(
                SystemDataContract::Dashpay.id(),
                PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME,
                0xC7,
            ),
        )
    };
    // Those builds saved such a spend without what it pays for
    fixtures::open_store(&path)
        .arm_redrive(id, record.clone())
        .unwrap();
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(
            "DROP TABLE shielded_untold_rotations; DROP TABLE shielded_shown_contact_codes",
        )
        .unwrap();

    let store = fixtures::open_store(&path);
    assert_eq!(store.pending_redrives(id).unwrap(), vec![record]);
    assert!(store
        .key_exchange_request_redrives_for_wallet(wallet_id)
        .unwrap()
        .is_empty());
    assert!(store
        .private_contact_redrives_for_wallet(wallet_id)
        .unwrap()
        .is_empty());
    let pair = ContactRequestPair {
        sender: [0xB1; 32],
        recipient: [1; 32],
    };
    assert!(!store.is_rotation_untold(wallet_id, &pair, 0).unwrap());
    let shown = store.shown_contact_code(wallet_id, &pair.sender, 1);
    assert_eq!(shown.unwrap(), None);
    drop(store);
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
    assert!(store.paid_contact_requests.is_empty());

    arm(&mut store, id, 2, 12);
    store.clear_redrive(id, &[2; 32]).unwrap();
    assert!(store.paid_contact_requests.is_empty());

    arm(&mut store, id, 3, 13);
    arm(&mut store, other, 4, 14);
    store.purge_subwallet(id).unwrap();
    assert_eq!(
        store
            .paid_contact_requests
            .keys()
            .copied()
            .collect::<Vec<_>>(),
        vec![(other, [4; 32])]
    );
    arm(&mut store, id, 5, 15);
    store.purge_wallet(wallet_id).unwrap();
    assert_eq!(
        store
            .paid_contact_requests
            .keys()
            .copied()
            .collect::<Vec<_>>(),
        vec![(other, [4; 32])]
    );
    store.purge_wallet(other.wallet_id).unwrap();
    assert!(store.paid_contact_requests.is_empty());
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
    use super::super::note_selection::{PrivateDocumentTargetSizes, ShieldedFeeKind};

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
        ShieldedFeeKind::PrivateDocumentCreate {
            entry_count: 2,
            entry_size: 589,
        },
        ShieldedFeeKind::PrivateDocumentCreateForTargets(
            PrivateDocumentTargetSizes::new([(1, 1_371), (1, 784)]).unwrap(),
        ),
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
    // An unshield: the one kind of spend a purge keeps is a shielded transfer.
    let st_bytes = StateTransition::Unshield(UnshieldTransition::V0(UnshieldTransitionV0 {
        output_address: PlatformAddress::P2pkh([1; 20]),
        actions: Vec::new(),
        unshielding_amount: 1,
        anchor: [0x22; 32],
        proof: Vec::new(),
        binding_signature: [0; 64],
    }))
    .serialize_to_bytes()
    .unwrap();
    let redrive = |activity: u8, nf: u8| {
        fixtures::redrive([activity; 32], [0x22; 32], vec![[nf; 32]], st_bytes.clone())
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
        store.purge_wallet(id_b.wallet_id).unwrap();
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
fn should_report_the_end_of_the_held_notes_across_a_reopen() {
    let path = temp_tree_path("held_notes_end");
    let id = SubwalletId::new([0x9; 32], 0);
    let mut store = fixtures::open_store(&path);
    assert_eq!(store.held_notes_end(id).unwrap(), 0);
    for (tag, position) in [(1u8, 7u64), (2, 3)] {
        let note = ShieldedNote {
            position,
            ..fixtures::note([tag; 32], [tag; 32], 500, vec![0u8; 115])
        };
        store.save_note(id, &note).unwrap();
    }
    store.mark_spent(id, &[2; 32]).unwrap();
    assert_eq!(store.held_notes_end(id).unwrap(), 8);
    assert_eq!(
        store.held_notes_end(id).unwrap(),
        store
            .get_all_notes(id)
            .unwrap()
            .iter()
            .map(|note| note.position + 1)
            .max()
            .unwrap()
    );
    assert_eq!(
        store
            .held_notes_end(SubwalletId::new([0x9; 32], 1))
            .unwrap(),
        0
    );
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

/// The sweep of unresolvable pending spends asks the tree whether an output landed. Pins that the
/// tree's stored shards hold each commitment as its own bytes, over more than one shard, after
/// checkpoints and a reopen.
#[test]
fn should_find_every_commitment_a_scan_read_in_the_tree_and_no_other() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tree.sqlite");
    let cmx = |leaf: u8| {
        let mut cmx = [0xA0; 32];
        cmx[0] = leaf;
        cmx[31] = 0;
        cmx
    };
    {
        let mut store = fixtures::open_store(&path);
        assert!(!store.tree_holds_any(&[cmx(0)]).unwrap(), "an empty tree");
        for leaf in 0..40u8 {
            store.append_commitment(&cmx(leaf), true).unwrap();
            if leaf % 7 == 0 {
                store.checkpoint_tree(u32::from(leaf) + 1).unwrap();
            }
        }
    }
    let mut store = fixtures::open_store(&path);
    for leaf in 0..40u8 {
        assert!(store.tree_holds_any(&[cmx(leaf)]).unwrap(), "leaf {leaf}");
    }
    assert!(store.tree_holds_any(&[cmx(200), cmx(39)]).unwrap());
    assert!(!store.tree_holds_any(&[cmx(200), cmx(201)]).unwrap());
    assert!(!store.tree_holds_any(&[]).unwrap());
    store.reset_commitment_tree().unwrap();
    assert!(!store.tree_holds_any(&[cmx(0)]).unwrap(), "an emptied tree");
}

#[test]
fn should_keep_a_restart_due_when_the_tree_is_not_empty_after_it() {
    let path = temp_tree_path("restart_keeps_leaves");
    let mut store = fixtures::open_store(&path);
    for leaf in 1..=6u8 {
        store.append_commitment(&[leaf; 32], true).unwrap();
    }
    store.mark_restart_due().unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE kept AS SELECT * FROM commitment_tree_shards;
         CREATE TRIGGER put_back AFTER DELETE ON commitment_tree_cap
         BEGIN INSERT OR REPLACE INTO commitment_tree_shards SELECT * FROM kept; END;
         CREATE TRIGGER put_back_shards AFTER DELETE ON commitment_tree_shards
         BEGIN INSERT OR REPLACE INTO commitment_tree_shards SELECT * FROM kept; END;",
    )
    .unwrap();

    assert!(store.restart_trees().is_err());
    assert!(store.is_restart_due().unwrap());

    conn.execute_batch("DROP TRIGGER put_back; DROP TRIGGER put_back_shards;")
        .unwrap();
    store.restart_trees().unwrap();
    assert_eq!(store.tree_size().unwrap(), 0);
    assert!(!store.is_restart_due().unwrap());
    drop(store);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn should_leave_the_tree_whole_when_a_reset_fails_half_way() {
    let path = temp_tree_path("reset_fails");
    let mut store = fixtures::open_store(&path);
    for leaf in 1..=6u8 {
        store.append_commitment(&[leaf; 32], true).unwrap();
    }
    store.checkpoint_tree(6).unwrap();
    let anchor = store.tree_anchor().unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER refuse BEFORE DELETE ON commitment_tree_shards
         BEGIN SELECT RAISE(ABORT, 'refused'); END;",
    )
    .unwrap();

    assert!(store.reset_commitment_tree().is_err());
    drop(store);
    let mut store = fixtures::open_store(&path);
    assert_eq!(store.tree_size().unwrap(), 6);
    assert_eq!(store.tree_anchor().unwrap(), anchor);
    assert!(store.witness_at_depth(0, 0).unwrap().is_some());

    conn.execute_batch("DROP TRIGGER refuse;").unwrap();
    store.reset_commitment_tree().unwrap();
    assert_eq!(store.tree_size().unwrap(), 0);
    drop(store);
    let _ = std::fs::remove_file(&path);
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
    private_document_create_bytes_to(
        Identifier::from([0x44; 32]),
        "privateContactRequest",
        commitment,
    )
}

pub(in crate::wallet::shielded) fn private_document_create_bytes_to(
    contract_id: Identifier,
    document_type_name: &str,
    commitment: u8,
) -> Vec<u8> {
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
        contract_id,
        document_type_name.to_string(),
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

/// Whatever drops the record of a payment for a key exchange that executed, or may have, keeps the block
/// of the latest scan in the same write. One that never executed, and any other payment, keeps none.
#[test]
fn should_keep_a_block_with_every_drop_of_a_key_exchange_payment_s_record() {
    type Drops = fn(&mut FileBackedShieldedStore, SubwalletId);
    let executed: Drops = |store, id| store.clear_redrive(id, &[0x11; 32]).unwrap();
    let spent: Drops = |store, id| {
        store.mark_spent(id, &[0x13; 32]).unwrap();
    };
    let never: Drops = |store, id| store.clear_unexecuted_redrive(id, &[0x11; 32]).unwrap();
    let wallet = [0x5E; 32];
    let id = SubwalletId::new(wallet, 0);
    for (case, type_name, drops, kept) in [
        (
            "executed",
            PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME,
            executed,
            1_234,
        ),
        (
            "spent",
            PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME,
            spent,
            1_234,
        ),
        (
            "never",
            PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME,
            never,
            0,
        ),
        ("older", "privateContactRequest", executed, 0),
    ] {
        let path = temp_tree_path("key_exchange_drop");
        {
            let mut store = fixtures::open_store(&path);
            let note = fixtures::note([0x12; 32], [0x13; 32], 1_000, vec![0u8; 115]);
            store.save_note(id, &note).unwrap();
            let dashpay = SystemDataContract::Dashpay.id();
            let st_bytes = private_document_create_bytes_to(dashpay, type_name, 0xC5);
            let record = fixtures::redrive([0x11; 32], [0x52; 32], vec![[0x13; 32]], st_bytes);
            store.arm_redrive(id, record).unwrap();
            store.note_spend_scan_height(1_234).unwrap();
            drops(&mut store, id);
        }
        let store = fixtures::open_store(&path);
        assert!(store.pending_redrives(id).unwrap().is_empty(), "{case}");
        let settled = store.key_exchange_settled_height(wallet).unwrap();
        assert_eq!(settled, kept, "{case}");
        let _ = std::fs::remove_file(&path);
    }
}

/// The block a payment for a key exchange settled in outlives the store, only rises, and is the
/// wallet's own. It goes with the wallet.
#[test]
fn should_keep_the_block_a_key_exchange_payment_settled_in() {
    let path = temp_tree_path("key_exchange_settled");
    let (wallet, other) = ([0x5E; 32], [0x5F; 32]);
    {
        let mut store = fixtures::open_store(&path);
        assert_eq!(store.key_exchange_settled_height(wallet).unwrap(), 0);
        store.note_key_exchange_settled(wallet, 1_234).unwrap();
        store.note_key_exchange_settled(wallet, 1_000).unwrap();
        store.note_key_exchange_settled(other, 7).unwrap();
        store.note_spend_scan_height(9_999).unwrap();
    }
    let mut store = fixtures::open_store(&path);
    assert_eq!(store.key_exchange_settled_height(wallet).unwrap(), 1_234);
    store.purge_wallet(wallet).unwrap();
    assert_eq!(store.key_exchange_settled_height(wallet).unwrap(), 0);
    assert_eq!(store.key_exchange_settled_height(other).unwrap(), 7);
    let _ = std::fs::remove_file(&path);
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
                assert!(store
                    .set_redrive_attempts(id, &redrive.activity_id, 1)
                    .unwrap());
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
    store.set_redrive_attempts(id, &[4; 32], 1).unwrap();
    assert_raised("set_redrive_attempts");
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
    store.restore_balance_metadata(id, 9, true, false).unwrap();
    assert_raised("restore_balance_metadata");
    store.purge_subwallet(id).unwrap();
    assert_raised("purge_subwallet");
    store.save_note(id, &note(2, 50)).unwrap();
    assert_raised("save_note");
    store.purge_wallet(id.wallet_id).unwrap();
    assert_raised("purge_wallet");
    store.save_note(id, &note(3, 50)).unwrap();
    assert_raised("save_note");
    store.rewind_scan_positions();
    assert_raised("rewind_scan_positions");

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
