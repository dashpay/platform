mod address_slots;
mod asset_lock_usage_tag;
mod batch_shielded;
mod in_form;
mod shield_kind15;
mod shielded;
#[cfg(feature = "state-transition-signing")]
mod sign;

use super::bundle::group_bundles;
use super::*;
use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use crate::identity::state_transition::AssetLockProved;
use crate::identity::KeyType;
use crate::prelude::AssetLockProof;
use crate::serialization::{PlatformSerializable, Signable};
use crate::state_transition::batch_transition::batched_transition::document_create_transition::{
    json_convertible_tests as create_fixtures, DocumentCreateTransition,
};
use crate::state_transition::batch_transition::batched_transition::document_delete_transition::json_convertible_tests as delete_fixtures;
use crate::state_transition::batch_transition::batched_transition::document_transition::DocumentTransition;
use crate::state_transition::batch_transition::batched_transition::token_transition::TokenTransition;
use crate::state_transition::batch_transition::batched_transition::BatchedTransition;
use crate::state_transition::batch_transition::{BatchTransition, BatchTransitionV0};
use crate::state_transition::errors::StateTransitionError;
use crate::state_transition::identity_create_transition::IdentityCreateTransition;
use crate::state_transition::identity_credit_transfer_transition::json_convertible_tests as transfers;
use crate::state_transition::identity_update_transition::IdentityUpdateTransition;
use crate::state_transition::public_key_in_creation::accessors::{
    IdentityPublicKeyInCreationV0Getters, IdentityPublicKeyInCreationV0Setters,
};
use crate::state_transition::serialization::tests::sized_contract;
use crate::state_transition::signable_content::tests::{
    contract_transitions_carrying, every_kind_and_generation,
};
use crate::state_transition::StateTransition;
use crate::util::hash::hash_single;
use crate::util::witness_signature::identity_entry_len;
use crate::ProtocolError;
use platform_value::Value;
use platform_version::version::{
    mocks::v8_test::{TEST_PLATFORM_V8, TEST_PROTOCOL_VERSION_8},
    FeatureVersionBounds, PlatformVersion, PLATFORM_VERSIONS,
};

fn transfer() -> StateTransition {
    transfers::fixture().into()
}

fn split(st: &StateTransition) -> RawStateTransition {
    RawStateTransition::split(
        st,
        None,
        PlatformVersion::get(TEST_PROTOCOL_VERSION_8).unwrap(),
    )
    .unwrap()
}

fn decoded(raw: &RawStateTransition) -> SplitStateTransitionV0 {
    let DecodedStateTransition::Split(SplitStateTransition::V0(decoded)) =
        raw.decode(None, &TEST_PLATFORM_V8).unwrap()
    else {
        panic!("expected split form")
    };
    decoded
}

fn raw_with_declarations(
    st: &StateTransition,
    declarations: &[u8],
    witness: Option<Vec<u8>>,
) -> RawStateTransition {
    let mut transaction = vec![0xff, 0x01];
    transaction.extend(hash_single(witness.as_deref().unwrap_or_default()));
    transaction.push(0x00);
    transaction.extend(st.signable_bytes().unwrap());
    transaction.extend(declarations);
    RawStateTransition {
        transaction,
        witness,
    }
}

#[track_caller]
fn assert_write_error<T>(result: Result<T, ProtocolError>) {
    assert!(matches!(
        result,
        Err(ProtocolError::PlatformSerializationError(_))
    ));
}

#[track_caller]
fn assert_size_error<T>(result: Result<T, ProtocolError>) {
    assert!(matches!(result, Err(ProtocolError::ConsensusError(err))
        if matches!(*err, ConsensusError::BasicError(BasicError::StateTransitionMaxSizeExceededError(_)))));
}

#[track_caller]
fn assert_inactive_error<T>(result: Result<T, ProtocolError>) {
    assert!(matches!(
        result,
        Err(ProtocolError::StateTransitionError(
            StateTransitionError::StateTransitionIsNotActiveError { .. }
        ))
    ));
}

fn assert_refused(st: &StateTransition, declarations: &[u8], witness: Option<Vec<u8>>) {
    let raw = raw_with_declarations(st, declarations, witness);
    assert!(raw.decode(None, &TEST_PLATFORM_V8).is_err());
}

fn is_shielded_token_fixture(item: &BatchedTransition) -> bool {
    matches!(
        item,
        BatchedTransition::Token(
            TokenTransition::Shield(_)
                | TokenTransition::Unshield(_)
                | TokenTransition::ShieldedTransfer(_)
                | TokenTransition::MintToPool(_)
                | TokenTransition::BurnFromPool(_)
                | TokenTransition::ClaimToPool(_)
                | TokenTransition::DirectPurchaseToPool(_)
        )
    )
}

#[test]
fn should_join_every_eligible_kind_and_generation_with_or_without_its_sidecar() {
    let mut covered = 0;
    for (label, mut st) in every_kind_and_generation() {
        let wire_kind = st.signable_bytes().unwrap()[0];
        if !matches!(wire_kind, 0..=9 | 23..=25) {
            continue;
        }
        match &mut st {
            StateTransition::Batch(BatchTransition::V0(b)) => b
                .transitions
                .push(DocumentTransition::Delete(delete_fixtures::fixture())),
            StateTransition::Batch(BatchTransition::V1(b)) => {
                b.transitions
                    .retain(|item| !is_shielded_token_fixture(item));
                assert_eq!(b.transitions.len(), 19);
            }
            _ => {}
        }
        let keys = match &mut st {
            StateTransition::IdentityCreate(IdentityCreateTransition::V0(c)) => {
                Some(&mut c.public_keys)
            }
            StateTransition::IdentityUpdate(IdentityUpdateTransition::V0(u)) => {
                Some(&mut u.add_public_keys)
            }
            _ => None,
        };
        if let Some(keys) = keys {
            let mut hashed = keys[0].clone();
            hashed.set_type(KeyType::ECDSA_HASH160);
            hashed.set_id(9);
            hashed.set_data(vec![3; 20].into());
            hashed.set_signature(Default::default());
            keys.insert(1, hashed);
        }
        if st.signature_public_key_id().is_some() {
            st.set_signature_public_key_id(0x01020304);
        }
        let mut raw = split(&st);
        assert_eq!(raw.form(), StateTransitionForm::Split);
        let full = decoded(&raw);
        assert!(full.witness_present);
        assert_eq!(full.transaction_len(), raw.transaction.len());
        assert_eq!(full.transition, st, "{label}");
        let signed = split_signed_part(&st, &TEST_PLATFORM_V8).unwrap();
        assert_eq!(
            signed,
            [&raw.transaction[..2], &raw.transaction[34..]].concat()
        );
        assert_eq!(full.signed_part, signed);
        if !st.public_keys_in_creation().is_empty() {
            assert_eq!(
                full.slots[1..],
                [
                    SlotDeclaration::ProofOfPossession { key_index: 0 },
                    SlotDeclaration::ProofOfPossession { key_index: 2 }
                ]
            );
        }
        let id = raw.id();
        raw.witness = None;
        let pruned = decoded(&raw);
        assert_eq!(raw.id(), id);
        assert!(!pruned.witness_present);
        assert_eq!(pruned.transaction_len(), raw.transaction.len());
        assert_eq!(pruned.slots, full.slots);
        assert_eq!(pruned.signed_part, signed);
        assert_eq!(
            split_signed_part(&pruned.transition, &TEST_PLATFORM_V8).unwrap(),
            signed
        );
        assert!(pruned.transition.signature().unwrap().is_empty());
        assert_eq!(
            pruned.transition.signature_public_key_id(),
            st.signature_public_key_id()
        );
        assert_eq!(pruned.transition.owner_id(), st.owner_id(), "{label}");
        assert!(pruned
            .transition
            .public_keys_in_creation()
            .iter()
            .all(|k| k.signature().is_empty()));
        covered += 1;
    }
    assert_eq!(covered, 16);
}

#[test]
fn should_refuse_malformed_envelopes_even_for_valid_content() {
    let raw = split(&transfer());
    for length in 1..=35 {
        let mut short = raw.clone();
        short.transaction.truncate(length);
        assert!(short.decode(None, &TEST_PLATFORM_V8).is_err(), "{length}");
    }
    for index in [1, 2, 34] {
        let mut changed = raw.clone();
        changed.transaction[index] ^= 1;
        assert!(changed.decode(None, &TEST_PLATFORM_V8).is_err(), "{index}");
    }
    let mut empty = raw;
    empty.transaction[2..34].copy_from_slice(&hash_single([]));
    empty.witness = Some(vec![]);
    assert!(empty.decode(None, &TEST_PLATFORM_V8).is_err());
}

#[test]
fn should_preserve_legacy_bytes_and_refuse_an_attached_witness() {
    let st = transfer();
    let mut raw = RawStateTransition {
        transaction: st.serialize_to_bytes().unwrap(),
        witness: None,
    };
    assert_eq!(raw.form(), StateTransitionForm::Legacy);
    let mut version = TEST_PLATFORM_V8;
    version.system_limits.max_state_transition_size = raw.transaction.len() as u64 - 1;
    assert_size_error(raw.decode(None, &version));
    let mut padded = raw.clone();
    padded.transaction.push(0);
    assert!(padded.decode(None, &TEST_PLATFORM_V8).is_err());
    assert_eq!(raw.id(), st.transaction_id().unwrap());
    for witness in [None, Some(vec![])] {
        raw.witness = witness;
        assert!(
            matches!(raw.decode(None, &TEST_PLATFORM_V8), Ok(DecodedStateTransition::Legacy(decoded)) if decoded == st)
        );
    }
    raw.witness = Some(vec![1]);
    assert!(raw.decode(None, &TEST_PLATFORM_V8).is_err());
}

#[test]
fn should_allow_trailing_legacy_bytes_only_with_the_permissive_decoder() {
    let st = transfer();
    let mut raw = RawStateTransition {
        transaction: st.serialize_to_bytes().unwrap(),
        witness: None,
    };
    let pv13 = PlatformVersion::get(13).unwrap();
    let pv14 = PlatformVersion::get(14).unwrap();
    assert!(raw.decode(None, pv14).is_ok());
    raw.transaction.push(0);
    assert!(matches!(
        raw.decode(None, pv13),
        Ok(DecodedStateTransition::Legacy(decoded)) if decoded == st
    ));
    assert!(raw.decode(None, pv14).is_err());

    let mut version = TEST_PLATFORM_V8;
    version
        .drive_abci
        .methods
        .state_transition_processing
        .decode_raw_state_transitions = 0;
    let mut padded = split(&st);
    padded.transaction.push(0);
    assert!(padded.decode(None, &version).is_err());
}

#[test]
fn should_refuse_unknown_legacy_decoders_even_for_exact_bytes() {
    let raw = RawStateTransition {
        transaction: transfer().serialize_to_bytes().unwrap(),
        witness: None,
    };
    let mut version = TEST_PLATFORM_V8;
    version
        .drive_abci
        .methods
        .state_transition_processing
        .decode_raw_state_transitions = 3;
    assert!(matches!(
        raw.decode(None, &version),
        Err(ProtocolError::UnknownVersionMismatch { received: 3, .. })
    ));
}

#[test]
fn should_refuse_reserved_slot_kinds_and_noncanonical_declarations_without_a_witness() {
    let st = transfer();
    for kind in 1..=255 {
        assert_refused(&st, &[1, kind, 3], None);
    }
    for declarations in [
        &[0][..],
        &[2, 0, 3],
        &[1, 0],
        &[1, 0, 3, 0],
        &[251, 0, 1, 0, 3],
        &[1, 0, 251, 0, 3],
        &[1, 0, 253, 0, 0, 0, 1, 0, 0, 0, 0],
    ] {
        assert_refused(&st, declarations, None);
    }
}

#[test]
fn should_distinguish_an_empty_key_list_from_a_missing_key_field() {
    let update = StateTransition::IdentityUpdate(IdentityUpdateTransition::V0(Default::default()));
    assert!(matches!(update.public_keys_in_creation_field(), Some([])));
    assert_eq!(transfer().public_keys_in_creation_field(), None);
}

#[test]
fn should_require_proofs_in_content_order_only_for_keys_that_need_them() {
    let (_, mut st) = every_kind_and_generation()
        .into_iter()
        .find(|(label, _)| *label == "IdentityCreate V0")
        .unwrap();
    for declarations in [&[2, 1, 2][..], &[3, 2, 1, 2], &[4, 1, 2, 2, 2]] {
        assert_refused(&st, declarations, None);
    }
    let StateTransition::IdentityCreate(IdentityCreateTransition::V0(create)) = &mut st else {
        panic!("expected identity create")
    };
    create.public_keys[1].set_type(KeyType::ML_DSA_65_HASH256);
    assert!(RawStateTransition::split(&st, None, &TEST_PLATFORM_V8).is_err());
    assert_refused(&st, &[3, 1, 2, 2], None);
    let mut hashed_composite = st.clone();
    let StateTransition::IdentityCreate(IdentityCreateTransition::V0(create)) =
        &mut hashed_composite
    else {
        panic!("expected identity create")
    };
    create.public_keys[1].set_type(KeyType::ML_DSA_65_ECDSA_P384_HASH256);
    assert!(RawStateTransition::split(&hashed_composite, None, &TEST_PLATFORM_V8).is_err());
    assert_refused(&hashed_composite, &[3, 1, 2, 2], None);
    let asset_lock = [vec![65], vec![1; 65]].concat();
    let wrong_proof = [vec![96], vec![0; 96]].concat();
    assert_refused(&st, &[2, 1, 2], Some([asset_lock, wrong_proof].concat()));
}

#[test]
fn should_refuse_noncanonical_truncated_or_surplus_witness_bytes_even_when_committed() {
    let st = transfer();
    let witness = split(&st).witness.unwrap();
    let mut surplus = witness.clone();
    surplus.push(0);
    let mut noncanonical = vec![251, 0, 65];
    noncanonical.extend_from_slice(&witness[1..]);
    for bytes in [
        witness[..65].to_vec(),
        vec![0],
        vec![255],
        surplus,
        noncanonical,
    ] {
        assert_refused(&st, &[1, 0, 3], Some(bytes));
    }
}

#[test]
fn should_use_the_identity_key_type_when_available() {
    let mut st = transfer();
    for ty in KeyType::all_key_types() {
        if let Some(size) = identity_entry_len(ty) {
            st.set_signature(vec![5; size].into());
            let raw = RawStateTransition::split(&st, Some(ty), &TEST_PLATFORM_V8).unwrap();
            assert!(raw.decode(Some(ty), &TEST_PLATFORM_V8).is_ok());
            assert!(raw.decode(None, &TEST_PLATFORM_V8).is_ok());
            assert!(raw
                .decode(Some(KeyType::ML_KEM_768), &TEST_PLATFORM_V8)
                .is_err());
            st.set_signature(vec![5; size - 1].into());
            assert_write_error(RawStateTransition::split(&st, Some(ty), &TEST_PLATFORM_V8));
        }
    }
}

#[test]
fn should_apply_the_contract_limit_to_legacy_and_split_transactions() {
    let version = PlatformVersion::latest();
    let limit = version.system_limits.max_contract_state_transition_size as usize;
    for (index, (label, st)) in contract_transitions_carrying(sized_contract(100_000))
        .into_iter()
        .enumerate()
    {
        let legacy = RawStateTransition {
            transaction: st.serialize_to_bytes().unwrap(),
            witness: None,
        };
        assert!(
            matches!(legacy.decode(None, version), Ok(DecodedStateTransition::Legacy(decoded)) if decoded == st)
        );
        let raw = split(&st);
        let full = decoded(&raw);
        assert_eq!(full.transition, st, "{label}");
        assert_eq!(
            full.signed_part,
            split_signed_part(&st, &TEST_PLATFORM_V8).unwrap()
        );

        // Vary only the payload length to exercise the wire budget independently
        // of the separate validation limit on the inner contract.
        let overhead = raw.transaction.len() + raw.witness.as_ref().unwrap().len() - 100_000;
        let at_size = |size| {
            contract_transitions_carrying(sized_contract(size - overhead))
                .into_iter()
                .nth(index)
                .unwrap()
                .1
        };
        let at_limit = split(&at_size(limit));
        assert_eq!(
            at_limit.transaction.len() + at_limit.witness.as_ref().unwrap().len(),
            limit
        );
        at_limit.decode(None, &TEST_PLATFORM_V8).unwrap();
        let witness = at_limit.witness.as_deref().unwrap();
        validate_broadcast_size(&at_limit.transaction, witness, version).unwrap();
        let mut oversized = witness.to_vec();
        oversized.push(0);
        assert!(validate_broadcast_size(&at_limit.transaction, &oversized, version).is_err());

        let too_large = at_size(limit + 1);
        assert_size_error(RawStateTransition::split(
            &too_large,
            None,
            &TEST_PLATFORM_V8,
        ));
        let mut permissive = TEST_PLATFORM_V8;
        permissive.system_limits.max_contract_state_transition_size += 1;
        let mut pair = RawStateTransition::split(&too_large, None, &permissive).unwrap();
        assert!(pair.decode(None, &TEST_PLATFORM_V8).is_err());
        pair.witness = None;
        pair.decode(None, &TEST_PLATFORM_V8).unwrap();
        let mut bounded = TEST_PLATFORM_V8;
        bounded.system_limits.max_contract_state_transition_size =
            pair.transaction.len() as u64 - 1;
        assert_size_error(split_signed_part(&too_large, &bounded));
        assert!(pair.decode(None, &bounded).is_err());
    }
}

#[test]
fn should_refuse_a_split_batch_above_the_general_limit() {
    let mut permissive = TEST_PLATFORM_V8;
    permissive.system_limits.max_state_transition_size =
        permissive.system_limits.max_contract_state_transition_size;
    let DocumentCreateTransition::V0(mut create) = create_fixtures::fixture();
    create
        .data
        .insert("payload".into(), Value::Bytes(vec![0; 70_000]));
    let st = StateTransition::Batch(BatchTransition::V0(BatchTransitionV0 {
        transitions: vec![DocumentTransition::Create(DocumentCreateTransition::V0(
            create,
        ))],
        signature: vec![0xab; 65].into(),
        ..Default::default()
    }));
    let raw = RawStateTransition::split(&st, None, &permissive).unwrap();
    raw.decode(None, &permissive).unwrap();
    assert!(raw.decode(None, &TEST_PLATFORM_V8).is_err());
    assert_size_error(RawStateTransition::split(&st, None, &TEST_PLATFORM_V8));
    assert_size_error(split_signed_part(&st, &TEST_PLATFORM_V8));
}

#[test]
fn should_enforce_both_size_limits_at_the_byte_boundary() {
    let st = transfer();
    let raw = split(&st);
    let size = raw.witness.as_ref().unwrap().len() as u64;
    let mut version = TEST_PLATFORM_V8;
    version.system_limits.max_state_transition_size = raw.transaction.len() as u64 + size;
    version.system_limits.max_witness_size = Some(size);
    assert!(raw.decode(None, &version).is_ok());
    assert!(RawStateTransition::split(&st, None, &version).is_ok());
    version.system_limits.max_witness_size = Some(size - 1);
    assert_size_error(raw.decode(None, &version));
    assert_size_error(RawStateTransition::split(&st, None, &version));
    version.system_limits.max_witness_size = None;
    version.system_limits.max_state_transition_size -= 1;
    assert!(raw.decode(None, &version).is_err());
    assert_size_error(RawStateTransition::split(&st, None, &version));
    let mut pruned = raw;
    pruned.witness = None;
    assert!(pruned.decode(None, &version).is_ok());
    version.system_limits.max_state_transition_size = pruned.transaction.len() as u64 - 1;
    assert!(pruned.decode(None, &version).is_err());
    assert_size_error(split_signed_part(&st, &version));
}

#[test]
fn should_read_v0_but_never_write_it_in_place_of_an_unsupported_default() {
    let st = transfer();
    let raw = split(&st);
    for (min_version, max_version, default_current_version) in [(0, 1, 1), (1, 1, 0), (0, 256, 256)]
    {
        let mut version = TEST_PLATFORM_V8;
        let serialization = &mut version.dpp.state_transition_serialization_versions;
        serialization.split_form = Some(FeatureVersionBounds {
            min_version,
            max_version,
            default_current_version,
        });
        if min_version == 0 {
            assert!(raw.decode(None, &version).is_ok());
        } else {
            assert!(matches!(
                raw.decode(None, &version),
                Err(ProtocolError::ConsensusError(err))
                    if matches!(*err, ConsensusError::BasicError(BasicError::UnsupportedFeatureError(_)))
            ));
        }
        for error in [
            split_signed_part(&st, &version).unwrap_err(),
            RawStateTransition::split(&st, None, &version).unwrap_err(),
        ] {
            if min_version == 0 {
                assert!(matches!(
                    error,
                    ProtocolError::PlatformSerializationError(_)
                ));
            } else {
                assert!(matches!(
                    error,
                    ProtocolError::UnsupportedVersionMismatch { .. }
                ));
            }
        }
    }
}

#[test]
fn should_admit_the_split_form_starting_at_protocol_version_16() {
    let st = transfer();
    let raw = split(&st);
    for version in PLATFORM_VERSIONS {
        assert!(version.system_limits.max_witness_size.is_none());
        if version.protocol_version < 16 {
            assert!(RawStateTransition::split(&st, None, version).is_err());
            assert!(raw.decode(None, version).is_err());
        } else {
            assert_eq!(RawStateTransition::split(&st, None, version).unwrap(), raw);
            assert!(matches!(
                raw.decode(None, version).unwrap(),
                DecodedStateTransition::Split(_)
            ));
        }
    }
}

#[test]
fn should_commit_the_id_to_every_signature_byte_and_the_signed_part_to_the_key_id() {
    let mut st = transfer();
    let raw = split(&st);
    let signed = decoded(&raw).signed_part;
    let original = st.signature().unwrap().as_slice().to_vec();
    for index in 0..original.len() {
        let mut changed = original.clone();
        changed[index] ^= 1;
        st.set_signature(changed.into());
        let changed = split(&st);
        assert_ne!(raw.id(), changed.id());
        assert_eq!(decoded(&changed).signed_part, signed);
    }
    st.set_signature_public_key_id(251);
    assert_ne!(split_signed_part(&st, &TEST_PLATFORM_V8).unwrap(), signed);
}

#[test]
fn should_append_the_canonical_big_endian_slot_index() {
    let mut messages = codec::SlotMessageBuffer::new(&[0xff, 1]);
    let base = messages.for_slot(0).unwrap().as_ptr();
    for (index, suffix) in [
        (0, "00"),
        (250, "fa"),
        (251, "fb00fb"),
        (65535, "fbffff"),
        (65536, "fc00010000"),
        (1, "01"),
    ] {
        let message = messages.for_slot(index).unwrap();
        assert_eq!(message.as_ptr(), base);
        assert_eq!(message, slot_message(&[0xff, 1], index).unwrap());
        assert_eq!(hex::encode(message), format!("ff01{suffix}"));
    }
}

/// Signed wire vectors pin the framing and all ordinary signatures. The shielded client
/// also reconstructs the Orchard bundles and verifies their proofs and signatures.
/// A vector with shielded bundles also pins each declared proof hash and the sighash of each
/// bundle slot, the digest its bundle signatures sign: the split sighash of the slot, or the
/// group sighash for the bundle of a group action.
#[test]
fn should_reproduce_the_reference_pair_and_signed_bytes_for_each_slot_kind() {
    #[derive(serde::Deserialize)]
    struct Vector {
        name: String,
        identity_key: Option<String>,
        legacy: String,
        transaction: String,
        witness: String,
        signed_part: String,
        #[serde(default)]
        slot_messages: Vec<String>,
        witness_hash: String,
        transition_id: String,
        #[serde(default)]
        proof_hashes: Vec<String>,
        #[serde(default)]
        split_sighashes: Vec<String>,
        #[serde(default)]
        group_sighashes: Vec<String>,
    }
    let vectors: Vec<Vector> = serde_json::from_str(include_str!("vectors.json")).unwrap();
    let mut bundle_slots = Vec::new();
    for v in vectors {
        let legacy = hex::decode(v.legacy).unwrap();
        let st = StateTransition::deserialize_from_bytes_untrusted_exact_in_version(
            &legacy,
            &TEST_PLATFORM_V8,
        )
        .unwrap();
        let raw = split(&st);
        assert_eq!(hex::encode(&raw.transaction), v.transaction, "{}", v.name);
        let witness = raw.witness.as_deref().unwrap();
        assert_eq!(hex::encode(witness), v.witness);
        assert_eq!(hex::encode(hash_single(witness)), v.witness_hash);
        assert_eq!(hex::encode(raw.id()), v.transition_id);
        assert_eq!(
            hex::encode(split_signed_part(&st, &TEST_PLATFORM_V8).unwrap()),
            v.signed_part
        );
        let decoded = decoded(&raw);
        assert_eq!(decoded.transition, st);
        let messages: Vec<_> = decoded
            .slots
            .iter()
            .enumerate()
            .filter(|(_, slot)| !matches!(slot, SlotDeclaration::ShieldedBundle { .. }))
            .map(|(index, _)| hex::encode(slot_message(&decoded.signed_part, index).unwrap()))
            .collect();
        assert_eq!(messages, v.slot_messages, "{}", v.name);
        if st.signature_public_key_id().is_some() {
            verify_identity_key_entry(
                &decoded.signed_part,
                KeyType::ECDSA_SECP256K1,
                &hex::decode(v.identity_key.unwrap()).unwrap(),
                st.signature().unwrap().as_slice(),
            )
            .unwrap();
        }
        if let StateTransition::IdentityCreate(create) = &st {
            let AssetLockProof::Instant(proof) = create.asset_lock_proof() else {
                panic!("expected an instant asset lock")
            };
            let script = &proof.output().unwrap().script_pubkey;
            verify_asset_lock_key_entry(
                &decoded.signed_part,
                script
                    .p2pkh_public_key_hash_bytes()
                    .unwrap()
                    .try_into()
                    .unwrap(),
                st.signature().unwrap().as_slice(),
            )
            .unwrap();
            for (index, key) in st.public_keys_in_creation().iter().enumerate() {
                verify_proof_of_possession_entry(
                    &decoded.signed_part,
                    index + 1,
                    key.key_type(),
                    key.data().as_slice(),
                    key.signature().as_slice(),
                )
                .unwrap();
            }
        }
        let proof_hashes: Vec<String> = decoded
            .slots
            .iter()
            .filter_map(|slot| match slot {
                SlotDeclaration::ShieldedBundle { proof_hash, .. } => Some(hex::encode(proof_hash)),
                _ => None,
            })
            .collect();
        assert_eq!(proof_hashes, v.proof_hashes, "{}", v.name);
        let sighashes: Vec<String> = decoded
            .bundle_sighashes()
            .unwrap()
            .iter()
            .map(hex::encode)
            .collect();
        let mut split = v.split_sighashes.into_iter();
        let mut group = v.group_sighashes.into_iter();
        let expected: Vec<_> = group_bundles(&st)
            .unwrap()
            .into_iter()
            .map(|bundle| match bundle {
                Some(_) => group.next().expect("expected a group sighash"),
                None => split.next().expect("expected a split sighash"),
            })
            .collect();
        assert!(split.next().is_none() && group.next().is_none());
        assert_eq!(sighashes, expected, "{}", v.name);
        assert_eq!(
            split_bundle_sighashes(&st, &TEST_PLATFORM_V8)
                .unwrap()
                .iter()
                .map(hex::encode)
                .collect::<Vec<_>>(),
            expected
        );
        bundle_slots.push(sighashes.len());
    }
    // Two vectors without a shielded bundle, one with one bundle, one with two, and a batch
    // whose one bundle is a group action's, signed over the group sighash.
    assert_eq!(bundle_slots, [0, 0, 1, 2, 1]);
}

#[test]
fn should_reject_an_inconsistent_identity_id_before_splitting() {
    let (_, mut st) = every_kind_and_generation()
        .into_iter()
        .find(|(label, _)| *label == "IdentityCreate V0")
        .unwrap();
    let StateTransition::IdentityCreate(IdentityCreateTransition::V0(create)) = &mut st else {
        panic!("expected identity create")
    };
    create.identity_id = Default::default();
    assert_write_error(split_signed_part(&st, &TEST_PLATFORM_V8));
    assert_write_error(RawStateTransition::split(&st, None, &TEST_PLATFORM_V8));
}

#[test]
fn should_check_the_active_generation_of_split_content() {
    let (_, st) = every_kind_and_generation()
        .into_iter()
        .find(|(label, _)| *label == "DataContractCreate V1")
        .unwrap();
    let raw = split(&st);
    let mut version = TEST_PLATFORM_V8;
    version.protocol_version = 13;
    assert!(raw.decode(None, &version).is_err());
    assert_inactive_error(split_signed_part(&st, &version));
}

#[test]
fn should_refuse_a_short_asset_lock_signature_or_a_missing_proof() {
    let (_, st) = every_kind_and_generation()
        .into_iter()
        .find(|(label, _)| *label == "IdentityCreate V0")
        .unwrap();
    let raw = split(&st);
    let witness = raw.witness.unwrap();
    let declarations = &[3, 1, 2, 2];
    let mut short_asset_lock = witness.clone();
    short_asset_lock[0] -= 1;
    short_asset_lock.remove(1);
    assert_refused(&st, declarations, Some(short_asset_lock));
    assert_refused(&st, declarations, Some(witness[..66].to_vec()));
    let swapped = [&witness[..66], &witness[132..], &witness[66..132]].concat();
    assert_refused(&st, declarations, Some(swapped));
}

#[test]
fn should_apply_the_decode_depth_bound_before_signing_or_splitting() {
    let mut version = TEST_PLATFORM_V8;
    version.system_limits.max_document_value_depth = Some(4);
    let mut permissive = version.clone();
    permissive.system_limits.max_document_value_depth = Some(5);

    for depth in [4, 5] {
        let nested = (0..depth).fold(Value::Null, |value, _| Value::Array(vec![value]));
        let DocumentCreateTransition::V0(mut create) = create_fixtures::fixture();
        create.data.insert("nested".into(), nested);
        let st = StateTransition::Batch(BatchTransition::V0(BatchTransitionV0 {
            transitions: vec![DocumentTransition::Create(DocumentCreateTransition::V0(
                create,
            ))],
            signature: vec![0xab; 65].into(),
            ..Default::default()
        }));
        let raw = RawStateTransition::split(&st, None, &permissive).unwrap();
        let decoded = raw.decode(None, &version);
        let signed_part = split_signed_part(&st, &version);
        let split = RawStateTransition::split(&st, None, &version);
        if depth == 4 {
            assert!(decoded.is_ok());
            assert!(signed_part.is_ok());
            assert_eq!(split.unwrap(), raw);
        } else {
            let ProtocolError::PlatformDeserializationError(error) = decoded.unwrap_err() else {
                panic!("expected a decoding error");
            };
            assert!(error.contains("value nesting depth 5 exceeds maximum 4"));
            for failure in [signed_part.unwrap_err(), split.unwrap_err()] {
                assert!(
                    matches!(failure, ProtocolError::PlatformSerializationError(message) if message == error)
                );
            }
        }
    }
}
