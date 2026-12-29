use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::authorization::ExecutionInput;
use crate::execution::validation::state_transition::batch::validate_batch_basic_structure;
use crate::execution::validation::state_transition::processor::identity_nonces::StateTransitionIdentityNonceValidationV0;
use crate::execution::validation::state_transition::state_transitions::test_helpers::create_dummy_serialized_action;
use crate::execution::validation::state_transition::tests::{
    process_test_state_transition, setup_identity,
};
use crate::platform_types::platform::PlatformStateRef;
use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult::UnpaidConsensusError;
use crate::test::helpers::setup::TestPlatformBuilder;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::basic::BasicError;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::group::GroupStateTransitionInfo;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_nonce::MergeIdentityNonceResult;
use dpp::identity::SecurityLevel;
use dpp::prelude::Identifier;
use dpp::shielded::serialized_actions_digest;
use dpp::state_transition::batch_transition::batched_transition::{
    DocumentDeleteTransition, DocumentTransition, TokenTransition,
};
use dpp::state_transition::batch_transition::document_base_transition::v0::DocumentBaseTransitionV0;
use dpp::state_transition::batch_transition::document_delete_transition::v0::DocumentDeleteTransitionV0;
use dpp::state_transition::batch_transition::token_base_transition::v0::TokenBaseTransitionV0;
use dpp::state_transition::batch_transition::token_mint_to_pool_transition::{
    TokenMintToPoolTransition, TokenMintToPoolTransitionV0,
};
use dpp::state_transition::batch_transition::{
    BatchTransition, BatchTransitionV0, BatchTransitionV1,
};
use dpp::state_transition::StateTransition;
use dpp::tokens::calculate_token_id;
use dpp::version::{DefaultForPlatformVersion, PlatformVersion};
use platform_version::version::mocks::v11_test::TEST_PLATFORM_V11;
use platform_version::version::mocks::v7_test::TEST_PLATFORM_V7;

fn deletes(
    owner_id: Identifier,
    contract: Identifier,
    legacy: bool,
    nonces: &[u64],
) -> BatchTransition {
    let documents: Vec<_> = nonces
        .iter()
        .enumerate()
        .map(|(index, &nonce)| {
            DocumentTransition::Delete(DocumentDeleteTransition::V0(DocumentDeleteTransitionV0 {
                base: DocumentBaseTransitionV0 {
                    data_contract_id: contract,
                    identity_contract_nonce: nonce,
                    id: Identifier::new([index as u8; 32]),
                    document_type_name: "doc".to_string(),
                }
                .into(),
            }))
        })
        .collect();
    if legacy {
        BatchTransition::V0(BatchTransitionV0 {
            owner_id,
            transitions: documents,
            ..Default::default()
        })
    } else {
        BatchTransition::V1(BatchTransitionV1 {
            owner_id,
            transitions: documents.into_iter().map(Into::into).collect(),
            ..Default::default()
        })
    }
}

#[tokio::test]
async fn should_refuse_a_signed_oversized_batch_with_the_versions_first_error() {
    for version in [PlatformVersion::get(15).unwrap(), PlatformVersion::latest()] {
        let mut platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(version.protocol_version)
            .build_with_mock_rpc()
            .set_initial_state_structure();
        let (identity, signer, key) = setup_identity(&mut platform, 401, 100_000_000_000);
        let contract = Identifier::new([5; 32]);
        let state = platform.state.load_full();
        platform
            .drive
            .merge_identity_contract_nonce(
                identity.id().to_buffer(),
                contract.to_buffer(),
                1,
                &BlockInfo::default(),
                true,
                None,
                &mut vec![],
                version,
            )
            .unwrap();
        for legacy in [false, true] {
            for first in [1, 2] {
                let cap = if legacy {
                    1
                } else {
                    version.system_limits.max_transitions_in_documents_batch
                };
                let nonces: Vec<_> = (first..=first + u64::from(cap)).collect();
                let mut signed: StateTransition =
                    deletes(identity.id(), contract, legacy, &nonces).into();
                signed
                    .sign_external(&key, &signer, Some(|_, _| Ok(SecurityLevel::HIGH)))
                    .await
                    .unwrap();
                let result = process_test_state_transition(&mut platform, signed, &state, version)
                    .into_execution_results();
                if version.protocol_version == 15 && first == 1 {
                    assert!(
                        matches!(result.as_slice(), [UnpaidConsensusError(ConsensusError::StateError(
                        StateError::InvalidIdentityNonceError(error)))] if error.error == MergeIdentityNonceResult::NonceAlreadyPresentAtTip),
                        "{result:?}"
                    );
                } else {
                    assert!(
                        matches!(result.as_slice(), [UnpaidConsensusError(ConsensusError::BasicError(
                        BasicError::MaxDocumentsTransitionsExceededError(error)))] if error.max_transitions() == cap),
                        "{result:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn should_check_batch_order_with_and_without_the_execution_digest_map() {
    let mut version = TEST_PLATFORM_V7;
    version.system_limits.max_transitions_in_documents_batch = 2;
    let batch = deletes(
        Identifier::new([1; 32]),
        Identifier::new([5; 32]),
        false,
        &[2, 1],
    );
    let input = ExecutionInput::from_legacy_form(&batch.clone().into(), 0, &version).unwrap();
    let StateTransition::Batch(content) = input.state_transition() else {
        panic!("expected batch content")
    };
    for (body, execution) in [(&batch, None), (content, Some(&input))] {
        let result = validate_batch_basic_structure(body, execution, &version).unwrap();
        assert!(matches!(result.errors.as_slice(),
            [ConsensusError::BasicError(BasicError::NonIncreasingBatchNonceError(error))]
            if error.item_index() == 1));
    }
}

#[test]
fn should_use_the_wire_index_for_a_group_mint_after_a_document() {
    let mut version = TEST_PLATFORM_V7;
    version.system_limits.max_transitions_in_documents_batch = 2;
    let owner = Identifier::new([1; 32]);
    let contract = Identifier::new([5; 32]);
    let token_id = calculate_token_id(contract.as_bytes(), 0);
    let actions = vec![create_dummy_serialized_action()];
    let digest = serialized_actions_digest(&actions);
    let nonce = 2;
    let amount = 10;
    let action_id = TokenMintToPoolTransition::calculate_action_id_with_fields(
        &token_id,
        owner.as_bytes(),
        nonce,
        amount,
        &digest,
    );
    let mint = TokenMintToPoolTransitionV0 {
        base: TokenBaseTransitionV0 {
            identity_contract_nonce: nonce,
            token_contract_position: 0,
            data_contract_id: contract,
            token_id: token_id.into(),
            using_group_info: Some(GroupStateTransitionInfo {
                group_contract_position: 0,
                action_id,
                action_is_proposer: true,
            }),
        }
        .into(),
        amount,
        actions,
        anchor: [1; 32],
        proof: vec![2; 8],
        binding_signature: [3; 64],
        public_note: None,
    };
    let BatchTransition::V1(mut batch) = deletes(owner, contract, false, &[1]) else {
        panic!("expected a V1 batch")
    };
    batch
        .transitions
        .push(TokenTransition::MintToPool(mint.into()).into());
    let batch = BatchTransition::V1(batch);
    let input = ExecutionInput::from_legacy_form(&batch.clone().into(), 0, &version).unwrap();
    let StateTransition::Batch(content) = input.state_transition() else {
        panic!("expected batch content")
    };
    // The only bundle is in slot zero, but the proposal is the second wire item.
    assert_eq!(input.group_actions_digests(), &[(1, digest)].into());
    for (body, execution) in [(&batch, None), (content, Some(&input))] {
        let result = validate_batch_basic_structure(body, execution, &version).unwrap();
        assert!(result.is_valid(), "{:?}", result.errors);
    }
}

#[test]
fn should_check_count_before_nonce_reads_only_from_generation_one() {
    let mut platform = TestPlatformBuilder::new()
        .with_latest_protocol_version()
        .build_with_mock_rpc()
        .set_initial_state_structure();
    let (identity, _, _) = setup_identity(&mut platform, 401, 1_000_000);
    let owner_id = identity.id();
    let contract = Identifier::new([5; 32]);
    let state = platform.state.load();
    let view = PlatformStateRef {
        drive: &platform.drive,
        config: &platform.config,
        state: &state,
    };
    let block = BlockInfo::default();
    let previous = PlatformVersion::get(15).unwrap();
    let latest = PlatformVersion::latest();
    let check = |legacy: bool, nonces: &[u64], reads: usize, version: &PlatformVersion| {
        let batch = deletes(owner_id, contract, legacy, nonces);
        let mut context =
            StateTransitionExecutionContext::default_for_platform_version(version).unwrap();
        let result = batch
            .validate_identity_nonces(&view, &block, None, &mut context, version)
            .unwrap();
        assert_eq!(context.operations_slice().len(), reads);
        result.errors
    };
    for legacy in [false, true] {
        assert!(check(legacy, &[0], 1, previous).is_empty());
        assert!(matches!(check(legacy, &[0], 1, latest).as_slice(),
            [ConsensusError::StateError(StateError::InvalidIdentityNonceError(error))]
            if error.error == MergeIdentityNonceResult::InvalidNonce));
    }

    // Skip 1 and advance by 23. Its missing bit survives exactly 24 places below the tip.
    for nonce in [2, 25] {
        assert!(!platform
            .drive
            .merge_identity_contract_nonce(
                owner_id.to_buffer(),
                contract.to_buffer(),
                nonce,
                &block,
                true,
                None,
                &mut vec![],
                latest,
            )
            .unwrap()
            .is_error());
    }
    for legacy in [false, true] {
        assert!(matches!(check(legacy, &[25, 26], 1, previous).as_slice(),
            [ConsensusError::StateError(StateError::InvalidIdentityNonceError(error))]
            if error.error == MergeIdentityNonceResult::NonceAlreadyPresentAtTip));
        let cap = if legacy {
            1
        } else {
            latest.system_limits.max_transitions_in_documents_batch
        };
        let oversized: Vec<_> = (25..=25 + u64::from(cap)).collect();
        assert!(matches!(check(legacy, &oversized, 0, latest).as_slice(),
            [ConsensusError::BasicError(BasicError::MaxDocumentsTransitionsExceededError(error))]
            if error.max_transitions() == cap));
        assert!(check(legacy, &[1], 1, previous).is_empty());
        assert!(matches!(check(legacy, &[1], 1, latest).as_slice(),
            [ConsensusError::StateError(StateError::InvalidIdentityNonceError(error))]
            if error.error == MergeIdentityNonceResult::NonceTooFarInPast));
        assert!(check(legacy, &[3], 1, latest).is_empty());
    }
    assert!(matches!(check(true, &[26, 27], 0, latest).as_slice(),
        [ConsensusError::BasicError(BasicError::MaxDocumentsTransitionsExceededError(error))]
        if error.max_transitions() == 1));
    assert!(matches!(check(false, &[26, 27], 0, latest).as_slice(),
        [ConsensusError::BasicError(BasicError::MaxDocumentsTransitionsExceededError(error))]
        if error.max_transitions() == 1));

    let enabled = &TEST_PLATFORM_V11;
    assert!(check(false, &[26, 27], 2, enabled).is_empty());
    // The second nonce would fit after merging the first. It must fit the starting window.
    assert!(matches!(check(false, &[26, 50], 2, enabled).as_slice(),
        [ConsensusError::StateError(StateError::InvalidIdentityNonceError(error))]
        if error.error == MergeIdentityNonceResult::NonceTooFarInFuture));
    for pair in [[27, 26], [26, 26]] {
        assert!(matches!(check(false, &pair, 2, enabled).as_slice(),
            [ConsensusError::BasicError(BasicError::NonIncreasingBatchNonceError(error))]
            if error.item_index() == 1));
    }
}
