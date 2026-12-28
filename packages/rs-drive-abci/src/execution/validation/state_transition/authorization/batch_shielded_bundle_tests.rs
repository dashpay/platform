//! Replay each signed batch twice in independent transactions on the same pre-state.
//! The fixture commits only after comparing the complete results, fees and GroveDB roots.

use super::batch_shielded_bundle::{batch_bundles, batch_bundles_mut};
use super::shielded_bundle::put_back_shielded_witness;
use super::tests::WitnessOmitted;
use super::ExecutionInput;
use crate::execution::check_tx::CheckTxLevel;
use crate::execution::validation::state_transition::processor::traits::shielded_proof::StateTransitionShieldedProofValidationV0;
use crate::execution::validation::state_transition::processor::v1::shielded_tests::execute;
use crate::execution::validation::state_transition::processor::v1::tests::{signed_with, state_at};
use crate::execution::validation::state_transition::state_transitions::test_helpers::create_dummy_serialized_action;
use crate::platform_types::platform::PlatformRef;
use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::TempPlatform;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::codes::ErrorWithCode;
use dpp::identity::IdentityPublicKey;
use dpp::serialization::PlatformSerializable;
use dpp::shielded::compute_shielded_verification_fee;
use dpp::shielded::serialized_actions_digest;
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::batched_transition::{
    token_transition::TokenTransitionV0Methods, BatchedTransitionRef,
};
use dpp::state_transition::batch_transition::batched_transition::{
    BatchedTransition, DocumentDeleteTransition, DocumentTransition,
};
use dpp::state_transition::batch_transition::document_base_transition::{
    v1::DocumentBaseTransitionV1, v2::DocumentBaseTransitionV2, DocumentBaseTransition,
};
use dpp::state_transition::batch_transition::document_delete_transition::v0::DocumentDeleteTransitionV0;
use dpp::state_transition::batch_transition::token_base_transition::v0::v0_methods::TokenBaseTransitionV0Methods;
use dpp::state_transition::batch_transition::{
    BatchTransition, BatchTransitionV0, BatchTransitionV1,
};
use dpp::state_transition::StateTransition;
use dpp::tokens::token_payment_info::{
    v1::{TokenPaymentInfoV1, TokenShieldedPayment},
    TokenPaymentInfo,
};
use dpp::version::PlatformVersion;
use platform_version::version::mocks::v9_test::TEST_PLATFORM_V9;
use platform_version::version::mocks::{v7_test::TEST_PLATFORM_V7, v8_test::TEST_PLATFORM_V8};
use platform_version::version::v16::PLATFORM_V16;
use simple_signer::signer::SimpleSigner;

thread_local! {
    pub(in crate::execution::validation::state_transition) static BUNDLE_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(in crate::execution::validation::state_transition) static PUBLIC_INPUT_MEMBER: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

fn assert_stripped(transition: &StateTransition) -> ExecutionInput {
    let input = ExecutionInput::from_legacy_form(transition, 0, &TEST_PLATFORM_V7).unwrap();
    let StateTransition::Batch(original) = transition else {
        panic!("expected a batch")
    };
    let StateTransition::Batch(stripped) = input.state_transition() else {
        panic!("expected a batch")
    };
    for (index, member) in original.transitions_iter().enumerate() {
        let expected = match member {
            BatchedTransitionRef::Token(token) if token.base().using_group_info().is_some() => {
                Some(serialized_actions_digest(
                    token.shielded_pool_actions().unwrap(),
                ))
            }
            _ => None,
        };
        assert_eq!(input.group_actions_digests().get(&index).copied(), expected);
    }
    let original = batch_bundles(original);
    let stripped = batch_bundles(stripped);
    assert!(!original.is_empty());
    assert_eq!(original.len(), stripped.len());
    for (signed, shape) in original.iter().zip(stripped) {
        assert_eq!(shape.actions.len(), signed.actions.len());
        assert_eq!(shape.proof, vec![0; signed.proof.len()]);
        assert_eq!(shape.binding_signature, &[0; 64]);
        assert!(shape.actions.iter().all(|a| a.spend_auth_sig == [0; 64]));
    }
    let mut restored = input.state_transition().clone();
    assert!(put_back_shielded_witness(transition, &mut restored));
    restored.set_signature(transition.signature().cloned().unwrap_or_default());
    assert_eq!(&restored, transition);
    input
}

#[test]
fn should_strip_document_payments_in_both_batch_and_document_base_versions() {
    let info = Some(TokenPaymentInfo::V1(TokenPaymentInfoV1 {
        shielded_payment: Box::new(TokenShieldedPayment {
            actions: vec![create_dummy_serialized_action()],
            proof: vec![5; 13],
            binding_signature: [6; 64],
            ..Default::default()
        }),
        ..Default::default()
    }));
    let documents = [
        DocumentBaseTransition::V1(DocumentBaseTransitionV1 {
            token_payment_info: info.clone(),
            ..Default::default()
        }),
        DocumentBaseTransition::V2(DocumentBaseTransitionV2 {
            token_payment_info: info,
            ..Default::default()
        }),
    ]
    .map(|base| {
        DocumentTransition::Delete(DocumentDeleteTransition::V0(DocumentDeleteTransitionV0 {
            base,
        }))
    });
    for batch in [
        BatchTransition::V0(BatchTransitionV0 {
            transitions: documents.to_vec(),
            ..Default::default()
        }),
        BatchTransition::V1(BatchTransitionV1 {
            transitions: documents.map(BatchedTransition::Document).to_vec(),
            ..Default::default()
        }),
    ] {
        let transition = StateTransition::Batch(batch);
        let input = assert_stripped(&transition);
        assert!(input.group_actions_digests().is_empty());
        let mut wrong_shape = transition.clone();
        let StateTransition::Batch(batch) = &mut wrong_shape else {
            unreachable!()
        };
        batch_bundles_mut(batch)[1].proof.push(0);
        let mut stripped = input.state_transition().clone();
        assert!(!put_back_shielded_witness(&wrong_shape, &mut stripped));
        assert_eq!(input.state_transition(), &stripped);
    }
}

/// `None` expects success. A code requires a paid refusal with that exact consensus error.
pub(in crate::execution::validation::state_transition) fn assert_batch_outcome(
    platform: &TempPlatform<MockCoreRPCLike>,
    transition: &StateTransition,
    paid_error: Option<u32>,
) {
    let input = assert_stripped(transition);
    if paid_error.is_none() {
        // Replacing the verifier with one holding no witness must change neither the
        // successful action nor the operations charged for it.
        let witnessed = execute(platform, &input, transition);
        assert!(witnessed.0.is_empty() && witnessed.1.is_some());
        assert_eq!(execute(platform, &input, &WitnessOmitted), witnessed);
    }
    let raw = [transition.serialize_to_bytes().unwrap()];
    let process = |version: &PlatformVersion| {
        let state = state_at(platform, version.protocol_version);
        let tx = platform.drive.grove.start_transaction();
        let result = platform
            .platform
            .process_raw_state_transitions(
                &raw,
                &state,
                &BlockInfo::default(),
                &tx,
                version,
                false,
                None,
            )
            .unwrap();
        let root = platform
            .drive
            .grove
            .root_hash(Some(&tx), &version.drive.grove_version)
            .unwrap()
            .unwrap();
        (result.into_execution_results(), root)
    };
    let network = process(&PLATFORM_V16);
    assert_eq!(
        network,
        process(&TEST_PLATFORM_V9),
        "legacy processor parity"
    );
    let mock = process(&TEST_PLATFORM_V7);
    assert_eq!(network, mock, "execution result, fees and state root");
    match network.0.as_slice() {
        [StateTransitionExecutionResult::SuccessfulExecution { .. }] => {
            assert_eq!(paid_error, None)
        }
        [StateTransitionExecutionResult::PaidConsensusError {
            error, actual_fees, ..
        }] => {
            assert_eq!(Some(error.code()), paid_error, "{error:?}");
            assert!(actual_fees.processing_fee > 0);
            if error.code() == 41107 {
                assert_eq!(
                    network,
                    process(&TEST_PLATFORM_V8),
                    "enabling split transactions preserves legacy moderation fees and root"
                );
                // A banned document writer pays the nonce bump before any bundle is priced.
                assert!(
                    actual_fees.processing_fee
                        < compute_shielded_verification_fee(1, &PLATFORM_V16).unwrap()
                );
            }
        }
        other => panic!("unexpected execution result {other:?}"),
    }
}

pub(in crate::execution::validation::state_transition) async fn assert_batch_authorization(
    platform: &TempPlatform<MockCoreRPCLike>,
    transition: &StateTransition,
    signer: &SimpleSigner,
    key: &IdentityPublicKey,
) {
    // Admission still receives the witnessed legacy form and keeps its state-dependent skips.
    assert_eq!(
        transition
            .validate_shielded_proof(&TEST_PLATFORM_V9)
            .unwrap()
            .errors,
        transition
            .validate_shielded_proof(&TEST_PLATFORM_V7)
            .unwrap()
            .errors,
    );
    let state = state_at(platform, TEST_PLATFORM_V7.protocol_version);
    let result = platform
        .check_tx(
            &transition.serialize_to_bytes().unwrap(),
            CheckTxLevel::Recheck,
            &PlatformRef {
                drive: &platform.drive,
                state: &state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            },
            &TEST_PLATFORM_V7,
        )
        .unwrap();
    assert!(result.is_valid(), "legacy recheck: {:?}", result.errors);
    assert_batch_outcome(platform, transition, None);
    let mut bad = transition.clone();
    let StateTransition::Batch(batch) = &mut bad else {
        panic!("expected a batch")
    };
    batch_bundles_mut(batch)[0].proof[0] ^= 1;
    // The identity signs the changed proof. Only the bundle verification can refuse it.
    let bad = signed_with(bad, signer, key).await;
    assert_batch_outcome(platform, &bad, Some(40902));
}

pub(in crate::execution::validation::state_transition) async fn assert_changed_group_actions(
    platform: &TempPlatform<MockCoreRPCLike>,
    confirmation: &StateTransition,
    signer: &SimpleSigner,
    key: &IdentityPublicKey,
) {
    let mut changed = confirmation.clone();
    let StateTransition::Batch(batch) = &mut changed else {
        panic!("expected a batch")
    };
    batch_bundles_mut(batch)[0].actions[0].spend_auth_sig[0] ^= 1;
    // The stored digest comparison must precede verification of the now bad signature.
    let changed = signed_with(changed, signer, key).await;
    assert_batch_outcome(platform, &changed, Some(40804));
}
