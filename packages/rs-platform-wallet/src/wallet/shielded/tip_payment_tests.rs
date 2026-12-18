//! Shielded tips: the amount parser, whom an unresolved transfer pays as
//! read back from its saved transition, the confirmed recipients a wallet
//! keeps, and the refusals of a tip send.

use crate::test_support::{prelude::*, WipeCountingPersistence};
use std::path::PathBuf;

use dpp::{
    address_funds::OrchardAddress,
    serialization::{PlatformDeserializableTrusted, PlatformSerializable},
    shielded::{
        builder::{build_shielded_transfer_transition, SpendableNote},
        SerializedAction,
    },
    state_transition::{
        shield_from_identity_transition::v0::ShieldFromIdentityTransitionV0,
        shielded_transfer_transition::{
            v0::ShieldedTransferTransitionV0, ShieldedTransferTransition,
        },
        unshield_transition::{v0::UnshieldTransitionV0, UnshieldTransition},
        StateTransition,
    },
};
use grovedb_commitment_tree::{
    DashMemo, Domain, ExtractedNoteCommitment, Hashable, MerkleHashOrchard, MerklePath, Note,
    NoteValue, Nullifier, OrchardDomain, OutgoingViewingKey, PaymentAddress, RandomSeed, Rho,
    ValueCommitTrapdoor, ValueCommitment, NOTE_COMMITMENT_TREE_DEPTH,
};
use rand::{rngs::StdRng, RngCore, SeedableRng};

use super::{
    activity::compute_activity_id,
    activity_recorder::visible_output_cmxs,
    keys::AccountViewingKeys,
    operations::shielded_actions,
    prover::CachedOrchardProver,
    shielded_identity_account_index,
    store::{PendingRedrive, ShieldedNote, ShieldedStore, SubwalletId},
    tip_payment::{
        ensure_expected_identity, ensure_recipient_unchanged, parse_shielded_tip_amount,
        pays_unresolved, recipient_change, resolve_recipient, tip_recipient_label,
        unresolved_transfer_recipients, ShieldedIdentityBalance, ShieldedTipRecipient,
        ShieldedTipRecipientChange, ShieldedTipSource,
    },
    viewing_key_bind_tests::{
        add_identity_at_slot, coordinator_at, platform_wallet_with, seed_master_key, temp_dir,
        tip_race_fixture, CapturingPersistence, BIND_SEED,
    },
    FileBackedShieldedStore,
};
use crate::PaymentDelivery;

type OrchardNoteEncryption = grovedb_commitment_tree::OrchardNoteEncryption<DashMemo>;

const WALLET: [u8; 32] = [7; 32];

fn keys_of(seed_byte: u8, account: u32) -> AccountViewingKeys {
    fixtures::orchard_keys(&[seed_byte; 64], account).viewing_keys()
}

fn random_bytes(rng: &mut StdRng) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    rng.fill_bytes(&mut bytes);
    bytes
}

fn output_rng(recipient: &PaymentAddress, keyed: bool) -> StdRng {
    let raw = recipient.to_raw_address_bytes();
    let mut seed = [0u8; 8];
    seed.copy_from_slice(&raw[..8]);
    StdRng::seed_from_u64(u64::from_le_bytes(seed) ^ u64::from(keyed))
}

fn output_to(recipient: PaymentAddress, ovk: Option<OutgoingViewingKey>) -> SerializedAction {
    let mut rng = output_rng(&recipient, ovk.is_some());
    let (nullifier, rho) = loop {
        let bytes = random_bytes(&mut rng);
        if let (Some(nullifier), Some(rho)) = (
            Nullifier::from_bytes(&bytes).into_option(),
            Rho::from_bytes(&bytes).into_option(),
        ) {
            break (nullifier, rho);
        }
    };
    let rseed = loop {
        if let Some(rseed) = RandomSeed::from_bytes(random_bytes(&mut rng), &rho).into_option() {
            break rseed;
        }
    };
    let value = NoteValue::from_raw(1_000);
    let note = Note::from_parts(recipient, value, rho, rseed)
        .into_option()
        .unwrap();
    let cmx = ExtractedNoteCommitment::from(note.commitment());
    let rcv = loop {
        if let Some(rcv) = ValueCommitTrapdoor::from_bytes(random_bytes(&mut rng)).into_option() {
            break rcv;
        }
    };
    let cv = ValueCommitment::derive(value - NoteValue::from_raw(0), rcv);
    let encryption = OrchardNoteEncryption::new(ovk, note, [0u8; 36]);
    let epk = OrchardDomain::<DashMemo>::epk_bytes(encryption.epk());
    let enc = encryption.encrypt_note_plaintext();
    let out = encryption.encrypt_outgoing_plaintext(&cv, &cmx, &mut rng);
    let mut encrypted_note = Vec::with_capacity(216);
    encrypted_note.extend_from_slice(&epk.0);
    encrypted_note.extend_from_slice(enc.as_ref());
    encrypted_note.extend_from_slice(&out);
    SerializedAction {
        nullifier: nullifier.to_bytes(),
        rk: [0; 32],
        cmx: cmx.to_bytes(),
        encrypted_note,
        cv_net: cv.to_bytes(),
        spend_auth_sig: [0; 64],
    }
}

fn record_of(
    activity: u8,
    transition: StateTransition,
    actions: &[SerializedAction],
) -> PendingRedrive {
    fixtures::redrive(
        [activity; 32],
        [0; 32],
        actions.iter().map(|action| action.nullifier).collect(),
        transition.serialize_to_bytes().unwrap(),
    )
}

fn transfer_record(activity: u8, actions: Vec<SerializedAction>) -> PendingRedrive {
    let transition = StateTransition::ShieldedTransfer(ShieldedTransferTransition::V0(
        ShieldedTransferTransitionV0 {
            actions: actions.clone(),
            value_balance: 0,
            anchor: [0; 32],
            proof: Vec::new(),
            binding_signature: [0; 64],
        },
    ));
    record_of(activity, transition, &actions)
}

fn saved_id(actions: &[SerializedAction], payer: &AccountViewingKeys) -> [u8; 32] {
    compute_activity_id(&visible_output_cmxs(actions, payer))
}

fn saved_transfer(actions: Vec<SerializedAction>, payer: &AccountViewingKeys) -> PendingRedrive {
    PendingRedrive {
        activity_id: saved_id(&actions, payer),
        ..transfer_record(0, actions)
    }
}

fn transfer_paying(payer: &AccountViewingKeys, recipient: PaymentAddress) -> PendingRedrive {
    let ovk = payer.outgoing_viewing_key.clone();
    saved_transfer(
        vec![
            output_to(recipient, Some(ovk.clone())),
            output_to(payer.default_address, Some(ovk)),
        ],
        payer,
    )
}

fn input_note(nullifier: [u8; 32]) -> ShieldedNote {
    fixtures::note(nullifier, nullifier, 1_000, vec![0; 115])
}

fn arm_spend(store: &mut FileBackedShieldedStore, id: SubwalletId, record: PendingRedrive) {
    for nullifier in &record.nullifiers {
        store.save_note(id, &input_note(*nullifier)).unwrap();
        store.mark_pending(id, nullifier).unwrap();
    }
    store.arm_redrive(id, record).unwrap();
}

fn store_at(tag: &str) -> (FileBackedShieldedStore, PathBuf) {
    let dir = temp_dir(tag);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("tree.sqlite");
    (fixtures::open_store(&path), path)
}

fn recipient(identity: u8, address: [u8; 43]) -> ShieldedTipRecipient {
    ShieldedTipRecipient {
        identity_id: identifier(identity),
        address,
    }
}

#[test]
fn should_parse_exact_tip_amounts_and_refuse_ambiguous_input() {
    for (text, credits) in [
        ("1", 100_000_000_000),
        ("0.5", 50_000_000_000),
        ("0.00000000001", 1),
        ("2.10000000000000", 210_000_000_000),
        ("1,5", 150_000_000_000),
        (".5", 50_000_000_000),
        (" 1 ", 100_000_000_000),
        ("184467440", 18_446_744_000_000_000_000),
        ("184467440.73709551615", u64::MAX),
    ] {
        assert_eq!(parse_shielded_tip_amount(text).unwrap(), credits);
    }
    for refused in [
        "",
        " ",
        "0",
        "0.0",
        ".",
        "1.",
        "-1",
        "+1",
        "1e3",
        "1 000",
        "1,000.5",
        "1.000,5",
        "0.000000000001",
        "184467441",
        "184467440.73709551616",
        "1.2.3",
        "\u{663}",
    ] {
        assert_matches!(
            parse_shielded_tip_amount(refused),
            Err(PlatformWalletError::InvalidParameter(_))
        );
    }
}

#[test]
fn should_key_confirmed_recipients_by_the_resolved_dpns_label() {
    assert_eq!(
        tip_recipient_label("Alice"),
        tip_recipient_label("a11ce.DASH")
    );
    assert_eq!(
        tip_recipient_label(" alice.dash "),
        tip_recipient_label("alice")
    );
    assert_ne!(tip_recipient_label("alice"), tip_recipient_label("bob"));
}

#[test]
fn should_tell_a_new_an_unchanged_and_a_changed_recipient() {
    let current = recipient(1, [4; 43]);
    assert_eq!(
        recipient_change(None, &current),
        ShieldedTipRecipientChange::New
    );
    assert_eq!(
        recipient_change(Some(current.clone()), &current),
        ShieldedTipRecipientChange::Unchanged
    );
    for previous in [recipient(2, [4; 43]), recipient(1, [5; 43])] {
        assert_eq!(
            recipient_change(Some(previous.clone()), &current),
            ShieldedTipRecipientChange::Changed { previous }
        );
    }
}

#[test]
fn should_count_an_unresolved_payment_to_the_address_last_confirmed_for_the_name() {
    let unresolved = BTreeSet::from([[4u8; 43]]);
    let (old, new) = (recipient(1, [4; 43]), recipient(1, [5; 43]));
    assert!(pays_unresolved(&unresolved, &old, None));
    assert!(!pays_unresolved(&unresolved, &new, None));
    assert!(pays_unresolved(&unresolved, &new, Some(&old)));
    assert!(!pays_unresolved(&BTreeSet::new(), &new, Some(&old)));
}

#[test]
fn should_read_whom_an_unresolved_transfer_pays_from_its_saved_transition() {
    let (mut store, path) = store_at("tip_unresolved_recipients");
    let id = SubwalletId::new(WALLET, 0);
    let payer = keys_of(1, 0);
    let keys = BTreeMap::from([(0, payer.clone())]);
    let paid = keys_of(2, 0).default_address;
    let record = transfer_paying(&payer, paid);
    let spent = record.nullifiers[0];
    arm_spend(&mut store, id, record);

    let expected = BTreeSet::from([paid.to_raw_address_bytes()]);
    assert_eq!(
        unresolved_transfer_recipients(&store, WALLET, &keys).unwrap(),
        expected
    );
    assert!(unresolved_transfer_recipients(&store, [9; 32], &keys)
        .unwrap()
        .is_empty());

    drop(store);
    let mut store = fixtures::open_store(&path);
    assert_eq!(
        unresolved_transfer_recipients(&store, WALLET, &keys).unwrap(),
        expected
    );

    store.save_note(id, &input_note(spent)).unwrap();
    assert!(store.mark_spent(id, &spent).unwrap());
    assert!(unresolved_transfer_recipients(&store, WALLET, &keys)
        .unwrap()
        .is_empty());
}

#[test]
fn should_stop_counting_a_transfer_released_as_unable_to_execute() {
    let (mut store, _) = store_at("tip_released_transfer");
    let id = SubwalletId::new(WALLET, 0);
    let payer = keys_of(1, 0);
    let keys = BTreeMap::from([(0, payer.clone())]);
    let record = transfer_paying(&payer, keys_of(2, 0).default_address);
    let released = record.nullifiers[0];
    arm_spend(&mut store, id, record);
    assert_eq!(
        unresolved_transfer_recipients(&store, WALLET, &keys)
            .unwrap()
            .len(),
        1
    );
    assert!(store.clear_pending(id, &released).unwrap());
    assert!(unresolved_transfer_recipients(&store, WALLET, &keys)
        .unwrap()
        .is_empty());
}

#[test]
fn should_not_count_spends_that_pay_no_shielded_address() {
    let (mut store, _) = store_at("tip_other_spend_kinds");
    let id = SubwalletId::new(WALLET, 0);
    let payer = keys_of(1, 0);
    let keys = BTreeMap::from([(0, payer.clone())]);

    let actions = vec![output_to(
        payer.default_address,
        Some(payer.outgoing_viewing_key.clone()),
    )];
    let unshield = StateTransition::Unshield(UnshieldTransition::V0(UnshieldTransitionV0 {
        output_address: PlatformAddress::P2pkh([1; 20]),
        actions: actions.clone(),
        unshielding_amount: 1,
        anchor: [0; 32],
        proof: Vec::new(),
        binding_signature: [0; 64],
    }));
    store
        .arm_redrive(id, record_of(1, unshield, &actions))
        .unwrap();
    let identity_shield: StateTransition = ShieldFromIdentityTransitionV0 {
        identity_id: [0xB1; 32].into(),
        amount: 1_000,
        actions: Vec::new(),
        anchor: [0; 32],
        proof: Vec::new(),
        binding_signature: [0; 64],
        nonce: 7,
        user_fee_increase: 0,
        signature_public_key_id: 1,
        signature: BinaryData::new(Vec::new()),
    }
    .into();
    store
        .arm_redrive(id, record_of(2, identity_shield, &[]))
        .unwrap();

    assert!(unresolved_transfer_recipients(&store, WALLET, &keys)
        .unwrap()
        .is_empty());
}

#[test]
fn should_fail_closed_when_a_saved_transfer_does_not_say_whom_it_pays() {
    let payer = keys_of(1, 0);
    let keys = BTreeMap::from([(0, payer.clone())]);
    let paid = keys_of(2, 0).default_address;
    let id = SubwalletId::new(WALLET, 0);

    let (mut store, _) = store_at("tip_undecodable_transfer");
    store
        .arm_redrive(
            id,
            PendingRedrive {
                st_bytes: vec![0xAB; 96],
                ..transfer_paying(&payer, paid)
            },
        )
        .unwrap();
    assert_matches!(
        unresolved_transfer_recipients(&store, WALLET, &keys),
        Err(PlatformWalletError::ShieldedRecoveryCorrupted {
            account_index: Some(0),
            ..
        })
    );

    let (mut store, _) = store_at("tip_unopenable_transfer");
    store
        .arm_redrive(id, transfer_record(1, vec![output_to(paid, None)]))
        .unwrap();
    assert_matches!(
        unresolved_transfer_recipients(&store, WALLET, &keys),
        Err(PlatformWalletError::ShieldedRecoveryCorrupted {
            account_index: Some(0),
            ..
        })
    );
    let (mut store, _) = store_at("tip_damaged_recipient_output");
    let intact = transfer_paying(&payer, paid);
    let transition = StateTransition::deserialize_from_bytes_trusted(&intact.st_bytes).unwrap();
    let mut actions = shielded_actions(&transition).to_vec();
    for byte in &mut actions[0].encrypted_note[136..] {
        *byte ^= 0xFF;
    }
    assert_eq!(visible_output_cmxs(&actions, &payer), vec![actions[1].cmx]);
    store
        .arm_redrive(
            id,
            PendingRedrive {
                st_bytes: transfer_record(0, actions).st_bytes,
                ..intact
            },
        )
        .unwrap();
    assert_matches!(
        unresolved_transfer_recipients(&store, WALLET, &keys),
        Err(PlatformWalletError::ShieldedRecoveryCorrupted {
            account_index: Some(0),
            ..
        })
    );

    let (mut store, _) = store_at("tip_transfer_without_nullifiers");
    store
        .arm_redrive(
            id,
            PendingRedrive {
                nullifiers: Vec::new(),
                ..transfer_paying(&payer, paid)
            },
        )
        .unwrap();
    assert_matches!(
        unresolved_transfer_recipients(&store, WALLET, &keys),
        Err(PlatformWalletError::ShieldedRecoveryCorrupted {
            account_index: Some(0),
            ..
        })
    );

    let (mut store, _) = store_at("tip_keys_of_another_seed");
    store
        .arm_redrive(id, transfer_paying(&payer, paid))
        .unwrap();
    assert_eq!(
        unresolved_transfer_recipients(&store, WALLET, &keys)
            .unwrap()
            .len(),
        1
    );
    assert_matches!(
        unresolved_transfer_recipients(&store, WALLET, &BTreeMap::from([(0, keys_of(3, 0))])),
        Err(PlatformWalletError::ShieldedRecoveryCorrupted {
            account_index: Some(0),
            ..
        })
    );

    let (mut store, _) = store_at("tip_undecodable_without_nullifiers");
    store
        .arm_redrive(
            id,
            PendingRedrive {
                st_bytes: vec![0xAB; 96],
                nullifiers: Vec::new(),
                ..transfer_paying(&payer, paid)
            },
        )
        .unwrap();
    assert_matches!(
        unresolved_transfer_recipients(&store, WALLET, &keys),
        Err(PlatformWalletError::ShieldedRecoveryCorrupted {
            account_index: Some(0),
            ..
        })
    );

    let (mut store, _) = store_at("tip_unbound_payer");
    store
        .arm_redrive(
            SubwalletId::new(WALLET, 5),
            transfer_paying(&keys_of(1, 5), paid),
        )
        .unwrap();
    assert_matches!(
        unresolved_transfer_recipients(&store, WALLET, &keys),
        Err(PlatformWalletError::ShieldedRecoveryKeysRequired {
            account_index: 5,
            ..
        })
    );
}

#[test]
fn should_keep_unloaded_a_transfer_whose_row_lost_its_note_list() {
    let (mut store, path) = store_at("tip_row_without_nullifiers");
    let id = SubwalletId::new(WALLET, 0);
    let payer = keys_of(1, 0);
    let keys = BTreeMap::from([(0, payer.clone())]);
    arm_spend(
        &mut store,
        id,
        transfer_paying(&payer, keys_of(2, 0).default_address),
    );
    drop(store);
    let connection = rusqlite::Connection::open(&path).unwrap();
    connection
        .execute("UPDATE shielded_pending_spends SET nullifiers = x''", [])
        .unwrap();

    let store = fixtures::open_store(&path);
    assert!(store.has_unloaded_note_spends(WALLET));
    assert!(store
        .pending_redrives_for_wallet(WALLET)
        .unwrap()
        .is_empty());
    assert_eq!(
        connection
            .query_row("SELECT COUNT(*) FROM shielded_pending_spends", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap(),
        1
    );
    assert_matches!(
        unresolved_transfer_recipients(&store, WALLET, &keys),
        Err(PlatformWalletError::ShieldedRecoveryCorrupted {
            account_index: None,
            ..
        })
    );
}

/// A wallet purge whose token note delete fails keeps the guard of the
/// wallet's damaged recovery row, though the row itself is gone: its spend may
/// still land, so a sweep must not release the token note holds that remain.
#[test]
fn should_keep_a_damaged_rows_guard_until_the_wallets_token_notes_are_gone() {
    let (mut store, path) = store_at("purge_keeps_unloaded_guard");
    let id = SubwalletId::new(WALLET, 0);
    let payer = keys_of(1, 0);
    arm_spend(
        &mut store,
        id,
        transfer_paying(&payer, keys_of(2, 0).default_address),
    );
    drop(store);
    let connection = rusqlite::Connection::open(&path).expect("open the store file");
    connection
        .execute("UPDATE shielded_pending_spends SET nullifiers = x''", [])
        .expect("empty the note list");
    connection
        .execute(
            "INSERT INTO shielded_token_pool_notes \
             (wallet_id, account_index, token_id, position, cmx, nullifier, value, \
              note_data, block_height) \
             VALUES (?1, 0, ?2, 0, ?3, ?4, ?5, ?6, 10)",
            rusqlite::params![
                WALLET.as_slice(),
                [0x7Au8; 32].as_slice(),
                [0x01u8; 32].as_slice(),
                [0x0Du8; 32].as_slice(),
                500u64.to_le_bytes().as_slice(),
                [0u8; 115].as_slice(),
            ],
        )
        .expect("token note");
    connection
        .execute_batch(
            "CREATE TRIGGER keep_token_notes BEFORE DELETE ON shielded_token_pool_notes \
             BEGIN SELECT RAISE(ABORT, 'token notes kept'); END;",
        )
        .expect("trigger");

    let mut store = FileBackedShieldedStore::open_path(&path, 100).expect("reopen");
    assert!(store.has_unloaded_note_spends(WALLET));
    assert!(store.purge_wallet(WALLET).is_err());
    assert!(store.has_unloaded_note_spends(WALLET));
    assert_eq!(
        connection
            .query_row("SELECT COUNT(*) FROM shielded_pending_spends", [], |row| {
                row.get::<_, i64>(0)
            })
            .expect("count"),
        0,
        "the damaged row is deleted"
    );

    connection
        .execute_batch("DROP TRIGGER keep_token_notes;")
        .expect("drop trigger");
    store.purge_wallet(WALLET).expect("purge");
    assert!(!store.has_unloaded_note_spends(WALLET));
}

#[test]
fn should_keep_confirmed_recipients_across_a_restart_and_a_clear_until_the_wallet_is_removed() {
    let (mut store, path) = store_at("tip_confirmed_recipients");
    let (first, second) = (([1u8; 32], [4u8; 43]), ([2u8; 32], [5u8; 43]));
    assert_eq!(
        store.confirmed_tip_recipient(WALLET, "a11ce").unwrap(),
        None
    );
    store
        .confirm_tip_recipient(WALLET, "a11ce", &first)
        .unwrap();
    store
        .confirm_tip_recipient([9; 32], "a11ce", &second)
        .unwrap();
    assert_eq!(
        store.confirmed_tip_recipient(WALLET, "a11ce").unwrap(),
        Some(first)
    );
    assert_eq!(store.confirmed_tip_recipient(WALLET, "b0b").unwrap(), None);

    store
        .confirm_tip_recipient(WALLET, "a11ce", &second)
        .unwrap();
    drop(store);
    let mut store = fixtures::open_store(&path);
    assert_eq!(
        store.confirmed_tip_recipient(WALLET, "a11ce").unwrap(),
        Some(second)
    );

    store.purge_all_subwallets().unwrap();
    store.reset_commitment_tree().unwrap();
    assert_eq!(
        store.confirmed_tip_recipient(WALLET, "a11ce").unwrap(),
        Some(second)
    );

    store.purge_wallet(WALLET).unwrap();
    assert_eq!(
        store.confirmed_tip_recipient(WALLET, "a11ce").unwrap(),
        None
    );
    assert_eq!(
        store.confirmed_tip_recipient([9; 32], "a11ce").unwrap(),
        Some(second)
    );
}

#[tokio::test]
async fn should_admit_one_tip_at_a_time_and_only_on_its_own_wallet() {
    let (wallet, seed, id, _coordinator) = tip_race_fixture("tip_admission").await;
    let first = wallet.admit_shielded_tip().unwrap();
    assert_matches!(
        wallet.admit_shielded_tip(),
        Err(PlatformWalletError::ShieldedTipPending)
    );
    assert_matches!(
        wallet.clone().admit_shielded_tip(),
        Err(PlatformWalletError::ShieldedTipPending)
    );
    drop(first);
    drop(wallet.admit_shielded_tip().unwrap());

    let (other, _, _, _) = tip_race_fixture("tip_admission_other_wallet").await;
    let result = wallet
        .send_shielded_tip(
            other.admit_shielded_tip().unwrap(),
            &seed[..],
            ShieldedTipSource::Identity(id),
            "alice",
            &recipient(1, [4; 43]),
            None,
            1_000,
            [0; 36],
            &CachedOrchardProver::new(),
        )
        .await;
    assert_matches!(result, Err(PlatformWalletError::InvalidParameter(_)));
}

#[tokio::test]
async fn should_refuse_a_name_that_belongs_to_another_identity_than_expected() {
    let (contact, moved_to) = (identifier(1), identifier(2));
    assert!(ensure_expected_identity(None, &moved_to).is_ok());
    assert!(ensure_expected_identity(Some(&contact), &contact).is_ok());
    assert_matches!(
        ensure_expected_identity(Some(&contact), &moved_to),
        Err(PlatformWalletError::ShieldedTipRecipientMismatch { expected, resolved })
            if expected == contact && resolved == moved_to);

    let (wallet, seed, id, _coordinator) = tip_race_fixture("tip_expected_identity").await;
    let reviewed = recipient(2, [4; 43]);
    let prover = CachedOrchardProver::new();
    let result = wallet
        .send_shielded_tip(
            wallet.admit_shielded_tip().unwrap(),
            &seed[..],
            ShieldedTipSource::Identity(id),
            "alice",
            &reviewed,
            Some(&contact),
            1_000,
            [0; 36],
            &prover,
        )
        .await;
    assert_matches!(
        result,
        Err(PlatformWalletError::ShieldedTipRecipientMismatch { .. })
    );
    let result = wallet
        .send_shielded_tip(
            wallet.admit_shielded_tip().unwrap(),
            &seed[..],
            ShieldedTipSource::Identity(id),
            "alice",
            &reviewed,
            Some(&moved_to),
            1_000,
            [0; 36],
            &prover,
        )
        .await;
    let error = result.unwrap_err();
    assert_matches!(error.dispatched_source(), PlatformWalletError::Sdk(_));
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
}

#[test]
fn should_refuse_a_recipient_whose_address_alone_changed_as_not_sent() {
    let reviewed = recipient(2, [4; 43]);
    assert!(ensure_recipient_unchanged(&reviewed, &reviewed).is_ok());
    let moved_address = ShieldedTipRecipient {
        identity_id: reviewed.identity_id,
        address: [5; 43],
    };
    let refused = ensure_recipient_unchanged(&moved_address, &reviewed)
        .expect_err("a changed address is a changed recipient");
    assert_matches!(refused, PlatformWalletError::InvalidIdentityData(_));
    let refused = refused.before_dispatch();
    assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    assert_matches!(
        refused.dispatched_source(),
        PlatformWalletError::InvalidIdentityData(_)
    );
}

#[tokio::test]
async fn should_report_a_moved_name_before_reading_its_new_owners_profile() {
    let (contact, new_owner) = (identifier(1), identifier(2));
    let address = keys_of(2, 0).default_address.to_raw_address_bytes();

    let result = resolve_recipient(
        "alice",
        Some(&contact),
        || async { Ok(Some(new_owner)) },
        |_| async { panic!("the profile of another identity than expected was read") },
    )
    .await;
    assert_matches!(
            result,
            Err(PlatformWalletError::ShieldedTipRecipientMismatch { expected, resolved })
                if expected == contact && resolved == new_owner);
    let result = resolve_recipient(
        "alice",
        Some(&contact),
        || async { Ok(Some(new_owner)) },
        |_| async move { Ok(Some(address)) },
    )
    .await;
    assert_matches!(
        result,
        Err(PlatformWalletError::ShieldedTipRecipientMismatch { .. })
    );

    for expected in [Some(&contact), None] {
        let resolved = resolve_recipient(
            "alice",
            expected,
            || async { Ok(Some(contact)) },
            |_| async move { Ok(Some(address)) },
        )
        .await
        .unwrap();
        assert_eq!(
            resolved,
            ShieldedTipRecipient {
                identity_id: contact,
                address
            }
        );
    }
    for result in [
        resolve_recipient(
            "alice",
            None,
            || async { Ok(Some(new_owner)) },
            |_| async { Ok(None) },
        )
        .await,
        resolve_recipient(
            "alice",
            Some(&contact),
            || async { Ok(None) },
            |_| async { Ok(None) },
        )
        .await,
    ] {
        assert_matches!(result, Err(PlatformWalletError::InvalidIdentityData(_)));
    }
}

#[tokio::test]
async fn should_refuse_a_zero_tip_before_confirming_its_recipient() {
    let (wallet, seed, _id, coordinator) = tip_race_fixture("tip_zero_amount").await;
    let paid = recipient(2, keys_of(3, 0).default_address.to_raw_address_bytes());
    let result = wallet
        .send_resolved_shielded_tip(
            &seed[..],
            ShieldedTipSource::Account(0),
            0,
            "b0b",
            &paid,
            0,
            [0; 36],
            &CachedOrchardProver::new(),
        )
        .await;
    assert_matches!(result, Err(PlatformWalletError::InvalidParameter(_)));
    let result = wallet
        .send_resolved_shielded_tip(
            &seed[..],
            ShieldedTipSource::Account(5),
            5,
            "b0b",
            &paid,
            1_000,
            [0; 36],
            &CachedOrchardProver::new(),
        )
        .await;
    assert_matches!(result, Err(PlatformWalletError::ShieldedKeyDerivation(_)));
    assert_eq!(
        coordinator
            .store()
            .read()
            .await
            .confirmed_tip_recipient(wallet.wallet_id(), "b0b")
            .unwrap(),
        None
    );
}

/// A balance read copies its amount, then checks that the identity's account
/// still stands prepared. A Clear that ran in between, followed by a bind and
/// a preparation of the same account, leaves that check with nothing to
/// object to: the account stands again and no Clear is running. The Clear
/// epoch is what tells the read its amount came from the wiped ledger, so it
/// reports busy and the caller reads again.
#[tokio::test]
async fn should_not_report_an_amount_read_before_a_clear_once_the_account_is_prepared_again() {
    let (wallet, seed, id, coordinator) = tip_race_fixture("tip_balance_across_clear").await;
    wallet
        .prepare_shielded_identity_address(&seed[..], &id)
        .await
        .expect("prepare");
    let account = shielded_identity_account_index(2).unwrap();
    {
        let mut store = coordinator.store().write().await;
        for scanned in wallet.shielded_account_indices().await {
            store
                .set_last_synced_note_index(SubwalletId::new(wallet.wallet_id(), scanned), 0)
                .expect("complete a scan");
        }
        store
            .save_note(
                SubwalletId::new(wallet.wallet_id(), account),
                &ShieldedNote {
                    position: 1,
                    cmx: [1; 32],
                    nullifier: [1; 32],
                    block_height: 1,
                    is_spent: false,
                    value: 4_200,
                    note_data: vec![1; 115],
                },
            )
            .expect("save a note");
    }
    assert_eq!(
        wallet.shielded_identity_balance(&id).await.unwrap(),
        ShieldedIdentityBalance::Available {
            account,
            credits: 4_200
        }
    );

    // The read is held right after it copied its amount.
    let (copied, resume) = super::tips::test_hooks::pause_after_balance_read(&wallet);
    let read = {
        let wallet = wallet.clone();
        tokio::spawn(async move { wallet.shielded_identity_balance(&id).await })
    };
    tokio::time::timeout(std::time::Duration::from_secs(5), copied)
        .await
        .expect("the balance read reaches its pause point")
        .expect("the read copied its amount");

    coordinator
        .clear(&WipeCountingPersistence::default())
        .await
        .expect("clear");
    wallet.bind_shielded(&seed[..], &[0]).await.expect("bind");
    wallet
        .prepare_shielded_identity_address(&seed[..], &id)
        .await
        .expect("prepare again");
    assert_eq!(
        wallet.prepared_shielded_identity_account(&id).await,
        Some(account),
        "the same account stands prepared again"
    );

    resume.send(()).expect("the read is waiting");
    let resumed = tokio::time::timeout(std::time::Duration::from_secs(5), read)
        .await
        .expect("the read finishes")
        .expect("the read task");
    assert!(
        matches!(resumed, Err(PlatformWalletError::ShieldedBalanceBusy)),
        "{resumed:?}"
    );
    assert_eq!(
        wallet.shielded_identity_balance(&id).await.unwrap(),
        ShieldedIdentityBalance::Unavailable { account },
        "read again, the cleared ledger is not a known amount"
    );
}

#[tokio::test]
async fn should_not_refuse_a_clear_while_a_balance_read_waits_for_the_store() {
    let (wallet, seed, id, coordinator) = tip_race_fixture("tip_balance_read_and_clear").await;
    wallet
        .prepare_shielded_identity_address(&seed[..], &id)
        .await
        .unwrap();
    let account = shielded_identity_account_index(2).unwrap();
    assert!(!coordinator.clear_in_progress());

    let scan = coordinator.store().write().await;
    let busy = wallet.shielded_identity_balance_now(&id).await;
    assert_matches!(busy, Err(PlatformWalletError::ShieldedBalanceBusy));
    let mut waiting = Box::pin(wallet.shielded_identity_balance(&id));
    assert!(futures::poll!(&mut waiting).is_pending());
    let admission = coordinator.try_admit_clear().unwrap();
    assert!(coordinator.clear_in_progress());
    drop(scan);
    let during = tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .unwrap();
    assert_matches!(during, Err(PlatformWalletError::ShieldedBalanceBusy));

    drop(admission);
    assert!(!coordinator.clear_in_progress());
    assert_eq!(
        wallet.shielded_identity_balance(&id).await.unwrap(),
        ShieldedIdentityBalance::Unavailable { account }
    );
    drop(coordinator.try_admit_clear().unwrap());

    coordinator
        .try_admit_clear()
        .unwrap()
        .clear(&WipeCountingPersistence::default())
        .await
        .unwrap();
    assert!(!coordinator.clear_in_progress());
    assert_eq!(
        wallet.shielded_identity_balance(&id).await.unwrap(),
        ShieldedIdentityBalance::Unverified
    );
    assert_matches!(
        wallet
            .shielded_identity_balance_now(&identifier(0x01))
            .await,
        Err(PlatformWalletError::IdentityNotFound(_))
    );
}

#[tokio::test]
async fn should_refuse_a_tip_to_the_account_it_is_paid_from() {
    let (wallet, seed, id, coordinator) = tip_race_fixture("tip_to_own_account").await;
    wallet
        .prepare_shielded_identity_address(&seed[..], &id)
        .await
        .unwrap();
    let identity_account = shielded_identity_account_index(2).unwrap();
    let published = wallet
        .shielded_default_address(identity_account)
        .await
        .unwrap();
    let own = recipient(0x66, published);
    let prover = CachedOrchardProver::new();

    let result = wallet
        .send_resolved_shielded_tip(
            &seed[..],
            ShieldedTipSource::Identity(id),
            identity_account,
            "me",
            &own,
            1,
            [0; 36],
            &prover,
        )
        .await;
    assert_matches!(result, Err(PlatformWalletError::InvalidParameter(_)));
    assert_eq!(
        coordinator
            .store()
            .read()
            .await
            .confirmed_tip_recipient(wallet.wallet_id(), "me")
            .unwrap(),
        None
    );

    let result = wallet
        .send_resolved_shielded_tip(
            &seed[..],
            ShieldedTipSource::Account(0),
            0,
            "me",
            &own,
            1,
            [0; 36],
            &prover,
        )
        .await;
    assert!(
        !matches!(
            result,
            Ok(()) | Err(PlatformWalletError::InvalidParameter(_))
        ),
        "{result:?}"
    );
}

#[tokio::test]
async fn should_refuse_a_bind_that_drops_the_account_of_an_unresolved_spend() {
    let (wallet, seed, _id, coordinator) = tip_race_fixture("tip_bind_drops_payer").await;
    wallet.bind_shielded(&seed[..], &[0, 1]).await.unwrap();
    let payer = wallet
        .shielded_keys
        .read()
        .await
        .as_ref()
        .and_then(|keys| keys.get(&1).cloned())
        .unwrap();
    let paid = keys_of(2, 0).default_address;
    let payer_id = SubwalletId::new(wallet.wallet_id(), 1);
    let record = transfer_paying(&payer, paid);
    let spent = record.nullifiers[0];
    arm_spend(&mut *coordinator.store().write().await, payer_id, record);

    let result = wallet.bind_shielded(&seed[..], &[0]).await;
    assert_matches!(
        result,
        Err(PlatformWalletError::ShieldedRecoveryKeysRequired {
            account_index: 1,
            ..
        })
    );
    let keys = wallet.shielded_keys.read().await.clone().unwrap();
    assert_eq!(
        unresolved_transfer_recipients(
            &*coordinator.store().read().await,
            wallet.wallet_id(),
            &keys
        )
        .unwrap(),
        BTreeSet::from([paid.to_raw_address_bytes()])
    );

    assert!(coordinator
        .store()
        .write()
        .await
        .clear_pending(payer_id, &spent)
        .unwrap());
    wallet.bind_shielded(&seed[..], &[0]).await.unwrap();
}

#[tokio::test]
async fn should_release_the_claimed_notes_when_the_tips_source_no_longer_stands() {
    let (wallet, seed, _id, coordinator) = tip_race_fixture("tip_source_after_claim").await;
    let identity_account = shielded_identity_account_index(2).unwrap();
    let payer = SubwalletId::new(wallet.wallet_id(), identity_account);
    let paid = recipient(2, keys_of(3, 0).default_address.to_raw_address_bytes());
    let gone = ShieldedTipSource::Identity(identifier(0x01));
    let prover = CachedOrchardProver::new();

    let result = wallet
        .send_resolved_shielded_tip(
            &seed[..],
            gone,
            identity_account,
            "b0b",
            &paid,
            1_000,
            [0; 36],
            &prover,
        )
        .await;
    assert_matches!(result, Err(PlatformWalletError::ShieldedNoUnspentNotes));

    coordinator
        .store()
        .write()
        .await
        .save_note(
            payer,
            &ShieldedNote {
                value: 1_000_000_000_000,
                ..input_note([5; 32])
            },
        )
        .unwrap();
    let held_by_number = ShieldedTipSource::Account(identity_account);
    for source in [gone, held_by_number] {
        let result = wallet
            .send_resolved_shielded_tip(
                &seed[..],
                source,
                identity_account,
                "b0b",
                &paid,
                1_000,
                [0; 36],
                &prover,
            )
            .await;
        let error = result.unwrap_err();
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
        match source {
            ShieldedTipSource::Identity(_) => assert_matches!(
                error.dispatched_source(),
                PlatformWalletError::IdentityNotFound(_)
            ),
            ShieldedTipSource::Account(_) => assert_matches!(
                error.dispatched_source(),
                PlatformWalletError::InvalidIdentityData(_)
            ),
        }
        let store = coordinator.store().read().await;
        assert_eq!(
            store.get_unspent_notes(payer).unwrap().len(),
            1,
            "the claimed note is released: {source:?}"
        );
        assert!(
            store.pending_redrives(payer).unwrap().is_empty(),
            "nothing was built or saved: {source:?}"
        );
    }
}

#[tokio::test]
async fn should_refuse_a_first_bind_without_the_account_of_an_unresolved_spend() {
    let wallet = platform_wallet_with(Arc::new(CapturingPersistence::default())).await;
    let dir = temp_dir("tip_first_bind_without_payer");
    std::fs::create_dir_all(&dir).unwrap();
    let payer = fixtures::orchard_keys(&BIND_SEED, 1).viewing_keys();
    {
        let mut store = FileBackedShieldedStore::open_path(dir.join("tree.sqlite"), 100).unwrap();
        arm_spend(
            &mut store,
            SubwalletId::new(wallet.wallet_id(), 1),
            transfer_paying(&payer, keys_of(2, 0).default_address),
        );
    }
    let coordinator = coordinator_at(&dir);
    wallet
        .attach_shielded_coordinator_for_test(&coordinator)
        .await;

    let result = wallet.bind_shielded(&BIND_SEED, &[0]).await;
    assert_matches!(
        result,
        Err(PlatformWalletError::ShieldedRecoveryKeysRequired {
            account_index: 1,
            ..
        })
    );
    wallet.bind_shielded(&BIND_SEED, &[0, 1]).await.unwrap();
}

#[tokio::test]
async fn should_refuse_a_bind_that_drops_an_account_while_a_damaged_spend_record_is_kept() {
    let wallet = platform_wallet_with(Arc::new(CapturingPersistence::default())).await;
    let dir = temp_dir("tip_bind_with_damaged_record");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("tree.sqlite");
    let payer = fixtures::orchard_keys(&BIND_SEED, 1).viewing_keys();
    {
        let mut store = fixtures::open_store(&path);
        arm_spend(
            &mut store,
            SubwalletId::new(wallet.wallet_id(), 1),
            transfer_paying(&payer, keys_of(2, 0).default_address),
        );
    }
    let saved_rows = || {
        rusqlite::Connection::open(&path)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM shielded_pending_spends", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap()
    };
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute("UPDATE shielded_pending_spends SET anchor = x'00'", [])
        .unwrap();
    let coordinator = coordinator_at(&dir);
    wallet
        .attach_shielded_coordinator_for_test(&coordinator)
        .await;
    assert!(coordinator
        .store()
        .read()
        .await
        .has_unloaded_note_spends(wallet.wallet_id()));

    wallet.bind_shielded(&BIND_SEED, &[0, 1]).await.unwrap();
    let result = wallet.bind_shielded(&BIND_SEED, &[0]).await;
    assert_matches!(
        result,
        Err(PlatformWalletError::ShieldedRecoveryCorrupted {
            account_index: None,
            ..
        })
    );
    assert_eq!(saved_rows(), 1);
    assert_eq!(wallet.shielded_account_indices().await, vec![0, 1]);
}

#[tokio::test]
async fn should_read_the_recipient_of_a_transfer_the_builder_proved() {
    let keyset = fixtures::orchard_keys(&[1; 64], 0);
    let payer = keyset.viewing_keys();
    let keys = BTreeMap::from([(0, payer.clone())]);
    let paid = keys_of(2, 0).default_address;
    let orchard = |address: &PaymentAddress| {
        OrchardAddress::from_raw_bytes(&address.to_raw_address_bytes()).unwrap()
    };

    let rho = Option::from(Rho::from_bytes(&[0u8; 32])).unwrap();
    let rseed = Option::from(RandomSeed::from_bytes([1u8; 32], &rho)).unwrap();
    let note: Note = Option::from(Note::from_parts(
        payer.default_address,
        NoteValue::from_raw(12_000_000_000),
        rho,
        rseed,
    ))
    .unwrap();
    let merkle_path = MerklePath::from_parts(
        0,
        [MerkleHashOrchard::empty_leaf(); NOTE_COMMITMENT_TREE_DEPTH],
    );
    let anchor = merkle_path.root(ExtractedNoteCommitment::from(note.commitment()));

    let prover = CachedOrchardProver::new();
    let (transition, _fee) = build_shielded_transfer_transition(
        vec![SpendableNote { note, merkle_path }],
        &orchard(&paid),
        1_000,
        &orchard(&payer.default_address),
        &keyset.full_viewing_key,
        &keyset.spend_auth_key,
        anchor,
        &&prover,
        [0u8; 36],
        PlatformVersion::latest(),
    )
    .unwrap();
    let actions = shielded_actions(&transition).to_vec();
    assert_eq!(visible_output_cmxs(&actions, &payer).len(), 2);

    let (mut store, path) = store_at("tip_builder_transfer");
    let id = SubwalletId::new(WALLET, 0);
    let record = PendingRedrive {
        activity_id: saved_id(&actions, &payer),
        ..record_of(0, transition, &actions)
    };
    store.arm_redrive(id, record).unwrap();
    drop(store);
    let store = fixtures::open_store(&path);
    assert_eq!(
        unresolved_transfer_recipients(&store, WALLET, &keys).unwrap(),
        BTreeSet::from([paid.to_raw_address_bytes()])
    );
}

#[tokio::test]
async fn should_pay_an_identitys_tip_from_the_account_the_seed_proves() {
    let (wallet, seed, id, _coordinator) = tip_race_fixture("tip_source_account").await;
    let identity_account = shielded_identity_account_index(2).unwrap();
    assert_eq!(
        wallet
            .tip_source_account(&seed[..], ShieldedTipSource::Identity(id))
            .await
            .unwrap(),
        identity_account
    );

    let misplaced = {
        let misplaced = identifier(0x77);
        let mut wm = wallet.wallet_manager().write().await;
        wm.get_wallet_info_mut(&wallet.wallet_id())
            .unwrap()
            .identity_manager
            .add_identity(
                fixtures::identity(misplaced, seed_master_key(&seed[..], 4)),
                3,
                wallet.wallet_id(),
                wallet.persister(),
            )
            .unwrap();
        misplaced
    };
    assert_matches!(
        wallet
            .tip_source_account(&seed[..], ShieldedTipSource::Identity(misplaced))
            .await,
        Err(PlatformWalletError::InvalidIdentityData(_))
    );
    assert_matches!(
        wallet
            .tip_source_account(&seed[..], ShieldedTipSource::Identity(identifier(0x01)))
            .await,
        Err(PlatformWalletError::IdentityNotFound(_))
    );

    for held in [2, 3] {
        let account = shielded_identity_account_index(held).unwrap();
        assert_matches!(
            wallet
                .tip_source_account(&seed[..], ShieldedTipSource::Account(account))
                .await,
            Err(PlatformWalletError::InvalidIdentityData(_)),
            "slot {held}"
        );
    }
    let retired = shielded_identity_account_index(9).unwrap();
    for account in [0, retired] {
        assert_eq!(
            wallet
                .tip_source_account(&seed[..], ShieldedTipSource::Account(account))
                .await
                .unwrap(),
            account
        );
    }
}

#[tokio::test]
async fn should_refuse_a_tip_while_an_earlier_payment_to_its_recipient_is_unresolved() {
    let (wallet, seed, _id, coordinator) = tip_race_fixture("tip_unresolved_send").await;
    let payer = wallet
        .shielded_keys
        .read()
        .await
        .as_ref()
        .and_then(|keys| keys.get(&0).cloned())
        .unwrap();
    let paid = recipient(1, keys_of(2, 0).default_address.to_raw_address_bytes());
    let other = recipient(2, keys_of(3, 0).default_address.to_raw_address_bytes());
    coordinator
        .store()
        .write()
        .await
        .arm_redrive(
            SubwalletId::new(wallet.wallet_id(), 0),
            transfer_paying(
                &payer,
                PaymentAddress::from_raw_address_bytes(&paid.address).unwrap(),
            ),
        )
        .unwrap();
    let prover = CachedOrchardProver::new();

    let result = wallet
        .send_resolved_shielded_tip(
            &seed[..],
            ShieldedTipSource::Account(0),
            0,
            "a11ce",
            &paid,
            1,
            [0; 36],
            &prover,
        )
        .await;
    assert_matches!(result, Err(PlatformWalletError::ShieldedTipPending));
    coordinator
        .store()
        .write()
        .await
        .confirm_tip_recipient(
            wallet.wallet_id(),
            "a11ce",
            &(paid.identity_id.to_buffer(), paid.address),
        )
        .unwrap();
    let rotated = recipient(1, other.address);
    let result = wallet
        .send_resolved_shielded_tip(
            &seed[..],
            ShieldedTipSource::Account(0),
            0,
            "a11ce",
            &rotated,
            1,
            [0; 36],
            &prover,
        )
        .await;
    assert_matches!(result, Err(PlatformWalletError::ShieldedTipPending));
    assert_eq!(
        coordinator
            .store()
            .read()
            .await
            .confirmed_tip_recipient(wallet.wallet_id(), "a11ce")
            .unwrap(),
        Some((paid.identity_id.to_buffer(), paid.address))
    );

    let result = wallet
        .send_resolved_shielded_tip(
            &seed[..],
            ShieldedTipSource::Account(0),
            0,
            "b0b",
            &other,
            1,
            [0; 36],
            &prover,
        )
        .await;
    assert!(
        !matches!(
            result,
            Ok(()) | Err(PlatformWalletError::ShieldedTipPending)
        ),
        "{result:?}"
    );
    assert_eq!(
        coordinator
            .store()
            .read()
            .await
            .confirmed_tip_recipient(wallet.wallet_id(), "b0b")
            .unwrap(),
        Some((other.identity_id.to_buffer(), other.address))
    );
}

#[tokio::test]
async fn should_report_an_identitys_shielded_balance_only_once_it_is_known() {
    let (wallet, seed, id, coordinator) = tip_race_fixture("tip_identity_balance").await;
    assert_matches!(
        wallet.shielded_identity_balance(&identifier(0x01)).await,
        Err(PlatformWalletError::IdentityNotFound(_))
    );
    assert_eq!(
        wallet.shielded_identity_balance(&id).await.unwrap(),
        ShieldedIdentityBalance::Unverified
    );

    wallet
        .prepare_shielded_identity_address(&seed[..], &id)
        .await
        .unwrap();
    let account = shielded_identity_account_index(2).unwrap();
    assert_eq!(
        wallet.shielded_identity_balance(&id).await.unwrap(),
        ShieldedIdentityBalance::Unavailable { account }
    );

    let other = add_identity_at_slot(&wallet, &seed[..], 0x67, 3).await;
    wallet
        .prepare_shielded_identity_address(&seed[..], &other)
        .await
        .unwrap();
    let identity_subwallet = SubwalletId::new(wallet.wallet_id(), account);
    {
        let mut store = coordinator.store().write().await;
        for scanned in wallet.shielded_account_indices().await {
            store
                .set_last_synced_note_index(SubwalletId::new(wallet.wallet_id(), scanned), 0)
                .unwrap();
        }
        store
            .save_note(
                identity_subwallet,
                &ShieldedNote {
                    position: 1,
                    ..fixtures::note([1; 32], [1; 32], 4_200, vec![1; 115])
                },
            )
            .unwrap();
    }
    assert_eq!(
        wallet.shielded_identity_balance(&id).await.unwrap(),
        ShieldedIdentityBalance::Available {
            account,
            credits: 4_200
        }
    );
    assert_eq!(
        wallet.shielded_identity_balance(&other).await.unwrap(),
        ShieldedIdentityBalance::Available {
            account: shielded_identity_account_index(3).unwrap(),
            credits: 0
        }
    );
}
