//! Shielded tips: the amount parser, whom an unresolved transfer pays as
//! read back from its saved transition, the confirmed recipients a wallet
//! keeps, and the refusals of a tip send.

use crate::test_support::prelude::*;
use std::path::PathBuf;

use dash_sdk::{
    drive::query::{OrderClause, WhereClause, WhereOperator},
    error::ContextProviderError,
    platform::{ContextProvider, DocumentQuery},
    query_types::Documents,
};
use dpp::{
    address_funds::OrchardAddress,
    data_contract::{accessors::v0::DataContractV0Getters, DataContract, TokenConfiguration},
    data_contracts::SystemDataContract,
    document::{Document, DocumentV0},
    platform_value::Value,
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
    system_data_contracts::load_system_data_contract,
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
    operations::{
        arm_tip_redrive_before_broadcast, mark_transfer_executed, shielded_actions, ActivityWrite,
    },
    prover::CachedOrchardProver,
    shielded_identity_account_index,
    store::{PendingRedrive, ShieldedNote, ShieldedStore, SubwalletId, TipStage},
    tip_payment::{
        ensure_expected_identity, ensure_recipient_unchanged, parse_shielded_tip_amount,
        pays_unresolved, recipient_change, resolve_recipient, tip_name_on_file,
        tip_recipient_label, unresolved_transfer_recipients, ShieldedIdentityBalance,
        ShieldedTipRecipient, ShieldedTipRecipientChange, ShieldedTipSource, TipNameOnFile,
    },
    tip_recipients::payer_key,
    viewing_key_bind_tests::{
        add_identity_at_slot, coordinator_at, platform_wallet_with, seed_master_key, temp_dir,
        tip_race_fixture, tip_race_fixture_at, CapturingPersistence, BIND_SEED,
    },
    FileBackedShieldedStore,
};
use crate::PaymentDelivery;

type OrchardNoteEncryption = grovedb_commitment_tree::OrchardNoteEncryption<DashMemo>;

const WALLET: [u8; 32] = [7; 32];

/// The payer of the tips that do not say: account 0.
const PAYER: ShieldedTipSource = ShieldedTipSource::Account(0);

pub(super) fn keys_of(seed_byte: u8, account: u32) -> AccountViewingKeys {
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

pub(super) fn output_to(
    recipient: PaymentAddress,
    ovk: Option<OutgoingViewingKey>,
) -> SerializedAction {
    output_with_memo(recipient, ovk, 1_000, [0u8; 36])
}

/// An output action paying `value` credits to `recipient` with `memo`, encrypted to `ovk` when
/// given (the sender can then recover it), with no proof or spend.
pub(super) fn output_with_memo(
    recipient: PaymentAddress,
    ovk: Option<OutgoingViewingKey>,
    value: u64,
    memo: [u8; 36],
) -> SerializedAction {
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
    let value = NoteValue::from_raw(value);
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
    let encryption = OrchardNoteEncryption::new(ovk, note, memo);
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

pub(super) fn record_of(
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

pub(super) fn transfer_record(activity: u8, actions: Vec<SerializedAction>) -> PendingRedrive {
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

pub(super) fn transfer_paying(
    payer: &AccountViewingKeys,
    recipient: PaymentAddress,
) -> PendingRedrive {
    let ovk = payer.outgoing_viewing_key.clone();
    saved_transfer(
        vec![
            output_to(recipient, Some(ovk.clone())),
            output_to(payer.default_address, Some(ovk)),
        ],
        payer,
    )
}

pub(super) fn input_note(nullifier: [u8; 32]) -> ShieldedNote {
    fixtures::note(nullifier, nullifier, 1_000, vec![0; 115])
}

pub(super) fn arm_spend(
    store: &mut FileBackedShieldedStore,
    id: SubwalletId,
    record: PendingRedrive,
) {
    for nullifier in &record.nullifiers {
        store.save_note(id, &input_note(*nullifier)).unwrap();
        store.mark_pending(id, nullifier).unwrap();
    }
    store.arm_redrive(id, record).unwrap();
}

pub(super) fn store_at(tag: &str) -> (FileBackedShieldedStore, PathBuf) {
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
    assert!(pays_unresolved(&unresolved, &old, None, &[]));
    assert!(!pays_unresolved(&unresolved, &new, None, &[]));
    assert!(pays_unresolved(&unresolved, &new, Some(&old), &[]));
    assert!(pays_unresolved(
        &unresolved,
        &new,
        Some(&other),
        &[other.clone(), old.clone()]
    ));
    assert!(pays_unresolved(
        &unresolved,
        &new,
        None,
        std::slice::from_ref(&old)
    ));
    assert!(!pays_unresolved(
        &unresolved,
        &new,
        Some(&other),
        std::slice::from_ref(&other)
    ));
    assert!(!pays_unresolved(
        &BTreeSet::new(),
        &new,
        Some(&old),
        std::slice::from_ref(&old)
    ));
}

/// A review and a send read the name through one call: a recipient staged with
/// a record that may still execute holds back a tip, but it is never the
/// baseline a review compares against.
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
            &payer_key(PAYER),
            "a11ce",
            &(confirmed.identity_id.to_buffer(), confirmed.address),
        )
        .expect("confirm");
    let on_file = |store: &FileBackedShieldedStore, label| {
        tip_name_on_file(store, WALLET, &payer_key(PAYER), label, &keys, &current).unwrap()
    };
    assert_eq!(
        on_file(&store, "a11ce"),
        TipNameOnFile {
            previous: Some(confirmed.clone()),
            unresolved: false,
            maybe_paid: None,
        }
    );

    let record = transfer_paying(
        &payer,
        PaymentAddress::from_raw_address_bytes(&staged.address).unwrap(),
    );
    arm_tip(&mut store, id, record, &tip_stage(PAYER, "a11ce", &staged));
    assert_eq!(
        on_file(&store, "a11ce"),
        TipNameOnFile {
            previous: Some(confirmed),
            unresolved: true,
            maybe_paid: None,
        },
        "held by the staged tip, compared with the confirmed one"
    );
    assert_eq!(
        on_file(&store, "b0b"),
        TipNameOnFile {
            previous: None,
            unresolved: false,
            maybe_paid: None,
        },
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
fn should_keep_confirmed_recipients_across_a_restart_and_a_resync_until_the_wallet_is_removed() {
    let (mut store, path) = store_at("tip_confirmed_recipients");
    let (first, second) = (([1u8; 32], [4u8; 43]), ([2u8; 32], [5u8; 43]));
    assert_eq!(
        store
            .confirmed_tip_recipient(WALLET, &payer_key(PAYER), "a11ce")
            .unwrap(),
        None
    );
    store
        .confirm_tip_recipient(WALLET, &payer_key(PAYER), "a11ce", &first)
        .unwrap();
    store
        .confirm_tip_recipient([9; 32], &payer_key(PAYER), "a11ce", &second)
        .unwrap();
    assert_eq!(
        store
            .confirmed_tip_recipient(WALLET, &payer_key(PAYER), "a11ce")
            .unwrap(),
        Some(first)
    );
    assert_eq!(
        store
            .confirmed_tip_recipient(WALLET, &payer_key(PAYER), "b0b")
            .unwrap(),
        None
    );

    store
        .confirm_tip_recipient(WALLET, &payer_key(PAYER), "a11ce", &second)
        .unwrap();
    drop(store);
    let mut store = fixtures::open_store(&path);
    assert_eq!(
        store
            .confirmed_tip_recipient(WALLET, &payer_key(PAYER), "a11ce")
            .unwrap(),
        Some(second)
    );

    store.restart_trees().unwrap();
    assert_eq!(
        store
            .confirmed_tip_recipient(WALLET, &payer_key(PAYER), "a11ce")
            .unwrap(),
        Some(second)
    );

    store.purge_wallet(WALLET).unwrap();
    assert_eq!(
        store
            .confirmed_tip_recipient(WALLET, &payer_key(PAYER), "a11ce")
            .unwrap(),
        None
    );
    assert_eq!(
        store
            .confirmed_tip_recipient([9; 32], &payer_key(PAYER), "a11ce")
            .unwrap(),
        Some(second)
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
    assert_matches!(refused, PlatformWalletError::ShieldedTipRecipientChanged);
    assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    assert!(!refused.is_retryable(), "the user reviews the tip again");
}

/// A name the user typed carries no expected identity, so a name that changed
/// owners between the review and the send is a changed recipient, also when
/// the new owner publishes the address the old one did. From a contact the
/// same move is a mismatch.
#[tokio::test]
async fn should_refuse_a_typed_name_that_changed_owners_since_the_review() {
    let (reviewed_owner, new_owner) = (identifier(1), identifier(2));
    let address = keys_of(2, 0).default_address.to_raw_address_bytes();
    let other_address = keys_of(3, 0).default_address.to_raw_address_bytes();
    let reviewed = ShieldedTipRecipient {
        identity_id: reviewed_owner,
        address,
    };
    for published in [address, other_address] {
        let resolve = |expected| {
            resolve_recipient(
                "alice",
                expected,
                || async { Ok(Some(new_owner)) },
                move |_| async move { Ok(Some(published)) },
            )
        };
        let current = resolve(None).await.expect("a typed name expects nobody");
        assert_matches!(
            ensure_recipient_unchanged(&current, &reviewed),
            Err(PlatformWalletError::ShieldedTipRecipientChanged)
        );
        assert_matches!(
            resolve(Some(&reviewed_owner)).await,
            Err(PlatformWalletError::ShieldedTipRecipientMismatch { .. })
        );
    }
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
}

/// A name nobody holds and an identity with no valid published address are
/// told apart, whether or not the tip starts from a contact, and neither is
/// confused with a lookup that failed.
#[tokio::test]
async fn should_type_a_missing_name_and_a_missing_address_apart_from_a_failed_lookup() {
    let owner = identifier(1);
    let failed = || PlatformWalletError::Sdk(dash_sdk::Error::Generic("no answer".into()));
    for expected in [None, Some(&owner)] {
        let missing_name = resolve_recipient(
            "alice",
            expected,
            || async { Ok(None) },
            |_| async { panic!("the profile of a name nobody holds was read") },
        )
        .await
        .expect_err("nobody holds the name");
        assert_matches!(
            &missing_name,
            PlatformWalletError::ShieldedTipNameNotFound { username } if username == "alice"
        );
        let missing_address = resolve_recipient(
            "alice",
            expected,
            || async { Ok(Some(owner)) },
            |_| async { Ok(None) },
        )
        .await
        .expect_err("no valid address is published");
        assert_matches!(
            &missing_address,
            PlatformWalletError::ShieldedTipNoShieldedAddress { username } if username == "alice"
        );
        for refused in [missing_name, missing_address] {
            assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
            assert!(!refused.is_retryable(), "{refused:?}");
            assert!(
                refused.to_string().contains("this tip was not sent"),
                "{refused}"
            );
        }

        let name_lookup_failed = resolve_recipient(
            "alice",
            expected,
            || async { Err(failed()) },
            |_| async { Ok(None) },
        )
        .await;
        let profile_lookup_failed = resolve_recipient(
            "alice",
            expected,
            || async { Ok(Some(owner)) },
            |_| async { Err(failed()) },
        )
        .await;
        for result in [name_lookup_failed, profile_lookup_failed] {
            assert_matches!(result, Err(PlatformWalletError::Sdk(_)));
        }
    }
}

/// Serves the DPNS contract, as a host's context provider does.
struct DpnsContractProvider(Arc<DataContract>);

impl ContextProvider for DpnsContractProvider {
    fn get_data_contract(
        &self,
        id: &Identifier,
        _platform_version: &PlatformVersion,
    ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
        Ok((*id == self.0.id()).then(|| Arc::clone(&self.0)))
    }

    fn get_token_configuration(
        &self,
        _token_id: &Identifier,
    ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
        Ok(None)
    }

    fn get_quorum_public_key(
        &self,
        _quorum_type: u32,
        _quorum_hash: [u8; 32],
        _core_chain_locked_height: u32,
    ) -> Result<[u8; 48], ContextProviderError> {
        Err(ContextProviderError::Config("no quorum keys here".into()))
    }

    fn get_platform_activation_height(&self) -> Result<u32, ContextProviderError> {
        Ok(1)
    }
}

/// What the network answers about a name a tip is sent to.
enum TipName<'a> {
    /// Nobody holds the name.
    Missing,
    /// The identity holds the name and has no profile.
    NoProfile(Identifier),
    /// The identity holds the name, and its profile publishes these bytes as
    /// its shielded address.
    Publishes(Identifier, &'a [u8]),
}

/// Have the wallet's mock SDK answer the lookups of a tip to each name.
async fn answer_tip_names(wallet: &PlatformWallet, names: &[(&str, TipName<'_>)]) {
    let mut sdk = wallet.sdk().clone();
    let dpns = Arc::new(
        load_system_data_contract(SystemDataContract::DPNS, PlatformVersion::latest())
            .expect("the DPNS contract"),
    );
    let dashpay = Arc::new(
        load_system_data_contract(SystemDataContract::Dashpay, PlatformVersion::latest())
            .expect("the DashPay contract"),
    );
    sdk.set_context_provider(DpnsContractProvider(Arc::clone(&dpns)))
        .expect("a context provider");
    let answer = |owner: Identifier, properties: BTreeMap<String, Value>| {
        let document = Document::V0(DocumentV0 {
            id: owner,
            owner_id: owner,
            properties,
            revision: Some(1),
            ..Default::default()
        });
        Documents::from_iter([(owner, Some(document))])
    };
    let equal = |field: &str, value: &str| WhereClause {
        field: field.into(),
        operator: WhereOperator::Equal,
        value: Value::Text(value.into()),
    };
    for (name, state) in names {
        let (holder, published) = match state {
            TipName::Missing => (None, None),
            TipName::NoProfile(holder) => (Some(*holder), None),
            TipName::Publishes(holder, address) => (Some(*holder), Some(*address)),
        };
        let query = DocumentQuery::new(Arc::clone(&dpns), "domain")
            .expect("a domain query")
            .with_where(equal("normalizedParentDomainName", "dash"))
            .with_where(equal("normalizedLabel", &tip_recipient_label(name)))
            .with_limit(1);
        let held = holder.map_or_else(Documents::new, |holder| {
            let identity = (
                Value::Text("identity".into()),
                Value::Identifier(holder.to_buffer()),
            );
            answer(
                holder,
                BTreeMap::from([("records".to_string(), Value::Map(vec![identity]))]),
            )
        });
        sdk.mock()
            .expect_fetch_many::<Identifier, Document, _, Documents>(query, Some(held))
            .await
            .expect("mock the name");
        let Some(holder) = holder else { continue };
        let query = DocumentQuery::new(Arc::clone(&dashpay), "profile")
            .expect("a profile query")
            .with_where(WhereClause {
                field: "$ownerId".into(),
                operator: WhereOperator::In,
                value: Value::Array(vec![Value::Identifier(holder.to_buffer())]),
            })
            .with_order_by(OrderClause {
                field: "$ownerId".into(),
                ascending: true,
            })
            .with_limit(100);
        let profile = published.map_or_else(Documents::new, |address| {
            answer(
                holder,
                BTreeMap::from([(
                    "shieldedAddress".to_string(),
                    Value::Bytes(address.to_vec()),
                )]),
            )
        });
        sdk.mock()
            .expect_fetch_many::<Identifier, Document, _, Documents>(query, Some(profile))
            .await
            .expect("mock the profile");
    }
}

/// The review and both sends, from the lookup of the name on: a name nobody
/// holds, an identity with no profile, one whose profile publishes no valid
/// address, and (for the sends) a recipient that is not the reviewed one,
/// each refused by its own type, with nothing sent and nothing on file.
#[tokio::test]
async fn should_type_the_refusals_of_a_missing_or_changed_recipient_at_review_and_send() {
    let (wallet, seed, _id, coordinator) = tip_race_fixture("tip_typed_refusals").await;
    let address = keys_of(3, 0).default_address.to_raw_address_bytes();
    let other_address = keys_of(4, 0).default_address.to_raw_address_bytes();
    let alice = recipient(2, address);
    answer_tip_names(
        &wallet,
        &[
            ("alice", TipName::Publishes(alice.identity_id, &address)),
            ("nobody", TipName::Missing),
            ("silent", TipName::NoProfile(identifier(3))),
            ("garbled", TipName::Publishes(identifier(4), &[0xFF; 43])),
        ],
    )
    .await;
    let review = |name: &'static str| wallet.review_shielded_tip(&coordinator, PAYER, name, None);
    let send = async |name: &str, reviewed: &ShieldedTipRecipient, contact: Option<Identifier>| {
        let prover = CachedOrchardProver::new();
        let admission = || wallet.admit_shielded_tip().expect("no other tip is sent");
        let without_plan = wallet
            .send_shielded_tip(
                admission(),
                &coordinator,
                &seed[..],
                PAYER,
                name,
                reviewed,
                contact.as_ref(),
                1_000,
                [0; 36],
                &prover,
            )
            .await
            .expect_err("refused");
        let with_plan = wallet
            .send_shielded_tip_with_plan(
                admission(),
                &coordinator,
                &seed[..],
                PAYER,
                name,
                reviewed,
                contact.as_ref(),
                1_000,
                [0; 36],
                &prover,
                &[0xEE; 32],
            )
            .await
            .expect_err("refused");
        for error in [&without_plan, &with_plan] {
            assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
            assert!(!error.is_retryable(), "{error:?}");
        }
        let label = tip_recipient_label(name);
        assert_eq!(on_file(&coordinator, &wallet, PAYER, &label).await, None);
        assert_eq!(
            staged_on_file(&coordinator, &wallet, PAYER, &label).await,
            vec![]
        );
        [without_plan, with_plan]
    };

    // The lookups answer: the name reviews, and a send to the reviewed
    // recipient gets past them, to the notes of an account that holds none.
    let reviewed = review("alice").await.expect("alice is reviewed");
    assert_eq!(reviewed.recipient, alice);
    assert_eq!(reviewed.change, ShieldedTipRecipientChange::New);
    let [without_plan, with_plan] = send("alice", &alice, None).await;
    assert_matches!(without_plan, PlatformWalletError::ShieldedNoUnspentNotes);
    assert_matches!(with_plan, PlatformWalletError::ShieldedPlanChanged { .. });

    assert_matches!(
        review("nobody").await,
        Err(PlatformWalletError::ShieldedTipNameNotFound { .. })
    );
    for error in send("nobody", &alice, None).await {
        assert_matches!(error, PlatformWalletError::ShieldedTipNameNotFound { .. });
    }
    for name in ["silent", "garbled"] {
        assert_matches!(
            review(name).await,
            Err(PlatformWalletError::ShieldedTipNoShieldedAddress { .. })
        );
        for error in send(name, &alice, None).await {
            assert_matches!(
                error,
                PlatformWalletError::ShieldedTipNoShieldedAddress { .. }
            );
        }
    }

    // Reviewed before the name moved, before its profile changed, and both.
    for reviewed in [
        recipient(5, address),
        recipient(2, other_address),
        recipient(5, other_address),
    ] {
        for error in send("alice", &reviewed, None).await {
            assert_matches!(error, PlatformWalletError::ShieldedTipRecipientChanged);
        }
    }
    // From a contact the moved name is a mismatch; a changed address is not.
    for error in send("alice", &recipient(5, address), Some(identifier(5))).await {
        assert_matches!(
            error,
            PlatformWalletError::ShieldedTipRecipientMismatch { .. }
        );
    }
    for error in send(
        "alice",
        &recipient(2, other_address),
        Some(alice.identity_id),
    )
    .await
    {
        assert_matches!(error, PlatformWalletError::ShieldedTipRecipientChanged);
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
    // Nothing is on file for either payer a refused tip was for.
    for payer in [PAYER, ShieldedTipSource::Account(5)] {
        assert_eq!(
            coordinator
                .store()
                .read()
                .await
                .confirmed_tip_recipient(wallet.wallet_id(), &payer_key(payer), "b0b")
                .unwrap(),
            None
        );
        assert!(staged_on_file(&coordinator, &wallet, payer, "b0b")
            .await
            .is_empty());
    }
}

#[tokio::test]
async fn should_wait_for_the_store_in_a_balance_read_unless_told_not_to() {
    let (wallet, seed, id, coordinator) = tip_race_fixture("tip_balance_read_and_clear").await;
    wallet
        .prepare_shielded_identity_address(&seed[..], &id, &coordinator)
        .await
        .unwrap();
    let account = shielded_identity_account_index(2).unwrap();

    let scan = coordinator.store().write().await;
    let busy = wallet
        .shielded_identity_balance_now(&coordinator, &id)
        .await;
    assert_matches!(busy, Err(PlatformWalletError::ShieldedBalanceBusy));
    let mut waiting = Box::pin(wallet.shielded_identity_balance(&coordinator, &id));
    assert!(futures::poll!(&mut waiting).is_pending());
    drop(scan);
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), waiting)
            .await
            .unwrap()
            .unwrap(),
        ShieldedIdentityBalance::Unavailable { account }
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
    // Nothing is on file for the payer the refused tip was for.
    assert_eq!(
        coordinator
            .store()
            .read()
            .await
            .confirmed_tip_recipient(
                wallet.wallet_id(),
                &payer_key(ShieldedTipSource::Identity(id)),
                "me"
            )
            .unwrap(),
        None
    );
    assert!(
        staged_on_file(&coordinator, &wallet, ShieldedTipSource::Identity(id), "me")
            .await
            .is_empty()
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
            Ok(_) | Err(PlatformWalletError::InvalidParameter(_))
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
        wallet
            .review_shielded_tip(&other, PAYER, "alice", None)
            .await,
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
        .shielded()
        .keys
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
    let keys = wallet.shielded().keys.read().await.clone().unwrap();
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
        .shielded()
        .keys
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
            &payer_key(PAYER),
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
            .confirmed_tip_recipient(wallet.wallet_id(), &payer_key(PAYER), "a11ce")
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
        !matches!(result, Ok(_) | Err(PlatformWalletError::ShieldedTipPending)),
        "{result:?}"
    );
    assert_eq!(
        coordinator
            .store()
            .read()
            .await
            .confirmed_tip_recipient(wallet.wallet_id(), &payer_key(PAYER), "b0b")
            .unwrap(),
        None
    );
    assert_eq!(
        staged_on_file(&coordinator, &wallet, PAYER, "b0b").await,
        vec![]
    );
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
        .map(drop)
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

/// The recipients `source` staged for `label` and not decided yet, each with
/// whether its record is on file.
async fn staged_on_file(
    coordinator: &Arc<super::NetworkShieldedCoordinator>,
    wallet: &crate::wallet::platform_wallet::PlatformWallet,
    source: ShieldedTipSource,
    label: &str,
) -> Vec<(ShieldedTipRecipient, bool)> {
    coordinator
        .store()
        .read()
        .await
        .staged_tip_recipients(wallet.wallet_id(), &payer_key(source), label)
        .unwrap()
        .into_iter()
        .map(|((identity_id, address), on_file)| {
            (
                ShieldedTipRecipient {
                    identity_id: Identifier::from(identity_id),
                    address,
                },
                on_file,
            )
        })
        .collect()
}

/// The recipient `source` has on file for `label`, as a review compares
/// against it.
async fn on_file(
    coordinator: &Arc<super::NetworkShieldedCoordinator>,
    wallet: &crate::wallet::platform_wallet::PlatformWallet,
    source: ShieldedTipSource,
    label: &str,
) -> Option<ShieldedTipRecipient> {
    coordinator
        .store()
        .read()
        .await
        .confirmed_tip_recipient(wallet.wallet_id(), &payer_key(source), label)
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
            &payer_key(PAYER),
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
            on_file(&coordinator, &wallet, PAYER, label).await,
            before.clone(),
            "{label}"
        );
        assert_eq!(
            recipient_change(on_file(&coordinator, &wallet, PAYER, label).await, &paid),
            review,
            "{label}"
        );
        assert_eq!(
            staged_on_file(&coordinator, &wallet, PAYER, label).await,
            vec![]
        );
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
        assert_eq!(
            on_file(&coordinator, &wallet, gone, label).await,
            None,
            "{label}"
        );
        assert_eq!(
            staged_on_file(&coordinator, &wallet, gone, label).await,
            vec![]
        );
        assert_eq!(account_state(&coordinator, payer).await, before);
    }
}

/// A plan that holds and a tip that then fails after the claim records no
/// recipient when the failure came before the transfer's record was saved,
/// as the tip without a plan does: nothing was broadcast, whether the failure
/// is classed possibly sent (the recorded-anchor fetch) or not sent (the
/// source check under the claim), so the name keeps no recipient and nothing
/// is staged.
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
            "a11ce" => (PaymentDelivery::MaybeSent, None),
            _ => (PaymentDelivery::NotSent, None),
        };
        assert_eq!(
            (
                error.payment_delivery(),
                on_file(&coordinator, &wallet, source, label).await
            ),
            expected,
            "{label}: {error:?}"
        );
        assert_eq!(
            staged_on_file(&coordinator, &wallet, source, label).await,
            vec![]
        );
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
        .shielded()
        .keys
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
                on_file(&coordinator, &wallet, source, &label).await,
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

/// The recipient a send stages for `label` from `source`, as the store keeps it.
fn tip_stage(source: ShieldedTipSource, label: &str, paid: &ShieldedTipRecipient) -> TipStage {
    TipStage {
        payer: payer_key(source),
        label: label.to_owned(),
        recipient: (paid.identity_id.to_buffer(), paid.address),
    }
}

/// Save `record`'s notes held for it, then the record with `stage` staged.
fn arm_tip(
    store: &mut FileBackedShieldedStore,
    id: SubwalletId,
    record: PendingRedrive,
    stage: &TipStage,
) {
    for nullifier in &record.nullifiers {
        store.save_note(id, &input_note(*nullifier)).unwrap();
        store.mark_pending(id, nullifier).unwrap();
    }
    store.arm_tip_redrive(id, record, stage).unwrap();
}

/// The recipients `source` staged for `label`, each with whether its record is
/// on file.
fn staged_in(
    store: &FileBackedShieldedStore,
    source: ShieldedTipSource,
    label: &str,
) -> Vec<(ShieldedTipRecipient, bool)> {
    store
        .staged_tip_recipients(WALLET, &payer_key(source), label)
        .unwrap()
        .into_iter()
        .map(|((identity_id, address), on_file)| {
            (
                ShieldedTipRecipient {
                    identity_id: Identifier::from(identity_id),
                    address,
                },
                on_file,
            )
        })
        .collect()
}

/// The recipient `source` confirmed for `label`.
fn confirmed_in(
    store: &FileBackedShieldedStore,
    source: ShieldedTipSource,
    label: &str,
) -> Option<ShieldedTipRecipient> {
    store
        .confirmed_tip_recipient(WALLET, &payer_key(source), label)
        .unwrap()
        .map(|(identity_id, address)| ShieldedTipRecipient {
            identity_id: Identifier::from(identity_id),
            address,
        })
}

/// How a test decides a saved spend.
type DecideSpend = fn(&mut FileBackedShieldedStore, SubwalletId, &PendingRedrive);

/// A tip's recipient is decided with its record, in the same write, by
/// whatever proves the record's outcome. Its notes seen spent after a restart
/// (the process stopped after the record was saved) prove nothing about which
/// transition spent them: the record goes, the recipient stays undecided
/// until its own transition is seen executing, which confirms it. A
/// confirmation seen on chain confirms it too; a pruned anchor, a delivery
/// refused before dispatch and a note spent by another transfer drop it and
/// leave the confirmed recipient as it was.
#[test]
fn should_decide_a_staged_recipient_with_its_record() {
    let (mut store, path) = store_at("tip_decided_with_record");
    let id = SubwalletId::new(WALLET, 0);
    let before = recipient(1, [4; 43]);
    let paid = recipient(2, [5; 43]);
    let stage = tip_stage(PAYER, "a11ce", &paid);
    store
        .confirm_tip_recipient(
            WALLET,
            &payer_key(PAYER),
            "a11ce",
            &(before.identity_id.to_buffer(), before.address),
        )
        .unwrap();

    // Executed, seen by a scan after a restart.
    let record = transfer_record(1, vec![output_to(keys_of(3, 0).default_address, None)]);
    let nullifier = record.nullifiers[0];
    arm_tip(&mut store, id, record, &stage);
    drop(store);
    let mut store = fixtures::open_store(&path);
    assert_eq!(
        staged_in(&store, PAYER, "a11ce"),
        vec![(paid.clone(), true)]
    );
    assert_eq!(confirmed_in(&store, PAYER, "a11ce"), Some(before.clone()));
    store.save_note(id, &input_note(nullifier)).unwrap();
    assert!(store.mark_spent(id, &nullifier).unwrap());
    assert_eq!(
        staged_in(&store, PAYER, "a11ce"),
        vec![(paid.clone(), false)],
        "a note seen spent leaves the tip undecided"
    );
    assert_eq!(confirmed_in(&store, PAYER, "a11ce"), Some(before.clone()));
    store
        .clear_redrive(id, &[1; 32])
        .expect("its own transition seen executing");
    assert_eq!(staged_in(&store, PAYER, "a11ce"), vec![]);
    assert_eq!(confirmed_in(&store, PAYER, "a11ce"), Some(paid.clone()));
    drop(store);
    let mut store = fixtures::open_store(&path);
    assert_eq!(confirmed_in(&store, PAYER, "a11ce"), Some(paid.clone()));

    // Proven unable to execute: the staged row goes, the confirmed one stays.
    let other = recipient(3, [6; 43]);
    let other_stage = tip_stage(PAYER, "a11ce", &other);
    let cases: [(&str, DecideSpend); 3] = [
        ("anchor pruned", |store, id, record| {
            assert!(store.clear_pending(id, &record.nullifiers[0]).unwrap());
        }),
        ("never delivered", |store, id, record| {
            assert!(store
                .retire_undelivered_spend(id, &record.activity_id, &[])
                .unwrap());
        }),
        ("spent elsewhere", |store, id, record| {
            store
                .clear_unexecuted_redrive(id, &record.activity_id)
                .unwrap();
        }),
    ];
    for (activity, (case, decide)) in (2u8..).zip(cases) {
        let record = transfer_record(
            activity,
            vec![output_to(keys_of(activity + 10, 0).default_address, None)],
        );
        arm_tip(&mut store, id, record.clone(), &other_stage);
        assert_eq!(
            staged_in(&store, PAYER, "a11ce"),
            vec![(other.clone(), true)],
            "{case}"
        );
        decide(&mut store, id, &record);
        assert_eq!(staged_in(&store, PAYER, "a11ce"), vec![], "{case}");
        assert_eq!(
            confirmed_in(&store, PAYER, "a11ce"),
            Some(paid.clone()),
            "{case}"
        );
        drop(store);
        store = fixtures::open_store(&path);
        assert_eq!(staged_in(&store, PAYER, "a11ce"), vec![], "{case}");
        assert_eq!(store.pending_redrives(id).unwrap(), vec![], "{case}");
    }

    // Seen on chain: confirmed.
    let record = transfer_record(9, vec![output_to(keys_of(19, 0).default_address, None)]);
    arm_tip(&mut store, id, record.clone(), &other_stage);
    store.clear_redrive(id, &record.activity_id).unwrap();
    assert_eq!(staged_in(&store, PAYER, "a11ce"), vec![]);
    assert_eq!(confirmed_in(&store, PAYER, "a11ce"), Some(other));
}

/// A record's delete and the confirmation of its tip are one write: a
/// confirmation that fails leaves the record on file and the tip staged.
#[test]
fn should_delete_a_record_and_confirm_its_tip_in_one_write() {
    let (mut store, path) = store_at("tip_confirm_one_write");
    let id = SubwalletId::new(WALLET, 0);
    let paid = recipient(2, [5; 43]);
    let record = transfer_record(1, vec![output_to(keys_of(17, 0).default_address, None)]);
    arm_tip(&mut store, id, record, &tip_stage(PAYER, "a11ce", &paid));
    let connection = rusqlite::Connection::open(&path).expect("open the store file");
    connection
        .execute(
            "CREATE TRIGGER refuse_confirm BEFORE INSERT ON shielded_tip_recipients \
             BEGIN SELECT RAISE(ABORT, 'confirm refused'); END",
            [],
        )
        .expect("fail the confirmation");

    assert!(store.clear_redrive(id, &[1; 32]).is_err());
    let on_disk = FileBackedShieldedStore::open_file_view(&path, 100).unwrap();
    assert_eq!(
        on_disk.pending_redrives(id).unwrap().len(),
        1,
        "record kept"
    );
    assert_eq!(
        staged_in(&store, PAYER, "a11ce"),
        vec![(paid.clone(), true)]
    );
    assert_eq!(confirmed_in(&store, PAYER, "a11ce"), None);

    connection
        .execute("DROP TRIGGER refuse_confirm", [])
        .expect("confirmations work again");
    store.clear_redrive(id, &[1; 32]).expect("executed");
    let on_disk = FileBackedShieldedStore::open_file_view(&path, 100).unwrap();
    assert_eq!(on_disk.pending_redrives(id).unwrap(), vec![], "record gone");
    assert_eq!(staged_in(&store, PAYER, "a11ce"), vec![]);
    assert_eq!(confirmed_in(&store, PAYER, "a11ce"), Some(paid));
}

/// A staged recipient whose record is gone without being decided stays, read as
/// possibly paid, until the wallet is removed. The store purges the record
/// directly here: only the staged row's reading is under test.
#[test]
fn should_keep_a_staged_recipient_whose_record_is_gone_as_possibly_paid() {
    let (mut store, path) = store_at("tip_orphan_staged");
    let paid = recipient(2, [5; 43]);
    let (kept, dropped) = (SubwalletId::new(WALLET, 0), SubwalletId::new(WALLET, 1));
    for (id, label, activity) in [(kept, "a11ce", 1u8), (dropped, "b0b", 2u8)] {
        let record = transfer_record(
            activity,
            vec![output_to(keys_of(activity, 0).default_address, None)],
        );
        arm_tip(&mut store, id, record, &tip_stage(PAYER, label, &paid));
    }
    store.purge_subwallet(dropped).unwrap();
    assert_eq!(staged_in(&store, PAYER, "b0b"), vec![(paid.clone(), false)]);
    assert_eq!(
        staged_in(&store, PAYER, "a11ce"),
        vec![(paid.clone(), true)]
    );
    store.purge_subwallet(kept).unwrap();
    drop(store);
    let mut store = fixtures::open_store(&path);
    for label in ["a11ce", "b0b"] {
        assert_eq!(
            staged_in(&store, PAYER, label),
            vec![(paid.clone(), false)],
            "{label}"
        );
        assert_eq!(confirmed_in(&store, PAYER, label), None, "{label}");
    }
    store.purge_wallet(WALLET).unwrap();
    assert_eq!(staged_in(&store, PAYER, "a11ce"), vec![]);
}

/// Holds and baselines are kept per paying identity: one identity's confirmed,
/// staged or possibly paid tip to a name is nothing to another identity's tip
/// to the same name.
#[test]
fn should_keep_each_paying_identitys_tips_to_a_name_apart() {
    let (mut store, _path) = store_at("tip_per_identity");
    let id = SubwalletId::new(WALLET, 0);
    let payer = keys_of(1, 0);
    let keys = BTreeMap::from([(0, payer.clone())]);
    let (first, second) = (
        ShieldedTipSource::Identity(identifier(0x0A)),
        ShieldedTipSource::Identity(identifier(0x0B)),
    );
    let confirmed = recipient(2, keys_of(3, 0).default_address.to_raw_address_bytes());
    let staged = recipient(2, keys_of(4, 0).default_address.to_raw_address_bytes());
    let current = recipient(2, keys_of(5, 0).default_address.to_raw_address_bytes());
    store
        .confirm_tip_recipient(
            WALLET,
            &payer_key(first),
            "a11ce",
            &(confirmed.identity_id.to_buffer(), confirmed.address),
        )
        .unwrap();
    arm_tip(
        &mut store,
        id,
        transfer_paying(
            &payer,
            PaymentAddress::from_raw_address_bytes(&staged.address).unwrap(),
        ),
        &tip_stage(first, "a11ce", &staged),
    );

    let on_file = |store: &FileBackedShieldedStore, source| {
        let on_file =
            tip_name_on_file(store, WALLET, &payer_key(source), "a11ce", &keys, &current).unwrap();
        (on_file.change(&current), on_file.unresolved)
    };
    assert_eq!(
        on_file(&store, first),
        (
            ShieldedTipRecipientChange::Changed {
                previous: confirmed.clone()
            },
            true
        )
    );
    assert_eq!(
        on_file(&store, second),
        (ShieldedTipRecipientChange::New, false)
    );
    assert_eq!(
        on_file(&store, ShieldedTipSource::Account(0)),
        (ShieldedTipRecipientChange::New, false)
    );

    store.purge_subwallet(id).unwrap();
    assert_eq!(
        on_file(&store, first),
        (
            ShieldedTipRecipientChange::Changed {
                previous: staged.clone()
            },
            false
        ),
        "the name now pays another recipient than the maybe-paid one"
    );
    assert_eq!(
        on_file(&store, second),
        (ShieldedTipRecipientChange::New, false)
    );
}

/// A review reports a tip whose record is gone undecided as possibly paid
/// when the name still pays its recipient, and as changed from it when the
/// name now pays another one, whatever was confirmed before; it holds nothing
/// back: the user decides whether to tip again.
#[tokio::test]
async fn should_review_a_staged_recipient_without_a_record_as_possibly_paid() {
    let (wallet, _seed, _id, coordinator) = tip_race_fixture("tip_review_maybe_paid").await;
    let shielded = SubwalletId::new(wallet.wallet_id(), 0);
    let confirmed = recipient(2, keys_of(3, 0).default_address.to_raw_address_bytes());
    let paid = recipient(2, keys_of(4, 0).default_address.to_raw_address_bytes());
    {
        let mut store = coordinator.store().write().await;
        store
            .confirm_tip_recipient(
                wallet.wallet_id(),
                &payer_key(PAYER),
                "a11ce",
                &(confirmed.identity_id.to_buffer(), confirmed.address),
            )
            .unwrap();
        for label in ["a11ce", "b0b"] {
            store
                .arm_tip_redrive(
                    shielded,
                    transfer_record(
                        label.len() as u8,
                        vec![output_to(
                            keys_of(label.len() as u8 + 10, 0).default_address,
                            None,
                        )],
                    ),
                    &tip_stage(PAYER, label, &paid),
                )
                .unwrap();
        }
        // The records go undecided; the staged rows stay.
        store.purge_subwallet(shielded).unwrap();
    }
    for label in ["a11ce", "b0b"] {
        for (current, change) in [
            (
                paid.clone(),
                ShieldedTipRecipientChange::MaybePaid {
                    recipient: paid.clone(),
                },
            ),
            (
                confirmed.clone(),
                ShieldedTipRecipientChange::Changed {
                    previous: paid.clone(),
                },
            ),
        ] {
            let review = wallet
                .review_resolved_shielded_tip(&coordinator, PAYER, label, current)
                .await
                .expect("review");
            assert_eq!(review.change, change, "{label}");
            assert!(!review.unresolved, "{label}");
        }
    }
    let review = wallet
        .review_resolved_shielded_tip(
            &coordinator,
            ShieldedTipSource::Account(1),
            "a11ce",
            paid.clone(),
        )
        .await
        .expect("review");
    assert_eq!(
        review.change,
        ShieldedTipRecipientChange::New,
        "another payer"
    );
}

/// A sent tip confirms its recipient once more after the store decided it, so
/// a success is never returned with the recipient still staged; a failure is
/// returned as it is and leaves the rows to the record.
#[tokio::test]
async fn should_confirm_a_sent_tip_and_leave_a_failed_one_to_its_record() {
    let (wallet, _seed, _id, coordinator) = tip_race_fixture("tip_settle_result").await;
    let shielded = SubwalletId::new(wallet.wallet_id(), 0);
    let before = recipient(1, [4; 43]);
    let paid = recipient(2, [5; 43]);
    let stage = tip_stage(PAYER, "a11ce", &paid);
    {
        let mut store = coordinator.store().write().await;
        store
            .confirm_tip_recipient(
                wallet.wallet_id(),
                &stage.payer,
                "a11ce",
                &(before.identity_id.to_buffer(), before.address),
            )
            .unwrap();
        store
            .arm_tip_redrive(
                shielded,
                transfer_record(1, vec![output_to(keys_of(4, 0).default_address, None)]),
                &stage,
            )
            .unwrap();
    }
    let refused = wallet
        .settle_tip_recipient(
            &coordinator,
            &stage,
            Err::<(), _>(PlatformWalletError::ShieldedSpendUnconfirmed {
                operation: "transfer",
                reason: "no answer".to_string(),
                refusal: None,
            }),
        )
        .await;
    assert_matches!(
        refused,
        Err(PlatformWalletError::ShieldedSpendUnconfirmed { .. })
    );
    assert_eq!(
        on_file(&coordinator, &wallet, PAYER, "a11ce").await,
        Some(before)
    );
    assert_eq!(
        staged_on_file(&coordinator, &wallet, PAYER, "a11ce").await,
        vec![(paid.clone(), true)]
    );

    wallet
        .settle_tip_recipient(&coordinator, &stage, Ok(()))
        .await
        .expect("confirmed");
    assert_eq!(
        on_file(&coordinator, &wallet, PAYER, "a11ce").await,
        Some(paid)
    );
    assert_eq!(
        staged_on_file(&coordinator, &wallet, PAYER, "a11ce").await,
        vec![]
    );
}

/// A tip that executed but whose recipient could not be written (the write
/// that executed its record failed, and so did the confirmation after it)
/// is not reported as a success, and a review then does not show the name as
/// new and free to pay: the record behind the staged row still holds it.
#[tokio::test]
async fn should_not_review_a_sent_tip_as_new_when_its_settle_write_fails() {
    let (wallet, _seed, _id, coordinator) = tip_race_fixture("tip_settle_write_fails").await;
    let shielded = SubwalletId::new(wallet.wallet_id(), 0);
    let paid = recipient(2, keys_of(4, 0).default_address.to_raw_address_bytes());
    let stage = tip_stage(PAYER, "a11ce", &paid);
    let payer_keys = wallet
        .shielded()
        .keys
        .read()
        .await
        .as_ref()
        .and_then(|keys| keys.get(&0).cloned())
        .expect("account 0 is bound");
    let record = transfer_paying(
        &payer_keys,
        PaymentAddress::from_raw_address_bytes(&paid.address).unwrap(),
    );
    let nullifier = record.nullifiers[0];
    arm_tip(
        &mut *coordinator.store().write().await,
        shielded,
        record,
        &stage,
    );
    let path = coordinator.store().read().await.path().to_path_buf();
    rusqlite::Connection::open(&path)
        .expect("open the store file")
        .execute_batch(
            "CREATE TRIGGER keep_record BEFORE DELETE ON shielded_pending_spends \
             BEGIN SELECT RAISE(ABORT, 'record kept'); END; \
             CREATE TRIGGER refuse_confirm BEFORE INSERT ON shielded_tip_recipients \
             BEGIN SELECT RAISE(ABORT, 'confirm refused'); END;",
        )
        .expect("fail the record's delete and the confirmation");

    // The transfer executed: its notes are marked spent, which fails to write.
    assert!(coordinator
        .store()
        .write()
        .await
        .mark_spent(shielded, &nullifier)
        .unwrap());
    let error = wallet
        .settle_tip_recipient(&coordinator, &stage, Ok(()))
        .await
        .expect_err("a sent tip whose recipient is not recorded is not a success");
    assert_eq!(
        error.payment_delivery(),
        PaymentDelivery::MaybeSent,
        "{error:?}"
    );

    let review = wallet
        .review_resolved_shielded_tip(&coordinator, PAYER, "a11ce", paid.clone())
        .await
        .expect("review");
    assert!(
        review.unresolved,
        "held by the record behind the staged row: {review:?}"
    );
}

/// The confirmed recipients of the shipped layout (one per wallet and name,
/// v5.1) are migrated, never dropped: each is the baseline every payer of the
/// wallet compares against, until that payer's own confirmation for the name
/// replaces it for that payer alone. A repeat open changes nothing. The staged
/// table of an unreleased layout is replaced.
#[test]
fn should_keep_the_shipped_confirmed_recipients_as_a_baseline_for_every_payer() {
    let (store, path) = store_at("tip_tables_upgrade");
    drop(store);
    let (wallet_hex, shipped) = (hex::encode(WALLET), recipient(2, [5; 43]));
    rusqlite::Connection::open(&path)
        .expect("open the store file")
        .execute_batch(&format!(
            "DROP TABLE shielded_tip_recipients; DROP TABLE shielded_tip_staged_recipients; \
             CREATE TABLE shielded_tip_recipients (wallet_id BLOB NOT NULL, label TEXT NOT NULL, \
               identity_id BLOB NOT NULL, address BLOB NOT NULL, PRIMARY KEY (wallet_id, label)); \
             CREATE TABLE shielded_tip_staged_recipients (wallet_id BLOB NOT NULL, \
               label TEXT NOT NULL, identity_id BLOB NOT NULL, address BLOB NOT NULL, \
               PRIMARY KEY (wallet_id, label)); \
             INSERT INTO shielded_tip_recipients VALUES (x'{wallet_hex}', 'a11ce', x'{}', x'{}'); \
             INSERT INTO shielded_tip_staged_recipients VALUES (x'07', 'a11ce', x'01', x'02');",
            hex::encode(shipped.identity_id.to_buffer()),
            hex::encode(shipped.address),
        ))
        .expect("as a shipped store");
    let (first, second) = (
        ShieldedTipSource::Identity(identifier(0x0A)),
        ShieldedTipSource::Account(0),
    );
    let moved = recipient(3, [6; 43]);
    let mut store = fixtures::open_store(&path);
    for source in [first, second] {
        assert_eq!(confirmed_in(&store, source, "a11ce"), Some(shipped.clone()));
        let on_file = TipNameOnFile {
            previous: confirmed_in(&store, source, "a11ce"),
            unresolved: false,
            maybe_paid: None,
        };
        assert_eq!(
            on_file.change(&shipped),
            ShieldedTipRecipientChange::Unchanged
        );
        assert_eq!(
            on_file.change(&moved),
            ShieldedTipRecipientChange::Changed {
                previous: shipped.clone()
            }
        );
    }
    assert_eq!(staged_in(&store, PAYER, "a11ce"), vec![]);

    store
        .confirm_tip_recipient(
            WALLET,
            &payer_key(first),
            "a11ce",
            &(moved.identity_id.to_buffer(), moved.address),
        )
        .unwrap();
    drop(store);
    let store = fixtures::open_store(&path);
    assert_eq!(confirmed_in(&store, first, "a11ce"), Some(moved));
    assert_eq!(
        confirmed_in(&store, second, "a11ce"),
        Some(shipped),
        "another payer keeps the baseline, across a repeat open"
    );
}

/// A note the host restores as spent, with a tip staged on the spend that
/// consumed it, proves nothing about which transition spent it: the tip stays
/// undecided and reviews as possibly paid, never as confirmed.
#[tokio::test]
async fn should_not_confirm_a_tip_whose_note_a_restore_brings_back_spent() {
    use crate::changeset::{ShieldedSubwalletStartState, ShieldedSyncStartState};

    let (wallet, _seed, _id, coordinator) = tip_race_fixture("tip_restore_spent").await;
    let shielded = SubwalletId::new(wallet.wallet_id(), 0);
    let paid = recipient(2, keys_of(4, 0).default_address.to_raw_address_bytes());
    let record = transfer_record(1, vec![output_to(keys_of(14, 0).default_address, None)]);
    let nullifier = record.nullifiers[0];
    coordinator
        .store()
        .write()
        .await
        .arm_tip_redrive(shielded, record, &tip_stage(PAYER, "a11ce", &paid))
        .unwrap();
    let snapshot = ShieldedSyncStartState {
        per_subwallet: BTreeMap::from([(
            shielded,
            ShieldedSubwalletStartState {
                notes: vec![ShieldedNote {
                    is_spent: true,
                    ..input_note(nullifier)
                }],
                ..Default::default()
            },
        )]),
        ..Default::default()
    };
    coordinator
        .restore_for_wallet(wallet.wallet_id(), &snapshot)
        .await
        .expect("restore");

    assert_eq!(
        staged_on_file(&coordinator, &wallet, PAYER, "a11ce").await,
        vec![(paid.clone(), false)]
    );
    assert_eq!(on_file(&coordinator, &wallet, PAYER, "a11ce").await, None);
    let review = wallet
        .review_resolved_shielded_tip(&coordinator, PAYER, "a11ce", paid.clone())
        .await
        .expect("review");
    assert_eq!(
        review.change,
        ShieldedTipRecipientChange::MaybePaid { recipient: paid }
    );
}

/// A record that a failed delete left on file and a restart brought back,
/// whose note is seen spent, may have executed: its pruned anchor releases
/// it, but its tip stays undecided rather than unstaged.
#[test]
fn should_not_unstage_a_tip_whose_note_is_spent_when_its_anchor_is_pruned() {
    let (mut store, path) = store_at("tip_prune_after_spent");
    let id = SubwalletId::new(WALLET, 0);
    let paid = recipient(2, [5; 43]);
    let record = transfer_record(1, vec![output_to(keys_of(15, 0).default_address, None)]);
    let nullifier = record.nullifiers[0];
    arm_tip(&mut store, id, record, &tip_stage(PAYER, "a11ce", &paid));
    rusqlite::Connection::open(&path)
        .expect("open the store file")
        .execute(
            "CREATE TRIGGER keep_record BEFORE DELETE ON shielded_pending_spends \
             BEGIN SELECT RAISE(ABORT, 'record kept'); END",
            [],
        )
        .expect("fail the record's delete");
    assert!(store.mark_spent(id, &nullifier).unwrap());
    drop(store);
    rusqlite::Connection::open(&path)
        .expect("open the store file")
        .execute("DROP TRIGGER keep_record", [])
        .expect("deletes work again");

    let mut store = fixtures::open_store(&path);
    assert_eq!(
        store.pending_redrives(id).unwrap().len(),
        1,
        "the record came back"
    );
    store
        .save_note(
            id,
            &ShieldedNote {
                is_spent: true,
                ..input_note(nullifier)
            },
        )
        .unwrap();
    store.mark_pending(id, &nullifier).unwrap();
    assert!(store.clear_pending(id, &nullifier).unwrap());
    assert_eq!(store.pending_redrives(id).unwrap(), vec![]);
    assert_eq!(
        staged_in(&store, PAYER, "a11ce"),
        vec![(paid, false)],
        "undecided, possibly paid"
    );
    assert_eq!(confirmed_in(&store, PAYER, "a11ce"), None);
}

/// The transfer's own success path (its result proved executed) confirms the
/// tip in the write that deletes its record, before its notes are marked
/// spent; the send's settle then finds it confirmed and writes nothing, so a
/// second confirmation that would fail does not turn the sent tip into an
/// unconfirmed one.
#[tokio::test]
async fn should_confirm_a_sent_tip_on_its_transfers_success_path() {
    let (wallet, _seed, _id, coordinator) = tip_race_fixture("tip_settle_settled").await;
    let shielded = SubwalletId::new(wallet.wallet_id(), 0);
    let paid = recipient(2, [5; 43]);
    let stage = tip_stage(PAYER, "a11ce", &paid);
    let record = transfer_record(1, vec![output_to(keys_of(16, 0).default_address, None)]);
    let notes: Vec<ShieldedNote> = record.nullifiers.iter().map(|n| input_note(*n)).collect();
    arm_tip(
        &mut *coordinator.store().write().await,
        shielded,
        record,
        &stage,
    );

    mark_transfer_executed(
        coordinator.store(),
        None,
        wallet.wallet_id(),
        shielded,
        &Some(fixtures::outgoing(
            [1; 32],
            super::activity::ShieldedActivityKind::Sent,
            1_000,
        )),
        &notes,
        ActivityWrite::Recorded,
        Some(&stage),
    )
    .await;
    {
        let store = coordinator.store().read().await;
        assert_eq!(store.pending_redrives(shielded).unwrap(), vec![]);
        assert!(store.get_unspent_notes(shielded).unwrap().is_empty());
    }
    assert_eq!(
        staged_on_file(&coordinator, &wallet, PAYER, "a11ce").await,
        vec![]
    );
    assert_eq!(
        on_file(&coordinator, &wallet, PAYER, "a11ce").await,
        Some(paid.clone())
    );
    let path = coordinator.store().read().await.path().to_path_buf();
    rusqlite::Connection::open(&path)
        .expect("open the store file")
        .execute(
            "CREATE TRIGGER refuse_confirm BEFORE INSERT ON shielded_tip_recipients \
             BEGIN SELECT RAISE(ABORT, 'confirm refused'); END",
            [],
        )
        .expect("fail any further confirmation");
    wallet
        .settle_tip_recipient(&coordinator, &stage, Ok(()))
        .await
        .expect("settled already");
    assert_eq!(
        on_file(&coordinator, &wallet, PAYER, "a11ce").await,
        Some(paid)
    );
}

/// A sent tip whose Confirmed row the host refused keeps its record, its notes' reservations and
/// its staged recipient: a restart finds the record, not only the host's Pending row.
#[tokio::test]
async fn should_keep_a_sent_tip_s_record_when_its_confirmed_row_did_not_reach_the_host() {
    let (wallet, _seed, _id, coordinator) = tip_race_fixture("tip_row_refused").await;
    let shielded = SubwalletId::new(wallet.wallet_id(), 0);
    let paid = recipient(2, [5; 43]);
    let stage = tip_stage(PAYER, "a11ce", &paid);
    let record = transfer_record(1, vec![output_to(keys_of(16, 0).default_address, None)]);
    let notes: Vec<ShieldedNote> = record.nullifiers.iter().map(|n| input_note(*n)).collect();
    arm_tip(
        &mut *coordinator.store().write().await,
        shielded,
        record.clone(),
        &stage,
    );

    mark_transfer_executed(
        coordinator.store(),
        None,
        wallet.wallet_id(),
        shielded,
        &Some(fixtures::outgoing(
            record.activity_id,
            super::activity::ShieldedActivityKind::Sent,
            1_000,
        )),
        &notes,
        ActivityWrite::NotRecorded,
        Some(&stage),
    )
    .await;

    let store = coordinator.store().read().await;
    assert_eq!(store.pending_redrives(shielded).unwrap(), vec![record]);
    for note in &notes {
        assert!(!store.is_note_spent(shielded, &note.nullifier).unwrap());
    }
    drop(store);
    assert_eq!(
        staged_on_file(&coordinator, &wallet, PAYER, "a11ce").await,
        vec![(paid, true)]
    );
}

/// A review and a send key the payer canonically: an identity's own account
/// named by its number reads the identity's confirmed and staged rows, and a
/// send named that way is held by the identity's tip still unresolved.
#[tokio::test]
async fn should_read_an_identitys_tips_through_its_account_number_at_review_and_send() {
    let (wallet, seed, id, coordinator) = tip_race_fixture("tip_canonical_sites").await;
    wallet
        .prepare_shielded_identity_address(&seed[..], &id, &coordinator)
        .await
        .expect("prove and bind the identity's account");
    let identity_account = shielded_identity_account_index(2).unwrap();
    let paying = SubwalletId::new(wallet.wallet_id(), identity_account);
    save_tip_note(&coordinator, paying, 5, BIG_NOTE).await;
    let identity_keys = wallet
        .shielded()
        .keys
        .read()
        .await
        .as_ref()
        .and_then(|keys| keys.get(&identity_account).cloned())
        .expect("the identity's account is bound");
    let identity = ShieldedTipSource::Identity(id);
    let by_number = ShieldedTipSource::Account(identity_account);
    let confirmed = recipient(2, keys_of(3, 0).default_address.to_raw_address_bytes());
    let staged = recipient(2, keys_of(4, 0).default_address.to_raw_address_bytes());
    let current = recipient(2, keys_of(5, 0).default_address.to_raw_address_bytes());
    {
        let mut store = coordinator.store().write().await;
        store
            .confirm_tip_recipient(
                wallet.wallet_id(),
                &payer_key(identity),
                "a11ce",
                &(confirmed.identity_id.to_buffer(), confirmed.address),
            )
            .unwrap();
        store
            .arm_tip_redrive(
                paying,
                transfer_paying(
                    &identity_keys,
                    PaymentAddress::from_raw_address_bytes(&staged.address).unwrap(),
                ),
                &tip_stage(identity, "a11ce", &staged),
            )
            .unwrap();
    }
    for source in [identity, by_number] {
        let review = wallet
            .review_resolved_shielded_tip(&coordinator, source, "a11ce", current.clone())
            .await
            .expect("review");
        assert_eq!(
            review.change,
            ShieldedTipRecipientChange::Changed {
                previous: confirmed.clone()
            },
            "{source:?}"
        );
        assert!(review.unresolved, "{source:?}");
    }
    let result = send_resolved_with(
        &wallet,
        &coordinator,
        &seed[..],
        by_number,
        identity_account,
        "a11ce",
        &current,
        1_000,
        None,
    )
    .await;
    assert!(
        matches!(
            result.as_ref().map_err(|e| e.dispatched_source()),
            Err(PlatformWalletError::ShieldedTipPending)
        ),
        "{result:?}"
    );
}

/// One paying account has one key: an identity's own account named by its
/// number is keyed as the identity, while an account of no identity is keyed
/// by its number.
#[tokio::test]
async fn should_key_an_identitys_account_as_the_identity_however_it_is_named() {
    let (wallet, seed, id, coordinator) = tip_race_fixture("tip_canonical_payer").await;
    wallet
        .prepare_shielded_identity_address(&seed[..], &id, &coordinator)
        .await
        .expect("prove and bind the identity's account");
    let identity_account = shielded_identity_account_index(2).unwrap();
    let identity_key = payer_key(ShieldedTipSource::Identity(id));
    assert_eq!(
        wallet
            .tip_payer_key(ShieldedTipSource::Account(identity_account))
            .await
            .unwrap(),
        identity_key
    );
    assert_eq!(
        wallet
            .tip_payer_key(ShieldedTipSource::Identity(id))
            .await
            .unwrap(),
        identity_key
    );
    assert_eq!(
        wallet.tip_payer_key(PAYER).await.unwrap(),
        payer_key(PAYER),
        "an ordinary account"
    );
    let empty_slot = shielded_identity_account_index(7).unwrap();
    assert_eq!(
        wallet
            .tip_payer_key(ShieldedTipSource::Account(empty_slot))
            .await
            .unwrap(),
        payer_key(ShieldedTipSource::Account(empty_slot)),
        "a slot that holds no identity"
    );
}

/// A tip whose recipient cannot be staged saves no record, so nothing is
/// broadcast: the record and the staged row are one write. The refusal is the
/// store's.
#[tokio::test]
async fn should_save_no_record_when_the_recipient_cannot_be_staged() {
    let (wallet, _seed, _id, coordinator) = tip_race_fixture("tip_stage_fails").await;
    let shielded = SubwalletId::new(wallet.wallet_id(), 0);
    let paid = recipient(2, keys_of(4, 0).default_address.to_raw_address_bytes());
    let path = coordinator.store().read().await.path().to_path_buf();
    rusqlite::Connection::open(&path)
        .expect("open the store file")
        .execute(
            "CREATE TRIGGER refuse_stage BEFORE INSERT ON shielded_tip_staged_recipients \
             BEGIN SELECT RAISE(ABORT, 'stage refused'); END",
            [],
        )
        .expect("refuse every stage");
    let record = transfer_record(1, vec![output_to(keys_of(4, 0).default_address, None)]);
    let transition = StateTransition::deserialize_from_bytes_trusted(&record.st_bytes).unwrap();

    let error = arm_tip_redrive_before_broadcast(
        coordinator.store(),
        shielded,
        record.activity_id,
        record.nullifiers.clone(),
        &transition,
        &tip_stage(PAYER, "a11ce", &paid),
    )
    .await
    .expect_err("refused");
    assert!(
        matches!(
            error.dispatched_source(),
            PlatformWalletError::ShieldedStoreError(_)
        ),
        "refused at the record's write: {error:?}"
    );
    let store = coordinator.store().read().await;
    assert_eq!(store.pending_redrives(shielded).unwrap(), vec![]);
    assert!(FileBackedShieldedStore::open_file_view(&path, 100)
        .unwrap()
        .pending_redrives(shielded)
        .unwrap()
        .is_empty());
    assert_eq!(staged_in_wallet(&store, &wallet, "a11ce"), vec![]);
}

/// [`staged_in`] for `wallet`'s own id.
fn staged_in_wallet(
    store: &FileBackedShieldedStore,
    wallet: &crate::wallet::platform_wallet::PlatformWallet,
    label: &str,
) -> Vec<([u8; 32], [u8; 43])> {
    store
        .staged_tip_recipients(wallet.wallet_id(), &payer_key(PAYER), label)
        .unwrap()
        .into_iter()
        .map(|(staged, _)| staged)
        .collect()
}

/// A tip whose earlier payment to the name may still execute is held back:
/// its record is on file, so a tip to the name is refused, with or without a
/// plan, though neither the current nor the confirmed address is the one it
/// pays. Once the record is proven unable to execute, the staged row goes
/// with it and holds nothing back.
#[tokio::test]
async fn should_hold_back_a_tip_while_a_payment_to_the_staged_recipient_is_unresolved() {
    let (wallet, seed, _id, coordinator) = tip_race_fixture("tip_staged_guard").await;
    let shielded = SubwalletId::new(wallet.wallet_id(), 0);
    save_tip_note(&coordinator, shielded, 5, BIG_NOTE).await;
    let confirmed = recipient(2, keys_of(3, 0).default_address.to_raw_address_bytes());
    let staged = recipient(2, keys_of(4, 0).default_address.to_raw_address_bytes());
    let current = recipient(2, keys_of(5, 0).default_address.to_raw_address_bytes());
    let payer_keys = wallet
        .shielded()
        .keys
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
                &payer_key(PAYER),
                "a11ce",
                &(confirmed.identity_id.to_buffer(), confirmed.address),
            )
            .expect("confirmed earlier");
        store
            .arm_tip_redrive(shielded, record, &tip_stage(PAYER, "a11ce", &staged))
            .expect("its payment, unresolved");
    }
    let plan = [0xEE; 32];
    for plan in [None, Some(&plan)] {
        let result = send_resolved_with(
            &wallet,
            &coordinator,
            &seed[..],
            PAYER,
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
            on_file(&coordinator, &wallet, PAYER, "a11ce").await,
            Some(confirmed.clone())
        );
        assert_eq!(
            staged_on_file(&coordinator, &wallet, PAYER, "a11ce").await,
            vec![(staged.clone(), true)]
        );
    }

    coordinator
        .store()
        .write()
        .await
        .clear_unexecuted_redrive(shielded, &activity_id)
        .expect("the payment cannot execute");
    let result = send_resolved_with(
        &wallet,
        &coordinator,
        &seed[..],
        PAYER,
        0,
        "a11ce",
        &current,
        1_000,
        Some(&plan),
    )
    .await;
    assert_plan_refused(&result);
    assert_eq!(
        on_file(&coordinator, &wallet, PAYER, "a11ce").await,
        Some(confirmed)
    );
    assert_eq!(
        staged_on_file(&coordinator, &wallet, PAYER, "a11ce").await,
        vec![]
    );
}

/// A review reads the name through the same read as a send: it compares with the confirmed
/// recipient, never the staged one, while the staged tip's record may still execute, and holds
/// the name meanwhile. Once the record executes, the staged recipient is the confirmed one.
#[tokio::test]
async fn should_review_against_the_confirmed_recipient_and_hold_on_the_staged_one() {
    let (wallet, _seed, _id, coordinator) = tip_race_fixture("tip_review_staged").await;
    let shielded = SubwalletId::new(wallet.wallet_id(), 0);
    let confirmed = recipient(2, keys_of(3, 0).default_address.to_raw_address_bytes());
    let staged = recipient(2, keys_of(4, 0).default_address.to_raw_address_bytes());
    let current = recipient(2, keys_of(5, 0).default_address.to_raw_address_bytes());
    let payer_keys = wallet
        .shielded()
        .keys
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
                &payer_key(PAYER),
                "a11ce",
                &(confirmed.identity_id.to_buffer(), confirmed.address),
            )
            .expect("confirmed earlier");
        store
            .arm_tip_redrive(shielded, record, &tip_stage(PAYER, "a11ce", &staged))
            .expect("its payment, unresolved");
    }

    let review = wallet
        .review_resolved_shielded_tip(&coordinator, PAYER, "a11ce", current.clone())
        .await
        .expect("review");
    assert_eq!(
        review.change,
        ShieldedTipRecipientChange::Changed {
            previous: confirmed.clone()
        }
    );
    assert!(review.unresolved, "a payment to the staged address holds");

    coordinator
        .store()
        .write()
        .await
        .clear_redrive(shielded, &activity_id)
        .expect("the payment executed");
    let review = wallet
        .review_resolved_shielded_tip(&coordinator, PAYER, "a11ce", current)
        .await
        .expect("review");
    assert_eq!(
        review.change,
        ShieldedTipRecipientChange::Changed { previous: staged }
    );
    assert!(!review.unresolved);
}

/// A staged row that does not read back blocks the name rather than reading as no payment: a
/// review and a send to it fail, and the send sends nothing.
#[tokio::test]
async fn should_fail_closed_on_a_staged_recipient_that_does_not_read() {
    let (wallet, seed, _id, coordinator) = tip_race_fixture("tip_staged_corrupt").await;
    let shielded = SubwalletId::new(wallet.wallet_id(), 0);
    save_tip_note(&coordinator, shielded, 5, BIG_NOTE).await;
    let paid = recipient(2, keys_of(4, 0).default_address.to_raw_address_bytes());
    {
        let mut store = coordinator.store().write().await;
        store
            .arm_tip_redrive(
                shielded,
                transfer_record(1, vec![output_to(keys_of(4, 0).default_address, None)]),
                &tip_stage(PAYER, "a11ce", &paid),
            )
            .expect("staged");
        // Only the staged row is under test: the record goes undecided.
        store.purge_subwallet(shielded).expect("purge the record");
    }
    let path = coordinator.store().read().await.path().to_path_buf();
    rusqlite::Connection::open(&path)
        .expect("open the store file")
        .execute(
            "UPDATE shielded_tip_staged_recipients SET address = x'0102'",
            [],
        )
        .expect("damage the row");

    let review = wallet
        .review_resolved_shielded_tip(&coordinator, PAYER, "a11ce", paid.clone())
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
        PAYER,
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
    assert_eq!(on_file(&coordinator, &wallet, PAYER, "a11ce").await, None);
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
        assert_eq!(on_file(&coordinator, &wallet, PAYER, label).await, None);
        assert_eq!(
            staged_on_file(&coordinator, &wallet, PAYER, label).await,
            vec![]
        );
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
        .sdk()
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
        assert_eq!(on_file(&coordinator, &wallet, PAYER, label).await, None);
        assert_eq!(
            staged_on_file(&coordinator, &wallet, PAYER, label).await,
            vec![]
        );
        assert_eq!(account_state(&coordinator, payer).await, before);
        outcomes.push((
            std::mem::discriminant(error.dispatched_source()),
            error.payment_delivery(),
        ));
    }
    assert_eq!(outcomes[0], outcomes[1]);
    assert_eq!(outcomes[0].1, PaymentDelivery::NotSent);
}
