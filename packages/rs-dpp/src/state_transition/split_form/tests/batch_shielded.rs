use super::shielded::{change_witness, expected_content, omit, proof};
use super::*;
use crate::data_contract::document_type::action_fees::agreement::v0::DocumentActionFeeAgreementV0;
use crate::group::GroupStateTransitionInfo;
use crate::shielded::{
    orchard_bundle_commitment, split_bundle_sighash, SerializedAction, ORCHARD_FLAGS_OUTPUTS_ONLY,
    ORCHARD_FLAGS_SPENDS_AND_OUTPUTS,
};
use crate::state_transition::batch_transition::batched_transition::{
    document_transition::DocumentTransitionV0Methods, token_transition::TokenTransitionV0Methods,
};
use crate::state_transition::batch_transition::{
    document_base_transition::{
        v1::DocumentBaseTransitionV1, v2::DocumentBaseTransitionV2, DocumentBaseTransition,
    },
    token_base_transition::{v0::TokenBaseTransitionV0, TokenBaseTransition},
    token_burn_from_pool_transition::{TokenBurnFromPoolTransition, TokenBurnFromPoolTransitionV0},
    token_claim_to_pool_transition::{
        json_convertible_tests as claims, TokenClaimToPoolTransition,
    },
    token_mint_to_pool_transition::{TokenMintToPoolTransition, TokenMintToPoolTransitionV0},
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
    assert_eq!(
        split_transaction_len(&pruned.transition, &TEST_PLATFORM_V8).unwrap(),
        raw.transaction.len()
    );
    if !counts.is_empty() {
        assert_write_error(split_signed_part(&pruned.transition, &TEST_PLATFORM_V8));
    }
    let metered = decode_for_metering(&raw.transaction, PlatformVersion::latest()).unwrap();
    let metered_counts: Vec<_> = bundles(&metered)
        .iter()
        .map(|bundle| bundle.actions.len())
        .collect();
    assert_eq!(metered_counts, counts);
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
    assert_inactive_error(RawStateTransition::split(&v1, None, &earlier));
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
    assert_size_error(raw.decode(None, &version));
    assert_size_error(RawStateTransition::split(&st, None, &version));
    version.system_limits.max_witness_size = None;
    version.system_limits.max_state_transition_size -= 1;
    let err = raw.decode(None, &version).unwrap_err();
    assert!(err.to_string().contains(&(total - 1).to_string()), "{err}");
    assert_size_error(RawStateTransition::split(&st, None, &version));

    let oversized = batch(vec![shield(16), paid_document(16)]);
    assert_size_error(split_signed_part(&oversized, &TEST_PLATFORM_V8));
    assert_size_error(RawStateTransition::split(
        &oversized,
        None,
        &TEST_PLATFORM_V8,
    ));
}

const GROUP_ACTION_ID: [u8; 32] = [0x45; 32];

fn group_info(action_is_proposer: bool) -> GroupStateTransitionInfo {
    GroupStateTransitionInfo {
        group_contract_position: 3,
        action_id: GROUP_ACTION_ID.into(),
        action_is_proposer,
    }
}

fn pool_base(group: Option<GroupStateTransitionInfo>) -> TokenBaseTransition {
    TokenBaseTransition::V0(TokenBaseTransitionV0 {
        identity_contract_nonce: 5,
        token_contract_position: 1,
        data_contract_id: [0x31; 32].into(),
        token_id: [0x32; 32].into(),
        using_group_info: group,
    })
}

fn mint(n: usize, group: Option<GroupStateTransitionInfo>) -> BatchedTransition {
    BatchedTransition::Token(TokenTransition::MintToPool(TokenMintToPoolTransition::V0(
        TokenMintToPoolTransitionV0 {
            base: pool_base(group),
            amount: 300,
            actions: actions(n),
            anchor: [0xa7; 32],
            proof: proof(n, 0xe2),
            binding_signature: [0xd2; 64],
            public_note: None,
        },
    )))
}

fn burn(n: usize, group: Option<GroupStateTransitionInfo>) -> BatchedTransition {
    BatchedTransition::Token(TokenTransition::BurnFromPool(
        TokenBurnFromPoolTransition::V0(TokenBurnFromPoolTransitionV0 {
            base: pool_base(group),
            amount: 400,
            actions: actions(n),
            anchor: [0xa8; 32],
            proof: proof(n, 0xe3),
            binding_signature: [0xd3; 64],
            public_note: None,
        }),
    ))
}

/// The group sighash spelled out from the fields of a pool mint or burn, independently of the
/// sighash walker.
fn expected_group_sighash(
    actions: &[SerializedAction],
    flags: u8,
    value_balance: i64,
    anchor: &[u8; 32],
    action_id: &[u8; 32],
    proof: &[u8],
) -> [u8; 32] {
    let commitment = orchard_bundle_commitment(actions, flags, value_balance, anchor).unwrap();
    let mut preimage = b"DashPlatformSplitGroupSighashV0".to_vec();
    preimage.extend_from_slice(&commitment);
    preimage.extend_from_slice(action_id);
    preimage.extend_from_slice(&hash_single(proof));
    hash_single(preimage)
}

/// Every way the sighashes of a split-form transition are computed: from the transition, from
/// the decoded pair and from the pruned transaction.
#[track_caller]
fn every_sighash(st: &StateTransition) -> Vec<[u8; 32]> {
    let raw = split(st);
    let full = decoded(&raw).bundle_sighashes().unwrap();
    let pruned = decoded(&RawStateTransition {
        transaction: raw.transaction,
        witness: None,
    })
    .bundle_sighashes()
    .unwrap();
    assert_eq!(pruned, full);
    assert_eq!(split_bundle_sighashes(st, &TEST_PLATFORM_V8).unwrap(), full);
    full
}

#[test]
fn should_sign_a_group_bundle_over_its_action_and_every_other_bundle_over_its_slot() {
    for action_is_proposer in [true, false] {
        let st = batch(vec![
            shield(1),
            mint(2, Some(group_info(action_is_proposer))),
            paid_document(1),
            burn(1, Some(group_info(action_is_proposer))),
        ]);
        assert_round_trip(&st, &[1, 2, 1, 1]);
        let signed_part = split_signed_part(&st, &TEST_PLATFORM_V8).unwrap();
        let expected = vec![
            split_bundle_sighash(&signed_part, 0),
            expected_group_sighash(
                &actions(2),
                ORCHARD_FLAGS_OUTPUTS_ONLY,
                -300,
                &[0xa7; 32],
                &GROUP_ACTION_ID,
                &proof(2, 0xe2),
            ),
            split_bundle_sighash(&signed_part, 2),
            expected_group_sighash(
                &actions(1),
                ORCHARD_FLAGS_SPENDS_AND_OUTPUTS,
                400,
                &[0xa8; 32],
                &GROUP_ACTION_ID,
                &proof(1, 0xe3),
            ),
        ];
        assert_eq!(every_sighash(&st), expected);
    }
    // Without group information a pool mint or burn signs the split sighash of its slot.
    let st = batch(vec![mint(1, None), burn(1, None)]);
    let signed_part = split_signed_part(&st, &TEST_PLATFORM_V8).unwrap();
    assert_eq!(
        every_sighash(&st),
        vec![
            split_bundle_sighash(&signed_part, 0),
            split_bundle_sighash(&signed_part, 1)
        ]
    );
}

#[test]
fn should_agree_on_the_sighash_of_every_shielded_batch_variant() {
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
        let n = views[0].actions.len();
        *views[0].proof = proof(n, 0xe0);
        let signed_part = split_signed_part(&st, &TEST_PLATFORM_V8).unwrap();
        assert_eq!(
            every_sighash(&st),
            vec![split_bundle_sighash(&signed_part, 0)]
        );
        if grouped {
            let StateTransition::Batch(BatchTransition::V1(b)) = &mut st else {
                unreachable!()
            };
            let BatchedTransition::Token(token) = &mut b.transitions[0] else {
                unreachable!()
            };
            let TokenBaseTransition::V0(base) = token.base_mut();
            base.using_group_info = Some(group_info(false));
            let grouped_sighash = every_sighash(&st);
            assert_ne!(
                grouped_sighash,
                vec![split_bundle_sighash(
                    &split_signed_part(&st, &TEST_PLATFORM_V8).unwrap(),
                    0
                )]
            );
        }
        covered += 1;
    }
    assert_eq!(covered, 7);
    for document in [paid_document(1), paid_document(3)] {
        for st in [
            batch(vec![document.clone()]),
            BatchTransition::V0(BatchTransitionV0 {
                transitions: vec![match document.clone() {
                    BatchedTransition::Document(doc) => doc,
                    BatchedTransition::Token(_) | BatchedTransition::Share(_) => unreachable!(),
                }],
                signature_public_key_id: 7,
                signature: vec![0x55; 65].into(),
                ..Default::default()
            })
            .into(),
        ] {
            let signed_part = split_signed_part(&st, &TEST_PLATFORM_V8).unwrap();
            assert_eq!(
                every_sighash(&st),
                vec![split_bundle_sighash(&signed_part, 0)]
            );
        }
    }
}

/// Applies `change` to the only token transition of a one-transition batch.
fn with_token(st: &StateTransition, change: impl FnOnce(&mut TokenTransition)) -> StateTransition {
    let mut st = st.clone();
    let StateTransition::Batch(BatchTransition::V1(b)) = &mut st else {
        unreachable!()
    };
    let BatchedTransition::Token(token) = &mut b.transitions[0] else {
        unreachable!()
    };
    change(token);
    st
}

fn with_mint(
    st: &StateTransition,
    change: impl FnOnce(&mut TokenMintToPoolTransitionV0),
) -> StateTransition {
    with_token(st, |token| {
        let TokenTransition::MintToPool(TokenMintToPoolTransition::V0(mint)) = token else {
            unreachable!()
        };
        change(mint)
    })
}

#[test]
fn should_keep_the_group_sighash_for_every_signer_and_change_it_with_the_action() {
    let original = batch(vec![mint(2, Some(group_info(true)))]);
    let [group_sighash] = every_sighash(&original)[..] else {
        panic!("expected one bundle")
    };
    let signed_part = split_signed_part(&original, &TEST_PLATFORM_V8).unwrap();

    // What differs between the signers of one action changes the signed part, so the identity
    // signature, and leaves the bundle's sighash alone.
    let mut signers = Vec::new();
    for (owner, nonce, key_id, fee_increase) in [
        ([0x77; 32], 5, 7, 0),
        ([0; 32], 6, 7, 0),
        ([0; 32], 5, 8, 0),
        ([0; 32], 5, 7, 9),
    ] {
        let mut st = original.clone();
        let StateTransition::Batch(BatchTransition::V1(b)) = &mut st else {
            unreachable!()
        };
        b.owner_id = owner.into();
        b.signature_public_key_id = key_id;
        b.user_fee_increase = fee_increase;
        let st = with_mint(&st, |mint| {
            let TokenBaseTransition::V0(base) = &mut mint.base;
            base.identity_contract_nonce = nonce;
        });
        signers.push(st);
    }
    for (position, is_proposer) in [(4, true), (3, false)] {
        signers.push(with_mint(&original, |mint| {
            let TokenBaseTransition::V0(base) = &mut mint.base;
            base.using_group_info = Some(GroupStateTransitionInfo {
                group_contract_position: position,
                action_is_proposer: is_proposer,
                ..group_info(true)
            });
        }));
    }
    for st in signers {
        assert_ne!(
            split_signed_part(&st, &TEST_PLATFORM_V8).unwrap(),
            signed_part
        );
        assert_eq!(every_sighash(&st), vec![group_sighash]);
    }

    // The bundle signatures are not part of what they sign.
    let resigned = with_mint(&original, |mint| {
        mint.binding_signature = [0x01; 64];
        mint.actions[0].spend_auth_sig = [0x02; 64];
    });
    assert_eq!(every_sighash(&resigned), vec![group_sighash]);

    // The action id, every input of the bundle commitment and the proof all change it.
    let mut changed: Vec<StateTransition> = vec![
        with_mint(&original, |mint| {
            let TokenBaseTransition::V0(base) = &mut mint.base;
            base.using_group_info = Some(GroupStateTransitionInfo {
                action_id: [0x46; 32].into(),
                ..group_info(true)
            });
        }),
        with_mint(&original, |mint| mint.amount += 1),
        with_mint(&original, |mint| mint.anchor[31] ^= 1),
        with_mint(&original, |mint| mint.proof[100] ^= 1),
        with_mint(&original, |mint| mint.actions.reverse()),
        with_mint(&original, |mint| {
            mint.actions.pop();
            mint.proof = proof(1, 0xe2);
        }),
        // The same mint as a burn: other flags and the opposite value balance.
        with_token(&original, |token| {
            let TokenTransition::MintToPool(TokenMintToPoolTransition::V0(mint)) = token else {
                unreachable!()
            };
            *token = TokenTransition::BurnFromPool(TokenBurnFromPoolTransition::V0(
                TokenBurnFromPoolTransitionV0 {
                    base: mint.base.clone(),
                    amount: mint.amount,
                    actions: mint.actions.clone(),
                    anchor: mint.anchor,
                    proof: mint.proof.clone(),
                    binding_signature: mint.binding_signature,
                    public_note: None,
                },
            ));
        }),
    ];
    for index in 0..2 {
        for byte in [0, 17, 31] {
            changed.push(with_mint(&original, |m| {
                m.actions[index].nullifier[byte] ^= 1
            }));
            changed.push(with_mint(&original, |m| m.actions[index].rk[byte] ^= 1));
            changed.push(with_mint(&original, |m| m.actions[index].cmx[byte] ^= 1));
            changed.push(with_mint(&original, |m| m.actions[index].cv_net[byte] ^= 1));
        }
        for byte in [0, 31, 32, 83, 84, 119, 120, 135, 136, 215] {
            changed.push(with_mint(&original, |m| {
                m.actions[index].encrypted_note[byte] ^= 1
            }));
        }
    }
    let mut seen = vec![group_sighash];
    for st in &changed {
        let [sighash] = every_sighash(st)[..] else {
            panic!("expected one bundle")
        };
        assert!(!seen.contains(&sighash));
        seen.push(sighash);
    }
}

#[test]
fn should_refuse_the_sighash_of_a_legacy_claim() {
    let TokenClaimToPoolTransition::V0(mut claim) = claims::fixture() else {
        panic!("expected legacy claim")
    };
    claim.proof = proof(1, 0xe0);
    let st = batch(vec![BatchedTransition::Token(
        TokenTransition::ClaimToPool(TokenClaimToPoolTransition::V0(claim)),
    )]);
    assert_write_error(split_bundle_sighashes(&st, &TEST_PLATFORM_V8));
}
