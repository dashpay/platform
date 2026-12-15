use super::shielded::{change_witness, expected_content, omit, proof};
use super::*;
use crate::data_contract::document_type::action_fees::agreement::v0::DocumentActionFeeAgreementV0;
use crate::group::GroupStateTransitionInfo;
use crate::shielded::SerializedAction;
use crate::state_transition::batch_transition::batched_transition::{
    document_transition::DocumentTransitionV0Methods, token_transition::TokenTransitionV0Methods,
};
use crate::state_transition::batch_transition::{
    document_base_transition::{
        v1::DocumentBaseTransitionV1, v2::DocumentBaseTransitionV2, DocumentBaseTransition,
    },
    token_base_transition::TokenBaseTransition,
    token_claim_to_pool_transition::{
        json_convertible_tests as claims, TokenClaimToPoolTransition,
    },
    token_shield_transition::{TokenShieldTransition, TokenShieldTransitionV0},
    BatchTransitionV1,
};
use crate::state_transition::split_form::bundle::{bundles, bundles_mut};
use crate::tokens::token_payment_info::{
    v0::TokenPaymentInfoV0,
    v1::{TokenPaymentInfoV1, TokenShieldedPayment},
    TokenPaymentInfo,
};
use platform_version::version::v16::PLATFORM_V16;

fn actions(n: usize) -> Vec<SerializedAction> {
    (0..n)
        .map(|i| SerializedAction {
            nullifier: [i as u8; 32],
            rk: [i as u8 + 1; 32],
            cmx: [3; 32],
            encrypted_note: vec![4; 216],
            cv_net: [5; 32],
            spend_auth_sig: [0xc0 + i as u8; 64],
        })
        .collect()
}

fn shield(n: usize) -> BatchedTransition {
    BatchedTransition::Token(TokenTransition::Shield(TokenShieldTransition::V0(
        TokenShieldTransitionV0 {
            amount: 123,
            actions: actions(n),
            anchor: [8; 32],
            proof: proof(n, 0xe0),
            binding_signature: [0xd0; 64],
            ..Default::default()
        },
    )))
}

fn batch(transitions: Vec<BatchedTransition>) -> StateTransition {
    BatchTransition::V1(BatchTransitionV1 {
        transitions,
        signature_public_key_id: 7,
        signature: vec![0x55; 65].into(),
        ..Default::default()
    })
    .into()
}

fn fixtures() -> Vec<BatchedTransition> {
    let (_, StateTransition::Batch(BatchTransition::V1(b))) = every_kind_and_generation()
        .into_iter()
        .find(|(label, _)| *label == "Batch V1")
        .unwrap()
    else {
        panic!("expected batch V1")
    };
    b.transitions
}

fn payment(n: usize) -> TokenPaymentInfo {
    TokenPaymentInfo::V1(TokenPaymentInfoV1::from_v0(
        TokenPaymentInfoV0 {
            token_contract_position: 3,
            maximum_token_cost: Some(987),
            ..Default::default()
        },
        TokenShieldedPayment {
            amount: 461,
            actions: actions(n),
            anchor: [0xa4; 32],
            proof: proof(n, 0xe1),
            binding_signature: [0xd1; 64],
        },
    ))
}

fn paid_document(n: usize) -> BatchedTransition {
    let mut doc = DocumentTransition::Delete(delete_fixtures::fixture());
    *doc.base_mut() = DocumentBaseTransition::V1(DocumentBaseTransitionV1 {
        token_payment_info: Some(payment(n)),
        ..Default::default()
    });
    BatchedTransition::Document(doc)
}

#[track_caller]
fn assert_round_trip(st: &StateTransition, counts: &[usize]) -> RawStateTransition {
    let content = expected_content(st);
    assert_eq!(st.split_content_bytes().unwrap(), content);
    let raw = split(st);
    let full = decoded(&raw);
    assert!(full.witness_present);
    assert_eq!(&full.transition, st);
    assert_eq!(
        full.signed_part,
        split_signed_part(st, &TEST_PLATFORM_V8).unwrap()
    );

    let mut slots = vec![SlotDeclaration::IdentityKey { signing_key_id: 7 }];
    let mut declarations = vec![1 + counts.len() as u8, 0, 7];
    let mut witness = vec![65];
    witness.extend([0x55; 65]);
    let views = bundles(st);
    assert_eq!(views.len(), counts.len());
    for (bundle_index, (bundle, &n)) in views.iter().zip(counts).enumerate() {
        assert_eq!(bundle.actions.len(), n);
        let proof_hash = hash_single(bundle.proof);
        slots.push(SlotDeclaration::ShieldedBundle {
            bundle_index,
            proof_hash,
        });
        declarations.push(9);
        declarations.extend(proof_hash);
        let start = witness.len();
        witness.push(251);
        witness.extend((bundle.proof.len() as u16).to_be_bytes());
        witness.extend(bundle.proof);
        for action in bundle.actions {
            witness.push(64);
            witness.extend(action.spend_auth_sig);
        }
        witness.push(64);
        witness.extend(bundle.binding_signature);
        assert_eq!(witness.len() - start, 2788 + 2337 * n);
    }
    let mut transaction = vec![0xff, 1];
    transaction.extend(hash_single(&witness));
    transaction.push(0);
    transaction.extend(&content);
    transaction.extend(declarations);
    assert_eq!(raw.transaction, transaction);
    assert_eq!(raw.witness.as_ref(), Some(&witness));
    assert_eq!(full.slots, slots);

    let mut pruned = raw.clone();
    pruned.witness = None;
    let pruned = decoded(&pruned);
    assert!(!pruned.witness_present);
    assert_eq!(pruned.slots, full.slots);
    assert_eq!(pruned.signed_part, full.signed_part);
    assert_eq!(pruned.transition.signature_public_key_id(), Some(7));
    assert!(pruned.transition.signature().unwrap().is_empty());
    assert_eq!(pruned.transition.split_content_bytes().unwrap(), content);
    let pruned_views = bundles(&pruned.transition);
    assert_eq!(pruned_views.len(), counts.len());
    for bundle in pruned_views {
        assert!(bundle.proof.is_empty());
        assert_eq!(*bundle.binding_signature, [0; 64]);
        assert!(bundle.actions.iter().all(|a| a.spend_auth_sig == [0; 64]));
    }
    raw
}

#[test]
fn should_join_a_batch_with_a_shielded_token() {
    let mut covered = 0;
    for item in fixtures().into_iter().filter(is_shielded_token_fixture) {
        let BatchedTransition::Token(mut token) = item else {
            panic!("expected token")
        };
        if let TokenTransition::ClaimToPool(TokenClaimToPoolTransition::V0(claim)) = token {
            token = TokenTransition::ClaimToPool(TokenClaimToPoolTransition::new(claim, Some(42)));
        }
        let grouped = matches!(
            token,
            TokenTransition::MintToPool(_) | TokenTransition::BurnFromPool(_)
        );
        let mut st = batch(vec![BatchedTransition::Token(token)]);
        let mut views = bundles_mut(&mut st);
        assert_eq!(views.len(), 1);
        let n = views[0].actions.len();
        *views[0].proof = proof(n, 0xe0);
        assert_round_trip(&st, &[n]);
        if grouped {
            for action_is_proposer in [true, false] {
                let StateTransition::Batch(BatchTransition::V1(b)) = &mut st else {
                    unreachable!()
                };
                let BatchedTransition::Token(token) = &mut b.transitions[0] else {
                    unreachable!()
                };
                let TokenBaseTransition::V0(base) = token.base_mut();
                base.using_group_info = Some(GroupStateTransitionInfo {
                    group_contract_position: 3,
                    action_id: [0x45; 32].into(),
                    action_is_proposer,
                });
                assert_round_trip(&st, &[n]);
            }
        }
        covered += 1;
    }
    assert_eq!(covered, 7);
}

#[test]
fn should_preserve_every_document_variant_and_only_split_shielded_payments() {
    let mut covered = 0;
    for item in fixtures() {
        let BatchedTransition::Document(mut doc) = item else {
            continue;
        };
        let mut bases = vec![(DocumentBaseTransition::default(), false)];
        for payment in [
            None,
            Some(TokenPaymentInfo::V0(TokenPaymentInfoV0 {
                token_contract_position: 9,
                minimum_token_cost: Some(11),
                ..Default::default()
            })),
            Some(payment(2)),
        ] {
            let shielded = matches!(payment, Some(TokenPaymentInfo::V1(_)));
            bases.push((
                DocumentBaseTransition::V1(DocumentBaseTransitionV1 {
                    token_payment_info: payment.clone(),
                    ..Default::default()
                }),
                shielded,
            ));
            bases.push((
                DocumentBaseTransition::V2(DocumentBaseTransitionV2 {
                    token_payment_info: payment,
                    action_fee_agreement: Some(
                        DocumentActionFeeAgreementV0 {
                            owner: 777,
                            moderators: 123,
                            fee_multiplier: None,
                        }
                        .into(),
                    ),
                    ..Default::default()
                }),
                shielded,
            ));
        }
        for (base, shielded) in bases {
            *doc.base_mut() = base;
            let v0 = BatchTransition::V0(BatchTransitionV0 {
                transitions: vec![doc.clone()],
                signature_public_key_id: 7,
                signature: vec![0x55; 65].into(),
                ..Default::default()
            })
            .into();
            let v1 = batch(vec![BatchedTransition::Document(doc.clone())]);
            for st in [v0, v1] {
                assert_round_trip(&st, if shielded { &[2] } else { &[] });
            }
        }
        covered += 1;
    }
    assert_eq!(covered, 8);
    assert_round_trip(
        &batch(
            fixtures()
                .into_iter()
                .filter(|t| !is_shielded_token_fixture(t))
                .collect(),
        ),
        &[],
    );
}

#[test]
fn should_order_bundles_by_sub_transition_and_require_matching_entries() {
    let ordinary =
        BatchedTransition::Document(DocumentTransition::Delete(delete_fixtures::fixture()));
    for (items, fills) in [
        (
            vec![shield(2), ordinary.clone(), paid_document(2)],
            [0xe0, 0xe1],
        ),
        (vec![paid_document(2), ordinary, shield(2)], [0xe1, 0xe0]),
    ] {
        let raw = assert_round_trip(&batch(items), &[2, 2]);
        let mut declarations = vec![3, 0, 7];
        for fill in fills {
            declarations.push(9);
            declarations.extend(hash_single(proof(2, fill)));
        }
        assert!(raw.transaction.ends_with(&declarations));
        let swapped = change_witness(&raw, |w| w[66..].rotate_left(2788 + 2337 * 2));
        let mut hashes = raw.clone();
        let end = hashes.transaction.len();
        hashes.transaction[end - 66..].rotate_left(33);
        for invalid in [swapped, hashes] {
            let err = invalid.decode(None, &TEST_PLATFORM_V8).unwrap_err();
            assert!(err.to_string().contains("proof hash mismatch"), "{err}");
        }
        let mut wrong_count = raw;
        wrong_count.transaction[end - declarations.len()] = 2;
        wrong_count.witness = None;
        assert!(wrong_count.decode(None, &TEST_PLATFORM_V8).is_err());
    }
    let raw = assert_round_trip(&batch(vec![shield(1), paid_document(2)]), &[1, 2]);
    let other = split(&batch(vec![shield(1), paid_document(1)]));
    let mismatched = change_witness(&raw, |w| *w = other.witness.unwrap());
    let error = mismatched.decode(None, &TEST_PLATFORM_V8).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("wrong shielded witness field length"),
        "{error}"
    );
}

#[test]
fn should_refuse_legacy_only_claims_even_when_the_batch_version_is_active() {
    let TokenClaimToPoolTransition::V0(mut claim) = claims::fixture() else {
        panic!("expected legacy claim")
    };
    claim.proof = proof(1, 0xe0);
    let make = |amount| {
        batch(vec![
            shield(1),
            BatchedTransition::Token(TokenTransition::ClaimToPool(
                TokenClaimToPoolTransition::new(claim.clone(), amount),
            )),
        ])
    };
    let v0 = make(None);
    let v1 = make(Some(42));
    let valid = assert_round_trip(&v1, &[1, 1]);
    let mut forged = valid.clone();
    // Forge a genuinely projected V0 payload with the same entries and
    // declarations as the valid pair. The walker skips the legacy-only claim.
    let mut content = expected_content(&v0);
    omit(&mut content, &claim.actions[0].spend_auth_sig);
    let mut prefixed = vec![251];
    prefixed.extend((claim.proof.len() as u16).to_be_bytes());
    prefixed.extend(&claim.proof);
    omit(&mut content, &prefixed);
    omit(&mut content, &claim.binding_signature);
    forged
        .transaction
        .splice(35..35 + expected_content(&v1).len(), content);
    let mut pv16 = TEST_PLATFORM_V8;
    pv16.protocol_version = PLATFORM_V16.protocol_version;
    for version in [&TEST_PLATFORM_V8, &pv16] {
        valid.decode(None, version).unwrap();
        assert_write_error(v0.split_content_bytes());
        assert_write_error(split_signed_part(&v0, version));
        assert_write_error(RawStateTransition::split(&v0, None, version));
        for witness in [valid.witness.clone(), None] {
            forged.witness = witness;
            let error = forged.decode(None, version).unwrap_err();
            assert!(error.to_string().contains("legacy-only"), "{error}");
        }
        let raw = RawStateTransition {
            transaction: v0.serialize_to_bytes().unwrap(),
            witness: None,
        };
        assert!(
            matches!(raw.decode(None, version).unwrap(), DecodedStateTransition::Legacy(s) if s == v0)
        );
    }
    let mut earlier = TEST_PLATFORM_V8;
    earlier.protocol_version = 15;
    assert!(valid.decode(None, &earlier).is_err());
    assert_write_error(RawStateTransition::split(&v1, None, &earlier));
}

#[test]
fn should_bound_each_bundle_and_require_canonical_batch_content() {
    let mut raw = assert_round_trip(&batch(vec![shield(1), paid_document(16)]), &[1, 16]);
    let mut lower = TEST_PLATFORM_V8;
    lower.system_limits.max_shielded_transition_actions = 15;
    assert!(raw.decode(None, &lower).is_err());
    raw.witness = None;
    assert!(raw.decode(None, &lower).is_err());
    for n in [0, 17] {
        let invalid = batch(vec![shield(1), paid_document(n)]);
        assert_write_error(RawStateTransition::split(&invalid, None, &TEST_PLATFORM_V8));
        assert_write_error(split_signed_part(&invalid, &TEST_PLATFORM_V8));
        let mut forged = raw.clone();
        let end = forged.transaction.len() - (3 + 2 * 33);
        forged
            .transaction
            .splice(35..end, invalid.split_content_bytes().unwrap());
        let err = forged.decode(None, &TEST_PLATFORM_V8).unwrap_err();
        assert!(err.to_string().contains("action count"), "{err}");
    }
    // The kind, batch version and owner precede the transition count.
    let count = 35 + 2 + 32;
    for pos in count..=count + 3 {
        let mut longer = raw.clone();
        longer
            .transaction
            .splice(pos..=pos, [251, 0, raw.transaction[pos]]);
        let err = longer.decode(None, &TEST_PLATFORM_V8).unwrap_err();
        assert!(err.to_string().contains("one encoding"), "{err}");
    }
    raw.transaction
        .splice(count..=count, [253, 255, 255, 255, 255, 255, 255, 255, 255]);
    assert!(raw.decode(None, &TEST_PLATFORM_V8).is_err());
}

#[test]
fn should_check_both_limits_before_hashing_or_decoding_a_batch() {
    let st = batch(vec![shield(1), paid_document(2)]);
    let mut raw = split(&st);
    let witness_len = raw.witness.as_ref().unwrap().len() as u64;
    let total = raw.transaction.len() as u64 + witness_len;
    let mut version = TEST_PLATFORM_V8;
    version.system_limits.max_state_transition_size = total;
    version.system_limits.max_witness_size = Some(witness_len);
    raw.decode(None, &version).unwrap();
    RawStateTransition::split(&st, None, &version).unwrap();
    raw.transaction[2] ^= 1;
    raw.transaction[36] = 255;
    version.system_limits.max_witness_size = Some(witness_len - 1);
    let err = raw.decode(None, &version).unwrap_err();
    assert!(err.to_string().contains("max_witness_size"), "{err}");
    assert_write_error(RawStateTransition::split(&st, None, &version));
    version.system_limits.max_witness_size = None;
    version.system_limits.max_state_transition_size -= 1;
    let err = raw.decode(None, &version).unwrap_err();
    assert!(err.to_string().contains(&(total - 1).to_string()), "{err}");
    assert_write_error(RawStateTransition::split(&st, None, &version));

    let oversized = batch(vec![shield(16), paid_document(16)]);
    assert_write_error(split_signed_part(&oversized, &TEST_PLATFORM_V8));
    assert_write_error(RawStateTransition::split(
        &oversized,
        None,
        &TEST_PLATFORM_V8,
    ));
}
