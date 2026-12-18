use super::*;
use crate::shielded::SerializedAction;
use crate::state_transition::identity_create_from_shielded_pool_transition::{
    derive_identity_id_from_actions, IdentityCreateFromShieldedPoolTransition,
};
use crate::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;
use crate::state_transition::shielded_transfer_transition::{
    v0::ShieldedTransferTransitionV0, ShieldedTransferTransition,
};
use crate::state_transition::split_form::bundle::{bundles, bundles_mut};
use crate::state_transition::token_purchase_from_shielded_pool_transition::TokenPurchaseFromShieldedPoolTransition;
use crate::state_transition::token_shielded_transfer_with_shielded_fee_transition::TokenShieldedTransferWithShieldedFeeTransition;
use crate::state_transition::token_unshield_with_shielded_fee_transition::TokenUnshieldWithShieldedFeeTransition;
use crate::state_transition::{
    decode_state_transition_content_untrusted_in_version, StateTransitionSplitContent,
};
use platform_version::version::v16::PLATFORM_V16;

pub(super) fn proof(n: usize, fill: u8) -> Vec<u8> {
    vec![fill; 2720 + 2272 * n]
}

fn transfer_with_actions(n: usize) -> StateTransition {
    ShieldedTransferTransition::V0(ShieldedTransferTransitionV0 {
        actions: (0..n)
            .map(|i| SerializedAction {
                nullifier: [i as u8; 32],
                rk: [i as u8 + 1; 32],
                cmx: [3; 32],
                encrypted_note: vec![4; 216],
                cv_net: [5; 32],
                spend_auth_sig: [i as u8 + 6; 64],
            })
            .collect(),
        value_balance: 42,
        anchor: [8; 32],
        proof: proof(n, 9),
        binding_signature: [10; 64],
    })
    .into()
}

pub(super) fn change_witness(
    raw: &RawStateTransition,
    change: impl FnOnce(&mut Vec<u8>),
) -> RawStateTransition {
    let mut raw = raw.clone();
    let witness = raw.witness.as_mut().unwrap();
    change(witness);
    raw.transaction[2..34].copy_from_slice(&hash_single(witness));
    raw
}

// Remove exactly the omitted fields from the legacy signable bytes, independently
// of the split projection. The fixtures use distinct byte runs for each such field.
pub(super) fn omit(bytes: &mut Vec<u8>, field: &[u8]) {
    let start = bytes.windows(field.len()).position(|v| v == field).unwrap();
    bytes.drain(start..start + field.len());
}

pub(super) fn expected_content(st: &StateTransition) -> Vec<u8> {
    let mut expected = st.signable_bytes().unwrap();
    for bundle in bundles(st) {
        for action in bundle.actions {
            omit(&mut expected, &action.spend_auth_sig);
        }
        let mut prefixed = vec![251];
        prefixed.extend_from_slice(&(bundle.proof.len() as u16).to_be_bytes());
        prefixed.extend_from_slice(bundle.proof);
        omit(&mut expected, &prefixed);
        omit(&mut expected, bundle.binding_signature);
    }
    expected
}

#[test]
fn should_join_every_standalone_shielded_kind_and_retain_its_content_when_pruned() {
    let mut seen = Vec::new();
    for (label, mut st) in every_kind_and_generation() {
        let kind = st.signable_bytes().unwrap()[0];
        if !matches!(kind, 16..=22 | 26..=29) {
            continue;
        }
        for (i, bundle) in bundles_mut(&mut st).into_iter().enumerate() {
            *bundle.proof = proof(bundle.actions.len(), 0xe0 + i as u8);
            *bundle.binding_signature = [0xd0 + i as u8; 64];
            for action in bundle.actions {
                action.spend_auth_sig = [0xc0 + i as u8; 64];
            }
        }
        if kind == 21 {
            st.set_signature_public_key_id(251);
        }
        let content = expected_content(&st);
        seen.push((kind, content[1]));
        assert_eq!(st.split_content_bytes().unwrap(), content, "{label}");
        let legacy = st.serialize_to_bytes().unwrap();
        let mut raw = split(&st);
        let full = decoded(&raw);
        assert!(full.witness_present);
        assert_eq!(full.transition, st, "{label}");
        assert_eq!(full.transition.serialize_to_bytes().unwrap(), legacy);
        assert_eq!(
            full.signed_part,
            split_signed_part(&st, &TEST_PLATFORM_V8).unwrap()
        );
        assert_eq!(raw.transaction[35..35 + content.len()], content);
        let mut declarations = match kind {
            18 => vec![2, 1],
            20 => vec![2, 2],
            21 => vec![2, 0, 251, 0, 251],
            26..=28 => vec![2],
            _ => vec![1],
        };
        let mut witness_len = if matches!(kind, 18 | 20 | 21) { 66 } else { 0 };
        for (bundle_index, bundle) in bundles(&st).iter().enumerate() {
            let proof_hash = hash_single(bundle.proof);
            declarations.push(9);
            declarations.extend(proof_hash);
            assert!(full.slots.contains(&SlotDeclaration::ShieldedBundle {
                bundle_index,
                proof_hash
            }));
            witness_len += 2788 + 2337 * bundle.actions.len();
        }
        assert_eq!(raw.transaction[35 + content.len()..], declarations);
        assert_eq!(raw.witness.as_ref().unwrap().len(), witness_len);
        assert!(matches!(
            RawStateTransition::split(&st, None, &PLATFORM_V16),
            Err(ProtocolError::UnsupportedVersionMismatch { .. })
        ));
        assert!(raw.decode(None, &PLATFORM_V16).is_err());

        raw.witness = None;
        let pruned = decoded(&raw);
        assert!(!pruned.witness_present);
        assert_eq!(pruned.slots, full.slots);
        assert_eq!(pruned.signed_part, full.signed_part);
        assert_eq!(pruned.transition.split_content_bytes().unwrap(), content);
        assert_eq!(
            pruned.transition.signature_public_key_id(),
            st.signature_public_key_id()
        );
        assert!(pruned
            .transition
            .signature()
            .is_none_or(|sig| sig.is_empty()));
        assert!(pruned
            .transition
            .public_keys_in_creation()
            .iter()
            .all(|key| key.signature().is_empty()));
        for bundle in bundles(&pruned.transition) {
            assert!(bundle.proof.is_empty());
            assert_eq!(bundle.binding_signature, &[0; 64]);
            assert!(bundle
                .actions
                .iter()
                .all(|action| action.spend_auth_sig == [0; 64]));
        }
        // A pruned transition cannot recreate the declaration from an absent proof.
        assert_write_error(split_signed_part(&pruned.transition, &TEST_PLATFORM_V8));
        assert!(raw.decode(None, &PLATFORM_V16).is_err());
    }
    assert_eq!(
        seen,
        [
            (16, 0),
            (17, 0),
            (18, 0),
            (18, 1),
            (19, 0),
            (20, 0),
            (21, 0),
            (22, 0),
            (26, 0),
            (27, 0),
            (28, 0),
            (29, 0),
            (29, 1)
        ]
    );
}

#[test]
fn should_apply_the_network_generation_rules_when_split_is_enabled() {
    let mut version = TEST_PLATFORM_V8;
    version.protocol_version = PLATFORM_V16.protocol_version;
    for (label, mut st) in every_kind_and_generation() {
        if !matches!(st.signable_bytes().unwrap()[0], 18 | 29) {
            continue;
        }
        for bundle in bundles_mut(&mut st) {
            *bundle.proof = proof(bundle.actions.len(), 1);
        }
        let raw = split(&st);
        let active = label != "ShieldFromAssetLock V0";
        assert_eq!(raw.decode(None, &version).is_ok(), active, "{label}");
        assert_eq!(
            RawStateTransition::split(&st, None, &version).is_ok(),
            active,
            "{label}"
        );
    }
}

#[test]
fn should_rederive_the_identity_and_restore_only_required_proofs_of_possession() {
    let (_, st) = every_kind_and_generation()
        .into_iter()
        .find(|(name, _)| *name == "IdentityCreateFromShieldedPool V0")
        .unwrap();
    let StateTransition::IdentityCreateFromShieldedPool(
        IdentityCreateFromShieldedPoolTransition::V0(mut create),
    ) = st
    else {
        panic!("expected shielded identity create")
    };
    let mut other = create.actions[0].clone();
    other.nullifier = [0; 32];
    other.rk = [0x77; 32];
    create.actions.push(other);
    create.proof = proof(2, 0x11);
    create.identity_id = derive_identity_id_from_actions(&create.actions);
    let mut hashed = create.public_keys[0].clone();
    hashed.set_type(KeyType::ECDSA_HASH160);
    hashed.set_id(8);
    hashed.set_data(vec![1; 20].into());
    hashed.set_signature(Default::default());
    create.public_keys.insert(0, hashed);
    for with_pop in [true, false] {
        if !with_pop {
            create.public_keys.truncate(1);
        }
        let st = StateTransition::IdentityCreateFromShieldedPool(
            IdentityCreateFromShieldedPoolTransition::V0(create.clone()),
        );
        let mut raw = split(&st);
        let full = decoded(&raw);
        assert_eq!(full.transition, st);
        assert_eq!(full.slots.len(), 1 + usize::from(with_pop));
        if with_pop {
            assert_eq!(
                full.slots[0],
                SlotDeclaration::ProofOfPossession { key_index: 1 }
            );
        }
        raw.witness = None;
        let pruned = decoded(&raw);
        let StateTransition::IdentityCreateFromShieldedPool(
            IdentityCreateFromShieldedPoolTransition::V0(ref unsigned),
        ) = pruned.transition
        else {
            panic!("expected shielded identity create")
        };
        assert_eq!(unsigned.identity_id, create.identity_id);
        assert!(pruned
            .transition
            .public_keys_in_creation()
            .iter()
            .all(|k| k.signature().is_empty()));
    }
    create.public_keys[0].set_signature(vec![1; 65].into());
    let wrap = |v| {
        StateTransition::IdentityCreateFromShieldedPool(
            IdentityCreateFromShieldedPoolTransition::V0(v),
        )
    };
    assert_write_error(split_signed_part(&wrap(create.clone()), &TEST_PLATFORM_V8));
    create.public_keys[0].set_signature(Default::default());
    create.identity_id = Default::default();
    assert_write_error(split_signed_part(&wrap(create), &TEST_PLATFORM_V8));
}

#[test]
fn should_frame_every_field_in_content_order_without_an_entry_prefix() {
    for n in 1..=16 {
        let st = transfer_with_actions(n);
        let raw = split(&st);
        let mut expected = vec![251];
        let proof = proof(n, 9);
        expected.extend((proof.len() as u16).to_be_bytes());
        expected.extend(proof);
        for i in 0..n {
            expected.push(64);
            expected.extend([6 + i as u8; 64]);
        }
        expected.push(64);
        expected.extend([10; 64]);
        assert_eq!(expected.len(), 2788 + 2337 * n);
        assert_eq!(raw.witness.as_ref().unwrap(), &expected);
        assert_eq!(decoded(&raw).transition, st);
    }
}

#[test]
fn should_refuse_wrong_proof_lengths_counts_and_noncanonical_fields_even_when_committed() {
    let raw = split(&transfer_with_actions(1));
    for len in [4991, 4993, 7264] {
        let mut st = transfer_with_actions(1);
        *bundles_mut(&mut st)[0].proof = vec![9; len];
        assert_write_error(RawStateTransition::split(&st, None, &TEST_PLATFORM_V8));
        let mut changed = change_witness(&raw, |w| {
            w.splice(
                1..4995,
                [(len as u16).to_be_bytes().to_vec(), vec![9; len]].concat(),
            );
        });
        let end = changed.transaction.len();
        changed.transaction[end - 32..].copy_from_slice(&hash_single(vec![9; len]));
        assert!(changed.decode(None, &TEST_PLATFORM_V8).is_err());
    }
    let two = split(&transfer_with_actions(2));
    for changed in [
        change_witness(&raw, |w| {
            w.pop();
        }),
        change_witness(&raw, |w| w.push(0)),
        change_witness(&raw, |w| w.clear()),
        change_witness(&raw, |w| {
            w[4995] = 63;
            w[5060] = 65;
        }),
        change_witness(&raw, |w| w[5060] = 63),
        change_witness(&raw, |w| {
            w.splice(..1, [252, 0, 0]);
        }),
        change_witness(&raw, |w| {
            w.splice(4995..4996, [251, 0, 64]);
        }),
        change_witness(&raw, |w| {
            w.splice(5060..5061, [251, 0, 64]);
        }),
        change_witness(&two, |w| *w = raw.witness.clone().unwrap()),
    ] {
        assert!(changed.decode(None, &TEST_PLATFORM_V8).is_err());
    }
    for n in [0, 17] {
        let st = transfer_with_actions(n);
        assert_write_error(RawStateTransition::split(&st, None, &TEST_PLATFORM_V8));
        let mut invalid = raw.clone();
        invalid.transaction.splice(
            35..raw.transaction.len() - 34,
            st.split_content_bytes().unwrap(),
        );
        invalid.witness = None;
        assert!(invalid.decode(None, &TEST_PLATFORM_V8).is_err());
    }
}

#[test]
fn should_check_both_hashes_and_require_exact_declarations() {
    let raw = split(&transfer_with_actions(1));
    let end = raw.transaction.len();
    for index in [2, end - 34, end - 33, end - 32, end - 1] {
        let mut changed = raw.clone();
        changed.transaction[index] ^= 1;
        assert!(changed.decode(None, &TEST_PLATFORM_V8).is_err());
    }
    let changed = change_witness(&raw, |w| w[3] ^= 1);
    assert!(changed
        .decode(None, &TEST_PLATFORM_V8)
        .unwrap_err()
        .to_string()
        .contains("proof hash mismatch"));
    for length in [end - 1, end + 1] {
        let mut changed = raw.clone();
        changed.transaction.resize(length, 0);
        changed.witness = None;
        assert!(changed.decode(None, &TEST_PLATFORM_V8).is_err());
    }
}

#[test]
fn should_refuse_noncanonical_and_unbounded_content() {
    let st = transfer_with_actions(1);
    let content = st.split_content_bytes().unwrap();
    let decode = |bytes: &[u8]| {
        decode_state_transition_content_untrusted_in_version::<StateTransitionSplitContent>(
            bytes,
            &TEST_PLATFORM_V8,
        )
    };
    assert_eq!(
        decode(&content).unwrap().into_unsigned_fields(),
        decoded(&RawStateTransition {
            transaction: split(&st).transaction,
            witness: None
        })
        .transition
    );
    for pos in [0, 1, 2, 99] {
        let mut raw = split(&st);
        let offset = 35 + pos;
        raw.transaction
            .splice(offset..offset + 1, [251, 0, content[pos]]);
        assert!(raw
            .decode(None, &TEST_PLATFORM_V8)
            .unwrap_err()
            .to_string()
            .contains("one encoding"));
    }
    let mut trailing = content.clone();
    trailing.push(0);
    assert!(decode(&trailing).is_err());
    let mut huge_count = content;
    huge_count.splice(2..3, [253, 255, 255, 255, 255, 255, 255, 255, 255]);
    assert!(decode(&huge_count).is_err());
    let mut oversized = vec![0; 65536];
    oversized[0] = 16;
    assert!(decode(&oversized).is_err());
}

#[test]
fn should_require_token_before_fee_for_each_two_bundle_kind() {
    let mut count = 0;
    for (_, mut st) in every_kind_and_generation() {
        let (token, fee) = match &mut st {
            StateTransition::TokenShieldedTransferWithShieldedFee(
                TokenShieldedTransferWithShieldedFeeTransition::V0(st),
            ) => (&mut st.token_proof, &mut st.fee_proof),
            StateTransition::TokenUnshieldWithShieldedFee(
                TokenUnshieldWithShieldedFeeTransition::V0(st),
            ) => (&mut st.token_proof, &mut st.fee_proof),
            StateTransition::TokenPurchaseFromShieldedPool(
                TokenPurchaseFromShieldedPoolTransition::V0(st),
            ) => (&mut st.token_proof, &mut st.fee_proof),
            _ => continue,
        };
        *token = proof(1, 11);
        *fee = proof(1, 22);
        let raw = split(&st);
        let full = decoded(&raw);
        assert_eq!(
            full.slots,
            [
                SlotDeclaration::ShieldedBundle {
                    bundle_index: 0,
                    proof_hash: hash_single(proof(1, 11))
                },
                SlotDeclaration::ShieldedBundle {
                    bundle_index: 1,
                    proof_hash: hash_single(proof(1, 22))
                },
            ]
        );
        let witness = raw.witness.as_ref().unwrap();
        let entry_len = 2788 + 2337;
        assert_eq!(witness[3..4995], proof(1, 11));
        assert_eq!(witness[entry_len + 3..entry_len + 4995], proof(1, 22));
        let swapped = change_witness(&raw, |w| w.rotate_left(entry_len));
        assert!(swapped.decode(None, &TEST_PLATFORM_V8).is_err());
        let mut swapped = raw.clone();
        let end = swapped.transaction.len();
        swapped.transaction[end - 66..].rotate_left(33);
        assert!(swapped.decode(None, &TEST_PLATFORM_V8).is_err());
        count += 1;
    }
    assert_eq!(count, 3);
}

#[test]
fn should_budget_both_bundles_and_read_their_action_counts_separately() {
    let (_, st) = every_kind_and_generation()
        .into_iter()
        .find(|(name, _)| *name == "TokenShieldedTransferWithShieldedFee V0")
        .unwrap();
    let StateTransition::TokenShieldedTransferWithShieldedFee(
        TokenShieldedTransferWithShieldedFeeTransition::V0(mut fields),
    ) = st
    else {
        panic!("expected token transfer")
    };
    fields
        .token_actions
        .resize(16, fields.token_actions[0].clone());
    fields.token_proof = proof(16, 1);
    for fee_count in [6, 7, 16] {
        fields
            .fee_actions
            .resize(fee_count, fields.fee_actions[0].clone());
        fields.fee_proof = proof(fee_count, 2);
        let st = StateTransition::TokenShieldedTransferWithShieldedFee(
            TokenShieldedTransferWithShieldedFeeTransition::V0(fields.clone()),
        );
        if fee_count == 6 {
            let raw = split(&st);
            assert_eq!(decoded(&raw).transition, st);
            assert_eq!(raw.witness.unwrap().len(), 2 * 2788 + 2337 * 22);
        } else {
            assert_size_error(RawStateTransition::split(&st, None, &TEST_PLATFORM_V8));
        }
    }
}

#[test]
fn should_check_the_combined_wire_limit_before_hashing_or_decoding() {
    let (_, st) = every_kind_and_generation()
        .into_iter()
        .find(|(name, _)| *name == "PrivateDocumentCreateFromShieldedPool V0")
        .unwrap();
    let StateTransition::PrivateDocumentCreateFromShieldedPool(
        PrivateDocumentCreateFromShieldedPoolTransition::V0(mut fields),
    ) = st
    else {
        panic!("expected private document")
    };
    fields.proof = proof(fields.actions.len(), 1);
    let with_payload = |n| {
        let mut fields = fields.clone();
        fields.entries = vec![vec![1; n].into()];
        StateTransition::PrivateDocumentCreateFromShieldedPool(
            PrivateDocumentCreateFromShieldedPoolTransition::V0(fields),
        )
    };
    let raw = split(&with_payload(1000));
    let overhead = raw.transaction.len() + raw.witness.unwrap().len() - 1000;
    let limit = 65535;
    let mut exact = split(&with_payload(limit - overhead));
    assert_eq!(
        exact.transaction.len() + exact.witness.as_ref().unwrap().len(),
        limit
    );
    exact.decode(None, &TEST_PLATFORM_V8).unwrap();
    assert_size_error(RawStateTransition::split(
        &with_payload(limit + 1 - overhead),
        None,
        &TEST_PLATFORM_V8,
    ));
    exact.witness.as_mut().unwrap().push(1);
    exact.transaction[36] = 255;
    let err = exact.decode(None, &TEST_PLATFORM_V8).unwrap_err();
    assert!(err.to_string().contains("65535"), "{err}");
    let mut version = TEST_PLATFORM_V8;
    version.system_limits.max_witness_size = Some(5124);
    let mut raw = split(&transfer_with_actions(1));
    assert!(raw.decode(None, &version).is_err());
    raw.witness = None;
    raw.decode(None, &version).unwrap();
}
