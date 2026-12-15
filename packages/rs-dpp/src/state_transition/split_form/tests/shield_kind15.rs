use super::address_slots::{addresses, field, populate, vector};
use super::shielded::{change_witness, expected_content, proof};
use super::*;
use crate::address_funds::{AddressWitness, P2pqshKeyWitness};
use crate::shielded::split_bundle_sighash;
use crate::state_transition::shield_transition::{
    json_convertible_tests as shield, ShieldTransition,
};

fn fixture() -> StateTransition {
    let mut st = shield::fixture();
    populate(&mut st, addresses());
    let ShieldTransition::V0(inner) = &mut st;
    inner.proof = proof(1, 0x88);
    st.into()
}

#[test]
fn should_encode_address_entries_before_the_shielded_bundle() {
    let st = fixture();
    let raw = split(&st);
    let content = expected_content(&st);
    assert_eq!(&content[..2], &[15, 0]);
    assert_eq!(st.split_content_bytes().unwrap(), content);
    let (mut declarations, mut witness) = vector(None);
    declarations[0] = 7;
    declarations.push(9);
    declarations.extend(hash_single(proof(1, 0x88)));
    field(&mut witness, 4992, 0x88);
    field(&mut witness, 64, 0x66);
    field(&mut witness, 64, 0x99);
    let mut transaction = vec![0xff, 1];
    transaction.extend(hash_single(&witness));
    transaction.push(0);
    transaction.extend(content);
    transaction.extend(declarations);
    assert_eq!(raw.transaction, transaction);
    assert_eq!(raw.witness, Some(witness));
    let full = decoded(&raw);
    assert!(full.witness_present);
    assert_eq!(full.transition, st);
    assert_eq!(
        full.slots.last(),
        Some(&SlotDeclaration::ShieldedBundle {
            bundle_index: 0,
            proof_hash: hash_single(proof(1, 0x88)),
        })
    );
    let signed = split_signed_part(&st, &TEST_PLATFORM_V8).unwrap();
    assert_eq!(signed, full.signed_part);
    assert_eq!(signed, [&transaction[..2], &transaction[34..]].concat());
    let digest = split_bundle_sighash(&signed, 0);
    assert_eq!(
        split_bundle_sighashes(&st, &TEST_PLATFORM_V8).unwrap(),
        [digest]
    );
    assert_eq!(full.bundle_sighashes().unwrap(), [digest]);

    // Independent SHA-256 vectors for the legacy preimage, transaction and bundle zero.
    assert_eq!(
        hex::encode(hash_single(st.signable_bytes().unwrap())),
        "546557c7049419c8f936b4479d9a68df5971ad0a256237aa3c971b0800bf2006"
    );
    assert_eq!(
        hex::encode(raw.id()),
        "19c9f3fd81497b11335174184f3a585a57690ade93b09dc3926e06d4b59a44cb"
    );
    assert_eq!(
        hex::encode(digest),
        "a865d9cf6e7540fa6320b150d269d1fdb2e04aa4a0997ae4bdfc7f80b88b6167"
    );
}

#[test]
fn should_retain_signed_fields_and_bundle_sighash_when_pruned() {
    let mut st = fixture();
    let StateTransition::Shield(ShieldTransition::V0(inner)) = &mut st else {
        panic!()
    };
    // Move the ML signer to the second position of its type. Pruning loses the position.
    let AddressWitness::P2pqsh { keys, .. } = &mut inner.input_witnesses[5] else {
        panic!()
    };
    keys.swap(1, 3);
    let mut raw = split(&st);
    let full = decoded(&raw);
    assert_eq!(full.transition, st);
    raw.witness = None;
    let pruned = decoded(&raw);
    assert!(!pruned.witness_present);
    assert_eq!(pruned.signed_part, full.signed_part);
    assert_eq!(pruned.slots, full.slots);
    assert_eq!(
        pruned.bundle_sighashes().unwrap(),
        [split_bundle_sighash(&full.signed_part, 0)]
    );
    assert_eq!(
        pruned.transition.split_content_bytes().unwrap(),
        expected_content(&st)
    );
    let StateTransition::Shield(ShieldTransition::V0(inner)) = pruned.transition else {
        panic!()
    };
    assert!(inner.proof.is_empty());
    assert_eq!(inner.binding_signature, [0; 64]);
    assert_eq!(inner.actions[0].spend_auth_sig, [0; 64]);
    assert!(matches!(
        &inner.input_witnesses[4],
        AddressWitness::P2pqkh { public_key, signature, store_public_key: true, .. }
            if public_key.as_slice() == [0x71; 2001] && signature.is_empty()
    ));
    let AddressWitness::P2pqsh { keys, threshold } = &inner.input_witnesses[5] else {
        panic!()
    };
    assert_eq!(*threshold, 2);
    assert_eq!(
        keys.iter().map(P2pqshKeyWitness::signs).collect::<Vec<_>>(),
        [true, true, false, false]
    );
    for key in keys {
        match key {
            P2pqshKeyWitness::Signature {
                public_key,
                signature,
                ..
            } => {
                assert!(public_key.is_empty() && signature.is_empty());
            }
            P2pqshKeyWitness::Hash { key_hash, .. } => assert_eq!(key_hash.as_slice(), [0; 32]),
        }
    }
}

#[test]
fn should_budget_addresses_and_bundle_together_before_signing() {
    let st = fixture();
    let raw = split(&st);
    let witness_len = raw.witness.unwrap().len() as u64;
    let total = raw.transaction.len() as u64 + witness_len;
    let mut version = TEST_PLATFORM_V8;
    version.system_limits.max_state_transition_size = total;
    version.system_limits.max_witness_size = Some(witness_len);
    assert!(split_signed_part(&st, &version).is_ok());
    version.system_limits.max_witness_size = Some(witness_len - 1);
    assert_size_error(split_signed_part(&st, &version));
    version.system_limits.max_witness_size = Some(witness_len);
    version.system_limits.max_state_transition_size = total - 1;
    assert_size_error(split_signed_part(&st, &version));
}

#[test]
fn should_refuse_misordered_slots_and_a_replaced_proof() {
    let st = fixture();
    let mut raw = split(&st);
    let (_, entries) = vector(None);
    let changed = change_witness(&raw, |bytes| bytes[entries.len() + 3] ^= 1);
    assert!(matches!(
        changed.decode(None, &TEST_PLATFORM_V8),
        Err(ProtocolError::PlatformDeserializationError(_))
    ));
    let first_slot = 35 + expected_content(&st).len() + 1;
    raw.transaction[first_slot..].rotate_right(33);
    assert!(raw.decode(None, &TEST_PLATFORM_V8).is_err());
    raw.witness = None;
    assert!(raw.decode(None, &TEST_PLATFORM_V8).is_err());
}
