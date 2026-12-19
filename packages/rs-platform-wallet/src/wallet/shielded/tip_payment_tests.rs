//! Shielded tips: the amount parser, whom an unresolved transfer pays as
//! read back from its saved transition, the confirmed recipients a wallet
//! keeps, and the refusals of a tip send.

use crate::test_support::prelude::*;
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
    version::feature_initial_protocol_versions::SHIELDED_POOL_INITIAL_PROTOCOL_VERSION,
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
    note_selection::{ShieldedSpendAmount, ShieldedSpendKind},
    operations::shielded_actions,
    prover::CachedOrchardProver,
    shielded_identity_account_index,
    store::{PendingRedrive, ShieldedNote, ShieldedStore, SubwalletId},
    tip_payment::{
        ensure_expected_identity, ensure_recipient_unchanged, parse_shielded_tip_amount,
        pays_unresolved, recipient_change, resolve_recipient, tip_name_on_file,
        tip_recipient_label, unresolved_transfer_recipients, ShieldedIdentityBalance,
        ShieldedTipRecipient, ShieldedTipRecipientChange, ShieldedTipSource,
    },
    viewing_key_bind_tests::{
        add_identity_at_slot, coordinator_at, platform_wallet_with, seed_master_key, temp_dir,
        tip_race_fixture, tip_race_fixture_at, CapturingPersistence, BIND_SEED,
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

/// An earlier payment to the address a name used to publish still blocks a
/// tip to the address it publishes now: the recipient may have replaced its
/// address after that payment was sent. The address last confirmed for the
/// name and the one a send staged and did not settle both count.
#[test]
fn should_count_an_unresolved_payment_to_the_address_last_confirmed_for_the_name() {
    let unresolved = BTreeSet::from([[4u8; 43]]);
    let (old, new) = (recipient(1, [4; 43]), recipient(1, [5; 43]));
    let other = recipient(1, [6; 43]);
    assert!(pays_unresolved(&unresolved, &old, None, None));
    assert!(!pays_unresolved(&unresolved, &new, None, None));
    assert!(pays_unresolved(&unresolved, &new, Some(&old), None));
    assert!(pays_unresolved(&unresolved, &new, Some(&other), Some(&old)));
    assert!(pays_unresolved(&unresolved, &new, None, Some(&old)));
    assert!(!pays_unresolved(
        &unresolved,
        &new,
        Some(&other),
        Some(&other)
    ));
    assert!(!pays_unresolved(
        &BTreeSet::new(),
        &new,
        Some(&old),
        Some(&old)
    ));
}

/// A review and a send read the name through one call: a recipient staged by
/// a send that did not settle holds back a tip while a payment to it is
/// unresolved, but it is never the baseline a review compares against.
#[test]
fn should_hold_on_a_staged_recipient_but_compare_with_the_confirmed_one() {
    let (mut store, _path) = store_at("tip_name_on_file");
    let id = SubwalletId::new(WALLET, 0);
    let payer = keys_of(1, 0);
    let keys = BTreeMap::from([(0, payer.clone())]);
    let confirmed = recipient(2, keys_of(3, 0).default_address.to_raw_address_bytes());
    let staged = recipient(2, keys_of(4, 0).default_address.to_raw_address_bytes());
    let current = recipient(2, keys_of(5, 0).default_address.to_raw_address_bytes());
    store
        .confirm_tip_recipient(
            WALLET,
            "a11ce",
            &(confirmed.identity_id.to_buffer(), confirmed.address),
        )
        .expect("confirm");
    store
        .stage_tip_recipient(
            WALLET,
            "a11ce",
            &(staged.identity_id.to_buffer(), staged.address),
        )
        .expect("stage");

    // No payment to the staged address: nothing holds, and the baseline is
    // the confirmed recipient.
    assert_eq!(
        tip_name_on_file(&store, WALLET, "a11ce", &keys, &current).unwrap(),
        (Some(confirmed.clone()), false)
    );

    let record = transfer_paying(
        &payer,
        PaymentAddress::from_raw_address_bytes(&staged.address).unwrap(),
    );
    arm_spend(&mut store, id, record);
    assert_eq!(
        tip_name_on_file(&store, WALLET, "a11ce", &keys, &current).unwrap(),
        (Some(confirmed), true),
        "held by the staged address, compared with the confirmed one"
    );
    assert_eq!(
        tip_name_on_file(&store, WALLET, "b0b", &keys, &current).unwrap(),
        (None, false),
        "another name"
    );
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

/// A send stages its recipient and settles it: staged rows are kept per
/// wallet and name, across a restart and a shielded Clear, and go with the
/// wallet. Confirming drops the name's staged row in the same write;
/// unstaging leaves the confirmed recipient as it was.
#[test]
fn should_stage_then_confirm_or_drop_a_tip_recipient() {
    let (mut store, path) = store_at("tip_staged_recipients");
    let (before, paid) = (([1u8; 32], [4u8; 43]), ([2u8; 32], [5u8; 43]));
    store
        .confirm_tip_recipient(WALLET, "a11ce", &before)
        .expect("confirm");
    store
        .stage_tip_recipient(WALLET, "a11ce", &paid)
        .expect("stage");
    store
        .stage_tip_recipient([9; 32], "a11ce", &paid)
        .expect("stage for another wallet");
    drop(store);
    let mut store = FileBackedShieldedStore::open_path(&path, 100).expect("reopen");
    assert_eq!(
        store.staged_tip_recipient(WALLET, "a11ce").unwrap(),
        Some(paid)
    );
    assert_eq!(
        store.confirmed_tip_recipient(WALLET, "a11ce").unwrap(),
        Some(before),
        "staging leaves the confirmed recipient"
    );

    // Sent nothing: the staged row goes, the confirmed one stays.
    store
        .unstage_tip_recipient(WALLET, "a11ce")
        .expect("unstage");
    assert_eq!(store.staged_tip_recipient(WALLET, "a11ce").unwrap(), None);
    assert_eq!(
        store.confirmed_tip_recipient(WALLET, "a11ce").unwrap(),
        Some(before)
    );

    // May have left: confirmed, and the staged row goes with the same write.
    store
        .stage_tip_recipient(WALLET, "a11ce", &paid)
        .expect("stage again");
    store
        .confirm_tip_recipient(WALLET, "a11ce", &paid)
        .expect("confirm the staged");
    assert_eq!(store.staged_tip_recipient(WALLET, "a11ce").unwrap(), None);
    assert_eq!(
        store.confirmed_tip_recipient(WALLET, "a11ce").unwrap(),
        Some(paid)
    );

    // What a shielded Clear purges keeps a staged row.
    store
        .stage_tip_recipient(WALLET, "b0b", &paid)
        .expect("stage another name");
    store.purge_all_subwallets().expect("purge subwallets");
    store.reset_commitment_tree().expect("reset tree");
    assert_eq!(
        store.staged_tip_recipient(WALLET, "b0b").unwrap(),
        Some(paid)
    );

    store.purge_wallet(WALLET).expect("purge wallet");
    assert_eq!(store.staged_tip_recipient(WALLET, "b0b").unwrap(), None);
    assert_eq!(
        store.staged_tip_recipient([9; 32], "a11ce").unwrap(),
        Some(paid),
        "another wallet's staged row stays"
    );
}

/// A tip requested while another is admitted is the same tip sent twice: it
/// is refused at once, before a seed is resolved. The admission of another
/// wallet does not admit this wallet's tip.
#[tokio::test]
async fn should_admit_one_tip_at_a_time_and_only_on_its_own_wallet() {
    let (wallet, seed, id, coordinator) = tip_race_fixture("tip_admission").await;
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
            &coordinator,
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

    let (wallet, seed, id, coordinator) = tip_race_fixture("tip_expected_identity").await;
    let reviewed = recipient(2, [4; 43]);
    let prover = CachedOrchardProver::new();
    let result = wallet
        .send_shielded_tip(
            wallet.admit_shielded_tip().unwrap(),
            &coordinator,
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
            &coordinator,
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
            &coordinator,
            &seed[..],
            ShieldedTipSource::Account(0),
            0,
            "b0b",
            &paid,
            0,
            [0; 36],
            &CachedOrchardProver::new(),
            None,
        )
        .await;
    assert_matches!(result, Err(PlatformWalletError::InvalidParameter(_)));
    let result = wallet
        .send_resolved_shielded_tip(
            &coordinator,
            &seed[..],
            ShieldedTipSource::Account(5),
            5,
            "b0b",
            &paid,
            1_000,
            [0; 36],
            &CachedOrchardProver::new(),
            None,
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

#[tokio::test]
async fn should_not_refuse_a_clear_while_a_balance_read_waits_for_the_store() {
    let (wallet, seed, id, coordinator) = tip_race_fixture("tip_balance_read_and_clear").await;
    wallet
        .prepare_shielded_identity_address(&seed[..], &id, &coordinator)
        .await
        .unwrap();
    let account = shielded_identity_account_index(2).unwrap();
    assert!(!coordinator.clear_in_progress());

    let scan = coordinator.store().write().await;
    let busy = wallet
        .shielded_identity_balance_now(&coordinator, &id)
        .await;
    assert_matches!(busy, Err(PlatformWalletError::ShieldedBalanceBusy));
    let mut waiting = Box::pin(wallet.shielded_identity_balance(&coordinator, &id));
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
        wallet
            .shielded_identity_balance(&coordinator, &id)
            .await
            .unwrap(),
        ShieldedIdentityBalance::Unavailable { account }
    );
    drop(coordinator.try_admit_clear().unwrap());

    coordinator
        .try_admit_clear()
        .unwrap()
        .clear()
        .await
        .unwrap();
    assert!(!coordinator.clear_in_progress());
    assert_eq!(
        wallet
            .shielded_identity_balance(&coordinator, &id)
            .await
            .unwrap(),
        ShieldedIdentityBalance::Unverified
    );
    assert_matches!(
        wallet
            .shielded_identity_balance_now(&coordinator, &identifier(0x01))
            .await,
        Err(PlatformWalletError::IdentityNotFound(_))
    );
}

#[tokio::test]
async fn should_refuse_a_tip_to_the_account_it_is_paid_from() {
    let (wallet, seed, id, coordinator) = tip_race_fixture("tip_to_own_account").await;
    wallet
        .prepare_shielded_identity_address(&seed[..], &id, &coordinator)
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
            &coordinator,
            &seed[..],
            ShieldedTipSource::Identity(id),
            identity_account,
            "me",
            &own,
            1,
            [0; 36],
            &prover,
            None,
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
            &coordinator,
            &seed[..],
            ShieldedTipSource::Account(0),
            0,
            "me",
            &own,
            1,
            [0; 36],
            &prover,
            None,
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
async fn should_refuse_a_review_and_a_balance_on_a_coordinator_the_wallet_is_not_bound_on() {
    let (wallet, seed, id, coordinator) = tip_race_fixture("tip_other_coordinator").await;
    wallet
        .prepare_shielded_identity_address(&seed[..], &id, &coordinator)
        .await
        .unwrap();
    let other = coordinator_at(&temp_dir("tip_other_coordinator_second"));
    assert_matches!(
        wallet.review_shielded_tip(&other, "alice", None).await,
        Err(PlatformWalletError::ShieldedNotBound)
    );
    assert_matches!(
        wallet.shielded_identity_balance(&other, &id).await,
        Err(PlatformWalletError::ShieldedNotBound)
    );
    assert!(wallet
        .shielded_identity_balance(&coordinator, &id)
        .await
        .is_ok());
}

#[tokio::test]
async fn should_refuse_a_bind_that_drops_the_account_of_an_unresolved_spend() {
    let (wallet, seed, _id, coordinator) = tip_race_fixture("tip_bind_drops_payer").await;
    wallet
        .bind_shielded(&seed[..], &[0, 1], &coordinator)
        .await
        .unwrap();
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

    let result = wallet.bind_shielded(&seed[..], &[0], &coordinator).await;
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
    wallet
        .bind_shielded(&seed[..], &[0], &coordinator)
        .await
        .unwrap();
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
            &coordinator,
            &seed[..],
            gone,
            identity_account,
            "b0b",
            &paid,
            1_000,
            [0; 36],
            &prover,
            None,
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
                &coordinator,
                &seed[..],
                source,
                identity_account,
                "b0b",
                &paid,
                1_000,
                [0; 36],
                &prover,
                None,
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

    let result = wallet.bind_shielded(&BIND_SEED, &[0], &coordinator).await;
    assert_matches!(
        result,
        Err(PlatformWalletError::ShieldedRecoveryKeysRequired {
            account_index: 1,
            ..
        })
    );
    wallet
        .bind_shielded(&BIND_SEED, &[0, 1], &coordinator)
        .await
        .unwrap();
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
    assert!(coordinator
        .store()
        .read()
        .await
        .has_unloaded_note_spends(wallet.wallet_id()));

    wallet
        .bind_shielded(&BIND_SEED, &[0, 1], &coordinator)
        .await
        .unwrap();
    let result = wallet.bind_shielded(&BIND_SEED, &[0], &coordinator).await;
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

/// A tip is refused, with nothing recorded, while an earlier transfer to its
/// recipient may still execute. A tip to another recipient is not held back:
/// it goes on to the spend, which finds no notes and sends nothing, so the
/// name keeps no recipient and no staged row.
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
            &coordinator,
            &seed[..],
            ShieldedTipSource::Account(0),
            0,
            "a11ce",
            &paid,
            1,
            [0; 36],
            &prover,
            None,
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
            &coordinator,
            &seed[..],
            ShieldedTipSource::Account(0),
            0,
            "a11ce",
            &rotated,
            1,
            [0; 36],
            &prover,
            None,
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
            &coordinator,
            &seed[..],
            ShieldedTipSource::Account(0),
            0,
            "b0b",
            &other,
            1,
            [0; 36],
            &prover,
            None,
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
        None
    );
    assert_eq!(staged_on_file(&coordinator, &wallet, "b0b").await, None);
}

#[tokio::test]
async fn should_report_an_identitys_shielded_balance_only_once_it_is_known() {
    let (wallet, seed, id, coordinator) = tip_race_fixture("tip_identity_balance").await;
    assert_matches!(
        wallet
            .shielded_identity_balance(&coordinator, &identifier(0x01))
            .await,
        Err(PlatformWalletError::IdentityNotFound(_))
    );
    assert_eq!(
        wallet
            .shielded_identity_balance(&coordinator, &id)
            .await
            .unwrap(),
        ShieldedIdentityBalance::Unverified
    );

    wallet
        .prepare_shielded_identity_address(&seed[..], &id, &coordinator)
        .await
        .unwrap();
    let account = shielded_identity_account_index(2).unwrap();
    assert_eq!(
        wallet
            .shielded_identity_balance(&coordinator, &id)
            .await
            .unwrap(),
        ShieldedIdentityBalance::Unavailable { account }
    );

    let other = add_identity_at_slot(&wallet, &seed[..], 0x67, 3).await;
    wallet
        .prepare_shielded_identity_address(&seed[..], &other, &coordinator)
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
        wallet
            .shielded_identity_balance(&coordinator, &id)
            .await
            .unwrap(),
        ShieldedIdentityBalance::Available {
            account,
            credits: 4_200
        }
    );
    assert_eq!(
        wallet
            .shielded_identity_balance(&coordinator, &other)
            .await
            .unwrap(),
        ShieldedIdentityBalance::Available {
            account: shielded_identity_account_index(3).unwrap(),
            credits: 0
        }
    );
}

/// Save a note of `value` credits, spent by `nullifier`, to `id`.
async fn save_tip_note(
    coordinator: &Arc<super::NetworkShieldedCoordinator>,
    id: SubwalletId,
    nullifier: u8,
    value: u64,
) {
    coordinator
        .store()
        .write()
        .await
        .save_note(
            id,
            &ShieldedNote {
                value,
                ..input_note([nullifier; 32])
            },
        )
        .expect("save a note");
}

/// What a refused spend must leave as it found it: the account's spendable
/// notes (none held for the attempt), their sum and its saved spend records.
async fn account_state(
    coordinator: &Arc<super::NetworkShieldedCoordinator>,
    id: SubwalletId,
) -> (Vec<[u8; 32]>, u64, usize) {
    let store = coordinator.store().read().await;
    let unspent = store.get_unspent_notes(id).expect("unspent");
    let mut nullifiers: Vec<[u8; 32]> = unspent.iter().map(|note| note.nullifier).collect();
    nullifiers.sort_unstable();
    (
        nullifiers,
        unspent.iter().map(|note| note.value).sum(),
        store.pending_redrives(id).expect("records").len(),
    )
}

/// The plan-bound tip of `amount` from `source`'s `account` to `paid`,
/// through the part of the tip that follows the recipient's resolution.
#[allow(clippy::too_many_arguments)]
async fn send_resolved_with(
    wallet: &crate::wallet::platform_wallet::PlatformWallet,
    coordinator: &Arc<super::NetworkShieldedCoordinator>,
    seed: &[u8],
    source: ShieldedTipSource,
    account: u32,
    label: &str,
    paid: &ShieldedTipRecipient,
    amount: u64,
    plan: Option<&[u8; 32]>,
) -> Result<(), PlatformWalletError> {
    wallet
        .send_resolved_shielded_tip(
            coordinator,
            seed,
            source,
            account,
            label,
            paid,
            amount,
            [0; 36],
            &CachedOrchardProver::new(),
            plan,
        )
        .await
}

const BIG_NOTE: u64 = 1_000_000_000_000;

/// A plan-bound tip spends the confirmed plan or nothing. A plan that still
/// holds passes the compare-and-claim with exactly its notes and fee (here
/// the mock SDK then fails the anchor fetch, after the plan check), also
/// when a note arrived since that the account would not select. A plan whose
/// notes moved, or that the account's notes no longer cover, is refused as a
/// changed plan with nothing held, no record saved and the balance as before;
/// with a plan a shortfall is never reported as one.
#[tokio::test]
async fn should_spend_exactly_a_plan_that_holds_and_refuse_one_that_does_not() {
    let (wallet, seed, id, coordinator) = tip_race_fixture("tip_plan_holds").await;
    let identity_account = shielded_identity_account_index(2).unwrap();
    // Binds the identity's own account beside the fixture's account 0.
    wallet
        .prepare_shielded_identity_address(&seed[..], &id, &coordinator)
        .await
        .expect("prove and bind the identity's account");
    let paid = recipient(2, keys_of(3, 0).default_address.to_raw_address_bytes());
    for (source, account) in [
        (ShieldedTipSource::Account(0), 0),
        (ShieldedTipSource::Identity(id), identity_account),
    ] {
        let payer = SubwalletId::new(wallet.wallet_id(), account);
        save_tip_note(&coordinator, payer, 5, BIG_NOTE).await;
        save_tip_note(&coordinator, payer, 6, BIG_NOTE / 2).await;
        let plan = wallet
            .shielded_plan_spend(
                &coordinator,
                account,
                ShieldedSpendKind::Transfer,
                ShieldedSpendAmount::Exact(1_000),
            )
            .await
            .expect("plan");
        assert_eq!(plan.nullifiers, vec![[5; 32]], "the largest note covers it");
        assert!(plan.fee > 0, "the plan names the fee the tip charges");
        // Smaller than the planned note: the account would still select it.
        save_tip_note(&coordinator, payer, 7, 2_000).await;
        let before = account_state(&coordinator, payer).await;

        let held = send_resolved_with(
            &wallet,
            &coordinator,
            &seed[..],
            source,
            account,
            "b0b",
            &paid,
            1_000,
            Some(&plan.digest),
        )
        .await;
        assert!(
            matches!(
                held.as_ref()
                    .map_err(PlatformWalletError::dispatched_source),
                Err(PlatformWalletError::Sdk(_))
            ),
            "a plan that holds goes past the claim to the anchor fetch ({source:?}): {held:?}"
        );
        assert_eq!(account_state(&coordinator, payer).await, before);

        // A larger note arrived: the account would now select it instead.
        save_tip_note(&coordinator, payer, 8, 3 * BIG_NOTE).await;
        let moved_before = account_state(&coordinator, payer).await;
        let moved = send_resolved_with(
            &wallet,
            &coordinator,
            &seed[..],
            source,
            account,
            "b0b",
            &paid,
            1_000,
            Some(&plan.digest),
        )
        .await;
        assert_plan_refused(&moved);
        assert_eq!(account_state(&coordinator, payer).await, moved_before);

        // The planned note was spent since, and what is left does not
        // cover the amount: a changed plan, not a shortfall.
        {
            let mut store = coordinator.store().write().await;
            for nullifier in [5u8, 6, 7, 8] {
                store.mark_spent(payer, &[nullifier; 32]).expect("spent");
            }
        }
        let gone_before = account_state(&coordinator, payer).await;
        let spent = send_resolved_with(
            &wallet,
            &coordinator,
            &seed[..],
            source,
            account,
            "b0b",
            &paid,
            1_000,
            Some(&plan.digest),
        )
        .await;
        assert_plan_refused(&spent);
        assert_eq!(account_state(&coordinator, payer).await, gone_before);
        // Without a plan the same call is a shortfall, as before.
        let unplanned = send_resolved_with(
            &wallet,
            &coordinator,
            &seed[..],
            source,
            account,
            "b0b",
            &paid,
            1_000,
            None,
        )
        .await;
        assert!(
            matches!(
                unplanned
                    .as_ref()
                    .map_err(PlatformWalletError::dispatched_source),
                Err(PlatformWalletError::ShieldedNoUnspentNotes
                    | PlatformWalletError::ShieldedInsufficientBalance { .. })
            ),
            "{unplanned:?}"
        );
    }
}

/// `result` is the plan refusal: «the plan no longer holds», nothing sent.
fn assert_plan_refused(result: &Result<(), PlatformWalletError>) {
    let error = result.as_ref().expect_err("refused");
    assert!(
        matches!(
            error.dispatched_source(),
            PlatformWalletError::ShieldedPlanChanged { .. }
        ),
        "{error:?}"
    );
    assert_eq!(
        error.payment_delivery(),
        PaymentDelivery::NotSent,
        "{error:?}"
    );
}

/// A plan fits only the send it was made for: a plan of the other shielded
/// account, of another amount or of another kind of spend is refused as a
/// changed plan, with nothing held.
#[tokio::test]
async fn should_refuse_a_plan_of_another_account_amount_or_kind() {
    let (wallet, seed, id, coordinator) = tip_race_fixture("tip_plan_misfit").await;
    let identity_account = shielded_identity_account_index(2).unwrap();
    // Binds the identity's own account beside the fixture's account 0.
    wallet
        .prepare_shielded_identity_address(&seed[..], &id, &coordinator)
        .await
        .expect("prove and bind the identity's account");
    let paid = recipient(2, keys_of(3, 0).default_address.to_raw_address_bytes());
    let shielded = SubwalletId::new(wallet.wallet_id(), 0);
    let identity = SubwalletId::new(wallet.wallet_id(), identity_account);
    save_tip_note(&coordinator, shielded, 5, BIG_NOTE).await;
    save_tip_note(&coordinator, identity, 6, BIG_NOTE).await;
    let plan = |account, kind, amount| {
        let (wallet, coordinator) = (&wallet, &coordinator);
        async move {
            wallet
                .shielded_plan_spend(
                    coordinator,
                    account,
                    kind,
                    ShieldedSpendAmount::Exact(amount),
                )
                .await
                .expect("plan")
        }
    };
    let cases = [
        (
            "Shielded's plan, paid from Identity Shielded",
            plan(0, ShieldedSpendKind::Transfer, 1_000).await,
            ShieldedTipSource::Identity(id),
            identity_account,
        ),
        (
            "Identity Shielded's plan, paid from Shielded",
            plan(identity_account, ShieldedSpendKind::Transfer, 1_000).await,
            ShieldedTipSource::Account(0),
            0,
        ),
        (
            "a plan of another amount",
            plan(0, ShieldedSpendKind::Transfer, 2_000).await,
            ShieldedTipSource::Account(0),
            0,
        ),
        (
            "an unshield plan",
            plan(0, ShieldedSpendKind::Unshield, 1_000).await,
            ShieldedTipSource::Account(0),
            0,
        ),
    ];
    for (case, plan, source, account) in cases {
        let payer = SubwalletId::new(wallet.wallet_id(), account);
        let before = account_state(&coordinator, payer).await;
        let result = send_resolved_with(
            &wallet,
            &coordinator,
            &seed[..],
            source,
            account,
            "b0b",
            &paid,
            1_000,
            Some(&plan.digest),
        )
        .await;
        assert!(
            matches!(
                result
                    .as_ref()
                    .map_err(PlatformWalletError::dispatched_source),
                Err(PlatformWalletError::ShieldedPlanChanged { .. })
            ),
            "{case}: {result:?}"
        );
        assert_eq!(account_state(&coordinator, payer).await, before, "{case}");
    }
}

/// Max is fixed when the plan is made: a sweep plan is a transfer of the
/// exact amount it names, with exactly the notes it swept. The tip is given
/// that amount and passes the claim; a note that arrives later and is not
/// selected stays on the account.
#[tokio::test]
async fn should_send_a_max_plan_for_the_exact_amount_it_names() {
    let (wallet, seed, _id, coordinator) = tip_race_fixture("tip_plan_max").await;
    let paid = recipient(2, keys_of(3, 0).default_address.to_raw_address_bytes());
    let payer = SubwalletId::new(wallet.wallet_id(), 0);
    save_tip_note(&coordinator, payer, 5, BIG_NOTE).await;
    save_tip_note(&coordinator, payer, 6, BIG_NOTE).await;
    let max = wallet
        .shielded_plan_spend(
            &coordinator,
            0,
            ShieldedSpendKind::Transfer,
            ShieldedSpendAmount::Sweep,
        )
        .await
        .expect("a sweep plan");
    assert_eq!(max.nullifiers.len(), 2);
    assert_eq!(max.amount, 2 * BIG_NOTE - max.fee, "an exact amount");
    save_tip_note(&coordinator, payer, 7, 2_000).await;
    let before = account_state(&coordinator, payer).await;

    let result = send_resolved_with(
        &wallet,
        &coordinator,
        &seed[..],
        ShieldedTipSource::Account(0),
        0,
        "b0b",
        &paid,
        max.amount,
        Some(&max.digest),
    )
    .await;
    assert!(
        matches!(
            result
                .as_ref()
                .map_err(PlatformWalletError::dispatched_source),
            Err(PlatformWalletError::Sdk(_))
        ),
        "a Max plan that holds goes past the claim to the anchor fetch: {result:?}"
    );
    assert_eq!(account_state(&coordinator, payer).await, before);
}

/// The recipient a send staged for `label` and did not settle.
async fn staged_on_file(
    coordinator: &Arc<super::NetworkShieldedCoordinator>,
    wallet: &crate::wallet::platform_wallet::PlatformWallet,
    label: &str,
) -> Option<ShieldedTipRecipient> {
    coordinator
        .store()
        .read()
        .await
        .staged_tip_recipient(wallet.wallet_id(), label)
        .unwrap()
        .map(|(identity_id, address)| ShieldedTipRecipient {
            identity_id: Identifier::from(identity_id),
            address,
        })
}

/// The recipient on file for `label`, as a review compares against it.
async fn on_file(
    coordinator: &Arc<super::NetworkShieldedCoordinator>,
    wallet: &crate::wallet::platform_wallet::PlatformWallet,
    label: &str,
) -> Option<ShieldedTipRecipient> {
    coordinator
        .store()
        .read()
        .await
        .confirmed_tip_recipient(wallet.wallet_id(), label)
        .unwrap()
        .map(|(identity_id, address)| ShieldedTipRecipient {
            identity_id: Identifier::from(identity_id),
            address,
        })
}

/// A plan refusal records nothing about the recipient: a review of the name
/// afterwards reports what it reported before the attempt, «new» or
/// «changed» from the same recipient on file, and no staged row is left.
#[tokio::test]
async fn should_leave_the_recipient_on_file_as_it_was_after_a_plan_refusal() {
    let (wallet, seed, _id, coordinator) = tip_race_fixture("tip_plan_restore").await;
    let payer = SubwalletId::new(wallet.wallet_id(), 0);
    let paid = recipient(2, keys_of(3, 0).default_address.to_raw_address_bytes());
    let earlier = recipient(4, keys_of(5, 0).default_address.to_raw_address_bytes());
    save_tip_note(&coordinator, payer, 5, BIG_NOTE).await;
    let plan = wallet
        .shielded_plan_spend(
            &coordinator,
            0,
            ShieldedSpendKind::Transfer,
            ShieldedSpendAmount::Exact(1_000),
        )
        .await
        .expect("plan");
    coordinator
        .store()
        .write()
        .await
        .confirm_tip_recipient(
            wallet.wallet_id(),
            "a11ce",
            &(earlier.identity_id.to_buffer(), earlier.address),
        )
        .expect("an earlier recipient on file");

    for (label, before, review) in [
        ("b0b", None, ShieldedTipRecipientChange::New),
        (
            "a11ce",
            Some(earlier.clone()),
            ShieldedTipRecipientChange::Changed {
                previous: earlier.clone(),
            },
        ),
    ] {
        // Planned for another amount: the plan does not fit this send.
        let result = send_resolved_with(
            &wallet,
            &coordinator,
            &seed[..],
            ShieldedTipSource::Account(0),
            0,
            label,
            &paid,
            2_000,
            Some(&plan.digest),
        )
        .await;
        assert_plan_refused(&result);
        assert_eq!(
            on_file(&coordinator, &wallet, label).await,
            before.clone(),
            "{label}"
        );
        assert_eq!(
            recipient_change(on_file(&coordinator, &wallet, label).await, &paid),
            review,
            "{label}"
        );
        assert_eq!(staged_on_file(&coordinator, &wallet, label).await, None);
    }
}

/// The paying account is checked before the plan: a plan that no longer
/// holds, paid from an identity that is gone, is refused for the identity,
/// as the tip without a plan refuses it. Nothing was sent, so neither
/// records the recipient, and no staged row is left.
#[tokio::test]
async fn should_report_the_paying_account_before_a_plan_that_no_longer_holds() {
    let (wallet, seed, _id, coordinator) = tip_race_fixture("tip_plan_account_first").await;
    let identity_account = shielded_identity_account_index(2).unwrap();
    let payer = SubwalletId::new(wallet.wallet_id(), identity_account);
    let paid = recipient(2, keys_of(3, 0).default_address.to_raw_address_bytes());
    let gone = ShieldedTipSource::Identity(Identifier::from([0x01; 32]));
    save_tip_note(&coordinator, payer, 5, BIG_NOTE).await;
    let before = account_state(&coordinator, payer).await;

    for (label, plan) in [("a11ce", None), ("b0b", Some([0xEE; 32]))] {
        let result = send_resolved_with(
            &wallet,
            &coordinator,
            &seed[..],
            gone,
            identity_account,
            label,
            &paid,
            1_000,
            plan.as_ref(),
        )
        .await;
        let error = result.expect_err("the identity is gone");
        assert!(
            matches!(
                error.dispatched_source(),
                PlatformWalletError::IdentityNotFound(_)
            ),
            "plan {plan:?}: {error:?}"
        );
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
        assert_eq!(on_file(&coordinator, &wallet, label).await, None, "{label}");
        assert_eq!(staged_on_file(&coordinator, &wallet, label).await, None);
        assert_eq!(account_state(&coordinator, payer).await, before);
    }
}

/// A plan that holds and a tip that then fails after the claim is settled
/// by what the failure says was sent, as the tip without a plan is: a
/// failure that may have left the wallet (the recorded-anchor fetch, classed
/// possibly sent) confirms the recipient; the source check under the claim
/// sent nothing and leaves the name without one.
#[tokio::test]
async fn should_settle_the_record_by_what_a_holding_plan_sent_after_the_claim() {
    let (wallet, seed, id, coordinator) = tip_race_fixture("tip_plan_keeps_record").await;
    let identity_account = shielded_identity_account_index(2).unwrap();
    wallet
        .prepare_shielded_identity_address(&seed[..], &id, &coordinator)
        .await
        .expect("prove and bind the identity's account");
    let paid = recipient(2, keys_of(3, 0).default_address.to_raw_address_bytes());
    let gone = ShieldedTipSource::Identity(Identifier::from([0x01; 32]));
    for (label, source, account) in [
        ("a11ce", ShieldedTipSource::Account(0), 0),
        ("b0b", gone, identity_account),
    ] {
        let payer = SubwalletId::new(wallet.wallet_id(), account);
        save_tip_note(&coordinator, payer, 5, BIG_NOTE).await;
        let plan = wallet
            .shielded_plan_spend(
                &coordinator,
                account,
                ShieldedSpendKind::Transfer,
                ShieldedSpendAmount::Exact(1_000),
            )
            .await
            .expect("plan");
        let result = send_resolved_with(
            &wallet,
            &coordinator,
            &seed[..],
            source,
            account,
            label,
            &paid,
            1_000,
            Some(&plan.digest),
        )
        .await;
        let error = result.expect_err("fails after the claim");
        assert!(
            !matches!(
                error.dispatched_source(),
                PlatformWalletError::ShieldedPlanChanged { .. }
            ),
            "{error:?}"
        );
        let expected = match label {
            "a11ce" => (PaymentDelivery::MaybeSent, Some(paid.clone())),
            _ => (PaymentDelivery::NotSent, None),
        };
        assert_eq!(
            (
                error.payment_delivery(),
                on_file(&coordinator, &wallet, label).await
            ),
            expected,
            "{label}: {error:?}"
        );
        assert_eq!(staged_on_file(&coordinator, &wallet, label).await, None);
    }
}

/// A refusal of the tip is the same with a plan: for each refusal the tip
/// gives after its recipient is resolved, the same call with a plan of
/// another amount (one that does not fit, so only a check before the plan
/// can refuse it otherwise) gives the same refusal with the same class,
/// leaves the same recipient on file and holds no note. An unresolved
/// earlier payment is reported before the plan is looked at.
#[tokio::test]
async fn should_refuse_as_the_tip_without_a_plan_does() {
    let (wallet, seed, id, coordinator) = tip_race_fixture("tip_plan_parity").await;
    wallet
        .prepare_shielded_identity_address(&seed[..], &id, &coordinator)
        .await
        .expect("prove and bind the identity's account");
    let identity_account = shielded_identity_account_index(2).unwrap();
    let shielded = SubwalletId::new(wallet.wallet_id(), 0);
    let identity = SubwalletId::new(wallet.wallet_id(), identity_account);
    save_tip_note(&coordinator, shielded, 5, BIG_NOTE).await;
    save_tip_note(&coordinator, identity, 6, BIG_NOTE).await;
    let misfit = wallet
        .shielded_plan_spend(
            &coordinator,
            0,
            ShieldedSpendKind::Transfer,
            ShieldedSpendAmount::Exact(7_777),
        )
        .await
        .expect("plan")
        .digest;
    let holding_identity_plan = wallet
        .shielded_plan_spend(
            &coordinator,
            identity_account,
            ShieldedSpendKind::Transfer,
            ShieldedSpendAmount::Exact(1_000),
        )
        .await
        .expect("plan")
        .digest;
    let paid = recipient(2, keys_of(3, 0).default_address.to_raw_address_bytes());
    let pending = recipient(1, keys_of(2, 0).default_address.to_raw_address_bytes());
    let own = recipient(
        0x66,
        wallet
            .shielded_default_address(identity_account)
            .await
            .expect("bound"),
    );
    let payer_keys = wallet
        .shielded_keys
        .read()
        .await
        .as_ref()
        .and_then(|keys| keys.get(&0).cloned())
        .expect("account 0 is bound");
    coordinator
        .store()
        .write()
        .await
        .arm_redrive(
            shielded,
            transfer_paying(
                &payer_keys,
                PaymentAddress::from_raw_address_bytes(&pending.address).unwrap(),
            ),
        )
        .expect("arm an unresolved payment");
    let gone = ShieldedTipSource::Identity(Identifier::from([0x01; 32]));

    // (case, source, account, recipient, amount, plan)
    let cases = [
        ("zero", ShieldedTipSource::Account(0), 0, &paid, 0, misfit),
        (
            "unbound",
            ShieldedTipSource::Account(5),
            5,
            &paid,
            1_000,
            misfit,
        ),
        (
            "own",
            ShieldedTipSource::Identity(id),
            identity_account,
            &own,
            1_000,
            misfit,
        ),
        (
            "pending",
            ShieldedTipSource::Account(0),
            0,
            &pending,
            1_000,
            misfit,
        ),
        (
            "gone",
            gone,
            identity_account,
            &paid,
            1_000,
            holding_identity_plan,
        ),
    ];
    for (case, source, account, to, amount, plan) in cases {
        let payer = SubwalletId::new(wallet.wallet_id(), account);
        let mut outcomes = Vec::new();
        for (entry, plan) in [("without", None), ("with", Some(&plan))] {
            let label = format!("{case}-{entry}");
            let before = account_state(&coordinator, payer).await;
            let error = send_resolved_with(
                &wallet,
                &coordinator,
                &seed[..],
                source,
                account,
                &label,
                to,
                amount,
                plan,
            )
            .await
            .expect_err("refused");
            assert_eq!(
                account_state(&coordinator, payer).await,
                before,
                "{case} {entry}: nothing held, no record saved"
            );
            outcomes.push((
                std::mem::discriminant(error.dispatched_source()),
                error.payment_delivery(),
                on_file(&coordinator, &wallet, &label).await,
                format!("{error:?}"),
            ));
        }
        let (without, with) = (&outcomes[0], &outcomes[1]);
        assert_eq!(
            (without.0, without.1, &without.2),
            (with.0, with.1, &with.2),
            "{case}: without a plan {}, with one {}",
            without.3,
            with.3
        );
        assert_eq!(without.1, PaymentDelivery::NotSent, "{case}: {}", without.3);
    }
}

/// The settle confirms a recipient whose payment may have left the wallet:
/// sent, possibly sent, or holding an asset lock. A result that sent
/// nothing drops the staged row and leaves the confirmed one.
#[tokio::test]
async fn should_settle_a_staged_recipient_by_the_payment_delivery() {
    let (wallet, _seed, _id, coordinator) = tip_race_fixture("tip_settle_delivery").await;
    let before = recipient(1, [4; 43]);
    let paid = recipient(2, [5; 43]);
    let staged = (paid.identity_id.to_buffer(), paid.address);
    let dispatched = |held_lock| PlatformWalletError::PaymentAlreadyDispatched {
        held_lock,
        source: Box::new(PlatformWalletError::ShieldedTipPending),
    };
    let lock = dashcore::OutPoint::default();
    let cases: [(
        &str,
        Result<(), PlatformWalletError>,
        Option<ShieldedTipRecipient>,
    ); 4] = [
        ("sent", Ok(()), Some(paid.clone())),
        ("maybe sent", Err(dispatched(None)), Some(paid.clone())),
        ("lock held", Err(dispatched(Some(lock))), Some(paid.clone())),
        (
            "not sent",
            Err(PlatformWalletError::ShieldedTipPending),
            Some(before.clone()),
        ),
    ];
    for (case, result, expected) in cases {
        {
            let mut store = coordinator.store().write().await;
            store
                .confirm_tip_recipient(
                    wallet.wallet_id(),
                    "a11ce",
                    &(before.identity_id.to_buffer(), before.address),
                )
                .expect("confirmed before");
            store
                .stage_tip_recipient(wallet.wallet_id(), "a11ce", &staged)
                .expect("staged");
        }
        wallet
            .settle_tip_recipient(&coordinator, "a11ce", &staged, &result)
            .await;
        assert_eq!(
            on_file(&coordinator, &wallet, "a11ce").await,
            expected,
            "{case}"
        );
        assert_eq!(
            staged_on_file(&coordinator, &wallet, "a11ce").await,
            None,
            "{case}"
        );
    }
}

/// A settle whose write fails changes nothing it was not asked to: the
/// confirm is one transaction, so a failed confirm leaves the confirmed
/// recipient from before the call, and a failed unstage never touches it.
#[tokio::test]
async fn should_leave_the_confirmed_recipient_when_a_settle_write_fails() {
    let (wallet, _seed, _id, coordinator) = tip_race_fixture("tip_settle_write_fails").await;
    let before = recipient(1, [4; 43]);
    let paid = recipient(2, [5; 43]);
    let staged = (paid.identity_id.to_buffer(), paid.address);
    coordinator
        .store()
        .write()
        .await
        .confirm_tip_recipient(
            wallet.wallet_id(),
            "a11ce",
            &(before.identity_id.to_buffer(), before.address),
        )
        .expect("confirmed before");
    // Every write that touches the staged table now fails.
    let path = coordinator.store().read().await.path().to_path_buf();
    rusqlite::Connection::open(&path)
        .expect("open the store file")
        .execute("DROP TABLE shielded_tip_staged_recipients", [])
        .expect("drop the staged table");

    for result in [Ok(()), Err(PlatformWalletError::ShieldedTipPending)] {
        wallet
            .settle_tip_recipient(&coordinator, "a11ce", &staged, &result)
            .await;
        assert_eq!(
            on_file(&coordinator, &wallet, "a11ce").await,
            Some(before.clone()),
            "{result:?}"
        );
    }
}

/// A store written before the staged table existed opens with it, empty,
/// and a staged row that does not read back fails the read rather than
/// reading as no payment.
#[test]
fn should_add_the_staged_table_to_an_older_store_and_fail_on_a_row_that_does_not_read() {
    let (store, path) = store_at("tip_staged_upgrade");
    drop(store);
    rusqlite::Connection::open(&path)
        .expect("open the store file")
        .execute("DROP TABLE shielded_tip_staged_recipients", [])
        .expect("as an older store");
    let mut store = FileBackedShieldedStore::open_path(&path, 100).expect("reopen");
    assert_eq!(store.staged_tip_recipient(WALLET, "a11ce").unwrap(), None);
    store
        .stage_tip_recipient(WALLET, "a11ce", &([1; 32], [4; 43]))
        .expect("stage on the upgraded store");
    drop(store);

    rusqlite::Connection::open(&path)
        .expect("open the store file")
        .execute(
            "UPDATE shielded_tip_staged_recipients SET address = x'0102'",
            [],
        )
        .expect("damage the row");
    let store = FileBackedShieldedStore::open_path(&path, 100).expect("reopen");
    assert!(matches!(
        store.staged_tip_recipient(WALLET, "a11ce"),
        Err(super::file_store::FileShieldedStoreError::RecoveryCorrupted { .. })
    ));
}

/// A send that stopped before it settled (the process killed between its
/// record and its settle) leaves its recipient staged and its payment
/// unresolved. The name's profile then moves to a third address: a tip to
/// it, with or without a plan, is refused while that payment may land,
/// though neither the current nor the confirmed address is the one it pays.
/// Once no payment to the staged address is unresolved, the staged row
/// holds nothing back, and a send that sends nothing drops it.
#[tokio::test]
async fn should_hold_back_a_tip_while_a_payment_to_the_staged_recipient_is_unresolved() {
    let (wallet, seed, _id, coordinator) = tip_race_fixture("tip_staged_guard").await;
    let shielded = SubwalletId::new(wallet.wallet_id(), 0);
    save_tip_note(&coordinator, shielded, 5, BIG_NOTE).await;
    let confirmed = recipient(2, keys_of(3, 0).default_address.to_raw_address_bytes());
    let staged = recipient(2, keys_of(4, 0).default_address.to_raw_address_bytes());
    let current = recipient(2, keys_of(5, 0).default_address.to_raw_address_bytes());
    let payer_keys = wallet
        .shielded_keys
        .read()
        .await
        .as_ref()
        .and_then(|keys| keys.get(&0).cloned())
        .expect("account 0 is bound");
    let record = transfer_paying(
        &payer_keys,
        PaymentAddress::from_raw_address_bytes(&staged.address).unwrap(),
    );
    let activity_id = record.activity_id;
    {
        let mut store = coordinator.store().write().await;
        store
            .confirm_tip_recipient(
                wallet.wallet_id(),
                "a11ce",
                &(confirmed.identity_id.to_buffer(), confirmed.address),
            )
            .expect("confirmed earlier");
        store
            .stage_tip_recipient(
                wallet.wallet_id(),
                "a11ce",
                &(staged.identity_id.to_buffer(), staged.address),
            )
            .expect("staged by the send that stopped");
        store
            .arm_redrive(shielded, record)
            .expect("its payment, unresolved");
    }
    let plan = [0xEE; 32];
    for plan in [None, Some(&plan)] {
        let result = send_resolved_with(
            &wallet,
            &coordinator,
            &seed[..],
            ShieldedTipSource::Account(0),
            0,
            "a11ce",
            &current,
            1_000,
            plan,
        )
        .await;
        assert!(
            matches!(
                result.as_ref().map_err(|e| e.dispatched_source()),
                Err(PlatformWalletError::ShieldedTipPending)
            ),
            "plan {plan:?}: {result:?}"
        );
        assert_eq!(
            on_file(&coordinator, &wallet, "a11ce").await,
            Some(confirmed.clone())
        );
        assert_eq!(
            staged_on_file(&coordinator, &wallet, "a11ce").await,
            Some(staged.clone()),
            "a refusal before staging leaves the earlier staged row"
        );
    }

    // The payment resolved: nothing is unresolved, so the stale staged row
    // holds nothing back. This send pays nothing (its plan does not fit)
    // and drops the staged row, leaving the confirmed recipient.
    coordinator
        .store()
        .write()
        .await
        .clear_redrive(shielded, &activity_id)
        .expect("the payment resolved");
    let result = send_resolved_with(
        &wallet,
        &coordinator,
        &seed[..],
        ShieldedTipSource::Account(0),
        0,
        "a11ce",
        &current,
        1_000,
        Some(&plan),
    )
    .await;
    assert_plan_refused(&result);
    assert_eq!(
        on_file(&coordinator, &wallet, "a11ce").await,
        Some(confirmed)
    );
    assert_eq!(staged_on_file(&coordinator, &wallet, "a11ce").await, None);
}

/// A review reads the name through the same read as a send: it compares with the confirmed
/// recipient, never the staged one, and reports a payment to the staged address as unresolved
/// while it may land.
#[tokio::test]
async fn should_review_against_the_confirmed_recipient_and_hold_on_the_staged_one() {
    let (wallet, _seed, _id, coordinator) = tip_race_fixture("tip_review_staged").await;
    let shielded = SubwalletId::new(wallet.wallet_id(), 0);
    let confirmed = recipient(2, keys_of(3, 0).default_address.to_raw_address_bytes());
    let staged = recipient(2, keys_of(4, 0).default_address.to_raw_address_bytes());
    let current = recipient(2, keys_of(5, 0).default_address.to_raw_address_bytes());
    let payer_keys = wallet
        .shielded_keys
        .read()
        .await
        .as_ref()
        .and_then(|keys| keys.get(&0).cloned())
        .expect("account 0 is bound");
    let record = transfer_paying(
        &payer_keys,
        PaymentAddress::from_raw_address_bytes(&staged.address).unwrap(),
    );
    let activity_id = record.activity_id;
    {
        let mut store = coordinator.store().write().await;
        store
            .confirm_tip_recipient(
                wallet.wallet_id(),
                "a11ce",
                &(confirmed.identity_id.to_buffer(), confirmed.address),
            )
            .expect("confirmed earlier");
        store
            .stage_tip_recipient(
                wallet.wallet_id(),
                "a11ce",
                &(staged.identity_id.to_buffer(), staged.address),
            )
            .expect("staged by a send that stopped");
        store
            .arm_redrive(shielded, record)
            .expect("its payment, unresolved");
    }

    let review = wallet
        .review_resolved_shielded_tip(&coordinator, "a11ce", current.clone())
        .await
        .expect("review");
    assert_eq!(
        review.change,
        ShieldedTipRecipientChange::Changed {
            previous: confirmed.clone()
        }
    );
    assert!(review.unresolved, "a payment to the staged address holds");

    // A first tip whose send stopped: the name has a staged row and no confirmed one, so the
    // review shows it as new, and the payment to the staged address still holds.
    coordinator
        .store()
        .write()
        .await
        .stage_tip_recipient(
            wallet.wallet_id(),
            "b0b",
            &(staged.identity_id.to_buffer(), staged.address),
        )
        .expect("staged by a first send that stopped");
    let review = wallet
        .review_resolved_shielded_tip(&coordinator, "b0b", current.clone())
        .await
        .expect("review");
    assert_eq!(review.change, ShieldedTipRecipientChange::New);
    assert!(review.unresolved, "a payment to the staged address holds");

    coordinator
        .store()
        .write()
        .await
        .clear_redrive(shielded, &activity_id)
        .expect("the payment resolved");
    let review = wallet
        .review_resolved_shielded_tip(&coordinator, "a11ce", current)
        .await
        .expect("review");
    assert_eq!(
        review.change,
        ShieldedTipRecipientChange::Changed {
            previous: confirmed
        }
    );
    assert!(!review.unresolved);
}

/// A send whose recipient cannot be staged sends nothing: the stage is the last step before the
/// transfer, so its failure is a refusal before any note is claimed, and the confirmed recipient
/// stays as it was.
#[tokio::test]
async fn should_send_nothing_when_the_recipient_cannot_be_staged() {
    let (wallet, seed, _id, coordinator) = tip_race_fixture("tip_stage_fails").await;
    let shielded = SubwalletId::new(wallet.wallet_id(), 0);
    save_tip_note(&coordinator, shielded, 5, BIG_NOTE).await;
    let before = recipient(2, keys_of(3, 0).default_address.to_raw_address_bytes());
    let paid = recipient(2, keys_of(4, 0).default_address.to_raw_address_bytes());
    coordinator
        .store()
        .write()
        .await
        .confirm_tip_recipient(
            wallet.wallet_id(),
            "a11ce",
            &(before.identity_id.to_buffer(), before.address),
        )
        .expect("confirmed before");
    // The staged table still reads; only a write to it fails.
    let path = coordinator.store().read().await.path().to_path_buf();
    rusqlite::Connection::open(&path)
        .expect("open the store file")
        .execute(
            "CREATE TRIGGER refuse_stage BEFORE INSERT ON shielded_tip_staged_recipients \
             BEGIN SELECT RAISE(ABORT, 'stage refused'); END",
            [],
        )
        .expect("refuse every stage");

    let untouched = account_state(&coordinator, shielded).await;
    let plan = [0xEE; 32];
    for plan in [None, Some(&plan)] {
        let result = send_resolved_with(
            &wallet,
            &coordinator,
            &seed[..],
            ShieldedTipSource::Account(0),
            0,
            "a11ce",
            &paid,
            1_000,
            plan,
        )
        .await;
        let error = result.expect_err("refused");
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::NotSent,
            "{error:?}"
        );
        assert!(
            error.to_string().contains("stage tip recipient"),
            "refused at the stage, before the plan: {error:?}"
        );
        assert_eq!(staged_on_file(&coordinator, &wallet, "a11ce").await, None);
        assert_eq!(
            account_state(&coordinator, shielded).await,
            untouched,
            "no note reserved and no record saved"
        );
        assert_eq!(
            on_file(&coordinator, &wallet, "a11ce").await,
            Some(before.clone())
        );
    }
}

/// A staged row that does not read back blocks the name rather than reading as no payment: a
/// review and a send to it fail, and the send sends nothing.
#[tokio::test]
async fn should_fail_closed_on_a_staged_recipient_that_does_not_read() {
    let (wallet, seed, _id, coordinator) = tip_race_fixture("tip_staged_corrupt").await;
    let shielded = SubwalletId::new(wallet.wallet_id(), 0);
    save_tip_note(&coordinator, shielded, 5, BIG_NOTE).await;
    let paid = recipient(2, keys_of(4, 0).default_address.to_raw_address_bytes());
    coordinator
        .store()
        .write()
        .await
        .stage_tip_recipient(
            wallet.wallet_id(),
            "a11ce",
            &(paid.identity_id.to_buffer(), paid.address),
        )
        .expect("staged");
    let path = coordinator.store().read().await.path().to_path_buf();
    rusqlite::Connection::open(&path)
        .expect("open the store file")
        .execute(
            "UPDATE shielded_tip_staged_recipients SET address = x'0102'",
            [],
        )
        .expect("damage the row");

    let review = wallet
        .review_resolved_shielded_tip(&coordinator, "a11ce", paid.clone())
        .await;
    assert!(
        matches!(
            review,
            Err(PlatformWalletError::ShieldedRecoveryCorrupted { .. })
        ),
        "{review:?}"
    );
    let result = send_resolved_with(
        &wallet,
        &coordinator,
        &seed[..],
        ShieldedTipSource::Account(0),
        0,
        "a11ce",
        &paid,
        1_000,
        None,
    )
    .await;
    let error = result.expect_err("refused");
    assert!(
        matches!(
            error.dispatched_source(),
            PlatformWalletError::ShieldedRecoveryCorrupted { .. }
        ),
        "{error:?}"
    );
    assert_eq!(
        error.payment_delivery(),
        PaymentDelivery::NotSent,
        "{error:?}"
    );
    assert_eq!(on_file(&coordinator, &wallet, "a11ce").await, None);
}

/// The refusals before the name is looked up, and a lookup that fails, are
/// the same through both public entries: an admission of another wallet, a
/// reviewed recipient of another identity than the contact, and the
/// unanswered lookup of the test's SDK, each not sent.
#[tokio::test]
async fn should_refuse_before_the_lookup_through_both_entries() {
    let (wallet, seed, id, coordinator) = tip_race_fixture("tip_plan_entries").await;
    let (other, _, _, _) = tip_race_fixture("tip_plan_entries_other_wallet").await;
    let (contact, moved_to) = (Identifier::from([1; 32]), Identifier::from([2; 32]));
    let reviewed = recipient(2, [4; 43]);
    let prover = CachedOrchardProver::new();
    let plan = [0xEE; 32];
    // (case, admission from the other wallet, expected identity)
    let cases = [
        ("other wallet's admission", true, None),
        ("name of another identity", false, Some(&contact)),
        ("lookup not answered", false, Some(&moved_to)),
    ];
    for (case, foreign, expected) in cases {
        let admit = || {
            if foreign {
                other
                    .admit_shielded_tip()
                    .expect("admit on the other wallet")
            } else {
                wallet.admit_shielded_tip().expect("admit")
            }
        };
        let without = wallet
            .send_shielded_tip(
                admit(),
                &coordinator,
                &seed[..],
                ShieldedTipSource::Identity(id),
                "alice",
                &reviewed,
                expected,
                1_000,
                [0; 36],
                &prover,
            )
            .await
            .expect_err("refused");
        let with = wallet
            .send_shielded_tip_with_plan(
                admit(),
                &coordinator,
                &seed[..],
                ShieldedTipSource::Identity(id),
                "alice",
                &reviewed,
                expected,
                1_000,
                [0; 36],
                &prover,
                &plan,
            )
            .await
            .expect_err("refused");
        assert_eq!(
            std::mem::discriminant(without.dispatched_source()),
            std::mem::discriminant(with.dispatched_source()),
            "{case}: {without:?} / {with:?}"
        );
        assert_eq!(
            without.payment_delivery(),
            with.payment_delivery(),
            "{case}"
        );
        assert_eq!(with.payment_delivery(), PaymentDelivery::NotSent, "{case}");
        assert!(
            !matches!(
                with.dispatched_source(),
                PlatformWalletError::ShieldedPlanChanged { .. }
            ),
            "{case}: the plan is never looked at before the lookup"
        );
    }
}

/// A protocol version at which the SDK cannot build the transfer is told
/// before the plan, as the tip without a plan tells it: on an SDK pinned
/// below the shielded pool's activation a tip with a plan that does not fit
/// is refused for the version, with the same class, and, as nothing was
/// sent, neither records the recipient.
#[tokio::test]
async fn should_refuse_a_version_the_transfer_is_not_active_at_before_the_plan() {
    let below = PlatformVersion::get(SHIELDED_POOL_INITIAL_PROTOCOL_VERSION - 1)
        .expect("a version below the shielded pool");
    let (wallet, seed, _id, coordinator) =
        tip_race_fixture_at("tip_plan_version_first", below).await;
    let payer = SubwalletId::new(wallet.wallet_id(), 0);
    save_tip_note(&coordinator, payer, 5, BIG_NOTE).await;
    let paid = recipient(2, keys_of(3, 0).default_address.to_raw_address_bytes());
    let before = account_state(&coordinator, payer).await;

    let mut outcomes = Vec::new();
    for (label, plan) in [("a11ce", None), ("b0b", Some([0xEE; 32]))] {
        let error = send_resolved_with(
            &wallet,
            &coordinator,
            &seed[..],
            ShieldedTipSource::Account(0),
            0,
            label,
            &paid,
            1_000,
            plan.as_ref(),
        )
        .await
        .expect_err("the transfer is not active");
        assert!(
            matches!(
                error.dispatched_source(),
                PlatformWalletError::ShieldedBuildError(_)
            ),
            "plan {plan:?}: {error:?}"
        );
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
        assert_eq!(on_file(&coordinator, &wallet, label).await, None);
        assert_eq!(staged_on_file(&coordinator, &wallet, label).await, None);
        assert_eq!(account_state(&coordinator, payer).await, before);
        outcomes.push((
            std::mem::discriminant(error.dispatched_source()),
            error.payment_delivery(),
        ));
    }
    assert_eq!(outcomes[0], outcomes[1]);
    assert_eq!(outcomes[0].1, PaymentDelivery::NotSent);
}

/// A network on a protocol version the SDK has no tables for is told before
/// the plan, as the tip without a plan tells it: the tip with a plan that
/// does not fit is refused for the version, with the same class, and, as
/// nothing was sent, neither records the recipient nor holds anything.
#[tokio::test]
async fn should_refuse_a_network_version_the_sdk_cannot_price_before_the_plan() {
    let (wallet, seed, _id, coordinator) = tip_race_fixture("tip_plan_unpriceable").await;
    let unsupported = PlatformVersion::latest().protocol_version + 1;
    wallet
        .sdk
        .mock_verified_protocol_version(unsupported)
        .expect("a mock SDK");
    let payer = SubwalletId::new(wallet.wallet_id(), 0);
    save_tip_note(&coordinator, payer, 5, BIG_NOTE).await;
    let paid = recipient(2, keys_of(3, 0).default_address.to_raw_address_bytes());
    let before = account_state(&coordinator, payer).await;

    let mut outcomes = Vec::new();
    for (label, plan) in [("a11ce", None), ("b0b", Some([0xEE; 32]))] {
        let error = send_resolved_with(
            &wallet,
            &coordinator,
            &seed[..],
            ShieldedTipSource::Account(0),
            0,
            label,
            &paid,
            1_000,
            plan.as_ref(),
        )
        .await
        .expect_err("the network version cannot be priced");
        assert!(
            matches!(
                error.dispatched_source(),
                PlatformWalletError::NetworkProtocolVersionUnsupported { network, .. }
                    if *network == unsupported
            ),
            "plan {plan:?}: {error:?}"
        );
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
        assert_eq!(on_file(&coordinator, &wallet, label).await, None);
        assert_eq!(staged_on_file(&coordinator, &wallet, label).await, None);
        assert_eq!(account_state(&coordinator, payer).await, before);
        outcomes.push((
            std::mem::discriminant(error.dispatched_source()),
            error.payment_delivery(),
        ));
    }
    assert_eq!(outcomes[0], outcomes[1]);
    assert_eq!(outcomes[0].1, PaymentDelivery::NotSent);
}
