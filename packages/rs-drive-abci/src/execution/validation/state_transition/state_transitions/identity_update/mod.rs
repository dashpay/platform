pub(crate) mod added_key_proofs_of_possession;
pub(crate) mod advanced_structure;
mod basic_structure;
mod nonce;
mod state;

use dpp::address_funds::PlatformAddress;
use dpp::block::block_info::BlockInfo;
use dpp::dashcore::Network;
use dpp::fee::Credits;
use dpp::prelude::AddressNonce;
use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;
use dpp::validation::{ConsensusValidationResult, SimpleConsensusValidationResult};
use dpp::version::PlatformVersion;
use drive::state_transition_action::StateTransitionAction;
use std::collections::BTreeMap;

use drive::grovedb::TransactionArg;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;

use crate::platform_types::platform::PlatformRef;
use crate::rpc::core::CoreRPCLike;

use crate::execution::validation::state_transition::authorization::{
    ProofOfPossessionMessage, StateTransitionAuthorization,
};
use crate::execution::validation::state_transition::identity_update::advanced_structure::v0::IdentityUpdateStateTransitionIdentityAndSignaturesValidationV0;
use crate::execution::validation::state_transition::identity_update::advanced_structure::v1::IdentityUpdateStateTransitionIdentityAndSignaturesValidationV1;
use crate::execution::validation::state_transition::identity_update::advanced_structure::v2::IdentityUpdateStateTransitionIdentityAndSignaturesValidationV2;
use crate::execution::validation::state_transition::identity_update::basic_structure::v0::IdentityUpdateStateTransitionStructureValidationV0;
use crate::execution::validation::state_transition::identity_update::state::v0::IdentityUpdateStateTransitionStateValidationV0;
use crate::execution::validation::state_transition::identity_update::state::v1::IdentityUpdateStateTransitionStateValidationV1;
use crate::execution::validation::state_transition::identity_update::state::v2::IdentityUpdateStateTransitionStateValidationV2;
use crate::execution::validation::state_transition::processor::basic_structure::StateTransitionBasicStructureValidationV0;
use crate::execution::validation::state_transition::processor::state::StateTransitionStateValidation;
use crate::execution::validation::state_transition::transformer::StateTransitionActionTransformer;
use crate::execution::validation::state_transition::ValidationMode;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use dpp::identity::PartialIdentity;

impl StateTransitionActionTransformer for IdentityUpdateTransition {
    fn transform_into_action<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        _block_info: &BlockInfo,
        _remaining_address_input_balances: &Option<
            BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        >,
        _validation_mode: ValidationMode,
        _execution_context: &mut StateTransitionExecutionContext,
        _tx: TransactionArg,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        let platform_version = platform.state.current_platform_version()?;

        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .identity_update_state_transition
            .transform_into_action
        {
            0 => self.transform_into_action_v0(),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "identity update transition: transform_into_action".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }
}

/// A trait for the advanced structure validation of an identity update, which reads the
/// identity the update was signed for
pub(in crate::execution::validation::state_transition) trait StateTransitionAdvancedStructureValidationForIdentityUpdateTransition
{
    /// The revision the update moves the identity to, and the proofs of possession of the keys
    /// it adds, over the message for the transition form. From generation 2
    /// `authorization` verifies the proofs; the earlier generations read them from `self`.
    fn validate_advanced_structure_for_identity_update_transition<'a>(
        &self,
        message: impl Into<ProofOfPossessionMessage<'a>>,
        identity: &PartialIdentity,
        authorization: &dyn StateTransitionAuthorization,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error>;
}

impl StateTransitionAdvancedStructureValidationForIdentityUpdateTransition
    for IdentityUpdateTransition
{
    fn validate_advanced_structure_for_identity_update_transition<'a>(
        &self,
        message: impl Into<ProofOfPossessionMessage<'a>>,
        identity: &PartialIdentity,
        authorization: &dyn StateTransitionAuthorization,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        let ProofOfPossessionMessage {
            form,
            bytes: signable_bytes,
        } = message.into();
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .identity_update_state_transition
            .advanced_structure
        {
            Some(0) => self.validate_identity_update_state_transition_signatures_v0(
                signable_bytes.into_owned(),
                identity,
                execution_context,
            ),
            Some(1) => self.validate_identity_update_state_transition_signatures_v1(
                signable_bytes.into_owned(),
                identity,
                execution_context,
                platform_version,
            ),
            Some(2) => self.validate_identity_update_state_transition_signatures_v2(
                &signable_bytes,
                identity,
                form,
                authorization,
                execution_context,
                platform_version,
            ),
            Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "identity update transition: validate_advanced_structure".to_string(),
                known_versions: vec![0, 1, 2],
                received: version,
            })),
            None => Err(Error::Execution(ExecutionError::VersionNotActive {
                method: "identity update transition: validate_advanced_structure".to_string(),
                known_versions: vec![0, 1, 2],
            })),
        }
    }
}

impl StateTransitionBasicStructureValidationV0 for IdentityUpdateTransition {
    fn validate_basic_structure(
        &self,
        _network_type: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .identity_update_state_transition
            .basic_structure
        {
            Some(0) => self.validate_basic_structure_v0(platform_version),
            Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "identity update transition: validate_basic_structure".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Execution(ExecutionError::VersionNotActive {
                method: "identity update transition: validate_basic_structure".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}

impl StateTransitionStateValidation for IdentityUpdateTransition {
    fn validate_state<C: CoreRPCLike>(
        &self,
        _action: Option<StateTransitionAction>,
        platform: &PlatformRef<C>,
        _validation_mode: ValidationMode,
        block_info: &BlockInfo,
        execution_context: &mut StateTransitionExecutionContext,
        tx: TransactionArg,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        let platform_version = platform.state.current_platform_version()?;
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .identity_update_state_transition
            .state
        {
            0 => self.validate_state_v0(platform, tx, platform_version),
            1 => self.validate_state_v1(
                platform,
                block_info,
                execution_context,
                tx,
                platform_version,
            ),
            2 => self.validate_state_v2(
                platform,
                block_info,
                execution_context,
                tx,
                platform_version,
            ),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "identity update transition: validate_state".to_string(),
                known_versions: vec![0, 1, 2],
                received: version,
            })),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::config::{PlatformConfig, PlatformTestConfig};
    use crate::execution::validation::state_transition::tests::{
        setup_add_key_to_identity, setup_identity_return_master_key,
    };
    use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
    use crate::test::helpers::contract_groups::{register_group, single_owner_info};
    use crate::test::helpers::setup::TestPlatformBuilder;
    use assert_matches::assert_matches;
    use dpp::block::block_info::BlockInfo;
    use dpp::consensus::codes::ErrorWithCode;
    use dpp::consensus::ConsensusError;
    use dpp::dash_to_credits;
    use dpp::dashcore::crypto::ecdsa::EcdsaSecretKey;
    use dpp::dashcore::key::rand::rngs::StdRng as SecpStdRng;
    use dpp::dashcore::key::rand::SeedableRng as _;
    use dpp::dashcore::signer;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::identifier::Identifier;
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::contract_bounds::ContractBounds;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::signer::Signer;
    use dpp::identity::KeyType::ECDSA_SECP256K1;
    use dpp::identity::{KeyType, Purpose, SecurityLevel};
    use dpp::serialization::{PlatformSerializable, Signable};
    use dpp::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
    use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;
    use dpp::state_transition::proof_result::StateTransitionProofResult;
    use dpp::state_transition::public_key_in_creation::v0::IdentityPublicKeyInCreationV0;
    use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
    use dpp::state_transition::StateTransition;
    use dpp::util::ecdsa::random_secret_key;
    use dpp::util::ml_dsa_65;
    use drive::drive::Drive;
    use platform_version::version::PlatformVersion;
    use rand::rngs::StdRng;
    use rand::SeedableRng;

    #[tokio::test]
    async fn test_identity_update_that_disables_an_authentication_key() {
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let platform_version = PlatformVersion::latest();

        let mut platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .build_with_mock_rpc()
            .set_genesis_state();

        let (identity, signer, _, key) =
            setup_identity_return_master_key(&mut platform, 958, dash_to_credits!(0.1));

        let platform_state = platform.state.load();

        let update_transition: IdentityUpdateTransition = IdentityUpdateTransitionV0 {
            identity_id: identity.id(),
            revision: 1,
            nonce: 1,
            add_public_keys: vec![],
            disable_public_keys: vec![1],
            user_fee_increase: 0,
            signature_public_key_id: key.id(),
            signature: Default::default(),
        }
        .into();

        let mut update_transition: StateTransition = update_transition.into();

        let data = update_transition
            .signable_bytes()
            .expect("expected signable bytes");
        update_transition.set_signature(
            signer
                .sign(&key, data.as_slice())
                .await
                .expect("expected to sign"),
        );

        let update_transition_bytes = update_transition
            .serialize_to_bytes()
            .expect("expected to serialize");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![update_transition_bytes.clone()],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                true,
                None,
            )
            .expect("expected to process state transition");

        assert_eq!(processing_result.valid_count(), 1);

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");

        let issues = platform
            .drive
            .grove
            .visualize_verify_grovedb(None, true, false, &platform_version.drive.grove_version)
            .expect("expected to have no issues");

        assert_eq!(issues.len(), 0);
    }

    #[tokio::test]
    async fn test_identity_update_that_adds_an_authentication_key() {
        let platform_version = PlatformVersion::latest();

        let mut platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();

        let (identity, signer, _, key) =
            setup_identity_return_master_key(&mut platform, 958, dash_to_credits!(0.1));

        let platform_state = platform.state.load();

        let new_key_seed = [0x24; 32];

        let mut new_key = IdentityPublicKeyInCreationV0 {
            id: 2,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            key_type: KeyType::ML_DSA_65,
            read_only: false,
            data: ml_dsa_65::public_key_from_seed(&new_key_seed).into(),
            signature: Default::default(),
            contract_bounds: None,
        };

        let update_transition: IdentityUpdateTransition = IdentityUpdateTransitionV0 {
            identity_id: identity.id(),
            revision: 1,
            nonce: 1,
            add_public_keys: vec![IdentityPublicKeyInCreation::V0(new_key.clone())],
            disable_public_keys: vec![],
            user_fee_increase: 0,
            signature_public_key_id: key.id(),
            signature: Default::default(),
        }
        .into();

        let update_transition: StateTransition = update_transition.into();

        let signable_bytes = update_transition
            .signable_bytes()
            .expect("expected signable bytes");
        let signature = ml_dsa_65::sign(&signable_bytes, &new_key_seed).expect("expected to sign");

        new_key.signature = signature.into();

        let update_transition: IdentityUpdateTransition = IdentityUpdateTransitionV0 {
            identity_id: identity.id(),
            revision: 1,
            nonce: 1,
            add_public_keys: vec![IdentityPublicKeyInCreation::V0(new_key)],
            disable_public_keys: vec![],
            user_fee_increase: 0,
            signature_public_key_id: key.id(),
            signature: Default::default(),
        }
        .into();

        let mut update_transition: StateTransition = update_transition.into();

        update_transition.set_signature(
            signer
                .sign(&key, signable_bytes.as_slice())
                .await
                .expect("expected to sign"),
        );

        let update_transition_bytes = update_transition
            .serialize_to_bytes()
            .expect("expected to serialize");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![update_transition_bytes.clone()],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                true,
                None,
            )
            .expect("expected to process state transition");

        assert_matches!(
            processing_result.execution_results().as_slice(),
            [StateTransitionExecutionResult::SuccessfulExecution { .. }]
        );

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit transaction");

        let proof_result = platform
            .platform
            .drive
            .prove_state_transition(&update_transition, None, platform_version)
            .map_err(|e| e.to_string())
            .expect("expected to create proof");

        if let Some(proof_error) = proof_result.first_error() {
            panic!("proof_result is not valid with error {}", proof_error);
        }

        let proof_data = proof_result
            .into_data()
            .map_err(|e| e.to_string())
            .expect("expected to get proof data");

        let (_, verification_result) = Drive::verify_state_transition_was_executed_with_proof(
            &update_transition,
            &BlockInfo::default(),
            &proof_data,
            &|_id: &Identifier| Ok(None),
            platform_version,
        )
        .map(|(root_hash, outcome)| {
            // From prover version 1 the proof carries the owner's balance.
            assert_eq!(
                outcome.owner_balance().is_some(),
                platform_version.drive.methods.prove.prove_state_transition >= 1,
                "the proof carries the owner's balance exactly from prover version 1"
            );
            (root_hash, outcome.into_result())
        })
        .map_err(|e| e.to_string())
        .expect("expected to verify state transition");

        let StateTransitionProofResult::VerifiedPartialIdentity(_document) = verification_result
        else {
            panic!(
                "verification_result expected partial identity, but got: {:?}",
                verification_result
            );
        };
    }

    #[test]
    fn should_retain_contract_lookup_fees_only_after_activation() {
        use super::*;
        use crate::execution::types::execution_operation::ValidationOperation;
        use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContextMethodsV0;
        use dpp::data_contract::factory::DataContractFactory;
        use dpp::platform_value::platform_value;
        use dpp::version::DefaultForPlatformVersion;

        for protocol in [13, 14] {
            let version = PlatformVersion::get(protocol).unwrap();
            let mut platform = TestPlatformBuilder::new()
                .with_initial_protocol_version(protocol)
                .build_with_mock_rpc()
                .set_genesis_state();
            let (identity, _, _, master) =
                setup_identity_return_master_key(&mut platform, 958, dash_to_credits!(0.1));
            let factory = DataContractFactory::new(protocol).unwrap();
            let contract = factory
                .create_with_value_config(
                    identity.id(),
                    1,
                    platform_value!({
                        "note": { "type": "object", "requiresIdentityDecryptionBoundedKey": 0_u64,
                            "properties": {"text": {"type": "string", "maxLength": 64, "position": 0}}, "additionalProperties": false }
                    }),
                    None,
                    None,
                )
                .unwrap()
                .data_contract_owned();
            platform
                .drive
                .apply_contract(&contract, BlockInfo::default(), true, None, None, version)
                .unwrap();
            let state = platform.state.load();
            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };
            for missing in [false, true] {
                let id = if missing {
                    Identifier::from([0x73; 32])
                } else {
                    contract.id()
                };
                platform.drive.cache.data_contracts.clear();
                let expected = platform
                    .drive
                    .get_system_or_user_contract_with_fee(
                        id.to_buffer(),
                        &BlockInfo::default().epoch,
                        None,
                        version,
                    )
                    .unwrap();
                let expected_fee = expected.fee().unwrap().clone();
                assert!(expected_fee.processing_fee > 0);
                platform.drive.cache.data_contracts.clear();
                let update: IdentityUpdateTransition = IdentityUpdateTransitionV0 {
                    identity_id: identity.id(),
                    revision: 1,
                    nonce: 1,
                    add_public_keys: vec![IdentityPublicKeyInCreationV0 {
                        id: 2,
                        purpose: Purpose::DECRYPTION,
                        security_level: SecurityLevel::HIGH,
                        key_type: KeyType::ECDSA_HASH160,
                        data: vec![0x74; 20].into(),
                        read_only: false,
                        signature: Default::default(),
                        contract_bounds: Some(ContractBounds::SingleContractDocumentType {
                            id,
                            document_type_name: "note".into(),
                        }),
                    }
                    .into()],
                    disable_public_keys: vec![],
                    user_fee_increase: 0,
                    signature_public_key_id: master.id(),
                    signature: Default::default(),
                }
                .into();
                let mut context =
                    StateTransitionExecutionContext::default_for_platform_version(version).unwrap();
                let result = update
                    .validate_state(
                        None,
                        &platform_ref,
                        ValidationMode::Validator,
                        &BlockInfo::default(),
                        &mut context,
                        None,
                    )
                    .unwrap();
                assert_eq!(
                    result.is_valid(),
                    !missing,
                    "protocol {protocol}: {:?}",
                    result.errors
                );
                if missing {
                    assert_matches!(
                        result.into_data().unwrap(),
                        StateTransitionAction::BumpIdentityNonceAction(_)
                    );
                }
                if protocol == 13 {
                    assert!(
                        context.operations_slice().is_empty(),
                        "historical v0 discards its local validation costs"
                    );
                } else {
                    assert!(context.operations_slice().iter().any(|operation| matches!(operation,
                        ValidationOperation::PrecalculatedOperation(fee) if fee == &expected_fee
                    )), "contract lookup costs must reach the caller even on paid failure");
                }
            }
        }
    }

    #[tokio::test]
    async fn should_register_bound_authentication_key_and_preserve_proof_metadata() {
        use drive::drive::identity::key::fetch::{
            IdentityKeysRequest, KeyKindRequestType, KeyRequestType,
        };
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();
        let (identity, signer, _, key) =
            setup_identity_return_master_key(&mut platform, 958, dash_to_credits!(0.1));
        let dashpay = platform
            .drive
            .cache
            .system_data_contracts
            .load_dashpay(platform_version)
            .unwrap();
        let bounds = ContractBounds::SingleContractDocumentType {
            id: dashpay.id(),
            document_type_name: "profile".into(),
        };
        let platform_state = platform.state.load();
        let new_key_seed = [0x24; 32];
        let mut new_key = IdentityPublicKeyInCreationV0 {
            id: 2,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            key_type: KeyType::ML_DSA_65,
            read_only: false,
            data: ml_dsa_65::public_key_from_seed(&new_key_seed).into(),
            signature: Default::default(),
            contract_bounds: Some(bounds.clone()),
        };
        let build = |new_key: IdentityPublicKeyInCreationV0| -> StateTransition {
            IdentityUpdateTransition::from(IdentityUpdateTransitionV0 {
                identity_id: identity.id(),
                revision: 1,
                nonce: 1,
                add_public_keys: vec![IdentityPublicKeyInCreation::V0(new_key)],
                disable_public_keys: vec![],
                user_fee_increase: 0,
                signature_public_key_id: key.id(),
                signature: Default::default(),
            })
            .into()
        };
        let signable_bytes = build(new_key.clone()).signable_bytes().unwrap();
        new_key.signature = ml_dsa_65::sign(&signable_bytes, &new_key_seed)
            .unwrap()
            .into();
        let mut update_transition = build(new_key);
        update_transition
            .set_signature(signer.sign(&key, signable_bytes.as_slice()).await.unwrap());

        let transaction = platform.drive.grove.start_transaction();
        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![update_transition.serialize_to_bytes().unwrap()],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                true,
                None,
            )
            .unwrap();
        assert_matches!(
            processing_result.execution_results().as_slice(),
            [StateTransitionExecutionResult::SuccessfulExecution { .. }]
        );
        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .unwrap();

        // The state transition proof carries the bounds of the registered key.
        let proof_result = platform
            .platform
            .drive
            .prove_state_transition(&update_transition, None, platform_version)
            .map_err(|e| e.to_string())
            .expect("expected to create proof");
        if let Some(proof_error) = proof_result.first_error() {
            panic!("proof_result is not valid with error {}", proof_error);
        }
        let proof_data = proof_result
            .into_data()
            .map_err(|e| e.to_string())
            .expect("expected to get proof data");
        let (_, verification_result) = Drive::verify_state_transition_was_executed_with_proof(
            &update_transition,
            &BlockInfo::default(),
            &proof_data,
            &|_id: &Identifier| Ok(None),
            platform_version,
        )
        .map(|(root_hash, outcome)| {
            // From prover version 1 the proof carries the owner's balance.
            assert_eq!(
                outcome.owner_balance().is_some(),
                platform_version.drive.methods.prove.prove_state_transition >= 1,
                "the proof carries the owner's balance exactly from prover version 1"
            );
            (root_hash, outcome.into_result())
        })
        .map_err(|e| e.to_string())
        .expect("expected to verify state transition");
        let StateTransitionProofResult::VerifiedPartialIdentity(proven) = verification_result
        else {
            panic!("expected a partial identity, got {verification_result:?}");
        };
        assert_eq!(
            proven.loaded_public_keys.get(&2).unwrap().contract_bounds(),
            Some(&bounds)
        );
        // The key is indexed as the current authentication key of the bound document type.
        let indexed = platform
            .drive
            .fetch_identity_keys_as_partial_identity(
                IdentityKeysRequest {
                    identity_id: identity.id().to_buffer(),
                    request_type: KeyRequestType::ContractDocumentTypeBoundKey(
                        dashpay.id().to_buffer(),
                        "profile".into(),
                        Purpose::AUTHENTICATION,
                        KeyKindRequestType::CurrentKeyOfKindRequest,
                    ),
                    limit: None,
                    offset: None,
                },
                None,
                platform_version,
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            indexed
                .loaded_public_keys
                .get(&2)
                .unwrap()
                .contract_bounds(),
            Some(&bounds)
        );

        // Revocation through the master key keeps the bounds on the disabled key.
        let mut revoke: StateTransition =
            IdentityUpdateTransition::from(IdentityUpdateTransitionV0 {
                identity_id: identity.id(),
                revision: 2,
                nonce: 2,
                add_public_keys: vec![],
                disable_public_keys: vec![2],
                user_fee_increase: 0,
                signature_public_key_id: key.id(),
                signature: Default::default(),
            })
            .into();
        revoke.set_signature(
            signer
                .sign(&key, &revoke.signable_bytes().unwrap())
                .await
                .unwrap(),
        );
        let block = BlockInfo {
            time_ms: 50,
            ..Default::default()
        };
        let tx = platform.drive.grove.start_transaction();
        let result = platform
            .platform
            .process_raw_state_transitions(
                &vec![revoke.serialize_to_bytes().unwrap()],
                &platform_state,
                &block,
                &tx,
                platform_version,
                true,
                None,
            )
            .unwrap();
        assert_eq!(result.valid_count(), 1);
        platform
            .drive
            .grove
            .commit_transaction(tx)
            .unwrap()
            .unwrap();
        let fetched = platform
            .drive
            .fetch_identity_keys_as_partial_identity(
                IdentityKeysRequest::new_specific_key_query(&identity.id().to_buffer(), 2),
                None,
                platform_version,
            )
            .unwrap()
            .unwrap();
        let revoked = fetched.loaded_public_keys.get(&2).unwrap();
        assert_eq!(revoked.disabled_at(), Some(50));
        assert_eq!(revoked.contract_bounds(), Some(&bounds));
        assert!(platform
            .drive
            .grove
            .visualize_verify_grovedb(None, true, false, &platform_version.drive.grove_version)
            .unwrap()
            .is_empty());
    }

    /// A key bound to a contract group is registered through the whole pipeline only once the
    /// group exists; it is then indexed under the group, and stays bound after revocation.
    #[tokio::test]
    async fn should_register_and_revoke_an_authentication_key_bound_to_a_contract_group() {
        use drive::drive::identity::key::fetch::IdentityKeysRequest;
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();
        let (identity, signer, _, key) =
            setup_identity_return_master_key(&mut platform, 958, dash_to_credits!(0.1));
        let contract_group_id = Identifier::from([0x61; 32]);
        let bounds = ContractBounds::ContractGroup {
            id: contract_group_id,
        };
        let platform_state = platform.state.load();
        let new_key_seed = [0x25; 32];
        let build =
            |revision: u64, nonce: u64, add: Vec<IdentityPublicKeyInCreationV0>, disable| {
                StateTransition::from(IdentityUpdateTransition::from(IdentityUpdateTransitionV0 {
                    identity_id: identity.id(),
                    revision,
                    nonce,
                    add_public_keys: add
                        .into_iter()
                        .map(IdentityPublicKeyInCreation::V0)
                        .collect(),
                    disable_public_keys: disable,
                    user_fee_increase: 0,
                    signature_public_key_id: key.id(),
                    signature: Default::default(),
                }))
            };
        let mut signed_updates = Vec::new();
        for (revision, nonce) in [(1, 1), (1, 2)] {
            let mut new_key = IdentityPublicKeyInCreationV0 {
                id: 2,
                purpose: Purpose::AUTHENTICATION,
                security_level: SecurityLevel::HIGH,
                key_type: KeyType::ML_DSA_65,
                read_only: false,
                data: ml_dsa_65::public_key_from_seed(&new_key_seed).into(),
                signature: Default::default(),
                contract_bounds: Some(bounds.clone()),
            };
            let signable_bytes = build(revision, nonce, vec![new_key.clone()], vec![])
                .signable_bytes()
                .unwrap();
            new_key.signature = ml_dsa_65::sign(&signable_bytes, &new_key_seed)
                .unwrap()
                .into();
            let mut update = build(revision, nonce, vec![new_key], vec![]);
            update.set_signature(signer.sign(&key, signable_bytes.as_slice()).await.unwrap());
            signed_updates.push(update);
        }

        // The group does not exist yet: a paid failure that registers nothing.
        let transaction = platform.drive.grove.start_transaction();
        let result = platform
            .platform
            .process_raw_state_transitions(
                &vec![signed_updates[0].serialize_to_bytes().unwrap()],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                true,
                None,
            )
            .unwrap();
        assert_matches!(
            result.execution_results().as_slice(),
            [StateTransitionExecutionResult::PaidConsensusError { error, .. }]
                if error.code() == 41001
        );
        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .unwrap();

        register_group(
            &platform,
            contract_group_id,
            &single_owner_info(Identifier::from([0x60; 32]), None, None),
            platform_version,
        );
        let transaction = platform.drive.grove.start_transaction();
        let result = platform
            .platform
            .process_raw_state_transitions(
                &vec![signed_updates[1].serialize_to_bytes().unwrap()],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                true,
                None,
            )
            .unwrap();
        assert_matches!(
            result.execution_results().as_slice(),
            [StateTransitionExecutionResult::SuccessfulExecution { .. }]
        );
        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .unwrap();

        // The key is indexed as the current authentication key of the group.
        let group_keys_request = || {
            IdentityKeysRequest::new_contract_group_authentication_keys_query(
                identity.id().to_buffer(),
                contract_group_id.to_buffer(),
            )
        };
        let indexed = platform
            .drive
            .fetch_identity_keys_as_partial_identity(group_keys_request(), None, platform_version)
            .unwrap()
            .unwrap();
        assert_eq!(
            indexed
                .loaded_public_keys
                .get(&2)
                .unwrap()
                .contract_bounds(),
            Some(&bounds)
        );

        // Revocation through the master key refreshes the group references and keeps the
        // bounds on the disabled key.
        let mut revoke = build(2, 3, vec![], vec![2]);
        revoke.set_signature(
            signer
                .sign(&key, &revoke.signable_bytes().unwrap())
                .await
                .unwrap(),
        );
        let block = BlockInfo {
            time_ms: 50,
            ..Default::default()
        };
        let transaction = platform.drive.grove.start_transaction();
        let result = platform
            .platform
            .process_raw_state_transitions(
                &vec![revoke.serialize_to_bytes().unwrap()],
                &platform_state,
                &block,
                &transaction,
                platform_version,
                true,
                None,
            )
            .unwrap();
        assert_matches!(
            result.execution_results().as_slice(),
            [StateTransitionExecutionResult::SuccessfulExecution { .. }]
        );
        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .unwrap();
        let fetched = platform
            .drive
            .fetch_identity_keys_as_partial_identity(
                IdentityKeysRequest::new_specific_key_query(&identity.id().to_buffer(), 2),
                None,
                platform_version,
            )
            .unwrap()
            .unwrap();
        let revoked = fetched.loaded_public_keys.get(&2).unwrap();
        assert_eq!(revoked.disabled_at(), Some(50));
        assert_eq!(revoked.contract_bounds(), Some(&bounds));
        assert!(platform
            .drive
            .grove
            .visualize_verify_grovedb(None, true, false, &platform_version.drive.grove_version)
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn should_refresh_every_bound_key_reference_after_revocation() {
        use drive::drive::identity::key::fetch::{
            IdentityKeysRequest, KeyKindRequestType, KeyRequestType,
        };
        let version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();
        let (mut identity, mut signer, _, master) =
            setup_identity_return_master_key(&mut platform, 958, dash_to_credits!(0.1));
        let dashpay = platform
            .drive
            .cache
            .system_data_contracts
            .load_dashpay(version)
            .unwrap();
        let dpns = platform
            .drive
            .cache
            .system_data_contracts
            .load_dpns(version)
            .unwrap();
        let contract_bound = ContractBounds::SingleContract { id: dashpay.id() };
        let type_bound = ContractBounds::SingleContractDocumentType {
            id: dpns.id(),
            document_type_name: "preorder".into(),
        };
        let contract_key = setup_add_key_to_identity(
            &mut platform,
            &mut identity,
            &mut signer,
            4,
            2,
            Purpose::AUTHENTICATION,
            SecurityLevel::HIGH,
            KeyType::ECDSA_SECP256K1,
            Some(contract_bound.clone()),
        );
        let type_key = setup_add_key_to_identity(
            &mut platform,
            &mut identity,
            &mut signer,
            5,
            3,
            Purpose::AUTHENTICATION,
            SecurityLevel::HIGH,
            KeyType::ECDSA_SECP256K1,
            Some(type_bound.clone()),
        );
        let mut update: StateTransition =
            IdentityUpdateTransition::from(IdentityUpdateTransitionV0 {
                identity_id: identity.id(),
                revision: 1,
                nonce: 1,
                add_public_keys: vec![],
                disable_public_keys: vec![contract_key.id(), type_key.id()],
                user_fee_increase: 0,
                signature_public_key_id: master.id(),
                signature: Default::default(),
            })
            .into();
        update.set_signature(
            signer
                .sign(&master, &update.signable_bytes().unwrap())
                .await
                .unwrap(),
        );
        let block = BlockInfo {
            time_ms: 1001,
            ..Default::default()
        };
        let transaction = platform.drive.grove.start_transaction();
        let result = platform
            .platform
            .process_raw_state_transitions(
                &vec![update.serialize_to_bytes().unwrap()],
                &platform.state.load(),
                &block,
                &transaction,
                version,
                true,
                None,
            )
            .unwrap();
        assert_matches!(
            result.execution_results().as_slice(),
            [StateTransitionExecutionResult::SuccessfulExecution { .. }]
        );
        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .unwrap();

        // Both current-key references must resolve to the updated keys, not their old hashes.
        for (key, bounds, request_type) in [
            (
                &contract_key,
                &contract_bound,
                KeyRequestType::ContractBoundKey(
                    dashpay.id().to_buffer(),
                    Purpose::AUTHENTICATION,
                    KeyKindRequestType::CurrentKeyOfKindRequest,
                ),
            ),
            (
                &type_key,
                &type_bound,
                KeyRequestType::ContractDocumentTypeBoundKey(
                    dpns.id().to_buffer(),
                    "preorder".into(),
                    Purpose::AUTHENTICATION,
                    KeyKindRequestType::CurrentKeyOfKindRequest,
                ),
            ),
        ] {
            let fetched = platform
                .drive
                .fetch_identity_keys_as_partial_identity(
                    IdentityKeysRequest {
                        identity_id: identity.id().to_buffer(),
                        request_type,
                        limit: None,
                        offset: None,
                    },
                    None,
                    version,
                )
                .unwrap()
                .unwrap();
            let refreshed = fetched
                .loaded_public_keys
                .get(&key.id())
                .expect("bound key reference");
            assert_eq!(refreshed.disabled_at(), Some(block.time_ms));
            assert_eq!(refreshed.contract_bounds(), Some(bounds));
        }
        assert!(
            platform
                .drive
                .grove
                .visualize_verify_grovedb(None, true, false, &version.drive.grove_version)
                .unwrap()
                .is_empty(),
            "revocation must leave no stale GroveDB references"
        );
    }

    #[tokio::test]
    async fn should_keep_the_newest_bound_key_current_across_registration_and_revocation() {
        use drive::config::DriveConfig;
        use drive::drive::identity::key::fetch::{
            IdentityKeysRequest, KeyIDVec, KeyKindRequestType, KeyRequestType,
        };
        use std::collections::BTreeMap;
        let version = PlatformVersion::latest();
        // Consistency verification makes GroveDB reject two pending operations on one slot,
        // which is what bound keys covering one contract queue for its current-key alias.
        let mut platform = TestPlatformBuilder::new()
            .with_config(PlatformConfig {
                drive: DriveConfig {
                    batching_consistency_verification: true,
                    ..DriveConfig::default_testnet()
                },
                ..Default::default()
            })
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();
        let (identity, signer, _, master) =
            setup_identity_return_master_key(&mut platform, 958, dash_to_credits!(0.1));
        let dashpay = platform
            .drive
            .cache
            .system_data_contracts
            .load_dashpay(version)
            .unwrap();
        let bounds = ContractBounds::SingleContract { id: dashpay.id() };
        let pairs: BTreeMap<u32, [u8; 32]> = [2u32, 3, 4]
            .into_iter()
            .map(|id| (id, [0x40 + id as u8; 32]))
            .collect();
        let bound_key = |id: u32| IdentityPublicKeyInCreationV0 {
            id,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            key_type: KeyType::ML_DSA_65,
            read_only: false,
            data: ml_dsa_65::public_key_from_seed(&pairs[&id]).into(),
            signature: Default::default(),
            contract_bounds: Some(bounds.clone()),
        };
        let unsigned = |revision: u64,
                        add: Vec<IdentityPublicKeyInCreationV0>,
                        disable: Vec<u32>|
         -> StateTransition {
            IdentityUpdateTransition::from(IdentityUpdateTransitionV0 {
                identity_id: identity.id(),
                revision,
                nonce: revision,
                add_public_keys: add
                    .into_iter()
                    .map(IdentityPublicKeyInCreation::V0)
                    .collect(),
                disable_public_keys: disable,
                user_fee_increase: 0,
                signature_public_key_id: master.id(),
                signature: Default::default(),
            })
            .into()
        };
        let apply = |transition: &StateTransition, time_ms: u64| {
            let transaction = platform.drive.grove.start_transaction();
            let result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition.serialize_to_bytes().unwrap()],
                    &platform.state.load(),
                    &BlockInfo {
                        time_ms,
                        ..Default::default()
                    },
                    &transaction,
                    version,
                    true,
                    None,
                )
                .unwrap();
            assert_matches!(
                result.execution_results().as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }],
                "update at {time_ms} must apply as one consistent batch"
            );
            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .unwrap();
        };
        let key_ids = |kind: KeyKindRequestType| -> Vec<u32> {
            platform
                .drive
                .fetch_identity_keys::<KeyIDVec>(
                    IdentityKeysRequest {
                        identity_id: identity.id().to_buffer(),
                        request_type: KeyRequestType::ContractBoundKey(
                            dashpay.id().to_buffer(),
                            Purpose::AUTHENTICATION,
                            kind,
                        ),
                        limit: Some(16),
                        offset: None,
                    },
                    None,
                    version,
                )
                .unwrap()
        };
        let disabled_at = |key_id: u32| -> Option<u64> {
            platform
                .drive
                .fetch_identity_keys_as_partial_identity(
                    IdentityKeysRequest {
                        identity_id: identity.id().to_buffer(),
                        request_type: KeyRequestType::SpecificKeys(vec![key_id]),
                        limit: Some(1),
                        offset: None,
                    },
                    None,
                    version,
                )
                .unwrap()
                .unwrap()
                .loaded_public_keys[&key_id]
                .disabled_at()
        };
        let assert_slot = |current: u32, all: &[u32]| {
            assert_eq!(
                key_ids(KeyKindRequestType::CurrentKeyOfKindRequest),
                vec![current],
                "current key"
            );
            assert_eq!(
                key_ids(KeyKindRequestType::AllKeysOfKindRequest),
                all,
                "listing must not repeat the current key alias"
            );
        };

        // 1. Two bound keys in one update, listed newest first: the highest key id must be
        //    current regardless of input order.
        let mut adds = vec![bound_key(3), bound_key(2)];
        let signable = unsigned(1, adds.clone(), vec![]).signable_bytes().unwrap();
        for key in &mut adds {
            key.signature = ml_dsa_65::sign(&signable, &pairs[&key.id]).unwrap().into();
        }
        let mut registration = unsigned(1, adds, vec![]);
        registration.set_signature(signer.sign(&master, &signable).await.unwrap());
        apply(&registration, 1000);
        assert_slot(3, &[2, 3]);

        // 2. Register a replacement and revoke the current key in the same transition: the
        //    replacement must become current, not the revoked key or a batch conflict.
        let mut adds = vec![bound_key(4)];
        let signable = unsigned(2, adds.clone(), vec![3]).signable_bytes().unwrap();
        for key in &mut adds {
            key.signature = ml_dsa_65::sign(&signable, &pairs[&key.id]).unwrap().into();
        }
        let mut replacement = unsigned(2, adds, vec![3]);
        replacement.set_signature(signer.sign(&master, &signable).await.unwrap());
        apply(&replacement, 2000);
        assert_slot(4, &[2, 3, 4]);
        assert_eq!(disabled_at(3), Some(2000));
        assert_eq!(disabled_at(4), None);

        // 3. Revoking an older key on its own must not repoint the alias at it.
        let mut revocation = unsigned(3, vec![], vec![2]);
        revocation.set_signature(
            signer
                .sign(&master, &revocation.signable_bytes().unwrap())
                .await
                .unwrap(),
        );
        apply(&revocation, 3000);
        assert_slot(4, &[2, 3, 4]);
        assert_eq!(disabled_at(2), Some(3000));
        assert!(
            platform
                .drive
                .grove
                .visualize_verify_grovedb(None, true, false, &version.drive.grove_version)
                .unwrap()
                .is_empty(),
            "registration and revocation must leave no stale GroveDB references"
        );
    }

    #[tokio::test]
    async fn should_estimate_bound_key_revocation_at_least_at_its_execution_cost() {
        let version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();
        let (mut identity, mut signer, _, _) =
            setup_identity_return_master_key(&mut platform, 958, dash_to_credits!(0.1));
        let dashpay = platform
            .drive
            .cache
            .system_data_contracts
            .load_dashpay(version)
            .unwrap();
        let bound = setup_add_key_to_identity(
            &mut platform,
            &mut identity,
            &mut signer,
            4,
            2,
            Purpose::AUTHENTICATION,
            SecurityLevel::HIGH,
            KeyType::ECDSA_SECP256K1,
            Some(ContractBounds::SingleContract { id: dashpay.id() }),
        );
        let plain = setup_add_key_to_identity(
            &mut platform,
            &mut identity,
            &mut signer,
            5,
            3,
            Purpose::AUTHENTICATION,
            SecurityLevel::HIGH,
            KeyType::ECDSA_SECP256K1,
            None,
        );
        let block = BlockInfo {
            time_ms: 1001,
            ..Default::default()
        };
        let estimate = |key_id: u32| {
            platform
                .drive
                .disable_identity_keys(
                    identity.id().to_buffer(),
                    vec![key_id],
                    block.time_ms,
                    &block,
                    false,
                    None,
                    version,
                )
                .unwrap()
        };
        let estimated_bound = estimate(bound.id());
        let estimated_plain = estimate(plain.id());
        // The bound key has contract-info references to refresh; v0 estimated with an unbounded
        // stand-in key and priced none of them.
        assert!(
            estimated_bound.processing_fee > estimated_plain.processing_fee,
            "bound revocation estimate {} must exceed the unbounded one {}",
            estimated_bound.processing_fee,
            estimated_plain.processing_fee
        );
        let actual = platform
            .drive
            .disable_identity_keys(
                identity.id().to_buffer(),
                vec![bound.id()],
                block.time_ms,
                &block,
                true,
                None,
                version,
            )
            .unwrap();
        assert!(
            estimated_bound.processing_fee >= actual.processing_fee,
            "estimate {} must cover execution {}",
            estimated_bound.processing_fee,
            actual.processing_fee
        );
        assert!(estimated_bound.storage_fee >= actual.storage_fee);
    }

    #[tokio::test]
    async fn should_estimate_bound_key_fees_from_the_real_contract_lookup() {
        use dpp::data_contract::factory::DataContractFactory;
        use dpp::identity::IdentityPublicKey;
        use dpp::platform_value::{platform_value, Value};
        let version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();
        let (identity, _, _, _) =
            setup_identity_return_master_key(&mut platform, 958, dash_to_credits!(0.1));
        // Two user contracts, one bound at contract level and one at document-type level.
        // Neither is served from the system-contract cache.
        let factory = DataContractFactory::new(version.protocol_version).unwrap();
        let document_type = |n: usize| {
            (
                Value::Text(format!("t{n:02}")),
                platform_value!({"type": "object",
                    "properties": {"text": {"type": "string", "maxLength": 64, "position": 0},
                        "note": {"type": "string", "maxLength": 128, "position": 1}},
                    "additionalProperties": false}),
            )
        };
        let mut contracts = Vec::new();
        for (nonce, document_types) in [(1u64, 1usize), (2, 16)] {
            let contract = factory
                .create_with_value_config(
                    identity.id(),
                    nonce,
                    Value::Map((0..document_types).map(document_type).collect()),
                    None,
                    None,
                )
                .unwrap()
                .data_contract_owned();
            platform
                .drive
                .apply_contract(&contract, BlockInfo::default(), true, None, None, version)
                .unwrap();
            contracts.push(contract);
        }
        let mut rng = StdRng::seed_from_u64(77);
        let keys: Vec<IdentityPublicKey> = contracts
            .iter()
            .enumerate()
            .map(|(index, contract)| {
                IdentityPublicKey::random_key_with_known_attributes(
                    2 + index as u32,
                    &mut rng,
                    Purpose::AUTHENTICATION,
                    SecurityLevel::HIGH,
                    KeyType::ECDSA_SECP256K1,
                    Some(ContractBounds::SingleContractDocumentType {
                        id: contract.id(),
                        document_type_name: "t00".into(),
                    }),
                    version,
                )
                .unwrap()
                .0
            })
            .collect();
        let block = BlockInfo {
            time_ms: 1001,
            ..Default::default()
        };
        let register = |key: &IdentityPublicKey, apply: bool| {
            platform.drive.cache.data_contracts.clear();
            platform
                .drive
                .add_new_unique_keys_to_identity(
                    identity.id().to_buffer(),
                    vec![key.clone()],
                    &block,
                    apply,
                    None,
                    version,
                )
                .unwrap()
        };
        let revoke = |key: &IdentityPublicKey, apply: bool| {
            platform.drive.cache.data_contracts.clear();
            platform
                .drive
                .disable_identity_keys(
                    identity.id().to_buffer(),
                    vec![key.id()],
                    block.time_ms,
                    &block,
                    apply,
                    None,
                    version,
                )
                .unwrap()
        };

        let estimated_registration: Vec<_> = keys.iter().map(|key| register(key, false)).collect();
        let actual_registration: Vec<_> = keys.iter().map(|key| register(key, true)).collect();

        // The estimated operations must bill the same contract lookups as the applied
        // operations: one real fee per bound group, not a fixed stand-in.
        use dpp::block::epoch::Epoch;
        use drive::fees::op::LowLevelDriveOperation;
        use drive::util::estimated_layers::EstimatedLayers;
        let lookup_fees = |operations: &[LowLevelDriveOperation]| -> Vec<u64> {
            operations
                .iter()
                .filter_map(|operation| match operation {
                    LowLevelDriveOperation::PreCalculatedFeeResult(fee) => Some(fee.processing_fee),
                    _ => None,
                })
                .collect()
        };
        let key_ids: Vec<_> = keys.iter().map(|key| key.id()).collect();
        let revocation_operations = |estimate: bool| {
            platform.drive.cache.data_contracts.clear();
            let mut layer_info = estimate.then(EstimatedLayers::new);
            platform
                .drive
                .disable_identity_keys_operations(
                    identity.id().to_buffer(),
                    key_ids.clone(),
                    block.time_ms,
                    &Epoch::new(0).unwrap(),
                    &mut layer_info,
                    None,
                    version,
                )
                .unwrap()
        };
        let estimated_lookups = lookup_fees(&revocation_operations(true));
        let applied_lookups = lookup_fees(&revocation_operations(false));
        assert!(
            estimated_lookups.len() >= keys.len(),
            "at least one contract lookup fee per bound key: {estimated_lookups:?}"
        );
        assert_eq!(
            estimated_lookups, applied_lookups,
            "the estimate must price the same contract lookups the apply path bills"
        );

        let estimated_revocation: Vec<_> = keys.iter().map(|key| revoke(key, false)).collect();
        let actual_revocation: Vec<_> = keys.iter().map(|key| revoke(key, true)).collect();
        for (estimated, actual) in estimated_registration
            .iter()
            .zip(&actual_registration)
            .chain(estimated_revocation.iter().zip(&actual_revocation))
        {
            assert!(
                estimated.processing_fee >= actual.processing_fee,
                "estimate {} must cover execution {}",
                estimated.processing_fee,
                actual.processing_fee
            );
            assert!(estimated.storage_fee >= actual.storage_fee);
        }
    }

    #[tokio::test]
    async fn test_identity_update_that_disables_an_encryption_key() {
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let platform_version = PlatformVersion::latest();

        let mut platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .build_with_mock_rpc()
            .set_genesis_state();

        let (mut identity, mut signer, _, master_key) =
            setup_identity_return_master_key(&mut platform, 958, dash_to_credits!(0.1));

        let dashpay = platform
            .drive
            .cache
            .system_data_contracts
            .load_dashpay(platform_version)
            .expect("expected the dashpay system contract");

        let key = setup_add_key_to_identity(
            &mut platform,
            &mut identity,
            &mut signer,
            4,
            2,
            Purpose::ENCRYPTION,
            SecurityLevel::MEDIUM,
            KeyType::ECDSA_SECP256K1,
            Some(ContractBounds::SingleContractDocumentType {
                id: dashpay.id(),
                document_type_name: "contactRequest".to_string(),
            }),
        );

        let issues = platform
            .drive
            .grove
            .visualize_verify_grovedb(None, true, false, &platform_version.drive.grove_version)
            .expect("expected to have no issues");

        assert_eq!(
            issues.len(),
            0,
            "issues are {}",
            issues
                .iter()
                .map(|(hash, (a, b, c))| format!("{}: {} {} {}", hash, a, b, c))
                .collect::<Vec<_>>()
                .join(" | ")
        );

        let platform_state = platform.state.load();

        let update_transition: IdentityUpdateTransition = IdentityUpdateTransitionV0 {
            identity_id: identity.id(),
            revision: 1,
            nonce: 1,
            add_public_keys: vec![],
            disable_public_keys: vec![key.id()],
            user_fee_increase: 0,
            signature_public_key_id: master_key.id(),
            signature: Default::default(),
        }
        .into();

        let mut update_transition: StateTransition = update_transition.into();

        let data = update_transition
            .signable_bytes()
            .expect("expected signable bytes");
        update_transition.set_signature(
            signer
                .sign(&master_key, data.as_slice())
                .await
                .expect("expected to sign"),
        );

        let update_transition_bytes = update_transition
            .serialize_to_bytes()
            .expect("expected to serialize");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![update_transition_bytes.clone()],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                true,
                None,
            )
            .expect("expected to process state transition");

        assert_eq!(processing_result.valid_count(), 1);

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");

        let issues = platform
            .drive
            .grove
            .visualize_verify_grovedb(None, true, false, &platform_version.drive.grove_version)
            .expect("expected to have no issues");

        assert_eq!(
            issues.len(),
            0,
            "issues are {}",
            issues
                .iter()
                .map(|(hash, (a, b, c))| format!("{}: {} {} {}", hash, a, b, c))
                .collect::<Vec<_>>()
                .join(" | ")
        );
    }

    #[tokio::test]
    async fn test_identity_update_adding_owner_key_not_allowed() {
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let platform_version = PlatformVersion::latest();

        let mut platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .build_with_mock_rpc()
            .set_genesis_state();

        let (identity, signer, _, key) =
            setup_identity_return_master_key(&mut platform, 958, dash_to_credits!(0.1));

        let platform_state = platform.state.load();

        let mut rng = SecpStdRng::seed_from_u64(1292);

        let new_key_pair = random_secret_key(&mut rng);

        let new_key = IdentityPublicKeyInCreationV0 {
            id: 2,
            purpose: Purpose::OWNER,
            security_level: SecurityLevel::HIGH,
            key_type: KeyType::ECDSA_SECP256K1,
            read_only: false,
            data: new_key_pair.public_key().to_compressed().to_vec().into(),
            signature: Default::default(),
            contract_bounds: None,
        };

        let update_transition: IdentityUpdateTransition = IdentityUpdateTransitionV0 {
            identity_id: identity.id(),
            revision: 1,
            nonce: 1,
            add_public_keys: vec![new_key.into()],
            disable_public_keys: vec![],
            user_fee_increase: 0,
            signature_public_key_id: key.id(),
            signature: Default::default(),
        }
        .into();

        let mut update_transition: StateTransition = update_transition.into();

        let data = update_transition
            .signable_bytes()
            .expect("expected signable bytes");
        update_transition.set_signature(
            signer
                .sign(&key, data.as_slice())
                .await
                .expect("expected to sign"),
        );

        let update_transition_bytes = update_transition
            .serialize_to_bytes()
            .expect("expected to serialize");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![update_transition_bytes.clone()],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                true,
                None,
            )
            .expect("expected to process state transition");

        // We expect there to be an error because you should not be able to add owner keys
        assert_matches!(
            processing_result.execution_results().as_slice(),
            [StateTransitionExecutionResult::UnpaidConsensusError(
                ConsensusError::BasicError(_)
            )]
        );

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");

        let issues = platform
            .drive
            .grove
            .visualize_verify_grovedb(None, true, false, &platform_version.drive.grove_version)
            .expect("expected to have no issues");

        assert_eq!(issues.len(), 0);
    }

    #[tokio::test]
    async fn test_identity_update_adding_contract_bound_key() {
        use crate::execution::validation::state_transition::tests::{
            register_contract_from_bytes, IdentityTestInfo,
        };

        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let platform_version = PlatformVersion::latest();

        let mut platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .build_with_mock_rpc()
            .set_genesis_state();

        // {
        //   "$formatVersion": "1",
        //   "id": "5pkMhyeaFjJfVMkFhLtJdDp2ofx6iqt7i9k6ckkHBwbs",
        //   "config": {
        //     "$formatVersion": "1",
        //     "canBeDeleted": false,
        //     "readonly": false,
        //     "keepsHistory": false,
        //     "documentsKeepHistoryContractDefault": false,
        //     "documentsMutableContractDefault": true,
        //     "documentsCanBeDeletedContractDefault": true,
        //     "requiresIdentityEncryptionBoundedKey": 0,
        //     "requiresIdentityDecryptionBoundedKey": 0,
        //     "sizedIntegerTypes": true
        //   },
        //   "version": 1,
        //   "ownerId": "DicUmimv71VqxNBzZHXb887RgssSEjjx7DyLfxrt8q1X",
        //   "schemaDefs": null,
        //   "documentSchemas": {
        //     "preorder": {
        //       "documentsMutable": false,
        //       "canBeDeleted": true,
        //       "type": "object",
        //       "indices": [
        //         {
        //           "name": "saltedHash",
        //           "properties": [
        //             {
        //               "saltedDomainHash": "asc"
        //             }
        //           ],
        //           "unique": true
        //         }
        //       ],
        //       "properties": {
        //         "saltedDomainHash": {
        //           "type": "array",
        //           "byteArray": true,
        //           "minItems": 32,
        //           "maxItems": 32,
        //           "position": 0,
        //           "description": "Double sha-256 of the concatenation of a 32 byte random salt and a normalized domain name"
        //         }
        //       },
        //       "required": [
        //         "saltedDomainHash"
        //       ],
        //       "additionalProperties": false,
        //       "$comment": "Preorder documents are immutable: modification and deletion are restricted"
        //     }
        //   },
        //   "createdAt": 1749816974718,
        //   "updatedAt": null,
        //   "createdAtBlockHeight": 159130,
        //   "updatedAtBlockHeight": null,
        //   "createdAtEpoch": 7906,
        //   "updatedAtEpoch": null,
        //   "groups": {},
        //   "tokens": {},
        //   "keywords": [],
        //   "description": null
        // }
        let contract_bytes = hex::decode("0147aa11d517710d509edaf84bb54902394dcb8f6cc68775138d1cdd8334600d2e01000000000101010001000101bcf52c1c5d57d2e21530c5d03ef4c6e7b39a91da7c444fdb17e0a7746b6285860001087072656f7264657216081210646f63756d656e74734d757461626c651300120c63616e426544656c65746564130012047479706512066f626a6563741207696e64696365731501160312046e616d65120a73616c74656448617368120a70726f7065727469657315011601121073616c746564446f6d61696e4861736812036173631206756e697175651301120a70726f706572746965731601121073616c746564446f6d61696e486173681606120474797065120561727261791209627974654172726179130112086d696e4974656d73022012086d61784974656d7302201208706f736974696f6e0200120b6465736372697074696f6e1259446f75626c65207368612d323536206f662074686520636f6e636174656e6174696f6e206f66206120333220627974652072616e646f6d2073616c7420616e642061206e6f726d616c697a656420646f6d61696e206e616d65120872657175697265641501121073616c746564446f6d61696e4861736812146164646974696f6e616c50726f706572746965731300120824636f6d6d656e74124a5072656f7264657220646f63756d656e74732061726520696d6d757461626c653a206d6f64696669636174696f6e20616e642064656c6574696f6e20617265207265737472696374656401fd0000019769381d7e0001fc00026d9a0001fb1ee20000000000").expect("expected to decode contract bytes");

        let (identity, signer, critical_key, master_key) =
            setup_identity_return_master_key(&mut platform, 958, dash_to_credits!(5.0));

        let platform_state = platform.state.load();

        // Register the contract
        let data_contract = register_contract_from_bytes(
            &mut platform,
            &platform_state,
            contract_bytes,
            IdentityTestInfo::Given {
                identity: &identity,
                signer: &signer,
                public_key: &critical_key,
                identity_nonce: 1,
            },
            platform_version,
        )
        .await;

        let mut rng = SecpStdRng::seed_from_u64(1292);

        let new_key_pair = random_secret_key(&mut rng);

        let mut new_key = IdentityPublicKeyInCreationV0 {
            id: 2,
            purpose: Purpose::ENCRYPTION,
            security_level: SecurityLevel::MEDIUM,
            key_type: ECDSA_SECP256K1,
            read_only: false,
            data: new_key_pair.public_key().to_compressed().to_vec().into(),
            signature: Default::default(),
            contract_bounds: Some(ContractBounds::SingleContract {
                id: data_contract.id(),
            }),
        };

        let update_transition: IdentityUpdateTransition = IdentityUpdateTransitionV0 {
            identity_id: identity.id(),
            revision: 1,
            nonce: 2, // Use nonce 2 since we used 1 for contract creation
            add_public_keys: vec![IdentityPublicKeyInCreation::V0(new_key.clone())],
            disable_public_keys: vec![],
            user_fee_increase: 0,
            signature_public_key_id: master_key.id(),
            signature: Default::default(),
        }
        .into();

        let update_transition: StateTransition = update_transition.into();

        let signable_bytes = update_transition
            .signable_bytes()
            .expect("expected signable bytes");

        // Sign the new key with its own private key
        let secret = &new_key_pair;
        let signature =
            signer::sign(&signable_bytes, secret.to_bytes().as_ref()).expect("expected to sign");

        new_key.signature = signature.to_vec().into();

        // Create the transition again with the signed key
        let update_transition: IdentityUpdateTransition = IdentityUpdateTransitionV0 {
            identity_id: identity.id(),
            revision: 1,
            nonce: 2,
            add_public_keys: vec![IdentityPublicKeyInCreation::V0(new_key)],
            disable_public_keys: vec![],
            user_fee_increase: 0,
            signature_public_key_id: master_key.id(),
            signature: Default::default(),
        }
        .into();

        let mut update_transition: StateTransition = update_transition.into();

        // Sign the transition with the master key
        update_transition.set_signature(
            signer
                .sign(&master_key, signable_bytes.as_slice())
                .await
                .expect("expected to sign"),
        );

        let update_transition_bytes = update_transition
            .serialize_to_bytes()
            .expect("expected to serialize");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![update_transition_bytes.clone()],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                true,
                None,
            )
            .expect("expected to process state transition");

        // We expect success - contract bound keys are allowed
        assert_matches!(
            processing_result.execution_results().as_slice(),
            [StateTransitionExecutionResult::SuccessfulExecution { .. }]
        );

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");

        // Verify the key was added
        use drive::drive::identity::key::fetch::{IdentityKeysRequest, KeyRequestType};

        let identity_keys_request = IdentityKeysRequest {
            identity_id: identity.id().to_buffer(),
            request_type: KeyRequestType::AllKeys,
            limit: None,
            offset: None,
        };

        let updated_partial_identity = platform
            .drive
            .fetch_identity_keys_as_partial_identity(identity_keys_request, None, platform_version)
            .expect("expected to fetch identity")
            .expect("expected identity to exist");

        assert_eq!(updated_partial_identity.loaded_public_keys.len(), 3); // Original 2 + new contract bound key

        let contract_bound_key = updated_partial_identity
            .loaded_public_keys
            .get(&2)
            .expect("expected to find key with id 2");

        assert_eq!(
            contract_bound_key.contract_bounds(),
            Some(&ContractBounds::SingleContract {
                id: data_contract.id()
            })
        );
    }

    /// A contract-level bound ENCRYPTION or DECRYPTION key whose contract opts in with
    /// `MultipleReferenceToLatest` (2): the mode the JS SDK publishes by default. Drive used
    /// to write the current-key alias one level above the purpose subtree, where its sibling
    /// reference could not resolve, so the update died as an `InternalError`.
    #[tokio::test]
    async fn test_identity_update_adding_contract_bound_key_multiple_reference_to_latest() {
        use crate::execution::validation::state_transition::tests::{
            register_contract_from_bytes, IdentityTestInfo,
        };
        use drive::config::DriveConfig;
        use drive::drive::identity::key::fetch::{
            IdentityKeysRequest, KeyIDVec, KeyKindRequestType, KeyRequestType,
        };

        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            // Consistency verification makes GroveDB reject two pending operations on one
            // slot, so a duplicated alias write would fail here instead of silently winning.
            drive: DriveConfig {
                batching_consistency_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let platform_version = PlatformVersion::latest();

        let mut platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .build_with_mock_rpc()
            .set_genesis_state();

        // The bytes below decode to this contract (bound-key requirements `0`); the test
        // flips both requirements to `2` before registering it.
        // {
        //   "$formatVersion": "1",
        //   "id": "5pkMhyeaFjJfVMkFhLtJdDp2ofx6iqt7i9k6ckkHBwbs",
        //   "config": {
        //     "$formatVersion": "1",
        //     "canBeDeleted": false,
        //     "readonly": false,
        //     "keepsHistory": false,
        //     "documentsKeepHistoryContractDefault": false,
        //     "documentsMutableContractDefault": true,
        //     "documentsCanBeDeletedContractDefault": true,
        //     "requiresIdentityEncryptionBoundedKey": 0,
        //     "requiresIdentityDecryptionBoundedKey": 0,
        //     "sizedIntegerTypes": true
        //   },
        //   "version": 1,
        //   "ownerId": "DicUmimv71VqxNBzZHXb887RgssSEjjx7DyLfxrt8q1X",
        //   "schemaDefs": null,
        //   "documentSchemas": {
        //     "preorder": {
        //       "documentsMutable": false,
        //       "canBeDeleted": true,
        //       "type": "object",
        //       "indices": [
        //         {
        //           "name": "saltedHash",
        //           "properties": [
        //             {
        //               "saltedDomainHash": "asc"
        //             }
        //           ],
        //           "unique": true
        //         }
        //       ],
        //       "properties": {
        //         "saltedDomainHash": {
        //           "type": "array",
        //           "byteArray": true,
        //           "minItems": 32,
        //           "maxItems": 32,
        //           "position": 0,
        //           "description": "Double sha-256 of the concatenation of a 32 byte random salt and a normalized domain name"
        //         }
        //       },
        //       "required": [
        //         "saltedDomainHash"
        //       ],
        //       "additionalProperties": false,
        //       "$comment": "Preorder documents are immutable: modification and deletion are restricted"
        //     }
        //   },
        //   "createdAt": 1749816974718,
        //   "updatedAt": null,
        //   "createdAtBlockHeight": 159130,
        //   "updatedAtBlockHeight": null,
        //   "createdAtEpoch": 7906,
        //   "updatedAtEpoch": null,
        //   "groups": {},
        //   "tokens": {},
        //   "keywords": [],
        //   "description": null
        // }
        let contract_bytes = hex::decode("0147aa11d517710d509edaf84bb54902394dcb8f6cc68775138d1cdd8334600d2e01000000000101010001000101bcf52c1c5d57d2e21530c5d03ef4c6e7b39a91da7c444fdb17e0a7746b6285860001087072656f7264657216081210646f63756d656e74734d757461626c651300120c63616e426544656c65746564130012047479706512066f626a6563741207696e64696365731501160312046e616d65120a73616c74656448617368120a70726f7065727469657315011601121073616c746564446f6d61696e4861736812036173631206756e697175651301120a70726f706572746965731601121073616c746564446f6d61696e486173681606120474797065120561727261791209627974654172726179130112086d696e4974656d73022012086d61784974656d7302201208706f736974696f6e0200120b6465736372697074696f6e1259446f75626c65207368612d323536206f662074686520636f6e636174656e6174696f6e206f66206120333220627974652072616e646f6d2073616c7420616e642061206e6f726d616c697a656420646f6d61696e206e616d65120872657175697265641501121073616c746564446f6d61696e4861736812146164646974696f6e616c50726f706572746965731300120824636f6d6d656e74124a5072656f7264657220646f63756d656e74732061726520696d6d757461626c653a206d6f64696669636174696f6e20616e642064656c6574696f6e20617265207265737472696374656401fd0000019769381d7e0001fc00026d9a0001fb1ee20000000000").expect("expected to decode contract bytes");

        let (identity, signer, critical_key, master_key) =
            setup_identity_return_master_key(&mut platform, 958, dash_to_credits!(5.0));

        let platform_state = platform.state.load();

        // Same contract, but opting bound ENCRYPTION and DECRYPTION keys in with
        // `MultipleReferenceToLatest` (2), the mode the DashPay contract and every
        // contract published from the JS SDK use, instead of `Unique` (0).
        let contract_bytes = {
            use dpp::data_contract::config::v0::DataContractConfigSettersV0;
            use dpp::data_contract::storage_requirements::keys_for_document_type::StorageKeyRequirements;
            use dpp::serialization::{
                PlatformDeserializableWithPotentialValidationFromVersionedStructureUntrusted,
                PlatformSerializableWithPlatformVersion,
            };
            let mut contract = dpp::data_contract::DataContract::versioned_deserialize_untrusted(
                &contract_bytes,
                false,
                platform_version,
            )
            .expect("expected to deserialize data contract");
            contract
                .config_mut()
                .set_requires_identity_encryption_bounded_key(Some(
                    StorageKeyRequirements::MultipleReferenceToLatest,
                ));
            contract
                .config_mut()
                .set_requires_identity_decryption_bounded_key(Some(
                    StorageKeyRequirements::MultipleReferenceToLatest,
                ));
            contract
                .serialize_to_bytes_with_platform_version(platform_version)
                .expect("expected to serialize data contract")
        };

        // Register the contract
        let data_contract = register_contract_from_bytes(
            &mut platform,
            &platform_state,
            contract_bytes,
            IdentityTestInfo::Given {
                identity: &identity,
                signer: &signer,
                public_key: &critical_key,
                identity_nonce: 1,
            },
            platform_version,
        )
        .await;

        let bounds = ContractBounds::SingleContract {
            id: data_contract.id(),
        };
        let mut rng = SecpStdRng::seed_from_u64(1292);
        // Two encryption keys, the newer one listed first: both write the encryption
        // current-key alias, and the one naming the highest key id must win.
        let pairs: Vec<(u32, Purpose, EcdsaSecretKey)> = vec![
            (4, Purpose::ENCRYPTION, random_secret_key(&mut rng)),
            (2, Purpose::ENCRYPTION, random_secret_key(&mut rng)),
            (3, Purpose::DECRYPTION, random_secret_key(&mut rng)),
        ];
        let mut adds: Vec<IdentityPublicKeyInCreationV0> = pairs
            .iter()
            .map(|(id, purpose, pair)| IdentityPublicKeyInCreationV0 {
                id: *id,
                purpose: *purpose,
                security_level: SecurityLevel::MEDIUM,
                key_type: ECDSA_SECP256K1,
                read_only: false,
                data: pair.public_key().to_compressed().to_vec().into(),
                signature: Default::default(),
                contract_bounds: Some(bounds.clone()),
            })
            .collect();
        let unsigned = |revision: u64,
                        nonce: u64,
                        add: Vec<IdentityPublicKeyInCreationV0>,
                        disable: Vec<u32>|
         -> StateTransition {
            IdentityUpdateTransition::from(IdentityUpdateTransitionV0 {
                identity_id: identity.id(),
                revision,
                nonce,
                add_public_keys: add
                    .into_iter()
                    .map(IdentityPublicKeyInCreation::V0)
                    .collect(),
                disable_public_keys: disable,
                user_fee_increase: 0,
                signature_public_key_id: master_key.id(),
                signature: Default::default(),
            })
            .into()
        };
        let apply = |transition: &StateTransition, time_ms: u64| {
            let transaction = platform.drive.grove.start_transaction();
            let result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition.serialize_to_bytes().unwrap()],
                    &platform_state,
                    &BlockInfo {
                        time_ms,
                        ..Default::default()
                    },
                    &transaction,
                    platform_version,
                    true,
                    None,
                )
                .expect("expected to process state transition");
            assert_matches!(
                result.execution_results().as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }],
                "update at {time_ms} must apply"
            );
            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit");
        };
        let key_ids = |purpose: Purpose, kind: KeyKindRequestType| -> Vec<u32> {
            platform
                .drive
                .fetch_identity_keys::<KeyIDVec>(
                    IdentityKeysRequest {
                        identity_id: identity.id().to_buffer(),
                        request_type: KeyRequestType::ContractBoundKey(
                            data_contract.id().to_buffer(),
                            purpose,
                            kind,
                        ),
                        limit: Some(16),
                        offset: None,
                    },
                    None,
                    platform_version,
                )
                .expect("expected to fetch bound key ids")
        };
        let fetch_key = |key_id: u32| {
            platform
                .drive
                .fetch_identity_keys_as_partial_identity(
                    IdentityKeysRequest {
                        identity_id: identity.id().to_buffer(),
                        request_type: KeyRequestType::SpecificKeys(vec![key_id]),
                        limit: Some(1),
                        offset: None,
                    },
                    None,
                    platform_version,
                )
                .expect("expected to fetch identity")
                .expect("expected identity to exist")
                .loaded_public_keys
                .remove(&key_id)
                .expect("expected the key")
        };
        let assert_no_grovedb_issues = || {
            let issues = platform
                .drive
                .grove
                .visualize_verify_grovedb(None, true, false, &platform_version.drive.grove_version)
                .expect("expected to verify grovedb");
            assert!(issues.is_empty(), "grovedb issues: {issues:?}");
        };

        // Register every key in one update: one current-key alias per purpose subtree.
        let signable = unsigned(1, 2, adds.clone(), vec![])
            .signable_bytes()
            .expect("expected signable bytes");
        for (key, (_, _, pair)) in adds.iter_mut().zip(&pairs) {
            key.signature = signer::sign(&signable, pair.to_bytes().as_ref())
                .expect("expected to sign")
                .to_vec()
                .into();
        }
        let mut registration = unsigned(1, 2, adds, vec![]);
        registration.set_signature(
            signer
                .sign(&master_key, &signable)
                .await
                .expect("expected to sign"),
        );
        apply(&registration, 1000);
        assert_no_grovedb_issues();

        for (id, _, _) in &pairs {
            assert_eq!(fetch_key(*id).contract_bounds(), Some(&bounds));
        }
        for (purpose, current, all) in [
            (Purpose::ENCRYPTION, 4, vec![2, 4]),
            (Purpose::DECRYPTION, 3, vec![3]),
        ] {
            assert_eq!(
                key_ids(purpose, KeyKindRequestType::CurrentKeyOfKindRequest),
                vec![current],
                "{purpose:?} current key is the newest, whatever the order in the update"
            );
            assert_eq!(
                key_ids(purpose, KeyKindRequestType::AllKeysOfKindRequest),
                all,
                "{purpose:?} listing must not repeat the current key alias"
            );
        }

        // Disabling the older encryption key refreshes its references, including the alias,
        // which keeps naming the newer key.
        let mut revocation = unsigned(2, 3, vec![], vec![2]);
        revocation.set_signature(
            signer
                .sign(
                    &master_key,
                    &revocation
                        .signable_bytes()
                        .expect("expected signable bytes"),
                )
                .await
                .expect("expected to sign"),
        );
        apply(&revocation, 2000);
        assert_no_grovedb_issues();

        assert_eq!(fetch_key(2).disabled_at(), Some(2000));
        assert_eq!(
            key_ids(
                Purpose::ENCRYPTION,
                KeyKindRequestType::CurrentKeyOfKindRequest
            ),
            vec![4]
        );
        assert_eq!(
            key_ids(
                Purpose::DECRYPTION,
                KeyKindRequestType::CurrentKeyOfKindRequest
            ),
            vec![3]
        );
    }

    #[tokio::test]
    async fn test_identity_update_adding_contract_bound_key_on_document_level() {
        use crate::execution::validation::state_transition::tests::{
            register_contract_from_bytes, IdentityTestInfo,
        };

        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let platform_version = PlatformVersion::latest();

        let mut platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .build_with_mock_rpc()
            .set_genesis_state();

        // {
        //   "$formatVersion": "1",
        //   "id": "8m7H1EScryPTeJzck2qbSckTbEjCg2vu7PRth2LCwsHo",
        //   "config": {
        //     "$formatVersion": "1",
        //     "canBeDeleted": false,
        //     "readonly": false,
        //     "keepsHistory": false,
        //     "documentsKeepHistoryContractDefault": false,
        //     "documentsMutableContractDefault": true,
        //     "documentsCanBeDeletedContractDefault": true,
        //     "requiresIdentityEncryptionBoundedKey": null,
        //     "requiresIdentityDecryptionBoundedKey": null,
        //     "sizedIntegerTypes": true
        //   },
        //   "version": 1,
        //   "ownerId": "Eh5SUY1wHovQn5xoW9gEpA3ABfHSmq2bg9pcSiybkBWW",
        //   "schemaDefs": null,
        //   "documentSchemas": {
        //     "liquidityPool": {
        //       "type": "object",
        //       "requiresIdentityEncryptionBoundedKey": 0,
        //       "requiresIdentityDecryptionBoundedKey": 0,
        //       "properties": {
        //         "tokenA": {
        //           "position": 0,
        //           "type": "string",
        //           "description": "The symbol of the first token in the pool.",
        //           "maxLength": 10
        //         },
        //         "tokenB": {
        //           "position": 1,
        //           "type": "string",
        //           "description": "The symbol of the second token in the pool.",
        //           "maxLength": 10
        //         },
        //         "reserveA": {
        //           "position": 2,
        //           "type": "number",
        //           "description": "The amount of token A in the pool.",
        //           "minimum": 0
        //         },
        //         "reserveB": {
        //           "position": 3,
        //           "type": "number",
        //           "description": "The amount of token B in the pool.",
        //           "minimum": 0
        //         },
        //         "liquidityTokens": {
        //           "position": 4,
        //           "type": "number",
        //           "description": "The total liquidity tokens issued for this pool.",
        //           "minimum": 0
        //         }
        //       },
        //       "indices": [
        //         {
        //           "name": "tokenPair",
        //           "properties": [
        //             {
        //               "tokenA": "asc"
        //             },
        //             {
        //               "tokenB": "asc"
        //             }
        //           ]
        //         }
        //       ],
        //       "required": [
        //         "tokenA",
        //         "tokenB",
        //         "reserveA",
        //         "reserveB",
        //         "liquidityTokens"
        //       ],
        //       "additionalProperties": false,
        //       "description": "Represents a liquidity pool for token trading."
        //     },
        //     "swapTransaction": {
        //       "type": "object",
        //       "properties": {
        //         "fromToken": {
        //           "position": 0,
        //           "type": "string",
        //           "description": "The symbol of the token being swapped from.",
        //           "maxLength": 10
        //         },
        //         "toToken": {
        //           "position": 1,
        //           "type": "string",
        //           "description": "The symbol of the token being swapped to.",
        //           "maxLength": 10
        //         },
        //         "amountIn": {
        //           "position": 2,
        //           "type": "number",
        //           "description": "The amount of the fromToken being swapped.",
        //           "minimum": 0
        //         },
        //         "amountOut": {
        //           "position": 3,
        //           "type": "number",
        //           "description": "The amount of the toToken received.",
        //           "minimum": 0
        //         },
        //         "timestamp": {
        //           "position": 4,
        //           "type": "integer",
        //           "description": "The timestamp of the transaction.",
        //           "minimum": 0
        //         }
        //       },
        //       "indices": [
        //         {
        //           "name": "fromToken",
        //           "properties": [
        //             {
        //               "fromToken": "asc"
        //             }
        //           ]
        //         },
        //         {
        //           "name": "toToken",
        //           "properties": [
        //             {
        //               "toToken": "asc"
        //             }
        //           ]
        //         },
        //         {
        //           "name": "timestamp",
        //           "properties": [
        //             {
        //               "timestamp": "asc"
        //             }
        //           ]
        //         }
        //       ],
        //       "required": [
        //         "fromToken",
        //         "toToken",
        //         "amountIn",
        //         "amountOut",
        //         "timestamp"
        //       ],
        //       "additionalProperties": false,
        //       "description": "Represents a swap transaction between two tokens."
        //     },
        //     "token": {
        //       "type": "object",
        //       "properties": {
        //         "symbol": {
        //           "position": 0,
        //           "type": "string",
        //           "description": "The symbol of the token, e.g., 'DASH'.",
        //           "maxLength": 10
        //         },
        //         "name": {
        //           "position": 1,
        //           "type": "string",
        //           "description": "The full name of the token.",
        //           "maxLength": 63
        //         },
        //         "decimals": {
        //           "position": 2,
        //           "type": "integer",
        //           "description": "The number of decimal places the token uses.",
        //           "minimum": 0,
        //           "maximum": 18
        //         },
        //         "totalSupply": {
        //           "position": 3,
        //           "type": "number",
        //           "description": "The total supply of the token.",
        //           "minimum": 0
        //         }
        //       },
        //       "indices": [
        //         {
        //           "name": "symbol",
        //           "properties": [
        //             {
        //               "symbol": "asc"
        //             }
        //           ]
        //         }
        //       ],
        //       "required": [
        //         "symbol",
        //         "name",
        //         "decimals",
        //         "totalSupply"
        //       ],
        //       "additionalProperties": false,
        //       "description": "Represents a token available for trading on the platform."
        //     },
        //     "userProfile": {
        //       "type": "object",
        //       "properties": {
        //         "username": {
        //           "position": 0,
        //           "type": "string",
        //           "description": "The unique username of the user.",
        //           "maxLength": 63
        //         },
        //         "walletAddress": {
        //           "position": 1,
        //           "type": "string",
        //           "description": "The Dash wallet address of the user.",
        //           "maxLength": 63
        //         },
        //         "createdAt": {
        //           "position": 2,
        //           "type": "integer",
        //           "description": "The timestamp when the user profile was created.",
        //           "minimum": 0
        //         }
        //       },
        //       "indices": [
        //         {
        //           "name": "username",
        //           "properties": [
        //             {
        //               "username": "asc"
        //             }
        //           ]
        //         },
        //         {
        //           "name": "walletAddress",
        //           "properties": [
        //             {
        //               "walletAddress": "asc"
        //             }
        //           ]
        //         }
        //       ],
        //       "required": [
        //         "username",
        //         "walletAddress",
        //         "createdAt"
        //       ],
        //       "additionalProperties": false,
        //       "description": "Represents a user profile within the application."
        //     }
        //   },
        //   "createdAt": 1750216267336,
        //   "updatedAt": null,
        //   "createdAtBlockHeight": 161570,
        //   "updatedAtBlockHeight": null,
        //   "createdAtEpoch": 8017,
        //   "updatedAtEpoch": null,
        //   "groups": {},
        //   "tokens": {},
        //   "keywords": [],
        //   "description": null
        // }
        let contract_bytes = hex::decode("01734e75d6522ecc1161b1594bc8706c2fe32450c26a6680612c51e1f4806d39160100000000010100000101cb6c2e8d89ad3ec7bbfcef8b02eb85b8f27ef7ac847c3d461c898d6929fb6daf00040d6c6971756964697479506f6f6c160812047479706512066f626a656374122472657175697265734964656e74697479456e6372797074696f6e426f756e6465644b65790200122472657175697265734964656e7469747944656372797074696f6e426f756e6465644b65790200120a70726f7065727469657316051206746f6b656e4116041208706f736974696f6e02001204747970651206737472696e67120b6465736372697074696f6e122a5468652073796d626f6c206f662074686520666972737420746f6b656e20696e2074686520706f6f6c2e12096d61784c656e677468020a1206746f6b656e4216041208706f736974696f6e02011204747970651206737472696e67120b6465736372697074696f6e122b5468652073796d626f6c206f6620746865207365636f6e6420746f6b656e20696e2074686520706f6f6c2e12096d61784c656e677468020a1208726573657276654116041208706f736974696f6e020212047479706512066e756d626572120b6465736372697074696f6e122254686520616d6f756e74206f6620746f6b656e204120696e2074686520706f6f6c2e12076d696e696d756d02001208726573657276654216041208706f736974696f6e020312047479706512066e756d626572120b6465736372697074696f6e122254686520616d6f756e74206f6620746f6b656e204220696e2074686520706f6f6c2e12076d696e696d756d0200120f6c6971756964697479546f6b656e7316041208706f736974696f6e020412047479706512066e756d626572120b6465736372697074696f6e123054686520746f74616c206c697175696469747920746f6b656e732069737375656420666f72207468697320706f6f6c2e12076d696e696d756d02001207696e64696365731501160212046e616d651209746f6b656e50616972120a70726f70657274696573150216011206746f6b656e41120361736316011206746f6b656e4212036173631208726571756972656415051206746f6b656e411206746f6b656e421208726573657276654112087265736572766542120f6c6971756964697479546f6b656e7312146164646974696f6e616c50726f706572746965731300120b6465736372697074696f6e122e526570726573656e74732061206c697175696469747920706f6f6c20666f7220746f6b656e2074726164696e672e0f737761705472616e73616374696f6e160612047479706512066f626a656374120a70726f706572746965731605120966726f6d546f6b656e16041208706f736974696f6e02001204747970651206737472696e67120b6465736372697074696f6e122b5468652073796d626f6c206f662074686520746f6b656e206265696e6720737761707065642066726f6d2e12096d61784c656e677468020a1207746f546f6b656e16041208706f736974696f6e02011204747970651206737472696e67120b6465736372697074696f6e12295468652073796d626f6c206f662074686520746f6b656e206265696e67207377617070656420746f2e12096d61784c656e677468020a1208616d6f756e74496e16041208706f736974696f6e020212047479706512066e756d626572120b6465736372697074696f6e122a54686520616d6f756e74206f66207468652066726f6d546f6b656e206265696e6720737761707065642e12076d696e696d756d02001209616d6f756e744f757416041208706f736974696f6e020312047479706512066e756d626572120b6465736372697074696f6e122354686520616d6f756e74206f662074686520746f546f6b656e2072656365697665642e12076d696e696d756d0200120974696d657374616d7016041208706f736974696f6e02041204747970651207696e7465676572120b6465736372697074696f6e12215468652074696d657374616d70206f6620746865207472616e73616374696f6e2e12076d696e696d756d02001207696e64696365731503160212046e616d65120966726f6d546f6b656e120a70726f7065727469657315011601120966726f6d546f6b656e1203617363160212046e616d651207746f546f6b656e120a70726f70657274696573150116011207746f546f6b656e1203617363160212046e616d65120974696d657374616d70120a70726f7065727469657315011601120974696d657374616d701203617363120872657175697265641505120966726f6d546f6b656e1207746f546f6b656e1208616d6f756e74496e1209616d6f756e744f7574120974696d657374616d7012146164646974696f6e616c50726f706572746965731300120b6465736372697074696f6e1231526570726573656e747320612073776170207472616e73616374696f6e206265747765656e2074776f20746f6b656e732e05746f6b656e160612047479706512066f626a656374120a70726f706572746965731604120673796d626f6c16041208706f736974696f6e02001204747970651206737472696e67120b6465736372697074696f6e12265468652073796d626f6c206f662074686520746f6b656e2c20652e672e2c202744415348272e12096d61784c656e677468020a12046e616d6516041208706f736974696f6e02011204747970651206737472696e67120b6465736372697074696f6e121b5468652066756c6c206e616d65206f662074686520746f6b656e2e12096d61784c656e677468023f1208646563696d616c7316051208706f736974696f6e02021204747970651207696e7465676572120b6465736372697074696f6e122c546865206e756d626572206f6620646563696d616c20706c616365732074686520746f6b656e20757365732e12076d696e696d756d020012076d6178696d756d0212120b746f74616c537570706c7916041208706f736974696f6e020312047479706512066e756d626572120b6465736372697074696f6e121e54686520746f74616c20737570706c79206f662074686520746f6b656e2e12076d696e696d756d02001207696e64696365731501160212046e616d65120673796d626f6c120a70726f7065727469657315011601120673796d626f6c1203617363120872657175697265641504120673796d626f6c12046e616d651208646563696d616c73120b746f74616c537570706c7912146164646974696f6e616c50726f706572746965731300120b6465736372697074696f6e1239526570726573656e7473206120746f6b656e20617661696c61626c6520666f722074726164696e67206f6e2074686520706c6174666f726d2e0b7573657250726f66696c65160612047479706512066f626a656374120a70726f7065727469657316031208757365726e616d6516041208706f736974696f6e02001204747970651206737472696e67120b6465736372697074696f6e122054686520756e6971756520757365726e616d65206f662074686520757365722e12096d61784c656e677468023f120d77616c6c65744164647265737316041208706f736974696f6e02011204747970651206737472696e67120b6465736372697074696f6e122454686520446173682077616c6c65742061646472657373206f662074686520757365722e12096d61784c656e677468023f120963726561746564417416041208706f736974696f6e02021204747970651207696e7465676572120b6465736372697074696f6e12305468652074696d657374616d70207768656e2074686520757365722070726f66696c652077617320637265617465642e12076d696e696d756d02001207696e64696365731502160212046e616d651208757365726e616d65120a70726f70657274696573150116011208757365726e616d651203617363160212046e616d65120d77616c6c657441646472657373120a70726f7065727469657315011601120d77616c6c65744164647265737312036173631208726571756972656415031208757365726e616d65120d77616c6c657441646472657373120963726561746564417412146164646974696f6e616c50726f706572746965731300120b6465736372697074696f6e1231526570726573656e7473206120757365722070726f66696c652077697468696e20746865206170706c69636174696f6e2e01fd000001978104d6480001fc000277220001fb1f510000000000").expect("expected to decode contract bytes");

        let (identity, signer, critical_key, master_key) =
            setup_identity_return_master_key(&mut platform, 959, dash_to_credits!(5.0));

        let platform_state = platform.state.load();

        // Register the contract
        let data_contract = register_contract_from_bytes(
            &mut platform,
            &platform_state,
            contract_bytes,
            IdentityTestInfo::Given {
                identity: &identity,
                signer: &signer,
                public_key: &critical_key,
                identity_nonce: 1,
            },
            platform_version,
        )
        .await;

        let mut rng = SecpStdRng::seed_from_u64(1292);

        let new_key_pair = random_secret_key(&mut rng);

        let mut new_key = IdentityPublicKeyInCreationV0 {
            id: 2,
            purpose: Purpose::ENCRYPTION,
            security_level: SecurityLevel::MEDIUM,
            key_type: ECDSA_SECP256K1,
            read_only: false,
            data: new_key_pair.public_key().to_compressed().to_vec().into(),
            signature: Default::default(),
            contract_bounds: Some(ContractBounds::SingleContractDocumentType {
                id: data_contract.id(),
                document_type_name: "liquidityPool".to_string(),
            }),
        };

        let update_transition: IdentityUpdateTransition = IdentityUpdateTransitionV0 {
            identity_id: identity.id(),
            revision: 1,
            nonce: 2, // Use nonce 2 since we used 1 for contract creation
            add_public_keys: vec![IdentityPublicKeyInCreation::V0(new_key.clone())],
            disable_public_keys: vec![],
            user_fee_increase: 0,
            signature_public_key_id: master_key.id(),
            signature: Default::default(),
        }
        .into();

        let update_transition: StateTransition = update_transition.into();

        let signable_bytes = update_transition
            .signable_bytes()
            .expect("expected signable bytes");

        // Sign the new key with its own private key
        let secret = &new_key_pair;
        let signature =
            signer::sign(&signable_bytes, secret.to_bytes().as_ref()).expect("expected to sign");

        new_key.signature = signature.to_vec().into();

        // Create the transition again with the signed key
        let update_transition: IdentityUpdateTransition = IdentityUpdateTransitionV0 {
            identity_id: identity.id(),
            revision: 1,
            nonce: 2,
            add_public_keys: vec![IdentityPublicKeyInCreation::V0(new_key)],
            disable_public_keys: vec![],
            user_fee_increase: 0,
            signature_public_key_id: master_key.id(),
            signature: Default::default(),
        }
        .into();

        let mut update_transition: StateTransition = update_transition.into();

        // Sign the transition with the master key
        update_transition.set_signature(
            signer
                .sign(&master_key, signable_bytes.as_slice())
                .await
                .expect("expected to sign"),
        );

        let update_transition_bytes = update_transition
            .serialize_to_bytes()
            .expect("expected to serialize");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![update_transition_bytes.clone()],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                true,
                None,
            )
            .expect("expected to process state transition");

        // We expect success - contract bound keys are allowed
        assert_matches!(
            processing_result.execution_results().as_slice(),
            [StateTransitionExecutionResult::SuccessfulExecution { .. }]
        );

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");

        // Verify the key was added
        use drive::drive::identity::key::fetch::{IdentityKeysRequest, KeyRequestType};

        let identity_keys_request = IdentityKeysRequest {
            identity_id: identity.id().to_buffer(),
            request_type: KeyRequestType::AllKeys,
            limit: None,
            offset: None,
        };

        let updated_partial_identity = platform
            .drive
            .fetch_identity_keys_as_partial_identity(identity_keys_request, None, platform_version)
            .expect("expected to fetch identity")
            .expect("expected identity to exist");

        assert_eq!(updated_partial_identity.loaded_public_keys.len(), 3); // Original 2 + new contract bound key

        let contract_bound_key = updated_partial_identity
            .loaded_public_keys
            .get(&2)
            .expect("expected to find key with id 2");

        assert_eq!(
            contract_bound_key.contract_bounds(),
            Some(&ContractBounds::SingleContractDocumentType {
                id: data_contract.id(),
                document_type_name: "liquidityPool".to_string(),
            })
        );
    }

    #[tokio::test]
    async fn test_identity_update_empty_transition_rejected() {
        let platform_version = PlatformVersion::latest();
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .build_with_mock_rpc()
            .set_genesis_state();

        let (identity, signer, _, key) =
            setup_identity_return_master_key(&mut platform, 958, dash_to_credits!(0.1));

        let platform_state = platform.state.load();

        // Create transition with neither keys to add nor keys to disable
        let update_transition: IdentityUpdateTransition = IdentityUpdateTransitionV0 {
            identity_id: identity.id(),
            revision: 1,
            nonce: 1,
            add_public_keys: vec![],
            disable_public_keys: vec![],
            user_fee_increase: 0,
            signature_public_key_id: key.id(),
            signature: Default::default(),
        }
        .into();

        let mut update_transition: StateTransition = update_transition.into();
        let data = update_transition
            .signable_bytes()
            .expect("expected signable bytes");
        update_transition.set_signature(
            signer
                .sign(&key, data.as_slice())
                .await
                .expect("expected to sign"),
        );

        let transition_bytes = update_transition
            .serialize_to_bytes()
            .expect("expected to serialize");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![transition_bytes],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                true,
                None,
            )
            .expect("expected to process state transition");

        // Empty update should be rejected with BasicError
        assert_matches!(
            processing_result.execution_results().as_slice(),
            [StateTransitionExecutionResult::UnpaidConsensusError(
                ConsensusError::BasicError(_)
            )]
        );
    }

    #[tokio::test]
    async fn test_identity_update_too_many_keys_to_disable() {
        let platform_version = PlatformVersion::latest();
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .build_with_mock_rpc()
            .set_genesis_state();

        let (identity, signer, _, key) =
            setup_identity_return_master_key(&mut platform, 958, dash_to_credits!(0.1));

        let platform_state = platform.state.load();

        // Try to disable more than max_keys_disabled_per_identity_update (10) keys
        let disable_keys: Vec<u32> = (1..=11).collect();

        let update_transition: IdentityUpdateTransition = IdentityUpdateTransitionV0 {
            identity_id: identity.id(),
            revision: 1,
            nonce: 1,
            add_public_keys: vec![],
            disable_public_keys: disable_keys,
            user_fee_increase: 0,
            signature_public_key_id: key.id(),
            signature: Default::default(),
        }
        .into();

        let mut update_transition: StateTransition = update_transition.into();
        let data = update_transition
            .signable_bytes()
            .expect("expected signable bytes");
        update_transition.set_signature(
            signer
                .sign(&key, data.as_slice())
                .await
                .expect("expected to sign"),
        );

        let transition_bytes = update_transition
            .serialize_to_bytes()
            .expect("expected to serialize");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![transition_bytes],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                true,
                None,
            )
            .expect("expected to process state transition");

        // Should be rejected for exceeding max keys to disable
        assert_matches!(
            processing_result.execution_results().as_slice(),
            [StateTransitionExecutionResult::UnpaidConsensusError(
                ConsensusError::StateError(_)
            )]
        );
    }

    #[tokio::test]
    async fn test_identity_update_duplicate_key_ids_to_disable() {
        let platform_version = PlatformVersion::latest();
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .build_with_mock_rpc()
            .set_genesis_state();

        let (identity, signer, _, key) =
            setup_identity_return_master_key(&mut platform, 958, dash_to_credits!(0.1));

        let platform_state = platform.state.load();

        // Duplicate key ID 1 in the disable list
        let update_transition: IdentityUpdateTransition = IdentityUpdateTransitionV0 {
            identity_id: identity.id(),
            revision: 1,
            nonce: 1,
            add_public_keys: vec![],
            disable_public_keys: vec![1, 1],
            user_fee_increase: 0,
            signature_public_key_id: key.id(),
            signature: Default::default(),
        }
        .into();

        let mut update_transition: StateTransition = update_transition.into();
        let data = update_transition
            .signable_bytes()
            .expect("expected signable bytes");
        update_transition.set_signature(
            signer
                .sign(&key, data.as_slice())
                .await
                .expect("expected to sign"),
        );

        let transition_bytes = update_transition
            .serialize_to_bytes()
            .expect("expected to serialize");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![transition_bytes],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                true,
                None,
            )
            .expect("expected to process state transition");

        // Duplicate key IDs should be rejected
        assert_matches!(
            processing_result.execution_results().as_slice(),
            [StateTransitionExecutionResult::UnpaidConsensusError(
                ConsensusError::BasicError(_)
            )]
        );
    }

    #[tokio::test]
    async fn test_identity_update_disabling_key_id_also_being_added() {
        let platform_version = PlatformVersion::latest();
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .build_with_mock_rpc()
            .set_genesis_state();

        let (identity, signer, _, key) =
            setup_identity_return_master_key(&mut platform, 958, dash_to_credits!(0.1));

        let platform_state = platform.state.load();

        let mut rng = SecpStdRng::seed_from_u64(292);
        let new_key_pair = random_secret_key(&mut rng);

        // Add a key with id 2 and also disable key id 2 in the same transition
        let new_key = IdentityPublicKeyInCreationV0 {
            id: 2,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            key_type: ECDSA_SECP256K1,
            read_only: false,
            data: new_key_pair.public_key().to_compressed().to_vec().into(),
            signature: Default::default(),
            contract_bounds: None,
        };

        let update_transition: IdentityUpdateTransition = IdentityUpdateTransitionV0 {
            identity_id: identity.id(),
            revision: 1,
            nonce: 1,
            add_public_keys: vec![IdentityPublicKeyInCreation::V0(new_key)],
            disable_public_keys: vec![2], // same id as the key being added
            user_fee_increase: 0,
            signature_public_key_id: key.id(),
            signature: Default::default(),
        }
        .into();

        let mut update_transition: StateTransition = update_transition.into();
        let data = update_transition
            .signable_bytes()
            .expect("expected signable bytes");
        update_transition.set_signature(
            signer
                .sign(&key, data.as_slice())
                .await
                .expect("expected to sign"),
        );

        let transition_bytes = update_transition
            .serialize_to_bytes()
            .expect("expected to serialize");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![transition_bytes],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                true,
                None,
            )
            .expect("expected to process state transition");

        // Should reject because disabling a key id that's also being added
        assert_matches!(
            processing_result.execution_results().as_slice(),
            [StateTransitionExecutionResult::UnpaidConsensusError(
                ConsensusError::BasicError(_)
            )]
        );
    }

    #[tokio::test]
    async fn test_identity_update_wrong_revision() {
        let platform_version = PlatformVersion::latest();
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .build_with_mock_rpc()
            .set_genesis_state();

        let (identity, signer, _, key) =
            setup_identity_return_master_key(&mut platform, 958, dash_to_credits!(0.1));

        let platform_state = platform.state.load();

        // Use wrong revision (5 instead of 1)
        let update_transition: IdentityUpdateTransition = IdentityUpdateTransitionV0 {
            identity_id: identity.id(),
            revision: 5, // wrong -- should be 1 (current is 0)
            nonce: 1,
            add_public_keys: vec![],
            disable_public_keys: vec![1],
            user_fee_increase: 0,
            signature_public_key_id: key.id(),
            signature: Default::default(),
        }
        .into();

        let mut update_transition: StateTransition = update_transition.into();
        let data = update_transition
            .signable_bytes()
            .expect("expected signable bytes");
        update_transition.set_signature(
            signer
                .sign(&key, data.as_slice())
                .await
                .expect("expected to sign"),
        );

        let transition_bytes = update_transition
            .serialize_to_bytes()
            .expect("expected to serialize");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![transition_bytes],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                true,
                None,
            )
            .expect("expected to process state transition");

        // Wrong revision should be a paid consensus error (state error)
        assert_matches!(
            processing_result.execution_results().as_slice(),
            [StateTransitionExecutionResult::PaidConsensusError { .. }]
        );
    }

    #[tokio::test]
    async fn test_identity_update_disabling_nonexistent_key() {
        let platform_version = PlatformVersion::latest();
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .build_with_mock_rpc()
            .set_genesis_state();

        let (identity, signer, _, key) =
            setup_identity_return_master_key(&mut platform, 958, dash_to_credits!(0.1));

        let platform_state = platform.state.load();

        // Try to disable key id 99 which doesn't exist
        let update_transition: IdentityUpdateTransition = IdentityUpdateTransitionV0 {
            identity_id: identity.id(),
            revision: 1,
            nonce: 1,
            add_public_keys: vec![],
            disable_public_keys: vec![99],
            user_fee_increase: 0,
            signature_public_key_id: key.id(),
            signature: Default::default(),
        }
        .into();

        let mut update_transition: StateTransition = update_transition.into();
        let data = update_transition
            .signable_bytes()
            .expect("expected signable bytes");
        update_transition.set_signature(
            signer
                .sign(&key, data.as_slice())
                .await
                .expect("expected to sign"),
        );

        let transition_bytes = update_transition
            .serialize_to_bytes()
            .expect("expected to serialize");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![transition_bytes],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                true,
                None,
            )
            .expect("expected to process state transition");

        // Disabling nonexistent key should result in a paid consensus error
        assert_matches!(
            processing_result.execution_results().as_slice(),
            [StateTransitionExecutionResult::PaidConsensusError { .. }]
        );
    }

    #[tokio::test]
    async fn test_identity_update_adding_key_with_existing_id() {
        let platform_version = PlatformVersion::latest();
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .build_with_mock_rpc()
            .set_genesis_state();

        let (identity, signer, _, key) =
            setup_identity_return_master_key(&mut platform, 958, dash_to_credits!(0.1));

        let platform_state = platform.state.load();

        let new_key_seed = [0x24; 32];

        let signable_transition: IdentityUpdateTransition = IdentityUpdateTransitionV0 {
            identity_id: identity.id(),
            revision: 1,
            nonce: 1,
            add_public_keys: vec![IdentityPublicKeyInCreation::V0(
                IdentityPublicKeyInCreationV0 {
                    id: 1, // key id 1 already exists on the identity
                    purpose: Purpose::AUTHENTICATION,
                    security_level: SecurityLevel::HIGH,
                    key_type: KeyType::ML_DSA_65,
                    read_only: false,
                    data: ml_dsa_65::public_key_from_seed(&new_key_seed).into(),
                    signature: Default::default(),
                    contract_bounds: None,
                },
            )],
            disable_public_keys: vec![],
            user_fee_increase: 0,
            signature_public_key_id: key.id(),
            signature: Default::default(),
        }
        .into();

        let signable_st: StateTransition = signable_transition.into();
        let signable_bytes = signable_st
            .signable_bytes()
            .expect("expected signable bytes");

        // Sign the new key
        let key_sig = ml_dsa_65::sign(&signable_bytes, &new_key_seed).expect("expected to sign");

        let mut new_key = IdentityPublicKeyInCreationV0 {
            id: 1, // existing key ID
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            key_type: KeyType::ML_DSA_65,
            read_only: false,
            data: ml_dsa_65::public_key_from_seed(&new_key_seed).into(),
            signature: Default::default(),
            contract_bounds: None,
        };
        new_key.signature = key_sig.into();

        let update_transition: IdentityUpdateTransition = IdentityUpdateTransitionV0 {
            identity_id: identity.id(),
            revision: 1,
            nonce: 1,
            add_public_keys: vec![IdentityPublicKeyInCreation::V0(new_key)],
            disable_public_keys: vec![],
            user_fee_increase: 0,
            signature_public_key_id: key.id(),
            signature: Default::default(),
        }
        .into();

        let mut update_transition: StateTransition = update_transition.into();
        update_transition.set_signature(
            signer
                .sign(&key, signable_bytes.as_slice())
                .await
                .expect("expected to sign"),
        );

        let transition_bytes = update_transition
            .serialize_to_bytes()
            .expect("expected to serialize");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![transition_bytes],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                true,
                None,
            )
            .expect("expected to process state transition");

        // Adding key with an existing ID should result in a paid consensus error
        assert_matches!(
            processing_result.execution_results().as_slice(),
            [StateTransitionExecutionResult::PaidConsensusError { .. }]
        );
    }
    mod key_limits {
        use super::*;
        use crate::execution::check_tx::CheckTxLevel;
        use crate::platform_types::platform::PlatformRef;
        use crate::platform_types::platform_state::PlatformStateV0Methods;
        use dpp::consensus::codes::ErrorWithCode;
        use dpp::identity::identity_public_key::accessors::v1::IdentityPublicKeyGettersV1;
        use dpp::identity::{IdentityPublicKey, TimestampMillis};
        use dpp::state_transition::public_key_in_creation::v1::IdentityPublicKeyInCreationV1;
        use dpp::util::ecdsa_p384;
        use drive::drive::identity::key::fetch::{
            IdentityKeysRequest, KeyIDIdentityPublicKeyPairBTreeMap,
        };

        const IDENTITY_PUBLIC_KEY_LIMITS_NOT_ALLOWED: u32 = 10536;
        const INVALID_IDENTITY_PUBLIC_KEY_BUDGET: u32 = 10537;
        const TEMPORARY_IDENTITY_PUBLIC_KEY_BUDGET: u32 = 10542;
        const IDENTITY_PUBLIC_KEY_ALREADY_EXPIRED: u32 = 40219;
        const TEMPORARY_IDENTITY_PUBLIC_KEY_LIMIT_EXCEEDED: u32 = 40223;

        const BLOCK_TIME_MS: TimestampMillis = 1_000_000;
        const NEW_KEY_ID: u32 = 2;

        /// The longest a temporary classical key may last and the most it may spend, at the
        /// latest protocol version. An ECDSA_P384 key that [`add_key`] adds above MEDIUM with an
        /// expiry is such a key; an ECDSA_SECP256K1 key may be added without one and is not.
        fn temporary_classical_key_bounds() -> (TimestampMillis, u64) {
            let limits = &PlatformVersion::latest().system_limits;
            (
                limits
                    .max_temporary_classical_key_lifetime_ms
                    .expect("expected a longest lifetime at the latest version"),
                limits
                    .max_temporary_classical_key_budget
                    .expect("expected a largest budget at the latest version"),
            )
        }

        struct AddedKey {
            key_type: KeyType,
            purpose: Purpose,
            security_level: SecurityLevel,
            total_budget: Option<u64>,
            expires_at: Option<TimestampMillis>,
        }

        fn latest_platform(
        ) -> crate::test::helpers::setup::TempPlatform<crate::rpc::core::MockCoreRPCLike> {
            TestPlatformBuilder::new()
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state()
        }

        /// An identity on `platform`, and its update, signed by the master key, that adds one
        /// version 1 key with the given limits.
        async fn update_adding(
            platform: &mut crate::test::helpers::setup::TempPlatform<
                crate::rpc::core::MockCoreRPCLike,
            >,
            added_key: AddedKey,
        ) -> (Identifier, StateTransition) {
            let (identity, signer, _, master_key) =
                setup_identity_return_master_key(platform, 958, dash_to_credits!(0.1));

            let mut rng = SecpStdRng::seed_from_u64(292);
            let new_key_pair = random_secret_key(&mut rng);
            let p384_private_key = [0x38; ecdsa_p384::PRIVATE_KEY_SIZE];
            let data = match added_key.key_type {
                ECDSA_SECP256K1 => new_key_pair.public_key().to_compressed().to_vec(),
                KeyType::ECDSA_P384 => ecdsa_p384::public_key_from_private_key(&p384_private_key)
                    .expect("expected a public key"),
                other => panic!("no key of type {other} in this helper"),
            };
            let mut new_key = IdentityPublicKeyInCreationV1 {
                id: NEW_KEY_ID,
                purpose: added_key.purpose,
                security_level: added_key.security_level,
                key_type: added_key.key_type,
                read_only: false,
                data: data.into(),
                contract_bounds: None,
                total_budget: added_key.total_budget,
                expires_at: added_key.expires_at,
                signature: Default::default(),
            };

            let transition_adding = |new_key: IdentityPublicKeyInCreationV1| -> StateTransition {
                let update_transition: IdentityUpdateTransition = IdentityUpdateTransitionV0 {
                    identity_id: identity.id(),
                    revision: 1,
                    nonce: 1,
                    add_public_keys: vec![new_key.into()],
                    disable_public_keys: vec![],
                    user_fee_increase: 0,
                    signature_public_key_id: master_key.id(),
                    signature: Default::default(),
                }
                .into();
                update_transition.into()
            };

            // The limits are part of the signable bytes: the new key and the master key both
            // sign over them.
            let signable_bytes = transition_adding(new_key.clone())
                .signable_bytes()
                .expect("expected signable bytes");
            new_key.signature = match added_key.key_type {
                KeyType::ECDSA_P384 => {
                    ecdsa_p384::sign(&signable_bytes, &p384_private_key).expect("expected to sign")
                }
                _ => signer::sign(&signable_bytes, new_key_pair.to_bytes().as_ref())
                    .expect("expected to sign")
                    .to_vec(),
            }
            .into();

            let mut update_transition = transition_adding(new_key);
            update_transition.set_signature(
                signer
                    .sign(&master_key, signable_bytes.as_slice())
                    .await
                    .expect("expected to sign"),
            );

            (identity.id(), update_transition)
        }

        /// Processes the update of [`update_adding`] and gives back the platform to look at the
        /// outcome.
        async fn add_key(
            added_key: AddedKey,
        ) -> (
            crate::test::helpers::setup::TempPlatform<crate::rpc::core::MockCoreRPCLike>,
            Identifier,
            StateTransitionExecutionResult,
        ) {
            let platform_version = PlatformVersion::latest();
            let mut platform = latest_platform();
            let (identity_id, update_transition) = update_adding(&mut platform, added_key).await;
            let platform_state = platform.state.load();

            let transaction = platform.drive.grove.start_transaction();
            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![update_transition
                        .serialize_to_bytes()
                        .expect("expected to serialize")],
                    &platform_state,
                    &BlockInfo {
                        time_ms: BLOCK_TIME_MS,
                        ..Default::default()
                    },
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transition");
            let execution = processing_result.execution_results()[0].clone();
            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit");
            drop(platform_state);
            (platform, identity_id, execution)
        }

        fn stored_key(
            platform: &crate::test::helpers::setup::TempPlatform<crate::rpc::core::MockCoreRPCLike>,
            identity_id: Identifier,
        ) -> Option<IdentityPublicKey> {
            platform
                .drive
                .fetch_identity_keys::<KeyIDIdentityPublicKeyPairBTreeMap>(
                    IdentityKeysRequest::new_specific_key_query(identity_id.as_bytes(), NEW_KEY_ID),
                    None,
                    PlatformVersion::latest(),
                )
                .expect("expected to fetch keys")
                .remove(&NEW_KEY_ID)
        }

        #[tokio::test]
        async fn should_register_a_key_with_a_budget_and_an_expiry() {
            let (platform, identity_id, execution) = add_key(AddedKey {
                key_type: ECDSA_SECP256K1,
                purpose: Purpose::AUTHENTICATION,
                security_level: SecurityLevel::HIGH,
                total_budget: Some(5_000_000),
                expires_at: Some(BLOCK_TIME_MS + 1),
            })
            .await;
            assert_matches!(
                execution,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );

            let key = stored_key(&platform, identity_id).expect("expected the new key");
            assert_eq!(key.total_budget(), Some(5_000_000));
            assert_eq!(key.expires_at(), Some(BLOCK_TIME_MS + 1));
            assert_eq!(
                platform
                    .drive
                    .fetch_identity_key_remaining_budget(
                        identity_id.to_buffer(),
                        NEW_KEY_ID,
                        None,
                        PlatformVersion::latest()
                    )
                    .expect("expected to fetch the remaining budget"),
                Some(5_000_000),
                "a new key has its whole budget left"
            );
        }

        #[tokio::test]
        async fn should_reject_paid_a_key_that_is_already_expired() {
            // Seconds instead of milliseconds is the usual way to get here.
            let (platform, identity_id, execution) = add_key(AddedKey {
                key_type: ECDSA_SECP256K1,
                purpose: Purpose::AUTHENTICATION,
                security_level: SecurityLevel::HIGH,
                total_budget: Some(5_000_000),
                expires_at: Some(BLOCK_TIME_MS),
            })
            .await;
            assert!(
                matches!(&execution, StateTransitionExecutionResult::PaidConsensusError { error, .. } if error.code() == IDENTITY_PUBLIC_KEY_ALREADY_EXPIRED),
                "{execution:?}"
            );
            assert_eq!(stored_key(&platform, identity_id), None);
        }

        /// A block charges the identity for the update of the test above. The last block's time
        /// already shows that the key has expired, so check_tx refuses it unpaid.
        #[tokio::test]
        async fn should_refuse_at_check_tx_an_update_adding_an_expired_key() {
            let mut platform = latest_platform();
            let last_block_time_ms = platform.state.load().last_block_info().time_ms;
            let (_, update) = update_adding(
                &mut platform,
                AddedKey {
                    key_type: ECDSA_SECP256K1,
                    purpose: Purpose::AUTHENTICATION,
                    security_level: SecurityLevel::HIGH,
                    total_budget: Some(5_000_000),
                    expires_at: Some(last_block_time_ms),
                },
            )
            .await;
            let state = platform.state.load();
            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };

            for level in [CheckTxLevel::FirstTimeCheck, CheckTxLevel::Recheck] {
                let errors = platform
                    .check_tx(
                        &update.serialize_to_bytes().expect("expected to serialize"),
                        level,
                        &platform_ref,
                        PlatformVersion::latest(),
                    )
                    .expect("expected to check tx")
                    .errors;
                assert!(
                    matches!(errors.as_slice(), [error] if error.code() == IDENTITY_PUBLIC_KEY_ALREADY_EXPIRED),
                    "{errors:?}"
                );
            }
        }

        /// An ECDSA_SECP256K1 key may still be added at the latest protocol version: without
        /// limits, and with an expiry beyond the longest a temporary classical
        /// key may last and no budget, since it is no temporary key.
        #[tokio::test]
        async fn should_register_a_lasting_secp256k1_key_and_one_with_any_expiry() {
            let (max_lifetime_ms, _) = temporary_classical_key_bounds();
            for (security_level, expires_at) in [
                (SecurityLevel::HIGH, None),
                (SecurityLevel::CRITICAL, None),
                (
                    SecurityLevel::HIGH,
                    Some(BLOCK_TIME_MS + 2 * max_lifetime_ms),
                ),
            ] {
                let (platform, identity_id, execution) = add_key(AddedKey {
                    key_type: ECDSA_SECP256K1,
                    purpose: Purpose::AUTHENTICATION,
                    security_level,
                    total_budget: None,
                    expires_at,
                })
                .await;
                assert_matches!(
                    execution,
                    StateTransitionExecutionResult::SuccessfulExecution { .. },
                    "{security_level:?}/{expires_at:?}"
                );
                let key = stored_key(&platform, identity_id).expect("expected the new key");
                assert_eq!(key.key_type(), ECDSA_SECP256K1);
                assert_eq!(key.security_level(), security_level);
                assert_eq!(key.total_budget(), None);
                assert_eq!(key.expires_at(), expires_at);
            }
        }

        /// A temporary classical key is added with the largest budget and the longest lifetime
        /// such a key may have.
        #[tokio::test]
        async fn should_register_a_temporary_classical_key_at_its_bounds() {
            let (max_lifetime_ms, max_total_budget) = temporary_classical_key_bounds();

            let (platform, identity_id, execution) = add_key(AddedKey {
                key_type: KeyType::ECDSA_P384,
                purpose: Purpose::AUTHENTICATION,
                security_level: SecurityLevel::HIGH,
                total_budget: Some(max_total_budget),
                expires_at: Some(BLOCK_TIME_MS + max_lifetime_ms),
            })
            .await;
            assert_matches!(
                execution,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
            let key = stored_key(&platform, identity_id).expect("expected the new key");
            assert_eq!(key.total_budget(), Some(max_total_budget));
            assert_eq!(key.expires_at(), Some(BLOCK_TIME_MS + max_lifetime_ms));
        }

        /// Without a budget, or with one above the largest, what a broken key could take is
        /// not bounded: the key fails structure validation, unpaid, and is not stored.
        #[tokio::test]
        async fn should_reject_unpaid_a_temporary_classical_key_without_a_budget_within_the_bound()
        {
            let (_, max_total_budget) = temporary_classical_key_bounds();
            for total_budget in [None, Some(max_total_budget + 1)] {
                let (platform, identity_id, execution) = add_key(AddedKey {
                    key_type: KeyType::ECDSA_P384,
                    purpose: Purpose::AUTHENTICATION,
                    security_level: SecurityLevel::HIGH,
                    total_budget,
                    expires_at: Some(BLOCK_TIME_MS + 1),
                })
                .await;
                assert!(
                    matches!(&execution, StateTransitionExecutionResult::UnpaidConsensusError(error) if error.code() == TEMPORARY_IDENTITY_PUBLIC_KEY_BUDGET),
                    "{total_budget:?}: {execution:?}"
                );
                assert_eq!(stored_key(&platform, identity_id), None);
            }
        }

        /// One millisecond past the longest lifetime needs the block time to see, so it is a
        /// paid failure of state validation, like a key that is already expired.
        #[tokio::test]
        async fn should_reject_paid_a_temporary_classical_key_that_lasts_too_long() {
            let (max_lifetime_ms, _) = temporary_classical_key_bounds();
            let (platform, identity_id, execution) = add_key(AddedKey {
                key_type: KeyType::ECDSA_P384,
                purpose: Purpose::AUTHENTICATION,
                security_level: SecurityLevel::HIGH,
                total_budget: Some(5_000_000),
                expires_at: Some(BLOCK_TIME_MS + max_lifetime_ms + 1),
            })
            .await;
            assert!(
                matches!(&execution, StateTransitionExecutionResult::PaidConsensusError { error, .. } if error.code() == TEMPORARY_IDENTITY_PUBLIC_KEY_LIMIT_EXCEEDED),
                "{execution:?}"
            );
            assert_eq!(stored_key(&platform, identity_id), None);
        }

        #[tokio::test]
        async fn should_reject_limits_on_a_key_that_may_not_carry_them() {
            for (purpose, security_level) in [
                (Purpose::TRANSFER, SecurityLevel::CRITICAL),
                (Purpose::AUTHENTICATION, SecurityLevel::MASTER),
            ] {
                let (platform, identity_id, execution) = add_key(AddedKey {
                    key_type: ECDSA_SECP256K1,
                    purpose,
                    security_level,
                    total_budget: Some(5_000_000),
                    expires_at: None,
                })
                .await;
                assert!(
                    matches!(&execution, StateTransitionExecutionResult::UnpaidConsensusError(error) if error.code() == IDENTITY_PUBLIC_KEY_LIMITS_NOT_ALLOWED),
                    "{purpose:?} {security_level:?}: {execution:?}"
                );
                assert_eq!(stored_key(&platform, identity_id), None);
            }
        }

        #[tokio::test]
        async fn should_reject_a_budget_of_zero() {
            let (_, _, execution) = add_key(AddedKey {
                key_type: ECDSA_SECP256K1,
                purpose: Purpose::AUTHENTICATION,
                security_level: SecurityLevel::HIGH,
                total_budget: Some(0),
                expires_at: None,
            })
            .await;
            assert!(
                matches!(&execution, StateTransitionExecutionResult::UnpaidConsensusError(error) if error.code() == INVALID_IDENTITY_PUBLIC_KEY_BUDGET),
                "{execution:?}"
            );
        }
    }

    mod hash_key_data {
        use super::*;
        use crate::execution::check_tx::CheckTxLevel;
        use crate::platform_types::platform::PlatformRef;
        use crate::rpc::core::MockCoreRPCLike;
        use crate::test::helpers::setup::TempPlatform;
        use dpp::consensus::basic::BasicError;
        use dpp::identity::{Identity, IdentityPublicKey, IdentityV0};
        use simple_signer::signer::SimpleSigner;
        use std::collections::BTreeMap;

        const HASH_KEY_ID: u32 = 1;

        /// A platform at `platform_version` holding an identity with only a master key, and an
        /// identity update, signed by that key, adding a hash key of `key_type` whose data has
        /// `data_len` bytes. Hash keys carry no proof of possession, so the key data is all that
        /// can be wrong with it.
        async fn identity_update_adding_a_hash_key(
            key_type: KeyType,
            data_len: usize,
            platform_version: &PlatformVersion,
        ) -> (TempPlatform<MockCoreRPCLike>, StateTransition) {
            let platform = TestPlatformBuilder::new()
                .with_initial_protocol_version(platform_version.protocol_version)
                .build_with_mock_rpc()
                .set_genesis_state();
            let mut rng = StdRng::seed_from_u64(417);
            let (master_key, master_private_key) =
                IdentityPublicKey::random_ecdsa_master_authentication_key_with_rng(
                    0,
                    &mut rng,
                    platform_version,
                )
                .expect("expected to get key pair");
            let mut signer = SimpleSigner::default();
            signer.add_identity_public_key(master_key.clone(), master_private_key);
            let identity: Identity = IdentityV0 {
                id: Identifier::random_with_rng(&mut rng),
                public_keys: BTreeMap::from([(master_key.id(), master_key.clone())]),
                balance: dash_to_credits!(0.1),
                revision: 0,
            }
            .into();
            platform
                .drive
                .add_new_identity(
                    identity.clone(),
                    false,
                    &BlockInfo::default(),
                    true,
                    None,
                    platform_version,
                )
                .expect("expected to add a new identity");

            let update_transition: IdentityUpdateTransition = IdentityUpdateTransitionV0 {
                identity_id: identity.id(),
                revision: 1,
                nonce: 1,
                add_public_keys: vec![IdentityPublicKeyInCreationV0 {
                    id: HASH_KEY_ID,
                    key_type,
                    purpose: Purpose::AUTHENTICATION,
                    security_level: SecurityLevel::HIGH,
                    contract_bounds: None,
                    read_only: false,
                    data: vec![0x5a; data_len].into(),
                    signature: Default::default(),
                }
                .into()],
                disable_public_keys: vec![],
                user_fee_increase: 0,
                signature_public_key_id: master_key.id(),
                signature: Default::default(),
            }
            .into();
            let mut transition: StateTransition = update_transition.into();
            let signable_bytes = transition
                .signable_bytes()
                .expect("expected signable bytes");
            transition.set_signature(
                signer
                    .sign(&master_key, signable_bytes.as_slice())
                    .await
                    .expect("expected to sign"),
            );
            (platform, transition)
        }

        fn check_tx(
            platform: &TempPlatform<MockCoreRPCLike>,
            transition: &StateTransition,
            platform_version: &PlatformVersion,
        ) -> Vec<ConsensusError> {
            let platform_state = platform.state.load();
            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &platform_state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };
            platform
                .check_tx(
                    &transition
                        .serialize_to_bytes()
                        .expect("expected to serialize"),
                    CheckTxLevel::FirstTimeCheck,
                    &platform_ref,
                    platform_version,
                )
                .expect("expected to check tx")
                .errors
        }

        fn process_block(
            platform: &TempPlatform<MockCoreRPCLike>,
            transition: &StateTransition,
            platform_version: &PlatformVersion,
        ) -> StateTransitionExecutionResult {
            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();
            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[transition
                        .serialize_to_bytes()
                        .expect("expected to serialize")],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transition");
            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit");
            processing_result.execution_results()[0].clone()
        }

        /// A hash key's data is the hash itself, so from protocol version 14 an identity update
        /// adding one whose data is not 20 bytes fails basic structure validation: check_tx
        /// refuses it with a consensus error, and a block refuses it unpaid, like any other
        /// basic structure failure.
        #[tokio::test]
        async fn should_refuse_unpaid_an_identity_update_adding_a_hash_key_of_the_wrong_size() {
            let platform_version = PlatformVersion::latest();
            for (key_type, data_len) in [
                (KeyType::ECDSA_HASH160, 0),
                (KeyType::ECDSA_HASH160, 19),
                (KeyType::ECDSA_HASH160, 21),
                (KeyType::BIP13_SCRIPT_HASH, 19),
                (KeyType::EDDSA_25519_HASH160, 19),
            ] {
                let (platform, transition) =
                    identity_update_adding_a_hash_key(key_type, data_len, platform_version).await;

                let errors = check_tx(&platform, &transition, platform_version);
                assert_matches!(
                    errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::InvalidIdentityPublicKeyDataError(error)
                    )] if error.public_key_id() == HASH_KEY_ID,
                    "{key_type} with {data_len} bytes: {errors:?}"
                );

                let execution = process_block(&platform, &transition, platform_version);
                assert_matches!(
                    execution,
                    StateTransitionExecutionResult::UnpaidConsensusError(
                        ConsensusError::BasicError(BasicError::InvalidIdentityPublicKeyDataError(
                            _
                        ))
                    ),
                    "{key_type} with {data_len} bytes"
                );
            }
        }

        /// Protocol version 13 does not check the size of a hash key's data, so such a key fails
        /// once its hash is taken, as an internal error that keeps the transition out of every
        /// block; that history replays unchanged.
        #[tokio::test]
        async fn should_fail_an_identity_update_adding_a_hash_key_of_the_wrong_size_internally_at_protocol_version_13(
        ) {
            let platform_version = PlatformVersion::get(13).expect("expected protocol version 13");
            let (platform, transition) =
                identity_update_adding_a_hash_key(KeyType::ECDSA_HASH160, 19, platform_version)
                    .await;
            assert_matches!(
                process_block(&platform, &transition, platform_version),
                StateTransitionExecutionResult::InternalError(_)
            );
        }

        /// The same identity update with 20 bytes of hash key data adds the key, so the refusals
        /// above come from the key data alone.
        #[tokio::test]
        async fn should_add_a_hash_key_of_20_bytes_at_protocol_versions_13_and_14() {
            // From protocol version 16 a new ECDSA_HASH160 key is refused whatever its size, as
            // a key of a classical type.
            for platform_version in [
                PlatformVersion::get(13).expect("expected protocol version 13"),
                PlatformVersion::get(14).expect("expected protocol version 14"),
            ] {
                let (platform, transition) =
                    identity_update_adding_a_hash_key(KeyType::ECDSA_HASH160, 20, platform_version)
                        .await;
                assert_matches!(
                    process_block(&platform, &transition, platform_version),
                    StateTransitionExecutionResult::SuccessfulExecution { .. },
                    "at protocol version {}",
                    platform_version.protocol_version
                );
            }
        }
    }

    mod ml_dsa_65_keys {
        use super::*;
        use crate::execution::check_tx::CheckTxLevel;
        use crate::platform_types::platform::PlatformRef;
        use crate::rpc::core::MockCoreRPCLike;
        use crate::test::helpers::setup::TempPlatform;
        use dpp::consensus::basic::BasicError;
        use dpp::consensus::signature::SignatureError;
        use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
        use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
        use dpp::identity::{Identity, IdentityPublicKey, IdentityV0, KeyID};
        use dpp::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Setters;
        use dpp::util::ml_dsa_44;
        use dpp::util::ml_dsa_65;
        use dpp::util::ml_dsa_65_ecdsa_p384;
        use dpp::util::slh_dsa_sha2_128s;
        use simple_signer::signer::SimpleSigner;
        use std::collections::BTreeMap;

        pub(super) const ADDED_KEY_ID: KeyID = 1;
        /// The private key of an ML_DSA_65 key is the 32 byte seed its key pair is expanded
        /// from.
        pub(super) const MASTER_KEY_SEED: [u8; 32] = [0x4d; 32];

        /// The private key of an ML_DSA_65_ECDSA_P384 master key: [`MASTER_KEY_SEED`], then a
        /// P-384 scalar.
        pub(super) fn composite_master_private_key() -> [u8; ml_dsa_65_ecdsa_p384::PRIVATE_KEY_SIZE]
        {
            let mut private_key = [0x4d; ml_dsa_65_ecdsa_p384::PRIVATE_KEY_SIZE];
            private_key[..32].copy_from_slice(&MASTER_KEY_SEED);
            private_key
        }
        pub(super) const ADDED_KEY_SEED: [u8; 32] = [0x65; 32];

        /// An identity with a master key alone, and the signer holding that key.
        pub(super) struct Owner {
            pub(super) identity: Identity,
            pub(super) master_key: IdentityPublicKey,
            pub(super) signer: SimpleSigner,
        }

        pub(super) fn new_platform(
            platform_version: &PlatformVersion,
        ) -> TempPlatform<MockCoreRPCLike> {
            TestPlatformBuilder::new()
                .with_initial_protocol_version(platform_version.protocol_version)
                .build_with_mock_rpc()
                .set_genesis_state()
        }

        /// Adds to the platform an identity at revision 0 whose only key is a master key of
        /// `master_key_type`: ECDSA_SECP256K1, or ML_DSA_65, ML_DSA_44, SLH_DSA_SHA2_128S or
        /// ML_DSA_65_HASH256, whose key pair is the one `MASTER_KEY_SEED` gives, or
        /// ML_DSA_65_ECDSA_P384, whose key pair is the one `composite_master_private_key` gives.
        pub(super) fn owner(
            platform: &TempPlatform<MockCoreRPCLike>,
            master_key_type: KeyType,
            platform_version: &PlatformVersion,
        ) -> Owner {
            owner_from_seed(platform, master_key_type, 1952, platform_version)
        }

        /// The same, with the identity's id and an ECDSA_SECP256K1 master key drawn from
        /// `rng_seed`, so that two seeds give two identities.
        fn owner_from_seed(
            platform: &TempPlatform<MockCoreRPCLike>,
            master_key_type: KeyType,
            rng_seed: u64,
            platform_version: &PlatformVersion,
        ) -> Owner {
            let mut rng = StdRng::seed_from_u64(rng_seed);
            let mut signer = SimpleSigner::default();
            let seeded_master_key_data = match master_key_type {
                KeyType::ML_DSA_65 => Some(ml_dsa_65::public_key_from_seed(&MASTER_KEY_SEED)),
                KeyType::ML_DSA_44 => Some(ml_dsa_44::public_key_from_seed(&MASTER_KEY_SEED)),
                KeyType::SLH_DSA_SHA2_128S => {
                    Some(slh_dsa_sha2_128s::public_key_from_seed(&MASTER_KEY_SEED))
                }
                KeyType::ML_DSA_65_HASH256 => {
                    Some(ml_dsa_65::public_key_hash_from_seed(&MASTER_KEY_SEED).to_vec())
                }
                KeyType::ML_DSA_65_ECDSA_P384 => Some(
                    ml_dsa_65_ecdsa_p384::public_key_from_private_key(
                        &composite_master_private_key(),
                    )
                    .expect("expected a public key"),
                ),
                _ => None,
            };
            let master_key: IdentityPublicKey = if let Some(data) = seeded_master_key_data {
                let master_key: IdentityPublicKey = IdentityPublicKeyV0 {
                    id: 0,
                    purpose: Purpose::AUTHENTICATION,
                    security_level: SecurityLevel::MASTER,
                    contract_bounds: None,
                    key_type: master_key_type,
                    read_only: false,
                    data: data.into(),
                    disabled_at: None,
                }
                .into();
                if master_key_type == KeyType::ML_DSA_65_ECDSA_P384 {
                    signer.add_identity_public_key_with_private_key_bytes(
                        master_key.clone(),
                        composite_master_private_key().to_vec(),
                    );
                } else {
                    signer.add_identity_public_key(master_key.clone(), MASTER_KEY_SEED);
                }
                master_key
            } else {
                let (master_key, master_private_key) =
                    IdentityPublicKey::random_ecdsa_master_authentication_key_with_rng(
                        0,
                        &mut rng,
                        platform_version,
                    )
                    .expect("expected to get key pair");
                signer.add_identity_public_key(master_key.clone(), master_private_key);
                master_key
            };
            let identity: Identity = IdentityV0 {
                id: Identifier::random_with_rng(&mut rng),
                public_keys: BTreeMap::from([(master_key.id(), master_key.clone())]),
                balance: dash_to_credits!(0.1),
                revision: 0,
            }
            .into();
            platform
                .drive
                .add_new_identity(
                    identity.clone(),
                    false,
                    &BlockInfo::default(),
                    true,
                    None,
                    platform_version,
                )
                .expect("expected to add a new identity");
            Owner {
                identity,
                master_key,
                signer,
            }
        }

        /// An identity update at revision 1 and nonce 1 adding a high level authentication key
        /// of `key_type` with `key_data`, whose proof of possession is what `prove` makes of the
        /// signable bytes, then signed by the owner's master key.
        pub(super) async fn update(
            owner: &Owner,
            key_type: KeyType,
            key_data: Vec<u8>,
            prove: impl FnOnce(&[u8]) -> Vec<u8>,
        ) -> StateTransition {
            update_for_purpose(
                owner,
                key_type,
                Purpose::AUTHENTICATION,
                SecurityLevel::HIGH,
                key_data,
                prove,
            )
            .await
        }

        /// The same update, adding the key for `purpose` at `security_level`.
        pub(super) async fn update_for_purpose(
            owner: &Owner,
            key_type: KeyType,
            purpose: Purpose,
            security_level: SecurityLevel,
            key_data: Vec<u8>,
            prove: impl FnOnce(&[u8]) -> Vec<u8>,
        ) -> StateTransition {
            let mut prove = Some(prove);
            update_adding_keys(
                owner,
                vec![(key_type, purpose, security_level, key_data)],
                |_, signable_bytes| {
                    prove.take().expect("expected one key to prove")(signable_bytes)
                },
            )
            .await
        }

        /// An identity update at revision 1 and nonce 1 adding `keys`, each as its key type,
        /// purpose, security level and data, with the ids `ADDED_KEY_ID` onwards. The proof of
        /// possession of the key at a position is what `prove` makes of that position and the
        /// signable bytes, and the update is then signed by the owner's master key.
        pub(super) async fn update_adding_keys(
            owner: &Owner,
            keys: Vec<(KeyType, Purpose, SecurityLevel, Vec<u8>)>,
            mut prove: impl FnMut(usize, &[u8]) -> Vec<u8>,
        ) -> StateTransition {
            let update_transition: IdentityUpdateTransition = IdentityUpdateTransitionV0 {
                identity_id: owner.identity.id(),
                revision: 1,
                nonce: 1,
                add_public_keys: keys
                    .into_iter()
                    .enumerate()
                    .map(
                        |(position, (key_type, purpose, security_level, key_data))| {
                            IdentityPublicKeyInCreationV0 {
                                id: ADDED_KEY_ID + position as KeyID,
                                key_type,
                                purpose,
                                security_level,
                                contract_bounds: None,
                                read_only: false,
                                data: key_data.into(),
                                signature: Default::default(),
                            }
                            .into()
                        },
                    )
                    .collect(),
                disable_public_keys: vec![],
                user_fee_increase: 0,
                signature_public_key_id: owner.master_key.id(),
                signature: Default::default(),
            }
            .into();
            let mut transition: StateTransition = update_transition.into();
            let signable_bytes = transition
                .signable_bytes()
                .expect("expected signable bytes");

            let StateTransition::IdentityUpdate(IdentityUpdateTransition::V0(update_v0)) =
                &mut transition
            else {
                panic!("expected an identity update v0 transition");
            };
            for (position, key) in update_v0.add_public_keys.iter_mut().enumerate() {
                key.set_signature(prove(position, &signable_bytes).into());
            }

            transition.set_signature(
                owner
                    .signer
                    .sign(&owner.master_key, signable_bytes.as_slice())
                    .await
                    .expect("expected to sign"),
            );
            transition
        }

        /// An identity update adding an ML_DSA_65 key whose proof of possession is made with
        /// `proving_seed`; the key's own seed is `ADDED_KEY_SEED`.
        async fn update_adding_an_ml_dsa_65_key(
            owner: &Owner,
            proving_seed: [u8; 32],
        ) -> StateTransition {
            update(
                owner,
                KeyType::ML_DSA_65,
                ml_dsa_65::public_key_from_seed(&ADDED_KEY_SEED),
                |signable_bytes| {
                    ml_dsa_65::sign(signable_bytes, &proving_seed).expect("expected to sign")
                },
            )
            .await
        }

        /// An identity update adding a high level key that may be added from protocol version 16:
        /// the hash of an ML-DSA-65 key, which carries no proof of possession. It is the update
        /// the tests of a signing key's own signature use, where the key added does not matter.
        pub(super) async fn update_adding_a_key(owner: &Owner) -> StateTransition {
            update(
                owner,
                KeyType::ML_DSA_65_HASH256,
                ml_dsa_65::public_key_hash_from_seed(&[0x48; 32]).to_vec(),
                |_| vec![],
            )
            .await
        }

        pub(super) fn check_tx(
            platform: &TempPlatform<MockCoreRPCLike>,
            transition: &StateTransition,
            platform_version: &PlatformVersion,
        ) -> Vec<ConsensusError> {
            let platform_state = platform.state.load();
            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &platform_state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };
            platform
                .check_tx(
                    &transition
                        .serialize_to_bytes()
                        .expect("expected to serialize"),
                    CheckTxLevel::FirstTimeCheck,
                    &platform_ref,
                    platform_version,
                )
                .expect("expected to check tx")
                .errors
        }

        pub(super) fn process_block(
            platform: &TempPlatform<MockCoreRPCLike>,
            transition: &StateTransition,
            platform_version: &PlatformVersion,
        ) -> StateTransitionExecutionResult {
            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();
            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[transition
                        .serialize_to_bytes()
                        .expect("expected to serialize")],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transition");
            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit");
            processing_result.execution_results()[0].clone()
        }

        pub(super) fn stored_identity(
            platform: &TempPlatform<MockCoreRPCLike>,
            owner: &Owner,
            platform_version: &PlatformVersion,
        ) -> Identity {
            platform
                .drive
                .fetch_full_identity(owner.identity.id().to_buffer(), None, platform_version)
                .expect("expected to fetch the identity")
                .expect("expected the identity to exist")
        }

        /// An identity adds an ML_DSA_65 key the way it adds any key that signs: the update
        /// carries the 1,952 byte public key and the key's own signature over the update, its
        /// proof of possession. The key is stored whole, and like an ECDSA_SECP256K1 or a
        /// BLS12_381 key it belongs to one identity, which is found by the key's hash.
        #[tokio::test]
        async fn should_add_an_ml_dsa_65_key_with_its_proof_of_possession() {
            let platform_version = PlatformVersion::latest();
            let platform = new_platform(platform_version);
            let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
            let transition = update_adding_an_ml_dsa_65_key(&owner, ADDED_KEY_SEED).await;

            let errors = check_tx(&platform, &transition, platform_version);
            assert!(errors.is_empty(), "{errors:?}");
            assert_matches!(
                process_block(&platform, &transition, platform_version),
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );

            let identity = stored_identity(&platform, &owner, platform_version);
            assert_eq!(identity.revision(), 1);
            let added_key = identity
                .public_keys()
                .get(&ADDED_KEY_ID)
                .expect("expected the added key to be stored");
            assert_eq!(added_key.key_type(), KeyType::ML_DSA_65);
            assert_eq!(
                added_key.data().as_slice(),
                ml_dsa_65::public_key_from_seed(&ADDED_KEY_SEED).as_slice()
            );
            assert_eq!(
                platform
                    .drive
                    .fetch_identity_id_by_unique_public_key_hash(
                        added_key
                            .public_key_hash()
                            .expect("expected the key's hash"),
                        None,
                        platform_version,
                    )
                    .expect("expected to look the key hash up"),
                Some(owner.identity.id().to_buffer())
            );
        }

        /// An added ML_DSA_65 key is found by a hash the node computes from its 1,952 bytes,
        /// and the update that adds it pays for that hash: 161,000 credits of processing more
        /// than with the method that writes a unique key's reference set back to its
        /// generation 0, which built the hash operation and left it out of what it returned.
        /// Storage costs the same.
        #[tokio::test]
        async fn should_charge_an_update_for_hashing_the_ml_dsa_65_key_it_adds() {
            let platform_version = PlatformVersion::latest();
            let mut generation_0 = platform_version.clone();
            generation_0
                .drive
                .methods
                .identity
                .keys
                .insert_key_hash_identity_reference
                .insert_reference_to_unique_key = 0;

            let mut fees = vec![];
            for version in [&generation_0, platform_version] {
                let platform = new_platform(version);
                let owner = owner(&platform, KeyType::ML_DSA_65, version);
                let transition = update_adding_an_ml_dsa_65_key(&owner, ADDED_KEY_SEED).await;
                let StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. } =
                    process_block(&platform, &transition, version)
                else {
                    panic!("expected the update to be executed");
                };
                fees.push(fee_result);
            }
            assert_eq!(fees[1].processing_fee, fees[0].processing_fee + 161_000);
            assert_eq!(fees[1].storage_fee, fees[0].storage_fee);
        }

        /// An identity whose master key is an ML_DSA_65 key signs its transitions with it: the
        /// signature is 3,309 bytes over the transition's signable bytes.
        #[tokio::test]
        async fn should_accept_an_identity_update_signed_by_an_ml_dsa_65_master_key() {
            let platform_version = PlatformVersion::latest();
            let platform = new_platform(platform_version);
            let owner = owner(&platform, KeyType::ML_DSA_65, platform_version);
            let transition = update_adding_a_key(&owner).await;
            assert_eq!(
                transition.signature().expect("expected a signature").len(),
                ml_dsa_65::SIGNATURE_SIZE
            );

            let errors = check_tx(&platform, &transition, platform_version);
            assert!(errors.is_empty(), "{errors:?}");
            assert_matches!(
                process_block(&platform, &transition, platform_version),
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
            let identity = stored_identity(&platform, &owner, platform_version);
            assert_eq!(identity.revision(), 1);
            assert!(identity.public_keys().contains_key(&ADDED_KEY_ID));
        }

        /// A transition whose ML_DSA_65 signature does not verify is refused like one with a bad
        /// signature of any other type: by check_tx, and unpaid by a block, which leaves the
        /// identity as it was.
        #[tokio::test]
        async fn should_refuse_unpaid_an_identity_update_whose_ml_dsa_65_signature_does_not_verify()
        {
            let platform_version = PlatformVersion::latest();
            let platform = new_platform(platform_version);
            let owner = owner(&platform, KeyType::ML_DSA_65, platform_version);
            let identity_before = stored_identity(&platform, &owner, platform_version);

            let mut transition = update_adding_a_key(&owner).await;
            let mut signature = transition
                .signature()
                .expect("expected a signature")
                .to_vec();
            signature[100] ^= 0x01;
            transition.set_signature(signature.into());

            let errors = check_tx(&platform, &transition, platform_version);
            assert_matches!(
                errors.as_slice(),
                [ConsensusError::SignatureError(
                    SignatureError::InvalidStateTransitionSignatureError(_)
                )],
                "{errors:?}"
            );
            assert_matches!(
                process_block(&platform, &transition, platform_version),
                StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::SignatureError(
                        SignatureError::InvalidStateTransitionSignatureError(_)
                    )
                )
            );
            assert_eq!(
                stored_identity(&platform, &owner, platform_version),
                identity_before
            );
        }

        /// The proof of possession of an added ML_DSA_65 key must be that key's signature. One
        /// made by another key is refused by check_tx, and unpaid by a block, as a failed proof
        /// of possession of any key is from protocol version 15.
        #[tokio::test]
        async fn should_refuse_unpaid_an_ml_dsa_65_key_whose_proof_of_possession_does_not_verify() {
            let platform_version = PlatformVersion::latest();
            let platform = new_platform(platform_version);
            let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
            let identity_before = stored_identity(&platform, &owner, platform_version);
            let transition = update_adding_an_ml_dsa_65_key(&owner, [0x66; 32]).await;

            let errors = check_tx(&platform, &transition, platform_version);
            assert_matches!(
                errors.as_slice(),
                [ConsensusError::SignatureError(
                    SignatureError::BasicMLDSAError(_)
                )],
                "{errors:?}"
            );
            assert_matches!(
                process_block(&platform, &transition, platform_version),
                StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::SignatureError(SignatureError::BasicMLDSAError(_))
                )
            );
            assert_eq!(
                stored_identity(&platform, &owner, platform_version),
                identity_before
            );
        }

        /// An ML_DSA_65 public key is 1,952 bytes. Key data of any other size fails basic
        /// structure validation, before any signature is checked.
        #[tokio::test]
        async fn should_refuse_unpaid_an_ml_dsa_65_key_whose_data_is_not_1952_bytes() {
            let platform_version = PlatformVersion::latest();
            for data_len in [33, 1951, 1953] {
                let platform = new_platform(platform_version);
                let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
                let transition = update(
                    &owner,
                    KeyType::ML_DSA_65,
                    vec![0x5a; data_len],
                    |signable_bytes| {
                        ml_dsa_65::sign(signable_bytes, &ADDED_KEY_SEED).expect("expected to sign")
                    },
                )
                .await;

                let errors = check_tx(&platform, &transition, platform_version);
                assert_matches!(
                    errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::InvalidIdentityPublicKeyDataError(error)
                    )] if error.public_key_id() == ADDED_KEY_ID,
                    "{data_len} bytes: {errors:?}"
                );
                assert_matches!(
                    process_block(&platform, &transition, platform_version),
                    StateTransitionExecutionResult::UnpaidConsensusError(
                        ConsensusError::BasicError(BasicError::InvalidIdentityPublicKeyDataError(
                            _
                        ))
                    ),
                    "{data_len} bytes"
                );
            }
        }

        /// An ML_DSA_65 key signs and cannot encrypt or decrypt. One added for either purpose,
        /// with a proof of possession that verifies, fails basic structure validation: check_tx
        /// refuses it and a block refuses it unpaid, and the identity is left as it was.
        #[tokio::test]
        async fn should_refuse_unpaid_an_ml_dsa_65_key_for_encryption_or_decryption() {
            let platform_version = PlatformVersion::latest();
            for purpose in [Purpose::ENCRYPTION, Purpose::DECRYPTION] {
                let platform = new_platform(platform_version);
                let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
                let identity_before = stored_identity(&platform, &owner, platform_version);
                let transition = update_for_purpose(
                    &owner,
                    KeyType::ML_DSA_65,
                    purpose,
                    SecurityLevel::MEDIUM,
                    ml_dsa_65::public_key_from_seed(&ADDED_KEY_SEED),
                    |signable_bytes| {
                        ml_dsa_65::sign(signable_bytes, &ADDED_KEY_SEED).expect("expected to sign")
                    },
                )
                .await;

                let errors = check_tx(&platform, &transition, platform_version);
                assert_matches!(
                    errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::IdentityPublicKeyTypeNotAllowedForPurposeError(error)
                    )] if error.public_key_id() == ADDED_KEY_ID && error.purpose() == purpose,
                    "{purpose:?}: {errors:?}"
                );
                assert_matches!(
                    process_block(&platform, &transition, platform_version),
                    StateTransitionExecutionResult::UnpaidConsensusError(
                        ConsensusError::BasicError(
                            BasicError::IdentityPublicKeyTypeNotAllowedForPurposeError(_)
                        )
                    ),
                    "{purpose:?}"
                );
                assert_eq!(
                    stored_identity(&platform, &owner, platform_version),
                    identity_before,
                    "{purpose:?}"
                );
            }
        }

        /// The key type exists from protocol version 16. Before it an identity update adding an
        /// ML_DSA_65 key is not active: check_tx refuses it and a block refuses it unpaid, as
        /// software that cannot decode the key type does, and the identity is left as it was.
        #[tokio::test]
        async fn should_refuse_unpaid_an_ml_dsa_65_key_before_protocol_version_16() {
            let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
            let platform = new_platform(platform_version);
            let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
            let identity_before = stored_identity(&platform, &owner, platform_version);
            let transition = update_adding_an_ml_dsa_65_key(&owner, ADDED_KEY_SEED).await;

            let errors = check_tx(&platform, &transition, platform_version);
            assert_matches!(
                errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::StateTransitionNotActiveError(_)
                )],
                "{errors:?}"
            );
            assert_matches!(
                process_block(&platform, &transition, platform_version),
                StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::BasicError(
                    BasicError::StateTransitionNotActiveError(_)
                ))
            );
            assert_eq!(
                stored_identity(&platform, &owner, platform_version),
                identity_before
            );
        }

        /// The hashed form of the key type: the identity holds the SHA-256 of an ML-DSA-65
        /// public key, and a transition signed with the key carries the key in front of its
        /// signature.
        mod hash256 {
            use super::*;

            /// An identity update adding an ML_DSA_65_HASH256 key that is the hash of the key
            /// pair of `ADDED_KEY_SEED`, with no proof of possession.
            async fn update_adding_an_ml_dsa_65_hash256_key(owner: &Owner) -> StateTransition {
                update(
                    owner,
                    KeyType::ML_DSA_65_HASH256,
                    ml_dsa_65::public_key_hash_from_seed(&ADDED_KEY_SEED).to_vec(),
                    |_| vec![],
                )
                .await
            }

            fn assert_refused_as_an_invalid_signature(
                platform: &TempPlatform<MockCoreRPCLike>,
                transition: &StateTransition,
                label: &str,
                platform_version: &PlatformVersion,
            ) {
                let errors = check_tx(platform, transition, platform_version);
                assert_matches!(
                    errors.as_slice(),
                    [ConsensusError::SignatureError(
                        SignatureError::InvalidStateTransitionSignatureError(_)
                    )],
                    "{label}: {errors:?}"
                );
                assert_matches!(
                    process_block(platform, transition, platform_version),
                    StateTransitionExecutionResult::UnpaidConsensusError(
                        ConsensusError::SignatureError(
                            SignatureError::InvalidStateTransitionSignatureError(_)
                        )
                    ),
                    "{label}"
                );
            }

            /// An identity adds an ML_DSA_65_HASH256 key the way it adds any hash key: the
            /// update carries the 32 byte hash and no proof of possession. The hash is what is
            /// stored, and like the other hash keys the key is not unique to the identity: it
            /// is found among the keys several identities may share.
            #[tokio::test]
            async fn should_add_an_ml_dsa_65_hash256_key_without_a_proof_of_possession() {
                let platform_version = PlatformVersion::latest();
                let platform = new_platform(platform_version);
                let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
                let transition = update_adding_an_ml_dsa_65_hash256_key(&owner).await;

                let errors = check_tx(&platform, &transition, platform_version);
                assert!(errors.is_empty(), "{errors:?}");
                assert_matches!(
                    process_block(&platform, &transition, platform_version),
                    StateTransitionExecutionResult::SuccessfulExecution { .. }
                );

                let identity = stored_identity(&platform, &owner, platform_version);
                assert_eq!(identity.revision(), 1);
                let added_key = identity
                    .public_keys()
                    .get(&ADDED_KEY_ID)
                    .expect("expected the added key to be stored");
                assert_eq!(added_key.key_type(), KeyType::ML_DSA_65_HASH256);
                assert_eq!(
                    added_key.data().as_slice(),
                    ml_dsa_65::public_key_hash_from_seed(&ADDED_KEY_SEED).as_slice()
                );
                let key_hash = added_key
                    .public_key_hash()
                    .expect("expected the key's hash");
                assert_eq!(
                    platform
                        .drive
                        .fetch_identity_ids_by_non_unique_public_key_hash(
                            key_hash,
                            None,
                            None,
                            None,
                            platform_version,
                        )
                        .expect("expected to look the key hash up"),
                    vec![owner.identity.id().to_buffer()]
                );
                assert_eq!(
                    platform
                        .drive
                        .fetch_identity_id_by_unique_public_key_hash(
                            key_hash,
                            None,
                            platform_version
                        )
                        .expect("expected to look the key hash up"),
                    None
                );
            }

            /// An identity whose master key is an ML_DSA_65_HASH256 key signs its transitions
            /// with it: the signature field is the 1,952 byte public key followed by the 3,309
            /// byte signature, 5,261 bytes, which check_tx and a block take.
            #[tokio::test]
            async fn should_accept_an_identity_update_signed_by_an_ml_dsa_65_hash256_master_key() {
                let platform_version = PlatformVersion::latest();
                let platform = new_platform(platform_version);
                let owner = owner(&platform, KeyType::ML_DSA_65_HASH256, platform_version);
                let transition = update_adding_a_key(&owner).await;
                let signature = transition.signature().expect("expected a signature");
                assert_eq!(signature.len(), 5261);
                assert_eq!(
                    signature.as_slice()[..ml_dsa_65::PUBLIC_KEY_SIZE],
                    ml_dsa_65::public_key_from_seed(&MASTER_KEY_SEED)
                );

                let errors = check_tx(&platform, &transition, platform_version);
                assert!(errors.is_empty(), "{errors:?}");
                assert_matches!(
                    process_block(&platform, &transition, platform_version),
                    StateTransitionExecutionResult::SuccessfulExecution { .. }
                );
                let identity = stored_identity(&platform, &owner, platform_version);
                assert_eq!(identity.revision(), 1);
                assert!(identity.public_keys().contains_key(&ADDED_KEY_ID));
            }

            /// The signature field of a transition signed with an ML_DSA_65_HASH256 key must be
            /// the hashed public key followed by its signature. Anything else is refused like a
            /// bad signature of any other type: by check_tx, and unpaid by a block, which
            /// leaves the identity as it was.
            #[tokio::test]
            async fn should_refuse_unpaid_an_identity_update_whose_ml_dsa_65_hash256_signature_does_not_verify(
            ) {
                let platform_version = PlatformVersion::latest();
                let platform = new_platform(platform_version);
                let owner = owner(&platform, KeyType::ML_DSA_65_HASH256, platform_version);
                let identity_before = stored_identity(&platform, &owner, platform_version);

                let signed = update_adding_a_key(&owner).await;
                let signature = signed.signature().expect("expected a signature").to_vec();
                let signable_bytes = signed.signable_bytes().expect("expected signable bytes");
                let by_another_key = ml_dsa_65::sign_with_public_key(&signable_bytes, &[0x66; 32])
                    .expect("expected to sign");

                let mut altered_signature = signature.clone();
                altered_signature[ml_dsa_65::PUBLIC_KEY_SIZE + 100] ^= 0x01;
                let mut altered_key = signature.clone();
                altered_key[100] ^= 0x01;
                let mut another_keys_signature = signature[..ml_dsa_65::PUBLIC_KEY_SIZE].to_vec();
                another_keys_signature
                    .extend_from_slice(&by_another_key[ml_dsa_65::PUBLIC_KEY_SIZE..]);
                let mut one_byte_more = signature.clone();
                one_byte_more.push(0);
                // As long as a signature field can be in a transition of the largest size
                let oversized = vec![0x5a; 14_000];

                for (bytes, label) in [
                    (altered_signature, "an altered signature"),
                    (altered_key, "an altered public key"),
                    (by_another_key, "another key and its signature"),
                    (another_keys_signature, "another key's signature"),
                    (
                        signature[ml_dsa_65::PUBLIC_KEY_SIZE..].to_vec(),
                        "the signature without the public key",
                    ),
                    (
                        signature[..ml_dsa_65::PUBLIC_KEY_SIZE].to_vec(),
                        "the public key without a signature",
                    ),
                    (signature[1..].to_vec(), "one byte less"),
                    (one_byte_more, "one byte more"),
                    (oversized, "14,000 bytes"),
                ] {
                    let mut transition = signed.clone();
                    transition.set_signature(bytes.into());
                    assert_refused_as_an_invalid_signature(
                        &platform,
                        &transition,
                        label,
                        platform_version,
                    );
                }
                assert_eq!(
                    stored_identity(&platform, &owner, platform_version),
                    identity_before
                );
            }

            /// A hash key carries no proof of possession: one that does is refused, by check_tx
            /// and unpaid by a block, as it is for the other hash key types. The signature
            /// would put the public key on the chain, which the hash is there to avoid.
            #[tokio::test]
            async fn should_refuse_unpaid_an_ml_dsa_65_hash256_key_that_carries_a_proof_of_possession(
            ) {
                let platform_version = PlatformVersion::latest();
                let platform = new_platform(platform_version);
                let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
                let identity_before = stored_identity(&platform, &owner, platform_version);
                let transition = update(
                    &owner,
                    KeyType::ML_DSA_65_HASH256,
                    ml_dsa_65::public_key_hash_from_seed(&ADDED_KEY_SEED).to_vec(),
                    |signable_bytes| {
                        ml_dsa_65::sign_with_public_key(signable_bytes, &ADDED_KEY_SEED)
                            .expect("expected to sign")
                    },
                )
                .await;

                let errors = check_tx(&platform, &transition, platform_version);
                assert_matches!(
                    errors.as_slice(),
                    [ConsensusError::SignatureError(
                        SignatureError::SignatureShouldNotBePresentError(_)
                    )],
                    "{errors:?}"
                );
                assert_matches!(
                    process_block(&platform, &transition, platform_version),
                    StateTransitionExecutionResult::UnpaidConsensusError(
                        ConsensusError::SignatureError(
                            SignatureError::SignatureShouldNotBePresentError(_)
                        )
                    )
                );
                assert_eq!(
                    stored_identity(&platform, &owner, platform_version),
                    identity_before
                );
            }

            /// The data of an ML_DSA_65_HASH256 key is 32 bytes. Key data of any other size,
            /// the 20 bytes of the other hash keys and the 1,952 of the key itself among them,
            /// fails basic structure validation.
            #[tokio::test]
            async fn should_refuse_unpaid_an_ml_dsa_65_hash256_key_whose_data_is_not_32_bytes() {
                let platform_version = PlatformVersion::latest();
                for data_len in [20, 31, 33, 1952] {
                    let platform = new_platform(platform_version);
                    let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
                    let transition = update(
                        &owner,
                        KeyType::ML_DSA_65_HASH256,
                        vec![0x5a; data_len],
                        |_| vec![],
                    )
                    .await;

                    let errors = check_tx(&platform, &transition, platform_version);
                    assert_matches!(
                        errors.as_slice(),
                        [ConsensusError::BasicError(
                            BasicError::InvalidIdentityPublicKeyDataError(error)
                        )] if error.public_key_id() == ADDED_KEY_ID,
                        "{data_len} bytes: {errors:?}"
                    );
                    assert_matches!(
                        process_block(&platform, &transition, platform_version),
                        StateTransitionExecutionResult::UnpaidConsensusError(
                            ConsensusError::BasicError(
                                BasicError::InvalidIdentityPublicKeyDataError(_)
                            )
                        ),
                        "{data_len} bytes"
                    );
                }
            }

            /// The hash of a signing key is refused for ENCRYPTION and DECRYPTION, as the key
            /// is: check_tx refuses it and a block refuses it unpaid.
            #[tokio::test]
            async fn should_refuse_unpaid_an_ml_dsa_65_hash256_key_for_encryption_or_decryption() {
                let platform_version = PlatformVersion::latest();
                for purpose in [Purpose::ENCRYPTION, Purpose::DECRYPTION] {
                    let platform = new_platform(platform_version);
                    let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
                    let identity_before = stored_identity(&platform, &owner, platform_version);
                    let transition = update_for_purpose(
                        &owner,
                        KeyType::ML_DSA_65_HASH256,
                        purpose,
                        SecurityLevel::MEDIUM,
                        ml_dsa_65::public_key_hash_from_seed(&ADDED_KEY_SEED).to_vec(),
                        |_| vec![],
                    )
                    .await;

                    let errors = check_tx(&platform, &transition, platform_version);
                    assert_matches!(
                        errors.as_slice(),
                        [ConsensusError::BasicError(
                            BasicError::IdentityPublicKeyTypeNotAllowedForPurposeError(error)
                        )] if error.public_key_id() == ADDED_KEY_ID && error.purpose() == purpose,
                        "{purpose:?}: {errors:?}"
                    );
                    assert_matches!(
                        process_block(&platform, &transition, platform_version),
                        StateTransitionExecutionResult::UnpaidConsensusError(
                            ConsensusError::BasicError(
                                BasicError::IdentityPublicKeyTypeNotAllowedForPurposeError(_)
                            )
                        ),
                        "{purpose:?}"
                    );
                    assert_eq!(
                        stored_identity(&platform, &owner, platform_version),
                        identity_before,
                        "{purpose:?}"
                    );
                }
            }

            /// The key type exists from protocol version 16. Before it an identity update
            /// adding an ML_DSA_65_HASH256 key is not active: check_tx refuses it and a block
            /// refuses it unpaid, as software that cannot decode the key type does.
            #[tokio::test]
            async fn should_refuse_unpaid_an_ml_dsa_65_hash256_key_before_protocol_version_16() {
                let platform_version =
                    PlatformVersion::get(15).expect("expected protocol version 15");
                let platform = new_platform(platform_version);
                let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
                let identity_before = stored_identity(&platform, &owner, platform_version);
                let transition = update_adding_an_ml_dsa_65_hash256_key(&owner).await;

                let errors = check_tx(&platform, &transition, platform_version);
                assert_matches!(
                    errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::StateTransitionNotActiveError(_)
                    )],
                    "{errors:?}"
                );
                assert_matches!(
                    process_block(&platform, &transition, platform_version),
                    StateTransitionExecutionResult::UnpaidConsensusError(
                        ConsensusError::BasicError(BasicError::StateTransitionNotActiveError(_))
                    )
                );
                assert_eq!(
                    stored_identity(&platform, &owner, platform_version),
                    identity_before
                );
            }

            /// An identity holding one key pair in both forms: master key 0 is the ML_DSA_65 key
            /// and master key 2 the ML_DSA_65_HASH256 key of `MASTER_KEY_SEED`. The owner signs
            /// with whichever of the two `signing_key_id` names.
            fn owner_holding_a_key_in_both_forms(
                platform: &TempPlatform<MockCoreRPCLike>,
                signing_key_id: KeyID,
                platform_version: &PlatformVersion,
            ) -> Owner {
                let master_key =
                    |id: KeyID, key_type: KeyType, data: Vec<u8>| -> IdentityPublicKey {
                        IdentityPublicKeyV0 {
                            id,
                            purpose: Purpose::AUTHENTICATION,
                            security_level: SecurityLevel::MASTER,
                            contract_bounds: None,
                            key_type,
                            read_only: false,
                            data: data.into(),
                            disabled_at: None,
                        }
                        .into()
                    };
                let full_key = master_key(
                    0,
                    KeyType::ML_DSA_65,
                    ml_dsa_65::public_key_from_seed(&MASTER_KEY_SEED),
                );
                let hashed_key = master_key(
                    2,
                    KeyType::ML_DSA_65_HASH256,
                    ml_dsa_65::public_key_hash_from_seed(&MASTER_KEY_SEED).to_vec(),
                );
                let mut signer = SimpleSigner::default();
                signer.add_identity_public_key(full_key.clone(), MASTER_KEY_SEED);
                signer.add_identity_public_key(hashed_key.clone(), MASTER_KEY_SEED);
                let identity: Identity = IdentityV0 {
                    id: Identifier::random_with_rng(&mut StdRng::seed_from_u64(5261)),
                    public_keys: BTreeMap::from([
                        (full_key.id(), full_key.clone()),
                        (hashed_key.id(), hashed_key.clone()),
                    ]),
                    balance: dash_to_credits!(0.1),
                    revision: 0,
                }
                .into();
                platform
                    .drive
                    .add_new_identity(
                        identity.clone(),
                        false,
                        &BlockInfo::default(),
                        true,
                        None,
                        platform_version,
                    )
                    .expect("expected to add a new identity");
                Owner {
                    identity,
                    master_key: if signing_key_id == full_key.id() {
                        full_key
                    } else {
                        hashed_key
                    },
                    signer,
                }
            }

            /// One identity can hold a key pair as an ML_DSA_65 key and as its hash, each with
            /// its own security level, budget and expiry, and a transition does not sign the id
            /// of the key that signed it. A signature made with one of the two must not be
            /// accepted under the other: not the full key's signature put behind the public
            /// key and handed in as the hashed key's, and not the hashed key's signature with
            /// the public key taken off and handed in as the full key's. Each is refused by
            /// check_tx and unpaid by a block, while the transition as its owner signed it is
            /// admitted.
            #[tokio::test]
            async fn should_refuse_unpaid_a_signature_made_for_one_form_of_a_key_under_the_other() {
                let platform_version = PlatformVersion::latest();
                let platform = new_platform(platform_version);
                let public_key = ml_dsa_65::public_key_from_seed(&MASTER_KEY_SEED);

                let signing_with_the_full_key =
                    owner_holding_a_key_in_both_forms(&platform, 0, platform_version);
                let identity_before =
                    stored_identity(&platform, &signing_with_the_full_key, platform_version);
                let by_the_full_key = update_adding_a_key(&signing_with_the_full_key).await;
                assert_eq!(by_the_full_key.signature_public_key_id(), Some(0));
                let errors = check_tx(&platform, &by_the_full_key, platform_version);
                assert!(errors.is_empty(), "{errors:?}");

                let mut handed_in_as_the_hashed_key = by_the_full_key.clone();
                let mut behind_the_public_key = public_key.clone();
                behind_the_public_key.extend_from_slice(
                    by_the_full_key
                        .signature()
                        .expect("expected a signature")
                        .as_slice(),
                );
                handed_in_as_the_hashed_key.set_signature(behind_the_public_key.into());
                handed_in_as_the_hashed_key.set_signature_public_key_id(2);
                assert_eq!(
                    handed_in_as_the_hashed_key
                        .signable_bytes()
                        .expect("expected signable bytes"),
                    by_the_full_key
                        .signable_bytes()
                        .expect("expected signable bytes"),
                    "the id of the signing key is not signed"
                );
                assert_refused_as_an_invalid_signature(
                    &platform,
                    &handed_in_as_the_hashed_key,
                    "the full key's signature under the hashed key",
                    platform_version,
                );

                // The other way round, signed with the hashed key of the same identity.
                let signing_with_the_hashed_key = Owner {
                    identity: signing_with_the_full_key.identity.clone(),
                    master_key: signing_with_the_full_key
                        .identity
                        .public_keys()
                        .get(&2)
                        .expect("expected the hashed key")
                        .clone(),
                    signer: signing_with_the_full_key.signer.clone(),
                };
                let by_the_hashed_key = update_adding_a_key(&signing_with_the_hashed_key).await;
                assert_eq!(by_the_hashed_key.signature_public_key_id(), Some(2));
                let errors = check_tx(&platform, &by_the_hashed_key, platform_version);
                assert!(errors.is_empty(), "{errors:?}");

                let mut handed_in_as_the_full_key = by_the_hashed_key.clone();
                handed_in_as_the_full_key.set_signature(
                    by_the_hashed_key
                        .signature()
                        .expect("expected a signature")
                        .as_slice()[ml_dsa_65::PUBLIC_KEY_SIZE..]
                        .to_vec()
                        .into(),
                );
                handed_in_as_the_full_key.set_signature_public_key_id(0);
                assert_refused_as_an_invalid_signature(
                    &platform,
                    &handed_in_as_the_full_key,
                    "the hashed key's signature under the full key",
                    platform_version,
                );

                assert_eq!(
                    stored_identity(&platform, &signing_with_the_full_key, platform_version),
                    identity_before
                );
            }

            /// Adding an ML_DSA_65_HASH256 key checks no signature, so the update is not charged
            /// the verification of one: the operation recorded for the added key costs nothing,
            /// where the one recorded for an added ML_DSA_65 key costs a signature check.
            #[tokio::test]
            async fn should_not_charge_a_signature_check_for_adding_an_ml_dsa_65_hash256_key() {
                use crate::execution::types::execution_operation::{
                    OperationLike, ValidationOperation,
                };
                use crate::execution::types::state_transition_execution_context::{
                    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
                };
                use crate::execution::validation::state_transition::processor::advanced_structure_without_state::StateTransitionAdvancedStructureValidationV0;
                use dpp::identity::PartialIdentity;
                use dpp::version::DefaultForPlatformVersion;
                use std::collections::BTreeSet;

                let platform_version = PlatformVersion::latest();
                let platform = new_platform(platform_version);
                let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
                for (transition, expected_cost) in [
                    (update_adding_an_ml_dsa_65_hash256_key(&owner).await, 0),
                    (
                        update_adding_an_ml_dsa_65_key(&owner, ADDED_KEY_SEED).await,
                        100_000,
                    ),
                ] {
                    let identity = PartialIdentity {
                        id: owner.identity.id(),
                        loaded_public_keys: BTreeMap::new(),
                        balance: None,
                        revision: Some(0),
                        not_found_public_keys: BTreeSet::new(),
                    };
                    let mut execution_context =
                        StateTransitionExecutionContext::default_for_platform_version(
                            platform_version,
                        )
                        .expect("expected an execution context");
                    let result = transition
                        .validate_advanced_structure(
                            &identity,
                            &mut execution_context,
                            platform_version,
                        )
                        .expect("expected to validate the advanced structure");
                    assert!(result.is_valid(), "{:?}", result.errors);

                    let costs: Vec<_> = execution_context
                        .operations_slice()
                        .iter()
                        .map(|operation| match operation {
                            ValidationOperation::SignatureVerification(verification) => {
                                verification
                                    .processing_cost(platform_version)
                                    .expect("expected a cost")
                            }
                            other => panic!("unexpected operation {other:?}"),
                        })
                        .collect();
                    assert_eq!(costs, vec![expected_cost]);
                }
            }

            /// The full key is unique to one identity and its hash is not, and the two are found
            /// by different hashes. So one identity can hold a key pair as an ML_DSA_65 key
            /// while another holds its hash, whichever of them registers first: registering the
            /// hash of a key seen in someone else's transition does not keep that key out.
            #[tokio::test]
            async fn should_let_one_identity_hold_a_key_and_another_the_hash_of_the_same_key() {
                let platform_version = PlatformVersion::latest();
                for hash_first in [false, true] {
                    let platform = new_platform(platform_version);
                    let holder_of_the_key = owner(&platform, ECDSA_SECP256K1, platform_version);
                    let holder_of_the_hash =
                        owner_from_seed(&platform, ECDSA_SECP256K1, 3309, platform_version);
                    let adding_the_key =
                        update_adding_an_ml_dsa_65_key(&holder_of_the_key, ADDED_KEY_SEED).await;
                    let adding_the_hash =
                        update_adding_an_ml_dsa_65_hash256_key(&holder_of_the_hash).await;

                    let in_order = if hash_first {
                        [&adding_the_hash, &adding_the_key]
                    } else {
                        [&adding_the_key, &adding_the_hash]
                    };
                    for transition in in_order {
                        let errors = check_tx(&platform, transition, platform_version);
                        assert!(errors.is_empty(), "hash first {hash_first}: {errors:?}");
                        assert_matches!(
                            process_block(&platform, transition, platform_version),
                            StateTransitionExecutionResult::SuccessfulExecution { .. },
                            "hash first {hash_first}"
                        );
                    }

                    assert_eq!(
                        stored_identity(&platform, &holder_of_the_key, platform_version)
                            .public_keys()
                            .get(&ADDED_KEY_ID)
                            .map(|key| key.key_type()),
                        Some(KeyType::ML_DSA_65)
                    );
                    assert_eq!(
                        stored_identity(&platform, &holder_of_the_hash, platform_version)
                            .public_keys()
                            .get(&ADDED_KEY_ID)
                            .map(|key| key.key_type()),
                        Some(KeyType::ML_DSA_65_HASH256)
                    );
                }
            }
        }
    }

    mod ml_kem_keys {
        use super::*;
        use crate::execution::check_tx::CheckTxLevel;
        use crate::platform_types::platform::PlatformRef;
        use crate::rpc::core::MockCoreRPCLike;
        use crate::test::helpers::setup::TempPlatform;
        use dapi_grpc::platform::v0::get_identity_by_public_key_hash_request::GetIdentityByPublicKeyHashRequestV0;
        use dapi_grpc::platform::v0::get_identity_by_public_key_hash_response::{
            get_identity_by_public_key_hash_response_v0, GetIdentityByPublicKeyHashResponseV0,
        };
        use dapi_grpc::platform::v0::get_identity_request::GetIdentityRequestV0;
        use dapi_grpc::platform::v0::get_identity_response::{
            get_identity_response_v0, GetIdentityResponseV0,
        };
        use dapi_grpc::platform::v0::{
            get_identity_by_public_key_hash_request, get_identity_by_public_key_hash_response,
            get_identity_request, get_identity_response, GetIdentityByPublicKeyHashRequest,
            GetIdentityByPublicKeyHashResponse, GetIdentityRequest, GetIdentityResponse,
        };
        use dpp::consensus::basic::BasicError;
        use dpp::consensus::signature::SignatureError;
        use dpp::consensus::state::state_error::StateError;
        use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
        use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
        use dpp::identity::{Identity, IdentityPublicKey, IdentityV0, KeyID};
        use dpp::serialization::PlatformDeserializableUntrusted;
        use dpp::system_data_contracts::SystemDataContract;
        use dpp::util::{ml_kem, ml_kem_768_ecdh_p384};
        use simple_signer::signer::SimpleSigner;
        use std::collections::BTreeMap;

        /// The key types to encrypt to, which sign nothing: the two ML-KEM parameter sets, and
        /// the composite of ML-KEM-768 with a P-384 key exchange, which is held to the same
        /// rules.
        const ML_KEM_KEY_TYPES: [KeyType; 3] = [
            KeyType::ML_KEM_768,
            KeyType::ML_KEM_1024,
            KeyType::ML_KEM_768_ECDH_P384,
        ];
        const ADDED_KEY_ID: KeyID = 1;
        /// The byte the private key of the added key is filled with: the 64 byte seed of an
        /// ML-KEM key, and for an ML_KEM_768_ECDH_P384 key that seed and then a 48 byte P-384
        /// scalar.
        const ADDED_KEY_SEED_BYTE: u8 = 0x4b;

        /// An identity, its master key and the signer holding that key.
        struct Owner {
            identity: Identity,
            master_key: IdentityPublicKey,
            signer: SimpleSigner,
        }

        fn new_platform(platform_version: &PlatformVersion) -> TempPlatform<MockCoreRPCLike> {
            TestPlatformBuilder::new()
                .with_initial_protocol_version(platform_version.protocol_version)
                .build_with_mock_rpc()
                .set_genesis_state()
        }

        /// The encapsulation key for `key_type` of the private key filled with `seed_byte`.
        fn encapsulation_key_of(key_type: KeyType, seed_byte: u8) -> Vec<u8> {
            match key_type.ml_kem_parameter_set() {
                Some(parameter_set) => ml_kem::encapsulation_key_from_seed(
                    parameter_set,
                    &[seed_byte; ml_kem::SEED_SIZE],
                ),
                None => {
                    assert_eq!(key_type, KeyType::ML_KEM_768_ECDH_P384);
                    ml_kem_768_ecdh_p384::encapsulation_key_from_private_key(
                        &[seed_byte; ml_kem_768_ecdh_p384::PRIVATE_KEY_SIZE],
                    )
                    .expect("expected an encapsulation key")
                }
            }
        }

        /// The encapsulation key of the added key for `key_type`.
        fn encapsulation_key(key_type: KeyType) -> Vec<u8> {
            encapsulation_key_of(key_type, ADDED_KEY_SEED_BYTE)
        }

        /// Adds to the platform an identity at revision 0 holding an ECDSA_SECP256K1 master key
        /// made from `seed`, and `other_keys`.
        fn owner(
            platform: &TempPlatform<MockCoreRPCLike>,
            seed: u64,
            other_keys: Vec<IdentityPublicKey>,
            platform_version: &PlatformVersion,
        ) -> Owner {
            let mut rng = StdRng::seed_from_u64(seed);
            let mut signer = SimpleSigner::default();
            let (master_key, master_private_key) =
                IdentityPublicKey::random_ecdsa_master_authentication_key_with_rng(
                    0,
                    &mut rng,
                    platform_version,
                )
                .expect("expected to get key pair");
            signer.add_identity_public_key(master_key.clone(), master_private_key);
            let identity: Identity = IdentityV0 {
                id: Identifier::random_with_rng(&mut rng),
                public_keys: std::iter::once(master_key.clone())
                    .chain(other_keys)
                    .map(|key| (key.id(), key))
                    .collect::<BTreeMap<_, _>>(),
                balance: dash_to_credits!(1),
                revision: 0,
            }
            .into();
            platform
                .drive
                .add_new_identity(
                    identity.clone(),
                    false,
                    &BlockInfo::default(),
                    true,
                    None,
                    platform_version,
                )
                .expect("expected to add a new identity");
            Owner {
                identity,
                master_key,
                signer,
            }
        }

        /// A medium level key of `key_type` for `purpose`, as an identity update adds it: with no
        /// signature, as an ML-KEM key has no proof of possession to give.
        fn key_to_add(
            id: KeyID,
            key_type: KeyType,
            purpose: Purpose,
            data: Vec<u8>,
        ) -> IdentityPublicKeyInCreationV0 {
            IdentityPublicKeyInCreationV0 {
                id,
                key_type,
                purpose,
                security_level: SecurityLevel::MEDIUM,
                contract_bounds: None,
                read_only: false,
                data: data.into(),
                signature: Default::default(),
            }
        }

        /// An identity update at `revision`, which is also its nonce, adding `keys`, signed by
        /// the owner's master key unless `signed_as` names another key and the bytes to carry
        /// as its signature.
        async fn update(
            owner: &Owner,
            revision: u64,
            keys: Vec<IdentityPublicKeyInCreationV0>,
            signed_as: Option<(KeyID, Vec<u8>)>,
        ) -> StateTransition {
            update_disabling(owner, revision, keys, vec![], signed_as).await
        }

        /// `update`, also disabling the keys `disabled` names.
        async fn update_disabling(
            owner: &Owner,
            revision: u64,
            keys: Vec<IdentityPublicKeyInCreationV0>,
            disabled: Vec<KeyID>,
            signed_as: Option<(KeyID, Vec<u8>)>,
        ) -> StateTransition {
            let update_transition: IdentityUpdateTransition = IdentityUpdateTransitionV0 {
                identity_id: owner.identity.id(),
                revision,
                nonce: revision,
                add_public_keys: keys.into_iter().map(Into::into).collect(),
                disable_public_keys: disabled,
                user_fee_increase: 0,
                signature_public_key_id: signed_as
                    .as_ref()
                    .map_or(owner.master_key.id(), |(key_id, _)| *key_id),
                signature: Default::default(),
            }
            .into();
            let mut transition: StateTransition = update_transition.into();
            let signature = match signed_as {
                Some((_, signature)) => signature.into(),
                None => {
                    let signable_bytes = transition
                        .signable_bytes()
                        .expect("expected signable bytes");
                    owner
                        .signer
                        .sign(&owner.master_key, signable_bytes.as_slice())
                        .await
                        .expect("expected to sign")
                }
            };
            transition.set_signature(signature);
            transition
        }

        fn check_tx(
            platform: &TempPlatform<MockCoreRPCLike>,
            transition: &StateTransition,
            platform_version: &PlatformVersion,
        ) -> Vec<ConsensusError> {
            let platform_state = platform.state.load();
            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &platform_state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };
            platform
                .check_tx(
                    &transition
                        .serialize_to_bytes()
                        .expect("expected to serialize"),
                    CheckTxLevel::FirstTimeCheck,
                    &platform_ref,
                    platform_version,
                )
                .expect("expected to check tx")
                .errors
        }

        fn process_block(
            platform: &TempPlatform<MockCoreRPCLike>,
            transition: &StateTransition,
            platform_version: &PlatformVersion,
        ) -> StateTransitionExecutionResult {
            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();
            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[transition
                        .serialize_to_bytes()
                        .expect("expected to serialize")],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transition");
            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit");
            processing_result.execution_results()[0].clone()
        }

        fn stored_identity(
            platform: &TempPlatform<MockCoreRPCLike>,
            owner: &Owner,
            platform_version: &PlatformVersion,
        ) -> Identity {
            platform
                .drive
                .fetch_full_identity(owner.identity.id().to_buffer(), None, platform_version)
                .expect("expected to fetch the identity")
                .expect("expected the identity to exist")
        }

        /// Asserts that check_tx refuses `transition` with one error `is_expected` accepts, that
        /// a block refuses it the same way without charging, and that the identity is left as
        /// it was.
        fn assert_refused_unpaid(
            platform: &TempPlatform<MockCoreRPCLike>,
            owner: &Owner,
            transition: &StateTransition,
            is_expected: impl Fn(&ConsensusError) -> bool,
            label: &str,
            platform_version: &PlatformVersion,
        ) {
            let identity_before = stored_identity(platform, owner, platform_version);
            let errors = check_tx(platform, transition, platform_version);
            assert!(
                matches!(errors.as_slice(), [error] if is_expected(error)),
                "{label}: check_tx gave {errors:?}"
            );
            let result = process_block(platform, transition, platform_version);
            assert!(
                matches!(
                    &result,
                    StateTransitionExecutionResult::UnpaidConsensusError(error)
                        if is_expected(error)
                ),
                "{label}: a block gave {result:?}"
            );
            assert_eq!(
                stored_identity(platform, owner, platform_version),
                identity_before,
                "{label}"
            );
        }

        /// An identity adds an ML-KEM key for ENCRYPTION or DECRYPTION with its encapsulation
        /// key alone: the key cannot sign, so it carries no proof of possession. The key is
        /// stored whole and found by its hash among the keys that are not held to one identity.
        #[tokio::test]
        async fn should_add_an_ml_kem_key_for_encryption_and_for_decryption() {
            let platform_version = PlatformVersion::latest();
            for key_type in ML_KEM_KEY_TYPES {
                for purpose in [Purpose::ENCRYPTION, Purpose::DECRYPTION] {
                    let platform = new_platform(platform_version);
                    let owner = owner(&platform, 768, vec![], platform_version);
                    let transition = update(
                        &owner,
                        1,
                        vec![key_to_add(
                            ADDED_KEY_ID,
                            key_type,
                            purpose,
                            encapsulation_key(key_type),
                        )],
                        None,
                    )
                    .await;

                    let errors = check_tx(&platform, &transition, platform_version);
                    assert!(errors.is_empty(), "{key_type}/{purpose:?}: {errors:?}");
                    assert_matches!(
                        process_block(&platform, &transition, platform_version),
                        StateTransitionExecutionResult::SuccessfulExecution { .. },
                        "{key_type}/{purpose:?}"
                    );

                    let identity = stored_identity(&platform, &owner, platform_version);
                    assert_eq!(identity.revision(), 1);
                    let added_key = identity
                        .public_keys()
                        .get(&ADDED_KEY_ID)
                        .expect("expected the added key to be stored");
                    assert_eq!(added_key.key_type(), key_type);
                    assert_eq!(added_key.purpose(), purpose);
                    assert_eq!(
                        added_key.data().as_slice(),
                        encapsulation_key(key_type).as_slice()
                    );
                    let key_hash = added_key
                        .public_key_hash()
                        .expect("expected the key's hash");
                    assert_eq!(
                        platform
                            .drive
                            .fetch_identity_ids_by_non_unique_public_key_hash(
                                key_hash,
                                None,
                                None,
                                None,
                                platform_version,
                            )
                            .expect("expected to look the key hash up"),
                        vec![owner.identity.id().to_buffer()],
                        "{key_type}/{purpose:?}"
                    );
                    assert_eq!(
                        platform
                            .drive
                            .fetch_identity_id_by_unique_public_key_hash(
                                key_hash,
                                None,
                                platform_version,
                            )
                            .expect("expected to look the key hash up"),
                        None,
                        "{key_type}/{purpose:?}"
                    );
                }
            }
        }

        /// An added ML-KEM key is found by a hash the node computes from its 1,184 or 1,568
        /// bytes, and an added ML_KEM_768_ECDH_P384 key by one of its 1,233, and the update
        /// that adds it pays for that hash: 101,000, 131,000 and 106,000 credits of processing
        /// more than with the method that writes the key's reference set back to
        /// its generation 0, which built the hash operation and left it out of what it
        /// returned. Storage costs the same.
        #[tokio::test]
        async fn should_charge_an_update_for_hashing_the_ml_kem_key_it_adds() {
            let platform_version = PlatformVersion::latest();
            let mut generation_0 = platform_version.clone();
            generation_0
                .drive
                .methods
                .identity
                .keys
                .insert_key_hash_identity_reference
                .insert_reference_to_non_unique_key = 0;

            for (key_type, hash_price) in [
                (KeyType::ML_KEM_768, 101_000),
                (KeyType::ML_KEM_1024, 131_000),
                (KeyType::ML_KEM_768_ECDH_P384, 106_000),
            ] {
                let mut fees = vec![];
                for version in [&generation_0, platform_version] {
                    let platform = new_platform(version);
                    let owner = owner(&platform, 768, vec![], version);
                    let transition = update(
                        &owner,
                        1,
                        vec![key_to_add(
                            ADDED_KEY_ID,
                            key_type,
                            Purpose::ENCRYPTION,
                            encapsulation_key(key_type),
                        )],
                        None,
                    )
                    .await;
                    let StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. } =
                        process_block(&platform, &transition, version)
                    else {
                        panic!("{key_type}: expected the update to be executed");
                    };
                    fees.push(fee_result);
                }
                assert_eq!(
                    fees[1].processing_fee,
                    fees[0].processing_fee + hash_price,
                    "{key_type}"
                );
                assert_eq!(fees[1].storage_fee, fees[0].storage_fee, "{key_type}");
            }
        }

        /// An ML-KEM key carries no proof of possession, so registering one says nothing about
        /// who holds its private key. It is therefore not held to one identity: a second
        /// identity registers the same key, and the first to register it keeps nobody out.
        #[tokio::test]
        async fn should_let_two_identities_register_the_same_ml_kem_key() {
            let platform_version = PlatformVersion::latest();
            for key_type in ML_KEM_KEY_TYPES {
                let platform = new_platform(platform_version);
                let first = owner(&platform, 1, vec![], platform_version);
                let second = owner(&platform, 2, vec![], platform_version);
                for owner in [&first, &second] {
                    let transition = update(
                        owner,
                        1,
                        vec![key_to_add(
                            ADDED_KEY_ID,
                            key_type,
                            Purpose::DECRYPTION,
                            encapsulation_key(key_type),
                        )],
                        None,
                    )
                    .await;
                    let errors = check_tx(&platform, &transition, platform_version);
                    assert!(errors.is_empty(), "{key_type}: {errors:?}");
                    assert_matches!(
                        process_block(&platform, &transition, platform_version),
                        StateTransitionExecutionResult::SuccessfulExecution { .. },
                        "{key_type}"
                    );
                }

                let key_hash = stored_identity(&platform, &second, platform_version)
                    .public_keys()
                    .get(&ADDED_KEY_ID)
                    .expect("expected the added key to be stored")
                    .public_key_hash()
                    .expect("expected the key's hash");
                let mut holders = platform
                    .drive
                    .fetch_identity_ids_by_non_unique_public_key_hash(
                        key_hash,
                        None,
                        None,
                        None,
                        platform_version,
                    )
                    .expect("expected to look the key hash up");
                holders.sort();
                let mut expected = vec![
                    first.identity.id().to_buffer(),
                    second.identity.id().to_buffer(),
                ];
                expected.sort();
                assert_eq!(holders, expected, "{key_type}");
            }
        }

        /// A key bound to the DashPay contact request, as that contract asks of the keys it
        /// encrypts to, may be an ML-KEM key: the contract's rules read a key's purpose and
        /// bounds, not its type.
        #[tokio::test]
        async fn should_add_an_ml_kem_key_bound_to_the_dashpay_contact_request() {
            let platform_version = PlatformVersion::latest();
            for key_type in ML_KEM_KEY_TYPES {
                let platform = new_platform(platform_version);
                let dashpay = platform
                    .drive
                    .cache
                    .system_data_contracts
                    .load_dashpay(platform_version)
                    .expect("expected the dashpay system contract");
                let bounds = ContractBounds::SingleContractDocumentType {
                    id: dashpay.id(),
                    document_type_name: "contactRequest".to_string(),
                };
                let owner = owner(&platform, 15, vec![], platform_version);
                let transition = update(
                    &owner,
                    1,
                    [(1, Purpose::ENCRYPTION), (2, Purpose::DECRYPTION)]
                        .into_iter()
                        .map(|(id, purpose)| IdentityPublicKeyInCreationV0 {
                            contract_bounds: Some(bounds.clone()),
                            // A key pair of its own for each purpose: the same key data twice
                            // in one transition is refused for every key type.
                            data: encapsulation_key_of(key_type, id as u8).into(),
                            ..key_to_add(id, key_type, purpose, vec![])
                        })
                        .collect(),
                    None,
                )
                .await;

                let errors = check_tx(&platform, &transition, platform_version);
                assert!(errors.is_empty(), "{key_type}: {errors:?}");
                assert_matches!(
                    process_block(&platform, &transition, platform_version),
                    StateTransitionExecutionResult::SuccessfulExecution { .. },
                    "{key_type}"
                );
                let identity = stored_identity(&platform, &owner, platform_version);
                for (id, purpose) in [(1, Purpose::ENCRYPTION), (2, Purpose::DECRYPTION)] {
                    let key = identity
                        .public_keys()
                        .get(&id)
                        .expect("expected the bound key to be stored");
                    assert_eq!(key.key_type(), key_type);
                    assert_eq!(key.purpose(), purpose);
                    assert_eq!(key.contract_bounds(), Some(&bounds));
                }
            }
        }

        /// The key an exchange of the key exchange contract is for: an identity adds an
        /// ML_KEM_768_ECDH_P384 DECRYPTION key bound to that contract's `keyExchange` type,
        /// which lets a decryption key be bound to it and no encryption key.
        #[tokio::test]
        async fn should_add_a_decryption_key_bound_to_the_key_exchange_type() {
            let platform_version = PlatformVersion::latest();
            let key_type = KeyType::ML_KEM_768_ECDH_P384;
            let bounds = ContractBounds::SingleContractDocumentType {
                id: SystemDataContract::KeyExchange.id(),
                document_type_name: "keyExchange".to_string(),
            };
            let bound_key = |id: KeyID, purpose: Purpose| IdentityPublicKeyInCreationV0 {
                contract_bounds: Some(bounds.clone()),
                data: encapsulation_key_of(key_type, id as u8).into(),
                ..key_to_add(id, key_type, purpose, vec![])
            };

            let platform = new_platform(platform_version);
            let owner = owner(&platform, 15, vec![], platform_version);
            // Two keys, one after the other: the type takes any number of them
            for (id, revision) in [(1, 1), (2, 2)] {
                let transition = update(
                    &owner,
                    revision,
                    vec![bound_key(id, Purpose::DECRYPTION)],
                    None,
                )
                .await;
                let errors = check_tx(&platform, &transition, platform_version);
                assert!(errors.is_empty(), "key {id}: {errors:?}");
                assert_matches!(
                    process_block(&platform, &transition, platform_version),
                    StateTransitionExecutionResult::SuccessfulExecution { .. },
                    "key {id}"
                );
            }
            let identity = stored_identity(&platform, &owner, platform_version);
            for id in [1, 2] {
                let key = identity
                    .public_keys()
                    .get(&id)
                    .expect("expected the bound key to be stored");
                assert_eq!(key.key_type(), key_type);
                assert_eq!(key.purpose(), Purpose::DECRYPTION);
                assert_eq!(key.contract_bounds(), Some(&bounds));
            }

            // The sender of an exchange needs no key of its own, so the type binds none
            let platform = new_platform(platform_version);
            let owner = self::owner(&platform, 16, vec![], platform_version);
            let transition = update(&owner, 1, vec![bound_key(1, Purpose::ENCRYPTION)], None).await;
            assert_matches!(
                process_block(&platform, &transition, platform_version),
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::BasicError(
                        BasicError::DataContractBoundsNotPresentError(_)
                    ),
                    ..
                }
            );
        }

        /// The data of an ML-KEM key must pass the encapsulation key check of FIPS 203 section
        /// 7.2: the size of its parameter set, and every coefficient below the modulus. Data
        /// that fails it fails basic structure validation, so the key is never stored.
        #[tokio::test]
        async fn should_refuse_unpaid_an_ml_kem_key_whose_data_is_not_an_encapsulation_key() {
            let platform_version = PlatformVersion::latest();
            for key_type in ML_KEM_KEY_TYPES {
                let valid = encapsulation_key(key_type);
                let other_key_type = match key_type {
                    KeyType::ML_KEM_768 => KeyType::ML_KEM_1024,
                    // For the composite, its own ML-KEM-768 half alone.
                    _ => KeyType::ML_KEM_768,
                };
                // An ML_KEM_768_ECDH_P384 key ends with a compressed P-384 point; here the
                // first byte of an uncompressed one. For an ML-KEM key the last 32 bytes are
                // the seed of the matrix, which may be any bytes, so this stands for a second
                // key with a coefficient above the modulus.
                let mut point_not_compressed = valid.clone();
                if key_type == KeyType::ML_KEM_768_ECDH_P384 {
                    point_not_compressed[ml_kem::ML_KEM_768_ENCAPSULATION_KEY_SIZE] = 0x04;
                } else {
                    point_not_compressed[2] = 0xff;
                    point_not_compressed[3] |= 0x0f;
                }
                // The first coefficient is the low 12 bits of the first two bytes: 0xfff is
                // above the modulus, 3329.
                let mut coefficient_above_the_modulus = valid.clone();
                coefficient_above_the_modulus[0] = 0xff;
                coefficient_above_the_modulus[1] |= 0x0f;

                for (data, label) in [
                    (vec![], "no data"),
                    (vec![0x4b; 33], "the size of an ECDSA key"),
                    (valid[1..].to_vec(), "a byte short"),
                    ([valid.clone(), vec![0]].concat(), "a byte long"),
                    (
                        encapsulation_key(other_key_type),
                        "a key of the other parameter set",
                    ),
                    (
                        coefficient_above_the_modulus,
                        "a coefficient above the modulus",
                    ),
                    (
                        point_not_compressed,
                        "a P-384 half that is no compressed point",
                    ),
                    (
                        vec![0xff; valid.len()],
                        "every coefficient above the modulus",
                    ),
                ] {
                    let platform = new_platform(platform_version);
                    let owner = owner(&platform, 7, vec![], platform_version);
                    let transition = update(
                        &owner,
                        1,
                        vec![key_to_add(
                            ADDED_KEY_ID,
                            key_type,
                            Purpose::ENCRYPTION,
                            data,
                        )],
                        None,
                    )
                    .await;
                    assert_refused_unpaid(
                        &platform,
                        &owner,
                        &transition,
                        |error| {
                            matches!(
                                error,
                                ConsensusError::BasicError(
                                    BasicError::InvalidIdentityPublicKeyDataError(e)
                                ) if e.public_key_id() == ADDED_KEY_ID
                            )
                        },
                        &format!("{key_type}: {label}"),
                        platform_version,
                    );
                }
            }
        }

        /// An ML-KEM key is a key to encrypt to and signs nothing. One added for a purpose that
        /// signs fails basic structure validation, whatever its security level.
        #[tokio::test]
        async fn should_refuse_unpaid_an_ml_kem_key_for_a_purpose_that_signs() {
            let platform_version = PlatformVersion::latest();
            for key_type in ML_KEM_KEY_TYPES {
                for (purpose, security_level) in [
                    (Purpose::AUTHENTICATION, SecurityLevel::CRITICAL),
                    (Purpose::AUTHENTICATION, SecurityLevel::HIGH),
                    (Purpose::AUTHENTICATION, SecurityLevel::MEDIUM),
                    (Purpose::TRANSFER, SecurityLevel::CRITICAL),
                ] {
                    let platform = new_platform(platform_version);
                    let owner = owner(&platform, 7, vec![], platform_version);
                    let transition = update(
                        &owner,
                        1,
                        vec![IdentityPublicKeyInCreationV0 {
                            security_level,
                            ..key_to_add(
                                ADDED_KEY_ID,
                                key_type,
                                purpose,
                                encapsulation_key(key_type),
                            )
                        }],
                        None,
                    )
                    .await;
                    assert_refused_unpaid(
                        &platform,
                        &owner,
                        &transition,
                        |error| {
                            matches!(
                                error,
                                ConsensusError::BasicError(
                                    BasicError::IdentityPublicKeyTypeNotAllowedForPurposeError(e)
                                ) if e.public_key_id() == ADDED_KEY_ID
                                    && e.key_type() == key_type
                                    && e.purpose() == purpose
                            )
                        },
                        &format!("{key_type}: {purpose:?}/{security_level:?}"),
                        platform_version,
                    );
                }
            }
        }

        /// An ML-KEM key cannot sign, so bytes in the place of its proof of possession are not
        /// one: the update is refused, as it is for a hash key that carries a signature.
        #[tokio::test]
        async fn should_refuse_unpaid_an_ml_kem_key_that_carries_a_signature() {
            let platform_version = PlatformVersion::latest();
            for key_type in ML_KEM_KEY_TYPES {
                let platform = new_platform(platform_version);
                let owner = owner(&platform, 7, vec![], platform_version);
                let transition = update(
                    &owner,
                    1,
                    vec![IdentityPublicKeyInCreationV0 {
                        signature: vec![0x30; 65].into(),
                        ..key_to_add(
                            ADDED_KEY_ID,
                            key_type,
                            Purpose::ENCRYPTION,
                            encapsulation_key(key_type),
                        )
                    }],
                    None,
                )
                .await;
                assert_refused_unpaid(
                    &platform,
                    &owner,
                    &transition,
                    |error| {
                        matches!(
                            error,
                            ConsensusError::SignatureError(
                                SignatureError::SignatureShouldNotBePresentError(_)
                            )
                        )
                    },
                    &key_type.to_string(),
                    platform_version,
                );
            }
        }

        /// No state transition can be signed with an ML-KEM key. One that names such a key as
        /// its signing key is refused for the key's type before any signature is looked at,
        /// whatever bytes it carries as a signature: by check_tx, and unpaid by a block.
        #[tokio::test]
        async fn should_refuse_unpaid_a_transition_that_names_an_ml_kem_key_as_its_signing_key() {
            let platform_version = PlatformVersion::latest();
            for key_type in ML_KEM_KEY_TYPES {
                for signature in [vec![0x30; 65], vec![0x30; 96], vec![]] {
                    let platform = new_platform(platform_version);
                    let ml_kem_key: IdentityPublicKey = IdentityPublicKeyV0 {
                        id: ADDED_KEY_ID,
                        purpose: Purpose::ENCRYPTION,
                        security_level: SecurityLevel::MEDIUM,
                        contract_bounds: None,
                        key_type,
                        read_only: false,
                        data: encapsulation_key(key_type).into(),
                        disabled_at: None,
                    }
                    .into();
                    let owner = owner(&platform, 7, vec![ml_kem_key], platform_version);
                    let signature_len = signature.len();
                    let transition = update(
                        &owner,
                        1,
                        vec![key_to_add(
                            2,
                            KeyType::ML_DSA_65_HASH256,
                            Purpose::AUTHENTICATION,
                            vec![0x16; 32],
                        )],
                        Some((ADDED_KEY_ID, signature)),
                    )
                    .await;
                    assert_refused_unpaid(
                        &platform,
                        &owner,
                        &transition,
                        |error| {
                            matches!(
                                error,
                                ConsensusError::SignatureError(
                                    SignatureError::InvalidIdentityPublicKeyTypeError(e)
                                ) if e.public_key_type() == key_type
                            )
                        },
                        &format!("{key_type}: a signature of {signature_len} bytes"),
                        platform_version,
                    );
                }
            }
        }

        /// At protocol version 15, the last shipped, a transition naming an EdDSA or a script
        /// hash key as its signing key is refused for the key's type, unpaid: dpp's signature
        /// check passes such a key, so the identity-signed key type check alone refuses it.
        #[tokio::test]
        async fn should_refuse_unpaid_an_eddsa_or_script_hash_signing_key_at_protocol_version_15() {
            let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
            for key_type in [KeyType::EDDSA_25519_HASH160, KeyType::BIP13_SCRIPT_HASH] {
                let platform = new_platform(platform_version);
                let signing_key: IdentityPublicKey = IdentityPublicKeyV0 {
                    id: ADDED_KEY_ID,
                    purpose: Purpose::AUTHENTICATION,
                    security_level: SecurityLevel::MASTER,
                    contract_bounds: None,
                    key_type,
                    read_only: false,
                    data: vec![0x20; 20].into(),
                    disabled_at: None,
                }
                .into();
                let owner = owner(&platform, 15, vec![signing_key], platform_version);
                let transition = update(
                    &owner,
                    1,
                    vec![key_to_add(
                        2,
                        KeyType::ECDSA_HASH160,
                        Purpose::AUTHENTICATION,
                        vec![0x16; 20],
                    )],
                    Some((ADDED_KEY_ID, vec![0x30; 65])),
                )
                .await;
                assert_refused_unpaid(
                    &platform,
                    &owner,
                    &transition,
                    |error| {
                        matches!(
                            error,
                            ConsensusError::SignatureError(
                                SignatureError::InvalidIdentityPublicKeyTypeError(e)
                            ) if e.public_key_type() == key_type
                        )
                    },
                    &key_type.to_string(),
                    platform_version,
                );
            }
        }

        /// The key types exist from protocol version 16. Before it an identity update adding an
        /// ML-KEM key is not active: check_tx refuses it and a block refuses it unpaid, as
        /// software that cannot decode the key type does, and the identity is left as it was.
        #[tokio::test]
        async fn should_refuse_unpaid_an_ml_kem_key_before_protocol_version_16() {
            let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
            for key_type in ML_KEM_KEY_TYPES {
                let platform = new_platform(platform_version);
                let owner = owner(&platform, 7, vec![], platform_version);
                let transition = update(
                    &owner,
                    1,
                    vec![key_to_add(
                        ADDED_KEY_ID,
                        key_type,
                        Purpose::ENCRYPTION,
                        encapsulation_key(key_type),
                    )],
                    None,
                )
                .await;
                assert_refused_unpaid(
                    &platform,
                    &owner,
                    &transition,
                    |error| {
                        matches!(
                            error,
                            ConsensusError::BasicError(BasicError::StateTransitionNotActiveError(
                                _
                            ))
                        )
                    },
                    &key_type.to_string(),
                    platform_version,
                );
            }
        }

        /// An ML-KEM key is found by the hash of its data, and the data of a hash key is its
        /// hash. An update adding an ML-KEM key and a hash key that carries that key's hash
        /// names one entry of the key hash index twice, under data that differs: it fails
        /// basic structure validation.
        #[tokio::test]
        async fn should_refuse_unpaid_a_hash_key_carrying_the_hash_of_an_ml_kem_key_added_with_it()
        {
            let platform_version = PlatformVersion::latest();
            for key_type in ML_KEM_KEY_TYPES {
                let platform = new_platform(platform_version);
                let owner = owner(&platform, 7, vec![], platform_version);
                let ml_kem_key: IdentityPublicKeyInCreation = key_to_add(
                    1,
                    key_type,
                    Purpose::ENCRYPTION,
                    encapsulation_key(key_type),
                )
                .into();
                let key_hash = ml_kem_key.hash().expect("expected the key's hash");
                let transition = update(
                    &owner,
                    1,
                    vec![
                        key_to_add(
                            1,
                            key_type,
                            Purpose::ENCRYPTION,
                            encapsulation_key(key_type),
                        ),
                        key_to_add(
                            2,
                            KeyType::ECDSA_HASH160,
                            Purpose::DECRYPTION,
                            key_hash.to_vec(),
                        ),
                    ],
                    None,
                )
                .await;
                assert_refused_unpaid(
                    &platform,
                    &owner,
                    &transition,
                    |error| {
                        matches!(
                            error,
                            ConsensusError::BasicError(
                                BasicError::DuplicatedIdentityPublicKeyBasicError(e)
                            ) if e.duplicated_public_keys_ids() == &vec![2]
                        )
                    },
                    &key_type.to_string(),
                    platform_version,
                );
            }
        }

        /// The data of a hash key, a hash of nothing in particular.
        const HASH_KEY_DATA: [u8; 20] = [0x16; 20];

        /// The key data a test adds for `key_type`.
        fn key_data(key_type: KeyType) -> Vec<u8> {
            match key_type {
                KeyType::ECDSA_HASH160 => HASH_KEY_DATA.to_vec(),
                KeyType::ML_DSA_65_HASH256 | KeyType::ML_DSA_65_ECDSA_P384_HASH256 => {
                    vec![0x16; 32]
                }
                _ => encapsulation_key(key_type),
            }
        }

        /// A key that is not held to one identity is still held once by each: an identity is
        /// listed once under the key's hash. An update adding key data the identity already
        /// holds, under another key id, is refused with a fee, for an ML-KEM key and for a
        /// hash key alike. check_tx does not read the identity's keys, so a block refuses it.
        #[tokio::test]
        async fn should_refuse_with_a_fee_a_key_the_identity_already_holds() {
            let platform_version = PlatformVersion::latest();
            // The hash key is an ML_DSA_65_HASH256 key, the hash key type a transition may add
            // from protocol version 16; it is a signing key, so it authenticates.
            for (key_type, first_purpose, second_purpose) in [
                (
                    KeyType::ML_KEM_768,
                    Purpose::ENCRYPTION,
                    Purpose::DECRYPTION,
                ),
                (
                    KeyType::ML_KEM_1024,
                    Purpose::ENCRYPTION,
                    Purpose::DECRYPTION,
                ),
                (
                    KeyType::ML_DSA_65_HASH256,
                    Purpose::AUTHENTICATION,
                    Purpose::AUTHENTICATION,
                ),
                (
                    KeyType::ML_DSA_65_ECDSA_P384_HASH256,
                    Purpose::AUTHENTICATION,
                    Purpose::AUTHENTICATION,
                ),
            ] {
                let platform = new_platform(platform_version);
                let owner = owner(&platform, 7, vec![], platform_version);
                let first = update(
                    &owner,
                    1,
                    vec![key_to_add(1, key_type, first_purpose, key_data(key_type))],
                    None,
                )
                .await;
                assert_matches!(
                    process_block(&platform, &first, platform_version),
                    StateTransitionExecutionResult::SuccessfulExecution { .. },
                    "{key_type}"
                );
                let identity_before = stored_identity(&platform, &owner, platform_version);

                let second = update(
                    &owner,
                    2,
                    vec![
                        key_to_add(2, key_type, second_purpose, key_data(key_type)),
                        key_to_add(
                            3,
                            KeyType::ML_DSA_65_HASH256,
                            Purpose::AUTHENTICATION,
                            vec![0x17; 32],
                        ),
                    ],
                    None,
                )
                .await;
                let errors = check_tx(&platform, &second, platform_version);
                assert!(errors.is_empty(), "{key_type}: {errors:?}");
                let result = process_block(&platform, &second, platform_version);
                assert_matches!(
                    &result,
                    StateTransitionExecutionResult::PaidConsensusError {
                        error: ConsensusError::StateError(
                            StateError::DuplicatedIdentityPublicKeyStateError(error)
                        ),
                        ..
                    } if error.duplicated_public_key_ids() == &vec![2],
                    "{key_type}: {result:?}"
                );

                // The fee is paid and nothing else changes: neither key of the update is added.
                let identity = stored_identity(&platform, &owner, platform_version);
                assert!(identity.balance() < identity_before.balance(), "{key_type}");
                assert_eq!(identity.revision(), identity_before.revision());
                assert_eq!(identity.public_keys(), identity_before.public_keys());
            }
        }

        /// Protocol version 15 does not look for key data the identity already holds: the
        /// update fails when its keys are written, as an internal error that keeps it out of
        /// every block. That history replays unchanged.
        #[tokio::test]
        async fn should_fail_a_hash_key_the_identity_already_holds_when_written_before_protocol_version_16(
        ) {
            let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
            let platform = new_platform(platform_version);
            let owner = owner(&platform, 7, vec![], platform_version);
            let first = update(
                &owner,
                1,
                vec![key_to_add(
                    1,
                    KeyType::ECDSA_HASH160,
                    Purpose::ENCRYPTION,
                    HASH_KEY_DATA.to_vec(),
                )],
                None,
            )
            .await;
            assert_matches!(
                process_block(&platform, &first, platform_version),
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
            let identity_before = stored_identity(&platform, &owner, platform_version);

            let second = update(
                &owner,
                2,
                vec![key_to_add(
                    2,
                    KeyType::ECDSA_HASH160,
                    Purpose::DECRYPTION,
                    HASH_KEY_DATA.to_vec(),
                )],
                None,
            )
            .await;
            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();
            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[second.serialize_to_bytes().expect("expected to serialize")],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transition");
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::InternalError(_)]
            );
            drop(transaction);
            assert_eq!(
                stored_identity(&platform, &owner, platform_version),
                identity_before
            );
        }

        /// Drive stores the keys of an identity one by one, an update adds at most six, and a
        /// disabled key stays in the identity, so successive updates grow an identity past any
        /// one transition. The unproved identity queries send the identity whole, and a client
        /// reads back what they send: here 18 ML_KEM_1024 keys, 28,224 bytes of key data, six
        /// of them disabled, where the decoder of a whole identity used to stop at 15,000 bytes.
        #[tokio::test]
        async fn should_read_back_a_whole_identity_after_successive_updates_add_large_keys() {
            const KEYS_PER_UPDATE: KeyID = 6;
            const UPDATES: u64 = 3;

            let platform_version = PlatformVersion::latest();
            let platform = new_platform(platform_version);
            let owner = owner(&platform, 1024, vec![], platform_version);
            let key_type = KeyType::ML_KEM_1024;
            let parameter_set = key_type
                .ml_kem_parameter_set()
                .expect("expected an ML-KEM key type");

            for revision in 1..=UPDATES {
                let first_key_id = (revision as KeyID - 1) * KEYS_PER_UPDATE + 1;
                let keys = (first_key_id..first_key_id + KEYS_PER_UPDATE)
                    .map(|key_id| {
                        key_to_add(
                            key_id,
                            key_type,
                            Purpose::ENCRYPTION,
                            ml_kem::encapsulation_key_from_seed(
                                parameter_set,
                                &[key_id as u8; ml_kem::SEED_SIZE],
                            ),
                        )
                    })
                    .collect();
                // The second update disables the keys the first one added.
                let disabled = if revision == 2 {
                    (1..=KEYS_PER_UPDATE).collect()
                } else {
                    vec![]
                };
                let transition = update_disabling(&owner, revision, keys, disabled, None).await;
                let errors = check_tx(&platform, &transition, platform_version);
                assert!(errors.is_empty(), "update {revision}: {errors:?}");
                assert_matches!(
                    process_block(&platform, &transition, platform_version),
                    StateTransitionExecutionResult::SuccessfulExecution { .. },
                    "update {revision}"
                );
            }

            let stored = stored_identity(&platform, &owner, platform_version);
            assert_eq!(stored.revision(), UPDATES);
            assert_eq!(
                stored.public_keys().len(),
                1 + (UPDATES as usize) * (KEYS_PER_UPDATE as usize)
            );
            assert_eq!(
                stored
                    .public_keys()
                    .values()
                    .filter(|key| key.disabled_at().is_some())
                    .count(),
                KEYS_PER_UPDATE as usize
            );

            let platform_state = platform.state.load();
            let by_id = platform
                .query_identity(
                    GetIdentityRequest {
                        version: Some(get_identity_request::Version::V0(GetIdentityRequestV0 {
                            id: owner.identity.id().to_vec(),
                            prove: false,
                        })),
                    },
                    &platform_state,
                    platform_version,
                )
                .expect("expected to query the identity");
            assert!(by_id.errors.is_empty(), "{:?}", by_id.errors);
            let Some(GetIdentityResponse {
                version:
                    Some(get_identity_response::Version::V0(GetIdentityResponseV0 {
                        result: Some(get_identity_response_v0::Result::Identity(by_id)),
                        ..
                    })),
            }) = by_id.data
            else {
                panic!("expected the identity by its id");
            };

            let master_key_hash = owner
                .master_key
                .public_key_hash()
                .expect("expected the master key's hash");
            let by_key_hash = platform
                .query_identity_by_public_key_hash(
                    GetIdentityByPublicKeyHashRequest {
                        version: Some(get_identity_by_public_key_hash_request::Version::V0(
                            GetIdentityByPublicKeyHashRequestV0 {
                                public_key_hash: master_key_hash.to_vec(),
                                prove: false,
                            },
                        )),
                    },
                    &platform_state,
                    platform_version,
                )
                .expect("expected to query the identity by its key hash");
            assert!(by_key_hash.errors.is_empty(), "{:?}", by_key_hash.errors);
            let Some(GetIdentityByPublicKeyHashResponse {
                version:
                    Some(get_identity_by_public_key_hash_response::Version::V0(
                        GetIdentityByPublicKeyHashResponseV0 {
                            result:
                                Some(get_identity_by_public_key_hash_response_v0::Result::Identity(
                                    by_key_hash,
                                )),
                            ..
                        },
                    )),
            }) = by_key_hash.data
            else {
                panic!("expected the identity by its key hash");
            };

            for (query, bytes) in [("by id", by_id), ("by key hash", by_key_hash)] {
                assert!(bytes.len() > 28_224, "{query}: {} bytes", bytes.len());
                let identity = Identity::deserialize_from_bytes_untrusted(&bytes)
                    .unwrap_or_else(|error| panic!("{query}, {} bytes: {error}", bytes.len()));
                assert_eq!(identity, stored, "{query}");
            }
        }
    }

    mod slh_dsa_sha2_128s_keys {
        use super::ml_dsa_65_keys::{
            check_tx, new_platform, owner, process_block, stored_identity, update,
            update_adding_a_key, update_adding_keys, update_for_purpose, Owner, ADDED_KEY_ID,
            ADDED_KEY_SEED, MASTER_KEY_SEED,
        };
        use super::*;
        use dpp::consensus::basic::BasicError;
        use dpp::consensus::signature::SignatureError;
        use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
        use dpp::identity::KeyID;
        use dpp::util::slh_dsa_sha2_128s;

        /// An identity update adding an SLH_DSA_SHA2_128S key whose proof of possession is
        /// made with `proving_seed`; the key's own seed is `ADDED_KEY_SEED`.
        async fn update_adding_an_slh_dsa_sha2_128s_key(
            owner: &Owner,
            proving_seed: [u8; 32],
        ) -> StateTransition {
            update(
                owner,
                KeyType::SLH_DSA_SHA2_128S,
                slh_dsa_sha2_128s::public_key_from_seed(&ADDED_KEY_SEED),
                |signable_bytes| {
                    slh_dsa_sha2_128s::sign(signable_bytes, &proving_seed)
                        .expect("expected to sign")
                },
            )
            .await
        }

        /// The seed of the key added at `position` of an update adding several keys.
        fn seed_of_added_key(position: usize) -> [u8; 32] {
            [0x80 + position as u8; 32]
        }

        /// An identity update adding `count` SLH_DSA_SHA2_128S keys, each with its proof of
        /// possession, the first a critical key and the others high level keys.
        async fn update_adding_slh_dsa_sha2_128s_keys(
            owner: &Owner,
            count: usize,
        ) -> StateTransition {
            update_adding_keys(
                owner,
                (0..count)
                    .map(|position| {
                        (
                            KeyType::SLH_DSA_SHA2_128S,
                            Purpose::AUTHENTICATION,
                            if position == 0 {
                                SecurityLevel::CRITICAL
                            } else {
                                SecurityLevel::HIGH
                            },
                            slh_dsa_sha2_128s::public_key_from_seed(&seed_of_added_key(position)),
                        )
                    })
                    .collect(),
                |position, signable_bytes| {
                    slh_dsa_sha2_128s::sign(signable_bytes, &seed_of_added_key(position))
                        .expect("expected to sign")
                },
            )
            .await
        }

        fn serialized_size(transition: &StateTransition) -> u64 {
            transition
                .serialize_to_bytes()
                .expect("expected to serialize")
                .len() as u64
        }

        /// An identity adds an SLH_DSA_SHA2_128S key the way it adds any key that signs: the
        /// update carries the 32 byte public key and the key's own signature over the update,
        /// its proof of possession. Like an ECDSA_SECP256K1, a BLS12_381 or an ML_DSA_65 key it
        /// belongs to one identity, which is found by the key's hash.
        #[tokio::test]
        async fn should_add_an_slh_dsa_sha2_128s_key_with_its_proof_of_possession() {
            let platform_version = PlatformVersion::latest();
            let platform = new_platform(platform_version);
            let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
            let transition = update_adding_an_slh_dsa_sha2_128s_key(&owner, ADDED_KEY_SEED).await;

            let errors = check_tx(&platform, &transition, platform_version);
            assert!(errors.is_empty(), "{errors:?}");
            assert_matches!(
                process_block(&platform, &transition, platform_version),
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );

            let identity = stored_identity(&platform, &owner, platform_version);
            assert_eq!(identity.revision(), 1);
            let added_key = identity
                .public_keys()
                .get(&ADDED_KEY_ID)
                .expect("expected the added key to be stored");
            assert_eq!(added_key.key_type(), KeyType::SLH_DSA_SHA2_128S);
            assert_eq!(
                added_key.data().as_slice(),
                slh_dsa_sha2_128s::public_key_from_seed(&ADDED_KEY_SEED).as_slice()
            );
            assert_eq!(
                platform
                    .drive
                    .fetch_identity_id_by_unique_public_key_hash(
                        added_key
                            .public_key_hash()
                            .expect("expected the key's hash"),
                        None,
                        platform_version,
                    )
                    .expect("expected to look the key hash up"),
                Some(owner.identity.id().to_buffer())
            );
        }

        /// An identity whose master key is an SLH_DSA_SHA2_128S key signs its transitions with
        /// it: the signature is 7,856 bytes over the transition's signable bytes.
        #[tokio::test]
        async fn should_accept_an_identity_update_signed_by_an_slh_dsa_sha2_128s_master_key() {
            let platform_version = PlatformVersion::latest();
            let platform = new_platform(platform_version);
            let owner = owner(&platform, KeyType::SLH_DSA_SHA2_128S, platform_version);
            assert_eq!(
                owner.master_key.data().as_slice(),
                slh_dsa_sha2_128s::public_key_from_seed(&MASTER_KEY_SEED).as_slice()
            );
            let transition = update_adding_a_key(&owner).await;
            assert_eq!(
                transition.signature().expect("expected a signature").len(),
                slh_dsa_sha2_128s::SIGNATURE_SIZE
            );

            let errors = check_tx(&platform, &transition, platform_version);
            assert!(errors.is_empty(), "{errors:?}");
            assert_matches!(
                process_block(&platform, &transition, platform_version),
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
            let identity = stored_identity(&platform, &owner, platform_version);
            assert_eq!(identity.revision(), 1);
            assert!(identity.public_keys().contains_key(&ADDED_KEY_ID));
        }

        /// A transition whose SLH_DSA_SHA2_128S signature does not verify is refused like one
        /// with a bad signature of any other type: by check_tx, and unpaid by a block, which
        /// leaves the identity as it was. So is one signed with a signature of another scheme
        /// or of no scheme at all.
        #[tokio::test]
        async fn should_refuse_unpaid_an_identity_update_whose_slh_dsa_sha2_128s_signature_does_not_verify(
        ) {
            let platform_version = PlatformVersion::latest();
            let platform = new_platform(platform_version);
            let owner = owner(&platform, KeyType::SLH_DSA_SHA2_128S, platform_version);
            let identity_before = stored_identity(&platform, &owner, platform_version);

            let signed = update_adding_a_key(&owner).await;
            let mut altered = signed.signature().expect("expected a signature").to_vec();
            altered[100] ^= 0x01;

            for (signature, label) in [
                (altered, "one bit changed"),
                (vec![0x5a; 65], "the size of an ECDSA signature"),
                (vec![0x5a; 3309], "the size of an ML_DSA_65 signature"),
                (
                    vec![0xff; slh_dsa_sha2_128s::SIGNATURE_SIZE],
                    "bytes no key signed",
                ),
            ] {
                let mut transition = signed.clone();
                transition.set_signature(signature.into());

                let errors = check_tx(&platform, &transition, platform_version);
                assert_matches!(
                    errors.as_slice(),
                    [ConsensusError::SignatureError(
                        SignatureError::InvalidStateTransitionSignatureError(_)
                    )],
                    "{label}: {errors:?}"
                );
                assert_matches!(
                    process_block(&platform, &transition, platform_version),
                    StateTransitionExecutionResult::UnpaidConsensusError(
                        ConsensusError::SignatureError(
                            SignatureError::InvalidStateTransitionSignatureError(_)
                        )
                    ),
                    "{label}"
                );
                assert_eq!(
                    stored_identity(&platform, &owner, platform_version),
                    identity_before,
                    "{label}"
                );
            }
        }

        /// The proof of possession of an added SLH_DSA_SHA2_128S key must be that key's
        /// signature. One made by another key is refused by check_tx, and unpaid by a block, as
        /// a failed proof of possession of any key is from protocol version 15.
        #[tokio::test]
        async fn should_refuse_unpaid_an_slh_dsa_sha2_128s_key_whose_proof_of_possession_does_not_verify(
        ) {
            let platform_version = PlatformVersion::latest();
            let platform = new_platform(platform_version);
            let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
            let identity_before = stored_identity(&platform, &owner, platform_version);
            let transition = update_adding_an_slh_dsa_sha2_128s_key(&owner, [0x66; 32]).await;

            let errors = check_tx(&platform, &transition, platform_version);
            assert_matches!(
                errors.as_slice(),
                [ConsensusError::SignatureError(
                    SignatureError::BasicSLHDSAError(_)
                )],
                "{errors:?}"
            );
            assert_matches!(
                process_block(&platform, &transition, platform_version),
                StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::SignatureError(SignatureError::BasicSLHDSAError(_))
                )
            );
            assert_eq!(
                stored_identity(&platform, &owner, platform_version),
                identity_before
            );
        }

        /// An SLH_DSA_SHA2_128S public key is 32 bytes. Key data of any other size fails basic
        /// structure validation, before any signature is checked.
        #[tokio::test]
        async fn should_refuse_unpaid_an_slh_dsa_sha2_128s_key_whose_data_is_not_32_bytes() {
            let platform_version = PlatformVersion::latest();
            for data_len in [31, 33, 1952] {
                let platform = new_platform(platform_version);
                let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
                // The proof of possession is never looked at, so it is not made.
                let transition = update(
                    &owner,
                    KeyType::SLH_DSA_SHA2_128S,
                    vec![0x5a; data_len],
                    |_| vec![0x5a; slh_dsa_sha2_128s::SIGNATURE_SIZE],
                )
                .await;

                let errors = check_tx(&platform, &transition, platform_version);
                assert_matches!(
                    errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::InvalidIdentityPublicKeyDataError(error)
                    )] if error.public_key_id() == ADDED_KEY_ID,
                    "{data_len} bytes: {errors:?}"
                );
                assert_matches!(
                    process_block(&platform, &transition, platform_version),
                    StateTransitionExecutionResult::UnpaidConsensusError(
                        ConsensusError::BasicError(BasicError::InvalidIdentityPublicKeyDataError(
                            _
                        ))
                    ),
                    "{data_len} bytes"
                );
            }
        }

        /// An SLH_DSA_SHA2_128S key signs and cannot encrypt or decrypt. One added for either
        /// purpose, with a proof of possession that verifies, fails basic structure validation:
        /// check_tx refuses it and a block refuses it unpaid, and the identity is left as it
        /// was.
        #[tokio::test]
        async fn should_refuse_unpaid_an_slh_dsa_sha2_128s_key_for_encryption_or_decryption() {
            let platform_version = PlatformVersion::latest();
            for purpose in [Purpose::ENCRYPTION, Purpose::DECRYPTION] {
                let platform = new_platform(platform_version);
                let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
                let identity_before = stored_identity(&platform, &owner, platform_version);
                let transition = update_for_purpose(
                    &owner,
                    KeyType::SLH_DSA_SHA2_128S,
                    purpose,
                    SecurityLevel::MEDIUM,
                    slh_dsa_sha2_128s::public_key_from_seed(&ADDED_KEY_SEED),
                    |signable_bytes| {
                        slh_dsa_sha2_128s::sign(signable_bytes, &ADDED_KEY_SEED)
                            .expect("expected to sign")
                    },
                )
                .await;

                let errors = check_tx(&platform, &transition, platform_version);
                assert_matches!(
                    errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::IdentityPublicKeyTypeNotAllowedForPurposeError(error)
                    )] if error.public_key_id() == ADDED_KEY_ID
                        && error.key_type() == KeyType::SLH_DSA_SHA2_128S
                        && error.purpose() == purpose,
                    "{purpose:?}: {errors:?}"
                );
                assert_matches!(
                    process_block(&platform, &transition, platform_version),
                    StateTransitionExecutionResult::UnpaidConsensusError(
                        ConsensusError::BasicError(
                            BasicError::IdentityPublicKeyTypeNotAllowedForPurposeError(_)
                        )
                    ),
                    "{purpose:?}"
                );
                assert_eq!(
                    stored_identity(&platform, &owner, platform_version),
                    identity_before,
                    "{purpose:?}"
                );
            }
        }

        /// The key type exists from protocol version 16. Before it an identity update adding
        /// an SLH_DSA_SHA2_128S key is not active: check_tx refuses it and a block refuses it
        /// unpaid, as software that cannot decode the key type does, and the identity is left
        /// as it was.
        #[tokio::test]
        async fn should_refuse_unpaid_an_slh_dsa_sha2_128s_key_before_protocol_version_16() {
            let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
            let platform = new_platform(platform_version);
            let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
            let identity_before = stored_identity(&platform, &owner, platform_version);
            let transition = update_adding_an_slh_dsa_sha2_128s_key(&owner, ADDED_KEY_SEED).await;

            let errors = check_tx(&platform, &transition, platform_version);
            assert_matches!(
                errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::StateTransitionNotActiveError(_)
                )],
                "{errors:?}"
            );
            assert_matches!(
                process_block(&platform, &transition, platform_version),
                StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::BasicError(
                    BasicError::StateTransitionNotActiveError(_)
                ))
            );
            assert_eq!(
                stored_identity(&platform, &owner, platform_version),
                identity_before
            );
        }

        /// A state transition holds two SLH_DSA_SHA2_128S signatures: an identity whose master
        /// key is of the type adds another key of the type, which is how it rotates to a new
        /// one. The update carries its own signature and the added key's proof of possession,
        /// 15,712 bytes of signatures, which the 20,480 bytes of a transition before protocol
        /// version 16 would hold too.
        #[tokio::test]
        async fn should_add_one_slh_dsa_sha2_128s_key_in_an_update_signed_by_one() {
            let platform_version = PlatformVersion::latest();
            let max_size = platform_version.system_limits.max_state_transition_size;
            let platform = new_platform(platform_version);
            let owner = owner(&platform, KeyType::SLH_DSA_SHA2_128S, platform_version);
            let transition = update_adding_slh_dsa_sha2_128s_keys(&owner, 1).await;

            let size = serialized_size(&transition);
            assert!(
                size > 2 * slh_dsa_sha2_128s::SIGNATURE_SIZE as u64 && size <= max_size,
                "{size} bytes"
            );

            let errors = check_tx(&platform, &transition, platform_version);
            assert!(errors.is_empty(), "{errors:?}");
            assert_matches!(
                process_block(&platform, &transition, platform_version),
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
            let identity = stored_identity(&platform, &owner, platform_version);
            assert_eq!(
                identity
                    .public_keys()
                    .get(&ADDED_KEY_ID)
                    .expect("expected the added key to be stored")
                    .key_type(),
                KeyType::SLH_DSA_SHA2_128S
            );
        }

        /// From protocol version 16 a state transition is up to 65,535 bytes and holds three
        /// signatures of the type: the same identity adds two keys of the type in one update,
        /// which carries 23,568 bytes of signatures. Protocol version 15 holds a transition to
        /// 20,480 bytes, so the same bytes are refused there for their size before anything in
        /// them is read, by check_tx and unpaid by a block.
        #[tokio::test]
        async fn should_add_two_slh_dsa_sha2_128s_keys_in_an_update_signed_by_one() {
            let platform_version = PlatformVersion::latest();
            let max_size = platform_version.system_limits.max_state_transition_size;
            let platform = new_platform(platform_version);
            let owner = owner(&platform, KeyType::SLH_DSA_SHA2_128S, platform_version);
            let transition = update_adding_slh_dsa_sha2_128s_keys(&owner, 2).await;

            let size = serialized_size(&transition);
            assert!(
                size > 3 * slh_dsa_sha2_128s::SIGNATURE_SIZE as u64 && size <= max_size,
                "{size} bytes"
            );

            let errors = check_tx(&platform, &transition, platform_version);
            assert!(errors.is_empty(), "{errors:?}");
            assert_matches!(
                process_block(&platform, &transition, platform_version),
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
            let identity = stored_identity(&platform, &owner, platform_version);
            for position in 0..2 {
                assert_eq!(
                    identity
                        .public_keys()
                        .get(&(ADDED_KEY_ID + position as KeyID))
                        .expect("expected the added key to be stored")
                        .data()
                        .as_slice(),
                    slh_dsa_sha2_128s::public_key_from_seed(&seed_of_added_key(position))
                        .as_slice()
                );
            }

            let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
            let max_size_15 = version_15.system_limits.max_state_transition_size;
            assert!(size > max_size_15, "{size} bytes");
            let platform_15 = new_platform(version_15);
            let errors = check_tx(&platform_15, &transition, version_15);
            assert_matches!(
                errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::StateTransitionMaxSizeExceededError(error)
                )] if error.actual_size_bytes() == size && error.max_size_bytes() == max_size_15,
                "{errors:?}"
            );
            assert_matches!(
                process_block(&platform_15, &transition, version_15),
                StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::BasicError(
                    BasicError::StateTransitionMaxSizeExceededError(_)
                ))
            );
        }

        /// Signed by a key with a small signature, an update adds three SLH_DSA_SHA2_128S keys,
        /// which the 20,480 bytes of a transition before protocol version 16 did not hold.
        #[tokio::test]
        async fn should_add_three_slh_dsa_sha2_128s_keys_in_an_update_signed_by_an_ecdsa_key() {
            let platform_version = PlatformVersion::latest();
            let max_size = platform_version.system_limits.max_state_transition_size;
            let max_size_15 = PlatformVersion::get(15)
                .expect("expected protocol version 15")
                .system_limits
                .max_state_transition_size;

            let platform = new_platform(platform_version);
            let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
            let three = update_adding_slh_dsa_sha2_128s_keys(&owner, 3).await;
            let size = serialized_size(&three);
            assert!(size > max_size_15 && size <= max_size, "{size} bytes");
            let errors = check_tx(&platform, &three, platform_version);
            assert!(errors.is_empty(), "{errors:?}");
            assert_matches!(
                process_block(&platform, &three, platform_version),
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
            let identity = stored_identity(&platform, &owner, platform_version);
            for position in 0..3 {
                assert_eq!(
                    identity
                        .public_keys()
                        .get(&(ADDED_KEY_ID + position as KeyID))
                        .expect("expected the added key to be stored")
                        .data()
                        .as_slice(),
                    slh_dsa_sha2_128s::public_key_from_seed(&seed_of_added_key(position))
                        .as_slice()
                );
            }
        }
    }

    mod ecdsa_p384_keys {
        use super::ml_dsa_65_keys::{
            check_tx, new_platform, owner, process_block, stored_identity, update,
            update_for_purpose, Owner, ADDED_KEY_ID,
        };
        use super::*;
        use dpp::consensus::basic::BasicError;
        use dpp::consensus::signature::SignatureError;
        use dpp::identity::identity_public_key::accessors::v1::IdentityPublicKeyGettersV1;
        use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
        use dpp::identity::TimestampMillis;
        use dpp::state_transition::public_key_in_creation::v1::IdentityPublicKeyInCreationV1;
        use dpp::util::ecdsa_p384;

        /// The private key of the added key: a P-384 scalar.
        const ADDED_KEY_PRIVATE_KEY: [u8; ecdsa_p384::PRIVATE_KEY_SIZE] =
            [0x38; ecdsa_p384::PRIVATE_KEY_SIZE];

        fn added_key_data() -> Vec<u8> {
            ecdsa_p384::public_key_from_private_key(&ADDED_KEY_PRIVATE_KEY)
                .expect("expected a public key")
        }

        /// An identity update adding an ECDSA_P384 authentication key at `security_level`,
        /// whose proof of possession is made with `proving_private_key`.
        async fn update_adding_an_ecdsa_p384_key(
            owner: &Owner,
            security_level: SecurityLevel,
            proving_private_key: [u8; ecdsa_p384::PRIVATE_KEY_SIZE],
        ) -> StateTransition {
            update_for_purpose(
                owner,
                KeyType::ECDSA_P384,
                Purpose::AUTHENTICATION,
                security_level,
                added_key_data(),
                |signable_bytes| {
                    ecdsa_p384::sign(signable_bytes, &proving_private_key)
                        .expect("expected to sign")
                },
            )
            .await
        }

        /// An identity update adding an ECDSA_P384 authentication key at `security_level` as a
        /// version 1 key that expires at `expires_at` and has a budget, with its proof of
        /// possession, signed by
        /// the owner's master key.
        async fn update_adding_a_temporary_ecdsa_p384_key(
            owner: &Owner,
            security_level: SecurityLevel,
            expires_at: TimestampMillis,
        ) -> StateTransition {
            let transition_adding = |key: IdentityPublicKeyInCreationV1| -> StateTransition {
                let update_transition: IdentityUpdateTransition = IdentityUpdateTransitionV0 {
                    identity_id: owner.identity.id(),
                    revision: 1,
                    nonce: 1,
                    add_public_keys: vec![key.into()],
                    disable_public_keys: vec![],
                    user_fee_increase: 0,
                    signature_public_key_id: owner.master_key.id(),
                    signature: Default::default(),
                }
                .into();
                update_transition.into()
            };
            let mut key = IdentityPublicKeyInCreationV1 {
                id: ADDED_KEY_ID,
                key_type: KeyType::ECDSA_P384,
                purpose: Purpose::AUTHENTICATION,
                security_level,
                contract_bounds: None,
                read_only: false,
                data: added_key_data().into(),
                // A temporary classical key carries a budget.
                total_budget: Some(5_000_000),
                expires_at: Some(expires_at),
                signature: Default::default(),
            };
            // The expiry is part of the signable bytes: the added key and the master key both
            // sign over it.
            let signable_bytes = transition_adding(key.clone())
                .signable_bytes()
                .expect("expected signable bytes");
            key.signature = ecdsa_p384::sign(&signable_bytes, &ADDED_KEY_PRIVATE_KEY)
                .expect("expected to sign")
                .into();
            let mut transition = transition_adding(key);
            transition.set_signature(
                owner
                    .signer
                    .sign(&owner.master_key, signable_bytes.as_slice())
                    .await
                    .expect("expected to sign"),
            );
            transition
        }

        /// An ECDSA_P384 key at the MEDIUM security level is added the way any key that signs
        /// is: with its proof of possession. It belongs to one identity, which is found by the
        /// key's hash, and the check of its proof is charged as one P-384 signature check.
        #[tokio::test]
        async fn should_add_an_ecdsa_p384_key_at_medium_with_its_proof_of_possession() {
            let platform_version = PlatformVersion::latest();
            let platform = new_platform(platform_version);
            let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
            let transition = update_adding_an_ecdsa_p384_key(
                &owner,
                SecurityLevel::MEDIUM,
                ADDED_KEY_PRIVATE_KEY,
            )
            .await;

            let errors = check_tx(&platform, &transition, platform_version);
            assert!(errors.is_empty(), "{errors:?}");
            let StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. } =
                process_block(&platform, &transition, platform_version)
            else {
                panic!("expected the update to succeed");
            };
            assert!(
                fee_result.processing_fee
                    > platform_version
                        .fee_version
                        .signature
                        .verify_signature_ecdsa_p384,
                "{fee_result:?}"
            );

            let identity = stored_identity(&platform, &owner, platform_version);
            assert_eq!(identity.revision(), 1);
            let added_key = identity
                .public_keys()
                .get(&ADDED_KEY_ID)
                .expect("expected the added key to be stored");
            assert_eq!(added_key.key_type(), KeyType::ECDSA_P384);
            assert_eq!(added_key.security_level(), SecurityLevel::MEDIUM);
            assert_eq!(added_key.data().as_slice(), added_key_data().as_slice());
            assert_eq!(
                platform
                    .drive
                    .fetch_identity_id_by_unique_public_key_hash(
                        added_key
                            .public_key_hash()
                            .expect("expected the key's hash"),
                        None,
                        platform_version,
                    )
                    .expect("expected to look the key hash up"),
                Some(owner.identity.id().to_buffer())
            );
        }

        /// Adding an ECDSA_P384 key records exactly one operation: the check of its proof of
        /// possession, at the P-384 rate. A second charge for the same proof would still pass
        /// a comparison of the total fee.
        #[tokio::test]
        async fn should_record_one_p384_signature_check_for_the_added_keys_proof() {
            use crate::execution::types::execution_operation::{
                OperationLike, ValidationOperation,
            };
            use crate::execution::types::state_transition_execution_context::{
                StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
            };
            use crate::execution::validation::state_transition::processor::advanced_structure_without_state::StateTransitionAdvancedStructureValidationV0;
            use dpp::identity::PartialIdentity;
            use dpp::version::DefaultForPlatformVersion;
            use std::collections::{BTreeMap, BTreeSet};

            let platform_version = PlatformVersion::latest();
            let platform = new_platform(platform_version);
            let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
            let transition = update_adding_an_ecdsa_p384_key(
                &owner,
                SecurityLevel::MEDIUM,
                ADDED_KEY_PRIVATE_KEY,
            )
            .await;
            let identity = PartialIdentity {
                id: owner.identity.id(),
                loaded_public_keys: BTreeMap::new(),
                balance: None,
                revision: Some(0),
                not_found_public_keys: BTreeSet::new(),
            };
            let mut execution_context =
                StateTransitionExecutionContext::default_for_platform_version(platform_version)
                    .expect("expected an execution context");
            let result = transition
                .validate_advanced_structure(&identity, &mut execution_context, platform_version)
                .expect("expected to validate the advanced structure");
            assert!(result.is_valid(), "{:?}", result.errors);

            let costs: Vec<_> = execution_context
                .operations_slice()
                .iter()
                .map(|operation| match operation {
                    ValidationOperation::SignatureVerification(verification) => verification
                        .processing_cost(platform_version)
                        .expect("expected a cost"),
                    other => panic!("unexpected operation {other:?}"),
                })
                .collect();
            assert_eq!(
                costs,
                vec![
                    platform_version
                        .fee_version
                        .signature
                        .verify_signature_ecdsa_p384
                ]
            );
        }

        /// A temporary ECDSA_P384 key, one with an expiry, may be added above MEDIUM: at HIGH
        /// and at CRITICAL. It is stored with its expiry.
        #[tokio::test]
        async fn should_add_a_temporary_ecdsa_p384_key_above_medium() {
            let platform_version = PlatformVersion::latest();
            for security_level in [SecurityLevel::HIGH, SecurityLevel::CRITICAL] {
                let platform = new_platform(platform_version);
                let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
                let transition =
                    update_adding_a_temporary_ecdsa_p384_key(&owner, security_level, 5_000_000)
                        .await;

                let errors = check_tx(&platform, &transition, platform_version);
                assert!(errors.is_empty(), "{security_level:?}: {errors:?}");
                assert_matches!(
                    process_block(&platform, &transition, platform_version),
                    StateTransitionExecutionResult::SuccessfulExecution { .. },
                    "{security_level:?}"
                );
                let identity = stored_identity(&platform, &owner, platform_version);
                let added_key = identity
                    .public_keys()
                    .get(&ADDED_KEY_ID)
                    .expect("expected the added key to be stored");
                assert_eq!(added_key.security_level(), security_level);
                assert_eq!(added_key.expires_at(), Some(5_000_000));
            }
        }

        /// Above MEDIUM, an ECDSA_P384 key without an expiry would be a lasting classical key.
        /// It fails basic structure validation: check_tx refuses it and a block refuses it
        /// unpaid, and the identity is left as it was.
        #[tokio::test]
        async fn should_refuse_unpaid_a_lasting_ecdsa_p384_key_above_medium() {
            let platform_version = PlatformVersion::latest();
            for security_level in [SecurityLevel::HIGH, SecurityLevel::CRITICAL] {
                let platform = new_platform(platform_version);
                let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
                let identity_before = stored_identity(&platform, &owner, platform_version);
                let transition =
                    update_adding_an_ecdsa_p384_key(&owner, security_level, ADDED_KEY_PRIVATE_KEY)
                        .await;

                let errors = check_tx(&platform, &transition, platform_version);
                assert_matches!(
                    errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::ClassicalIdentityPublicKeyNotAllowedError(error)
                    )] if error.public_key_id() == ADDED_KEY_ID
                        && error.key_type() == KeyType::ECDSA_P384
                        && error.security_level() == security_level,
                    "{security_level:?}: {errors:?}"
                );
                assert_eq!(errors[0].code(), 10541);
                assert_matches!(
                    process_block(&platform, &transition, platform_version),
                    StateTransitionExecutionResult::UnpaidConsensusError(
                        ConsensusError::BasicError(
                            BasicError::ClassicalIdentityPublicKeyNotAllowedError(_)
                        )
                    ),
                    "{security_level:?}"
                );
                assert_eq!(
                    stored_identity(&platform, &owner, platform_version),
                    identity_before,
                    "{security_level:?}"
                );
            }
        }

        /// The proof of possession of an added ECDSA_P384 key must be that key's signature. One
        /// made by another key is refused by check_tx, and unpaid by a block.
        #[tokio::test]
        async fn should_refuse_unpaid_an_ecdsa_p384_key_whose_proof_of_possession_does_not_verify()
        {
            let platform_version = PlatformVersion::latest();
            let platform = new_platform(platform_version);
            let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
            let identity_before = stored_identity(&platform, &owner, platform_version);
            let transition =
                update_adding_an_ecdsa_p384_key(&owner, SecurityLevel::MEDIUM, [0x66; 48]).await;

            let errors = check_tx(&platform, &transition, platform_version);
            assert_matches!(
                errors.as_slice(),
                [ConsensusError::SignatureError(
                    SignatureError::BasicECDSAP384Error(_)
                )],
                "{errors:?}"
            );
            assert_eq!(errors[0].code(), 20021);
            assert_matches!(
                process_block(&platform, &transition, platform_version),
                StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::SignatureError(SignatureError::BasicECDSAP384Error(_))
                )
            );
            assert_eq!(
                stored_identity(&platform, &owner, platform_version),
                identity_before
            );
        }

        /// The data of an ECDSA_P384 key is a compressed point of the curve. Data of another
        /// size, or 49 bytes that are no such point, fail basic structure validation before any
        /// signature is checked.
        #[tokio::test]
        async fn should_refuse_unpaid_an_ecdsa_p384_key_whose_data_is_not_a_compressed_point() {
            let platform_version = PlatformVersion::latest();
            let mut not_on_the_curve = vec![0xff; ecdsa_p384::PUBLIC_KEY_SIZE];
            not_on_the_curve[0] = 0x02;
            for data in [vec![0x02; 33], vec![0x04; 97], not_on_the_curve] {
                let platform = new_platform(platform_version);
                let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
                // The proof of possession is never looked at, so it is not made.
                let transition = update_for_purpose(
                    &owner,
                    KeyType::ECDSA_P384,
                    Purpose::AUTHENTICATION,
                    SecurityLevel::MEDIUM,
                    data.clone(),
                    |_| vec![0x5a; ecdsa_p384::SIGNATURE_SIZE],
                )
                .await;

                let errors = check_tx(&platform, &transition, platform_version);
                assert_matches!(
                    errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::InvalidIdentityPublicKeyDataError(error)
                    )] if error.public_key_id() == ADDED_KEY_ID,
                    "{} bytes: {errors:?}",
                    data.len()
                );
                assert_matches!(
                    process_block(&platform, &transition, platform_version),
                    StateTransitionExecutionResult::UnpaidConsensusError(
                        ConsensusError::BasicError(BasicError::InvalidIdentityPublicKeyDataError(
                            _
                        ))
                    ),
                    "{} bytes",
                    data.len()
                );
            }
        }

        /// An ECDSA_P384 key alone authenticates: added for TRANSFER it fails basic structure
        /// validation, unpaid.
        #[tokio::test]
        async fn should_refuse_unpaid_an_ecdsa_p384_transfer_key() {
            let platform_version = PlatformVersion::latest();
            let platform = new_platform(platform_version);
            let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
            let transition = update_for_purpose(
                &owner,
                KeyType::ECDSA_P384,
                Purpose::TRANSFER,
                SecurityLevel::CRITICAL,
                added_key_data(),
                |signable_bytes| {
                    ecdsa_p384::sign(signable_bytes, &ADDED_KEY_PRIVATE_KEY)
                        .expect("expected to sign")
                },
            )
            .await;

            let errors = check_tx(&platform, &transition, platform_version);
            assert_matches!(
                errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::IdentityPublicKeyTypeNotAllowedForPurposeError(error)
                )] if error.key_type() == KeyType::ECDSA_P384
                    && error.purpose() == Purpose::TRANSFER,
                "{errors:?}"
            );
            assert_matches!(
                process_block(&platform, &transition, platform_version),
                StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::BasicError(
                    BasicError::IdentityPublicKeyTypeNotAllowedForPurposeError(_)
                ))
            );
        }

        /// The key type exists from protocol version 16. Before it an identity update adding
        /// an ECDSA_P384 key is not active: check_tx refuses it and a block refuses it unpaid.
        #[tokio::test]
        async fn should_refuse_unpaid_an_ecdsa_p384_key_before_protocol_version_16() {
            let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
            let platform = new_platform(platform_version);
            let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
            let identity_before = stored_identity(&platform, &owner, platform_version);
            let transition = update_adding_an_ecdsa_p384_key(
                &owner,
                SecurityLevel::MEDIUM,
                ADDED_KEY_PRIVATE_KEY,
            )
            .await;

            let errors = check_tx(&platform, &transition, platform_version);
            assert_matches!(
                errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::StateTransitionNotActiveError(_)
                )],
                "{errors:?}"
            );
            assert_matches!(
                process_block(&platform, &transition, platform_version),
                StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::BasicError(
                    BasicError::StateTransitionNotActiveError(_)
                ))
            );
            assert_eq!(
                stored_identity(&platform, &owner, platform_version),
                identity_before
            );
        }

        /// `update` is the plain form of the helper, for a high level key: an ECDSA_P384 key
        /// added through it is refused, as HIGH needs an expiry.
        #[tokio::test]
        async fn should_refuse_a_high_level_ecdsa_p384_key_added_without_limits() {
            let platform_version = PlatformVersion::latest();
            let platform = new_platform(platform_version);
            let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
            let transition = update(&owner, KeyType::ECDSA_P384, added_key_data(), |bytes| {
                ecdsa_p384::sign(bytes, &ADDED_KEY_PRIVATE_KEY).expect("expected to sign")
            })
            .await;
            let errors = check_tx(&platform, &transition, platform_version);
            assert_matches!(
                errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::ClassicalIdentityPublicKeyNotAllowedError(_)
                )],
                "{errors:?}"
            );
        }
    }

    mod ml_dsa_65_ecdsa_p384_keys {
        use super::ml_dsa_65_keys::{
            check_tx, new_platform, owner, process_block, stored_identity, update,
            update_adding_a_key, update_for_purpose, Owner, ADDED_KEY_ID,
        };
        use super::*;
        use dpp::consensus::basic::BasicError;
        use dpp::consensus::signature::SignatureError;
        use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
        use dpp::util::ml_dsa_65;
        use dpp::util::ml_dsa_65_ecdsa_p384;

        /// The private key of the added key: an ML-DSA-65 seed, then a P-384 scalar.
        const ADDED_KEY_PRIVATE_KEY: [u8; ml_dsa_65_ecdsa_p384::PRIVATE_KEY_SIZE] =
            [0x39; ml_dsa_65_ecdsa_p384::PRIVATE_KEY_SIZE];

        fn added_key_data() -> Vec<u8> {
            ml_dsa_65_ecdsa_p384::public_key_from_private_key(&ADDED_KEY_PRIVATE_KEY)
                .expect("expected a public key")
        }

        fn prove_with(
            private_key: [u8; ml_dsa_65_ecdsa_p384::PRIVATE_KEY_SIZE],
        ) -> impl FnOnce(&[u8]) -> Vec<u8> {
            move |signable_bytes| {
                ml_dsa_65_ecdsa_p384::sign(signable_bytes, &private_key).expect("expected to sign")
            }
        }

        /// An ML_DSA_65_ECDSA_P384 key is added where an ML_DSA_65 key is, a HIGH
        /// authentication key and a CRITICAL transfer key included, with its proof of
        /// possession: both halves over the transition. It belongs to one identity, found by
        /// the key's hash, and the check of its proof is charged as one composite check.
        #[tokio::test]
        async fn should_add_an_ml_dsa_65_ecdsa_p384_key_with_its_proof_of_possession() {
            let platform_version = PlatformVersion::latest();
            for (purpose, security_level) in [
                (Purpose::AUTHENTICATION, SecurityLevel::HIGH),
                (Purpose::TRANSFER, SecurityLevel::CRITICAL),
            ] {
                let platform = new_platform(platform_version);
                let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
                let transition = update_for_purpose(
                    &owner,
                    KeyType::ML_DSA_65_ECDSA_P384,
                    purpose,
                    security_level,
                    added_key_data(),
                    prove_with(ADDED_KEY_PRIVATE_KEY),
                )
                .await;

                let errors = check_tx(&platform, &transition, platform_version);
                assert!(errors.is_empty(), "{purpose:?}: {errors:?}");
                let StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. } =
                    process_block(&platform, &transition, platform_version)
                else {
                    panic!("expected the update to succeed for {purpose:?}");
                };
                assert!(
                    fee_result.processing_fee
                        > platform_version
                            .fee_version
                            .signature
                            .verify_signature_ml_dsa_65_ecdsa_p384,
                    "{fee_result:?}"
                );

                let identity = stored_identity(&platform, &owner, platform_version);
                let added_key = identity
                    .public_keys()
                    .get(&ADDED_KEY_ID)
                    .expect("expected the added key to be stored");
                assert_eq!(added_key.key_type(), KeyType::ML_DSA_65_ECDSA_P384);
                assert_eq!(added_key.purpose(), purpose);
                assert_eq!(added_key.data().as_slice(), added_key_data().as_slice());
                assert_eq!(
                    platform
                        .drive
                        .fetch_identity_id_by_unique_public_key_hash(
                            added_key
                                .public_key_hash()
                                .expect("expected the key's hash"),
                            None,
                            platform_version,
                        )
                        .expect("expected to look the key hash up"),
                    Some(owner.identity.id().to_buffer())
                );
            }
        }

        /// The proof of possession must be the key's composite signature, both halves. One made
        /// by another key, or one where only one half is the key's, is refused by check_tx and
        /// unpaid by a block, as `BasicMLDSAECDSAP384Error` (20022).
        #[tokio::test]
        async fn should_refuse_unpaid_an_ml_dsa_65_ecdsa_p384_key_whose_proof_of_possession_does_not_verify(
        ) {
            let platform_version = PlatformVersion::latest();
            let only_one_half_is_the_keys = |own_half_first: bool| {
                move |signable_bytes: &[u8]| {
                    let own = ml_dsa_65_ecdsa_p384::sign(signable_bytes, &ADDED_KEY_PRIVATE_KEY)
                        .expect("expected to sign");
                    let other = ml_dsa_65_ecdsa_p384::sign(signable_bytes, &[0x66; 80])
                        .expect("expected to sign");
                    let (first, second) = if own_half_first {
                        (&own, &other)
                    } else {
                        (&other, &own)
                    };
                    [
                        &first[..ml_dsa_65::SIGNATURE_SIZE],
                        &second[ml_dsa_65::SIGNATURE_SIZE..],
                    ]
                    .concat()
                }
            };
            for prove in [
                Box::new(prove_with([0x66; 80])) as Box<dyn FnOnce(&[u8]) -> Vec<u8>>,
                Box::new(only_one_half_is_the_keys(true)),
                Box::new(only_one_half_is_the_keys(false)),
            ] {
                let platform = new_platform(platform_version);
                let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
                let identity_before = stored_identity(&platform, &owner, platform_version);
                let transition = update(
                    &owner,
                    KeyType::ML_DSA_65_ECDSA_P384,
                    added_key_data(),
                    prove,
                )
                .await;

                let errors = check_tx(&platform, &transition, platform_version);
                assert_matches!(
                    errors.as_slice(),
                    [ConsensusError::SignatureError(
                        SignatureError::BasicMLDSAECDSAP384Error(_)
                    )],
                    "{errors:?}"
                );
                assert_eq!(errors[0].code(), 20022);
                assert_matches!(
                    process_block(&platform, &transition, platform_version),
                    StateTransitionExecutionResult::UnpaidConsensusError(
                        ConsensusError::SignatureError(SignatureError::BasicMLDSAECDSAP384Error(_))
                    )
                );
                assert_eq!(
                    stored_identity(&platform, &owner, platform_version),
                    identity_before
                );
            }
        }

        /// Adding an ML_DSA_65_ECDSA_P384 key records exactly one operation: the check of its
        /// proof of possession, at the composite rate.
        #[tokio::test]
        async fn should_record_one_composite_signature_check_for_the_added_keys_proof() {
            use crate::execution::types::execution_operation::{
                OperationLike, ValidationOperation,
            };
            use crate::execution::types::state_transition_execution_context::{
                StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
            };
            use crate::execution::validation::state_transition::processor::advanced_structure_without_state::StateTransitionAdvancedStructureValidationV0;
            use dpp::identity::PartialIdentity;
            use dpp::version::DefaultForPlatformVersion;
            use std::collections::{BTreeMap, BTreeSet};

            let platform_version = PlatformVersion::latest();
            let platform = new_platform(platform_version);
            let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
            let transition = update(
                &owner,
                KeyType::ML_DSA_65_ECDSA_P384,
                added_key_data(),
                prove_with(ADDED_KEY_PRIVATE_KEY),
            )
            .await;
            let identity = PartialIdentity {
                id: owner.identity.id(),
                loaded_public_keys: BTreeMap::new(),
                balance: None,
                revision: Some(0),
                not_found_public_keys: BTreeSet::new(),
            };
            let mut execution_context =
                StateTransitionExecutionContext::default_for_platform_version(platform_version)
                    .expect("expected an execution context");
            let result = transition
                .validate_advanced_structure(&identity, &mut execution_context, platform_version)
                .expect("expected to validate the advanced structure");
            assert!(result.is_valid(), "{:?}", result.errors);

            let costs: Vec<_> = execution_context
                .operations_slice()
                .iter()
                .map(|operation| match operation {
                    ValidationOperation::SignatureVerification(verification) => verification
                        .processing_cost(platform_version)
                        .expect("expected a cost"),
                    other => panic!("unexpected operation {other:?}"),
                })
                .collect();
            assert_eq!(
                costs,
                vec![
                    platform_version
                        .fee_version
                        .signature
                        .verify_signature_ml_dsa_65_ecdsa_p384
                ]
            );
        }

        /// The data of the key is 2,001 bytes whose P-384 half is a compressed point of the
        /// curve. A P-384 half that is no point, or data of another size, fails basic structure
        /// validation before any signature is checked, unpaid.
        #[tokio::test]
        async fn should_refuse_unpaid_an_ml_dsa_65_ecdsa_p384_key_whose_data_is_not_a_composite_key(
        ) {
            let platform_version = PlatformVersion::latest();
            let valid = added_key_data();
            let mut not_on_the_curve = valid[..ml_dsa_65::PUBLIC_KEY_SIZE].to_vec();
            not_on_the_curve.push(0x02);
            not_on_the_curve.extend_from_slice(&[0xff; 48]);
            for data in [
                valid[..ml_dsa_65::PUBLIC_KEY_SIZE].to_vec(),
                not_on_the_curve,
            ] {
                let platform = new_platform(platform_version);
                let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
                // The proof of possession is never looked at, so it is not made.
                let transition =
                    update(&owner, KeyType::ML_DSA_65_ECDSA_P384, data.clone(), |_| {
                        vec![0x5a; ml_dsa_65_ecdsa_p384::SIGNATURE_SIZE]
                    })
                    .await;

                let errors = check_tx(&platform, &transition, platform_version);
                assert_matches!(
                    errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::InvalidIdentityPublicKeyDataError(error)
                    )] if error.public_key_id() == ADDED_KEY_ID,
                    "{} bytes: {errors:?}",
                    data.len()
                );
                assert_matches!(
                    process_block(&platform, &transition, platform_version),
                    StateTransitionExecutionResult::UnpaidConsensusError(
                        ConsensusError::BasicError(BasicError::InvalidIdentityPublicKeyDataError(
                            _
                        ))
                    ),
                    "{} bytes",
                    data.len()
                );
            }
        }

        /// It signs and cannot encrypt: added for ENCRYPTION it fails basic structure
        /// validation, unpaid.
        #[tokio::test]
        async fn should_refuse_unpaid_an_ml_dsa_65_ecdsa_p384_encryption_key() {
            let platform_version = PlatformVersion::latest();
            let platform = new_platform(platform_version);
            let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
            let transition = update_for_purpose(
                &owner,
                KeyType::ML_DSA_65_ECDSA_P384,
                Purpose::ENCRYPTION,
                SecurityLevel::MEDIUM,
                added_key_data(),
                prove_with(ADDED_KEY_PRIVATE_KEY),
            )
            .await;

            let errors = check_tx(&platform, &transition, platform_version);
            assert_matches!(
                errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::IdentityPublicKeyTypeNotAllowedForPurposeError(error)
                )] if error.key_type() == KeyType::ML_DSA_65_ECDSA_P384
                    && error.purpose() == Purpose::ENCRYPTION,
                "{errors:?}"
            );
            assert_matches!(
                process_block(&platform, &transition, platform_version),
                StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::BasicError(
                    BasicError::IdentityPublicKeyTypeNotAllowedForPurposeError(_)
                ))
            );
        }

        /// The key type exists from protocol version 16. Before it an identity update adding
        /// one is not active: check_tx refuses it and a block refuses it unpaid.
        #[tokio::test]
        async fn should_refuse_unpaid_an_ml_dsa_65_ecdsa_p384_key_before_protocol_version_16() {
            let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
            let platform = new_platform(platform_version);
            let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
            let identity_before = stored_identity(&platform, &owner, platform_version);
            let transition = update(
                &owner,
                KeyType::ML_DSA_65_ECDSA_P384,
                added_key_data(),
                prove_with(ADDED_KEY_PRIVATE_KEY),
            )
            .await;

            let errors = check_tx(&platform, &transition, platform_version);
            assert_matches!(
                errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::StateTransitionNotActiveError(_)
                )],
                "{errors:?}"
            );
            assert_matches!(
                process_block(&platform, &transition, platform_version),
                StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::BasicError(
                    BasicError::StateTransitionNotActiveError(_)
                ))
            );
            assert_eq!(
                stored_identity(&platform, &owner, platform_version),
                identity_before
            );
        }

        /// An identity whose master key is an ML_DSA_65_ECDSA_P384 key signs an update with it,
        /// and the update is charged at least one composite check for that signature and one
        /// ML_DSA_65 check for the proof of the key it adds.
        #[tokio::test]
        async fn should_accept_an_update_signed_by_an_ml_dsa_65_ecdsa_p384_master_key() {
            let platform_version = PlatformVersion::latest();
            let platform = new_platform(platform_version);
            let owner = owner(&platform, KeyType::ML_DSA_65_ECDSA_P384, platform_version);
            let seed = [0x52; 32];
            let transition = update(
                &owner,
                KeyType::ML_DSA_65,
                ml_dsa_65::public_key_from_seed(&seed),
                |signable_bytes| ml_dsa_65::sign(signable_bytes, &seed).expect("expected to sign"),
            )
            .await;
            assert_eq!(
                transition.signature().map(|signature| signature.len()),
                Some(ml_dsa_65_ecdsa_p384::SIGNATURE_SIZE)
            );

            let errors = check_tx(&platform, &transition, platform_version);
            assert!(errors.is_empty(), "{errors:?}");
            let StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. } =
                process_block(&platform, &transition, platform_version)
            else {
                panic!("expected the update to succeed");
            };
            let signature_fees = &platform_version.fee_version.signature;
            assert!(
                fee_result.processing_fee
                    > signature_fees.verify_signature_ml_dsa_65_ecdsa_p384
                        + signature_fees.verify_signature_ml_dsa_65,
                "{fee_result:?}"
            );
            let identity = stored_identity(&platform, &owner, platform_version);
            assert_eq!(identity.revision(), 1);
        }

        /// The hashed form of the key type: the identity holds the SHA-256 of a composite public
        /// key, and a transition signed with the key carries the key in front of its signature.
        mod hash256 {
            use super::*;
            use crate::rpc::core::MockCoreRPCLike;
            use crate::test::helpers::setup::TempPlatform;
            use dpp::dashcore::Network;
            use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
            use dpp::identity::{Identity, IdentityPublicKey, IdentityV0, KeyID};
            use simple_signer::signer::SimpleSigner;
            use std::collections::BTreeMap;

            const HASHED: KeyType = KeyType::ML_DSA_65_ECDSA_P384_HASH256;
            const FULL: KeyType = KeyType::ML_DSA_65_ECDSA_P384;

            fn added_key_hash() -> Vec<u8> {
                ml_dsa_65_ecdsa_p384::public_key_hash_from_private_key(&ADDED_KEY_PRIVATE_KEY)
                    .expect("expected the hash of a public key")
                    .to_vec()
            }

            fn assert_unpaid(
                platform: &TempPlatform<MockCoreRPCLike>,
                transition: &StateTransition,
                label: &str,
                platform_version: &PlatformVersion,
                is_expected: impl Fn(&ConsensusError) -> bool,
            ) {
                let errors = check_tx(platform, transition, platform_version);
                assert!(
                    matches!(errors.as_slice(), [error] if is_expected(error)),
                    "{label}: {errors:?}"
                );
                let result = process_block(platform, transition, platform_version);
                assert!(
                    matches!(
                        &result,
                        StateTransitionExecutionResult::UnpaidConsensusError(error)
                            if is_expected(error)
                    ),
                    "{label}: {result:?}"
                );
            }

            fn is_an_invalid_signature(error: &ConsensusError) -> bool {
                matches!(
                    error,
                    ConsensusError::SignatureError(
                        SignatureError::InvalidStateTransitionSignatureError(_)
                    )
                )
            }

            /// The key is added wherever the full composite key may be, a MASTER key included,
            /// with 32 bytes of data and no proof of possession. It is not unique to the
            /// identity: it is found among the keys several identities may share, by a hash
            /// that is not the full key's.
            #[tokio::test]
            async fn should_add_the_key_without_a_proof_of_possession_at_every_signing_place() {
                let platform_version = PlatformVersion::latest();
                for (purpose, security_level) in [
                    (Purpose::AUTHENTICATION, SecurityLevel::MASTER),
                    (Purpose::AUTHENTICATION, SecurityLevel::HIGH),
                    (Purpose::TRANSFER, SecurityLevel::CRITICAL),
                ] {
                    let platform = new_platform(platform_version);
                    let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
                    let transition = update_for_purpose(
                        &owner,
                        HASHED,
                        purpose,
                        security_level,
                        added_key_hash(),
                        |_| vec![],
                    )
                    .await;

                    let errors = check_tx(&platform, &transition, platform_version);
                    assert!(errors.is_empty(), "{security_level:?}: {errors:?}");
                    assert_matches!(
                        process_block(&platform, &transition, platform_version),
                        StateTransitionExecutionResult::SuccessfulExecution { .. },
                        "{security_level:?}"
                    );

                    let identity = stored_identity(&platform, &owner, platform_version);
                    let added_key = identity
                        .public_keys()
                        .get(&ADDED_KEY_ID)
                        .expect("expected the added key to be stored");
                    assert_eq!(added_key.key_type(), HASHED);
                    assert_eq!(added_key.security_level(), security_level);
                    assert_eq!(added_key.data().as_slice(), added_key_hash().as_slice());
                    let key_hash = added_key
                        .public_key_hash()
                        .expect("expected the key's hash");
                    assert_eq!(
                        platform
                            .drive
                            .fetch_identity_ids_by_non_unique_public_key_hash(
                                key_hash,
                                None,
                                None,
                                None,
                                platform_version,
                            )
                            .expect("expected to look the key hash up"),
                        vec![owner.identity.id().to_buffer()]
                    );
                    assert_eq!(
                        platform
                            .drive
                            .fetch_identity_id_by_unique_public_key_hash(
                                key_hash,
                                None,
                                platform_version
                            )
                            .expect("expected to look the key hash up"),
                        None
                    );
                }
            }

            /// One key pair can be held as the full key by one identity, which it is unique to,
            /// and as its hash by two others, whichever comes first: a hash seen or registered
            /// by somebody else keeps nobody out.
            #[tokio::test]
            async fn should_let_several_identities_hold_the_hash_of_a_key_another_one_holds() {
                let platform_version = PlatformVersion::latest();
                for hashes_first in [false, true] {
                    let platform = new_platform(platform_version);
                    // Three identities: `owner` always gives the same one, so the other two
                    // are told apart by their master key types.
                    let owners = [
                        owner(&platform, ECDSA_SECP256K1, platform_version),
                        owner_with_key_in_both_forms(&platform, 1, 11, platform_version),
                        owner_with_key_in_both_forms(&platform, 2, 12, platform_version),
                    ];
                    let full = update(
                        &owners[0],
                        FULL,
                        added_key_data(),
                        prove_with(ADDED_KEY_PRIVATE_KEY),
                    )
                    .await;
                    let mut transitions = vec![full];
                    for holder in &owners[1..] {
                        transitions
                            .push(update(holder, HASHED, added_key_hash(), |_| vec![]).await);
                    }
                    if hashes_first {
                        transitions.rotate_left(1);
                    }
                    for (position, transition) in transitions.iter().enumerate() {
                        let errors = check_tx(&platform, transition, platform_version);
                        assert!(errors.is_empty(), "{position}: {errors:?}");
                        assert_matches!(
                            process_block(&platform, transition, platform_version),
                            StateTransitionExecutionResult::SuccessfulExecution { .. },
                            "{position}, hashes first {hashes_first}"
                        );
                    }
                    for (holder, key_type) in owners.iter().zip([FULL, HASHED, HASHED]) {
                        assert_eq!(
                            stored_identity(&platform, holder, platform_version)
                                .public_keys()
                                .get(&ADDED_KEY_ID)
                                .map(|key| key.key_type()),
                            Some(key_type)
                        );
                    }
                }
            }

            /// The update a hashed key is added with is refused unpaid when the key carries a
            /// proof of possession, when its data is not 32 bytes, when it is added to encrypt
            /// or decrypt, and before protocol version 16, by check_tx and by a block.
            #[tokio::test]
            async fn should_refuse_unpaid_a_key_that_breaks_a_rule_of_its_registration() {
                let latest = PlatformVersion::latest();
                let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");

                let platform = new_platform(latest);
                let owner_at_latest = owner(&platform, ECDSA_SECP256K1, latest);
                let identity_before = stored_identity(&platform, &owner_at_latest, latest);
                let with_a_proof = update(&owner_at_latest, HASHED, added_key_hash(), |bytes| {
                    ml_dsa_65_ecdsa_p384::sign_with_public_key(bytes, &ADDED_KEY_PRIVATE_KEY)
                        .expect("expected to sign")
                })
                .await;
                assert_unpaid(&platform, &with_a_proof, "a proof", latest, |error| {
                    matches!(
                        error,
                        ConsensusError::SignatureError(
                            SignatureError::SignatureShouldNotBePresentError(_)
                        )
                    )
                });
                for data in [vec![0x5a; 20], vec![0x5a; 33], added_key_data()] {
                    let label = format!("{} bytes", data.len());
                    let transition = update(&owner_at_latest, HASHED, data, |_| vec![]).await;
                    assert_unpaid(&platform, &transition, &label, latest, |error| {
                        matches!(
                            error,
                            ConsensusError::BasicError(
                                BasicError::InvalidIdentityPublicKeyDataError(e)
                            ) if e.public_key_id() == ADDED_KEY_ID
                        )
                    });
                }
                for purpose in [Purpose::ENCRYPTION, Purpose::DECRYPTION] {
                    let transition = update_for_purpose(
                        &owner_at_latest,
                        HASHED,
                        purpose,
                        SecurityLevel::MEDIUM,
                        added_key_hash(),
                        |_| vec![],
                    )
                    .await;
                    let label = format!("{purpose:?}");
                    assert_unpaid(&platform, &transition, &label, latest, |error| {
                        matches!(
                            error,
                            ConsensusError::BasicError(
                                BasicError::IdentityPublicKeyTypeNotAllowedForPurposeError(e)
                            ) if e.key_type() == HASHED && e.purpose() == purpose
                        )
                    });
                }
                assert_eq!(
                    stored_identity(&platform, &owner_at_latest, latest),
                    identity_before
                );

                let platform = new_platform(version_15);
                let owner_at_15 = owner(&platform, ECDSA_SECP256K1, version_15);
                let identity_before = stored_identity(&platform, &owner_at_15, version_15);
                let transition = update(&owner_at_15, HASHED, added_key_hash(), |_| vec![]).await;
                assert_unpaid(
                    &platform,
                    &transition,
                    "at protocol version 15",
                    version_15,
                    |error| {
                        matches!(
                            error,
                            ConsensusError::BasicError(BasicError::StateTransitionNotActiveError(
                                _
                            ))
                        )
                    },
                );
                assert_eq!(
                    stored_identity(&platform, &owner_at_15, version_15),
                    identity_before
                );
            }

            /// An identity holding one composite key pair in both forms, each a MASTER key: key 0
            /// is the full key, key 2 its hash. The owner signs with the one `signing_key_id`
            /// names; `rng_seed` draws the identity's id and is the key pair's private key.
            fn owner_with_key_in_both_forms(
                platform: &TempPlatform<MockCoreRPCLike>,
                signing_key_id: KeyID,
                rng_seed: u8,
                platform_version: &PlatformVersion,
            ) -> Owner {
                let private_key = [rng_seed; ml_dsa_65_ecdsa_p384::PRIVATE_KEY_SIZE];
                let mut signer = SimpleSigner::default();
                let mut master_key = |id: KeyID, key_type: KeyType| -> IdentityPublicKey {
                    let key: IdentityPublicKey = IdentityPublicKeyV0 {
                        id,
                        purpose: Purpose::AUTHENTICATION,
                        security_level: SecurityLevel::MASTER,
                        contract_bounds: None,
                        key_type,
                        read_only: false,
                        data: key_type
                            .public_key_data_from_private_key_slice(&private_key, Network::Testnet)
                            .expect("expected key data")
                            .into(),
                        disabled_at: None,
                    }
                    .into();
                    signer.add_identity_public_key_with_private_key_bytes(
                        key.clone(),
                        private_key.to_vec(),
                    );
                    key
                };
                let full_key = master_key(0, FULL);
                let hashed_key = master_key(2, HASHED);
                let identity: Identity = IdentityV0 {
                    id: Identifier::random_with_rng(&mut StdRng::seed_from_u64(u64::from(
                        rng_seed,
                    ))),
                    public_keys: BTreeMap::from([(0, full_key.clone()), (2, hashed_key.clone())]),
                    balance: dash_to_credits!(0.1),
                    revision: 0,
                }
                .into();
                platform
                    .drive
                    .add_new_identity(
                        identity.clone(),
                        false,
                        &BlockInfo::default(),
                        true,
                        None,
                        platform_version,
                    )
                    .expect("expected to add a new identity");
                Owner {
                    identity,
                    master_key: if signing_key_id == 2 {
                        hashed_key
                    } else {
                        full_key
                    },
                    signer,
                }
            }

            /// A MASTER key of the type signs an update: the signature field is the 2,001 byte
            /// public key, then the 3,405 byte signature. check_tx and a block take it. Against
            /// the same update signed by the full key it is charged 5,000 credits more, for
            /// hashing the key it carries, and the archive rate of that key's bytes.
            #[tokio::test]
            async fn should_accept_an_update_signed_by_a_master_key_of_the_type() {
                let platform_version = PlatformVersion::latest();
                let mut fees = vec![];
                for (signing_key_id, signature_size) in [(0, 3405), (2, 5406)] {
                    let platform = new_platform(platform_version);
                    let owner = owner_with_key_in_both_forms(
                        &platform,
                        signing_key_id,
                        0x4d,
                        platform_version,
                    );
                    let transition = update_adding_a_key(&owner).await;
                    assert_eq!(transition.signature_public_key_id(), Some(signing_key_id));
                    assert_eq!(
                        transition.signature().map(|signature| signature.len()),
                        Some(signature_size)
                    );
                    let errors = check_tx(&platform, &transition, platform_version);
                    assert!(errors.is_empty(), "{errors:?}");
                    let result = process_block(&platform, &transition, platform_version);
                    let StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. } =
                        result
                    else {
                        panic!("expected the update to succeed: {result:?}");
                    };
                    fees.push(fee_result);
                    let identity = stored_identity(&platform, &owner, platform_version);
                    assert_eq!(identity.revision(), 1);
                    assert!(identity.public_keys().contains_key(&ADDED_KEY_ID));
                }
                let archive_credit_per_byte = platform_version
                    .fee_version
                    .archive
                    .transaction_credit_per_byte;
                assert_eq!(fees[1].processing_fee, fees[0].processing_fee + 5_000);
                assert_eq!(fees[1].storage_fee, fees[0].storage_fee);
                assert_eq!(
                    fees[1].archive_fee,
                    fees[0].archive_fee + 2001 * archive_credit_per_byte
                );
            }

            /// The signature field must be the hashed public key followed by both halves of its
            /// signature. Anything else is refused by check_tx and unpaid by a block, and
            /// changes nothing.
            #[tokio::test]
            async fn should_refuse_unpaid_an_update_whose_signature_does_not_verify() {
                let platform_version = PlatformVersion::latest();
                let platform = new_platform(platform_version);
                let owner = owner_with_key_in_both_forms(&platform, 2, 0x4d, platform_version);
                let identity_before = stored_identity(&platform, &owner, platform_version);
                let signed = update_adding_a_key(&owner).await;
                let signature = signed.signature().expect("expected a signature").to_vec();
                let signable_bytes = signed.signable_bytes().expect("expected signable bytes");
                let by_another_key =
                    ml_dsa_65_ecdsa_p384::sign_with_public_key(&signable_bytes, &[0x66; 80])
                        .expect("expected to sign");
                let key_end = ml_dsa_65_ecdsa_p384::PUBLIC_KEY_SIZE;
                let ml_dsa_end = key_end + ml_dsa_65::SIGNATURE_SIZE;
                let altered = |position: usize| {
                    let mut bytes = signature.clone();
                    bytes[position] ^= 0x01;
                    bytes
                };
                for (bytes, label) in [
                    (altered(100), "an altered ML-DSA-65 key"),
                    (altered(key_end - 1), "an altered P-384 key"),
                    (altered(key_end + 100), "an altered ML-DSA-65 half"),
                    (altered(ml_dsa_end + 10), "an altered P-384 half"),
                    (by_another_key.clone(), "another key and its signature"),
                    (
                        [&signature[..key_end], &by_another_key[key_end..]].concat(),
                        "another key's signature",
                    ),
                    (
                        [&signature[..ml_dsa_end], &by_another_key[ml_dsa_end..]].concat(),
                        "another key's P-384 half",
                    ),
                    (signature[key_end..].to_vec(), "no public key"),
                    (signature[..key_end].to_vec(), "the public key alone"),
                    (signature[1..].to_vec(), "one byte less"),
                    ([&signature[..], &[0]].concat(), "one byte more"),
                    (vec![0x5a; 14_000], "14,000 bytes"),
                ] {
                    let mut transition = signed.clone();
                    transition.set_signature(bytes.into());
                    assert_unpaid(
                        &platform,
                        &transition,
                        label,
                        platform_version,
                        is_an_invalid_signature,
                    );
                }
                assert_eq!(
                    stored_identity(&platform, &owner, platform_version),
                    identity_before
                );
            }

            /// One identity may hold a key pair in both forms, and a transition does not sign
            /// the id of the key that signed it. A signature made with one form and handed in
            /// under the other is refused, by check_tx and unpaid by a block: the full key's
            /// behind the public key, and the hashed key's with the public key taken off.
            #[tokio::test]
            async fn should_refuse_unpaid_a_signature_made_for_one_form_of_a_key_under_the_other() {
                let platform_version = PlatformVersion::latest();
                let platform = new_platform(platform_version);
                let mut owner = owner_with_key_in_both_forms(&platform, 0, 0x4d, platform_version);
                let identity_before = stored_identity(&platform, &owner, platform_version);

                let by_the_full_key = update_adding_a_key(&owner).await;
                owner.master_key = owner
                    .identity
                    .public_keys()
                    .get(&2)
                    .expect("expected the hashed key")
                    .clone();
                let by_the_hashed_key = update_adding_a_key(&owner).await;
                for own in [&by_the_full_key, &by_the_hashed_key] {
                    let errors = check_tx(&platform, own, platform_version);
                    assert!(errors.is_empty(), "{errors:?}");
                }
                assert_eq!(
                    by_the_full_key.signable_bytes().expect("signable bytes"),
                    by_the_hashed_key.signable_bytes().expect("signable bytes"),
                    "the id of the signing key is not signed"
                );

                let bytes_of = |transition: &StateTransition| {
                    transition
                        .signature()
                        .expect("expected a signature")
                        .to_vec()
                };
                let key_end = ml_dsa_65_ecdsa_p384::PUBLIC_KEY_SIZE;
                let hashed_field = bytes_of(&by_the_hashed_key);
                let as_hashed = [&hashed_field[..key_end], &bytes_of(&by_the_full_key)].concat();
                for (bytes, key_id, label) in [
                    (
                        as_hashed,
                        2,
                        "the full key's signature under the hashed key",
                    ),
                    (
                        hashed_field[key_end..].to_vec(),
                        0,
                        "the hashed key's signature under the full key",
                    ),
                ] {
                    let mut transition = by_the_full_key.clone();
                    transition.set_signature(bytes.into());
                    transition.set_signature_public_key_id(key_id);
                    assert_unpaid(
                        &platform,
                        &transition,
                        label,
                        platform_version,
                        is_an_invalid_signature,
                    );
                }
                assert_eq!(
                    stored_identity(&platform, &owner, platform_version),
                    identity_before
                );
            }

            /// Adding the key records its proof of possession at no cost, where the full key's
            /// costs a composite check, and adding it is cheaper by far more than that check:
            /// it stores 32 bytes in place of 2,001.
            #[tokio::test]
            async fn should_charge_no_signature_check_for_adding_the_key() {
                let platform_version = PlatformVersion::latest();
                let mut fees = vec![];
                for (key_type, data) in [(FULL, added_key_data()), (HASHED, added_key_hash())] {
                    let platform = new_platform(platform_version);
                    let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
                    let transition = update(&owner, key_type, data, |bytes| {
                        if key_type == FULL {
                            prove_with(ADDED_KEY_PRIVATE_KEY)(bytes)
                        } else {
                            vec![]
                        }
                    })
                    .await;
                    let result = process_block(&platform, &transition, platform_version);
                    let StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. } =
                        result
                    else {
                        panic!("expected the update to succeed: {result:?}");
                    };
                    fees.push(fee_result);
                }
                let [full, hashed] = &fees[..] else {
                    unreachable!("two updates")
                };
                // The proof's check, and the difference of the hashes the keys are found by:
                // 32 blocks against 1.
                assert!(full.processing_fee >= hashed.processing_fee + 500_000 + 155_000);
                let storage_rate = platform_version
                    .fee_version
                    .storage
                    .storage_disk_usage_credit_per_byte;
                // 1,969 bytes less of key data, and 134 more for the tree that lists the
                // identities sharing a key that is not unique.
                assert_eq!(
                    full.storage_fee,
                    hashed.storage_fee + (1969 - 134) * storage_rate
                );
            }
        }
    }

    mod new_master_keys {
        use super::ml_dsa_65_keys::{
            check_tx, new_platform, owner, process_block, stored_identity, ADDED_KEY_ID,
        };
        use super::*;
        use dpp::consensus::basic::BasicError;
        use dpp::identity::accessors::IdentitySettersV0;
        use dpp::identity::{Identity, IdentityPublicKey};
        use dpp::state_transition::identity_update_transition::methods::IdentityUpdateTransitionMethodsV0;

        /// The new master key of `key_type`, with the id [`ADDED_KEY_ID`].
        fn new_master_key(
            key_type: KeyType,
            platform_version: &PlatformVersion,
        ) -> (IdentityPublicKey, Vec<u8>) {
            IdentityPublicKey::random_key_with_private_key_bytes(
                ADDED_KEY_ID,
                &mut StdRng::seed_from_u64(1_201),
                Purpose::AUTHENTICATION,
                SecurityLevel::MASTER,
                key_type,
                None,
                platform_version,
            )
            .expect("expected a key")
        }

        /// An identity update that replaces the owner's master key, key 0, with one of
        /// `key_type`: it adds the new key and disables the old one, and the old one signs it.
        async fn rotation(
            platform: &crate::test::helpers::setup::TempPlatform<crate::rpc::core::MockCoreRPCLike>,
            held: KeyType,
            key_type: KeyType,
            platform_version: &PlatformVersion,
        ) -> (super::ml_dsa_65_keys::Owner, StateTransition) {
            let mut owner = owner(platform, held, platform_version);
            let (key, private_key) = new_master_key(key_type, platform_version);
            owner
                .signer
                .add_identity_public_key(key.clone(), private_key);
            let mut next: Identity = owner.identity.clone();
            next.set_revision(1);
            let transition = IdentityUpdateTransition::try_from_identity_with_signer(
                &next,
                &owner.master_key.id(),
                vec![key],
                vec![owner.master_key.id()],
                1,
                0,
                &owner.signer,
                platform_version,
                None,
            )
            .await
            .expect("expected an identity update");
            (owner, transition)
        }

        /// A master key is replaced by one of an allowed type whatever the type of the key it
        /// replaces: a classical key every identity registered before protocol version 16 holds,
        /// or an ML-DSA key an identity may have registered while the rule did not exist. Those
        /// keys are on the identity already, so they are not judged and still sign.
        #[tokio::test]
        async fn should_replace_a_master_key_of_any_type_with_one_of_an_allowed_type() {
            let platform_version = PlatformVersion::latest();
            for held in [
                ECDSA_SECP256K1,
                KeyType::ML_DSA_65,
                KeyType::ML_DSA_65_HASH256,
                KeyType::ML_DSA_44,
            ] {
                for added in [
                    KeyType::ML_DSA_65_ECDSA_P384,
                    KeyType::ML_DSA_65_ECDSA_P384_HASH256,
                    KeyType::SLH_DSA_SHA2_128S,
                    // Still taken while identities move to post-quantum keys.
                    ECDSA_SECP256K1,
                ] {
                    let platform = new_platform(platform_version);
                    let (owner, transition) =
                        rotation(&platform, held, added, platform_version).await;

                    let errors = check_tx(&platform, &transition, platform_version);
                    assert!(errors.is_empty(), "{held} to {added}: {errors:?}");
                    assert_matches!(
                        process_block(&platform, &transition, platform_version),
                        StateTransitionExecutionResult::SuccessfulExecution { .. },
                        "{held} to {added}"
                    );
                    let identity = stored_identity(&platform, &owner, platform_version);
                    assert!(
                        identity.public_keys()[&0].is_disabled(),
                        "{held} to {added}"
                    );
                    let master_key = &identity.public_keys()[&ADDED_KEY_ID];
                    assert_eq!(master_key.key_type(), added);
                    assert_eq!(master_key.security_level(), SecurityLevel::MASTER);
                    assert!(!master_key.is_disabled());
                }
            }
        }

        /// A new master key that rests on ML-DSA alone fails basic structure validation: check_tx
        /// refuses the update and a block refuses it unpaid, with the error that names the key
        /// and its type. A classical one other than ECDSA_SECP256K1 keeps the error every
        /// classical key gets. The identity is left as it was.
        #[tokio::test]
        async fn should_refuse_unpaid_a_new_master_key_of_another_type() {
            let platform_version = PlatformVersion::latest();
            for (key_type, code) in [
                (KeyType::ML_DSA_65, 10543),
                (KeyType::ML_DSA_65_HASH256, 10543),
                (KeyType::ML_DSA_44, 10543),
                (KeyType::ECDSA_P384, 10541),
            ] {
                let platform = new_platform(platform_version);
                let (owner, transition) =
                    rotation(&platform, KeyType::ML_DSA_65, key_type, platform_version).await;
                let identity_before = stored_identity(&platform, &owner, platform_version);

                let errors = check_tx(&platform, &transition, platform_version);
                assert_eq!(
                    errors.iter().map(|error| error.code()).collect::<Vec<_>>(),
                    [code],
                    "{key_type}: {errors:?}"
                );
                if code == 10543 {
                    assert_matches!(
                        errors.as_slice(),
                        [ConsensusError::BasicError(
                            BasicError::IdentityPublicKeyTypeNotAllowedForMasterError(error)
                        )] if error.public_key_id() == ADDED_KEY_ID
                            && error.key_type() == key_type
                    );
                }
                let StateTransitionExecutionResult::UnpaidConsensusError(error) =
                    process_block(&platform, &transition, platform_version)
                else {
                    panic!("{key_type}: expected an unpaid refusal");
                };
                assert_eq!(error.code(), code, "{key_type}");
                assert_eq!(
                    stored_identity(&platform, &owner, platform_version),
                    identity_before,
                    "{key_type}"
                );
            }
        }

        /// Protocol version 15 takes a new classical master key, as it always did.
        #[tokio::test]
        async fn should_take_a_new_classical_master_key_at_protocol_version_15() {
            let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
            let platform = new_platform(platform_version);
            let (_, transition) = rotation(
                &platform,
                ECDSA_SECP256K1,
                ECDSA_SECP256K1,
                platform_version,
            )
            .await;
            let errors = check_tx(&platform, &transition, platform_version);
            assert!(errors.is_empty(), "{errors:?}");
            assert_matches!(
                process_block(&platform, &transition, platform_version),
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
        }
    }

    mod ml_dsa_44_keys {
        use super::ml_dsa_65_keys::{
            check_tx, new_platform, owner, process_block, stored_identity, update,
            update_adding_a_key, update_for_purpose, ADDED_KEY_ID, ADDED_KEY_SEED,
        };
        use super::*;
        use dpp::consensus::basic::BasicError;
        use dpp::consensus::codes::ErrorWithCode;
        use dpp::consensus::signature::SignatureError;
        use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
        use dpp::util::ml_dsa_44;
        use dpp::util::ml_dsa_65;

        fn added_key_data() -> Vec<u8> {
            ml_dsa_44::public_key_from_seed(&ADDED_KEY_SEED)
        }

        fn prove_with(seed: [u8; 32]) -> impl FnOnce(&[u8]) -> Vec<u8> {
            move |signable_bytes| ml_dsa_44::sign(signable_bytes, &seed).expect("expected to sign")
        }

        /// An identity update takes an ML_DSA_44 key exactly where it takes an ML_DSA_65 key:
        /// at each purpose and security level a key that signs may have, check_tx answers the
        /// two with the same error codes, or with none. Where the update is taken, the key was
        /// added with its proof of possession, the key's own 2,420 byte signature over the
        /// update; it is stored whole and belongs to one identity, which is found by the key's
        /// hash.
        #[tokio::test]
        async fn should_add_an_ml_dsa_44_key_with_its_proof_of_possession() {
            let platform_version = PlatformVersion::latest();
            for (purpose, security_level) in [
                (Purpose::AUTHENTICATION, SecurityLevel::MASTER),
                (Purpose::AUTHENTICATION, SecurityLevel::CRITICAL),
                (Purpose::AUTHENTICATION, SecurityLevel::HIGH),
                (Purpose::AUTHENTICATION, SecurityLevel::MEDIUM),
                (Purpose::TRANSFER, SecurityLevel::CRITICAL),
                (Purpose::VOTING, SecurityLevel::HIGH),
                (Purpose::OWNER, SecurityLevel::CRITICAL),
            ] {
                let platform = new_platform(platform_version);
                let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
                let transition = update_for_purpose(
                    &owner,
                    KeyType::ML_DSA_44,
                    purpose,
                    security_level,
                    added_key_data(),
                    prove_with(ADDED_KEY_SEED),
                )
                .await;

                // What an ML_DSA_65 key of the same purpose and level meets is what this key
                // meets: the two are placed by one rule.
                let ml_dsa_65_transition = update_for_purpose(
                    &owner,
                    KeyType::ML_DSA_65,
                    purpose,
                    security_level,
                    ml_dsa_65::public_key_from_seed(&ADDED_KEY_SEED),
                    |signable_bytes| {
                        ml_dsa_65::sign(signable_bytes, &ADDED_KEY_SEED).expect("expected to sign")
                    },
                )
                .await;
                let errors = check_tx(&platform, &transition, platform_version);
                let ml_dsa_65_errors = check_tx(&platform, &ml_dsa_65_transition, platform_version);
                assert_eq!(
                    errors.iter().map(|error| error.code()).collect::<Vec<_>>(),
                    ml_dsa_65_errors
                        .iter()
                        .map(|error| error.code())
                        .collect::<Vec<_>>(),
                    "{purpose:?} {security_level:?}"
                );
                if !errors.is_empty() {
                    // A place an identity update takes no key of either type for.
                    continue;
                }
                assert_matches!(
                    process_block(&platform, &transition, platform_version),
                    StateTransitionExecutionResult::SuccessfulExecution { .. },
                    "{purpose:?} {security_level:?}"
                );

                let identity = stored_identity(&platform, &owner, platform_version);
                assert_eq!(identity.revision(), 1);
                let added_key = identity
                    .public_keys()
                    .get(&ADDED_KEY_ID)
                    .expect("expected the added key to be stored");
                assert_eq!(added_key.key_type(), KeyType::ML_DSA_44);
                assert_eq!(added_key.purpose(), purpose);
                assert_eq!(added_key.security_level(), security_level);
                assert_eq!(added_key.data().as_slice(), added_key_data().as_slice());
                assert_eq!(
                    platform
                        .drive
                        .fetch_identity_id_by_unique_public_key_hash(
                            added_key
                                .public_key_hash()
                                .expect("expected the key's hash"),
                            None,
                            platform_version,
                        )
                        .expect("expected to look the key hash up"),
                    Some(owner.identity.id().to_buffer()),
                    "{purpose:?} {security_level:?}"
                );
            }
        }

        /// The cases of the test above that an identity update takes: at least a HIGH
        /// authentication key and a CRITICAL transfer key are added, so the comparison with
        /// ML_DSA_65 there is not a comparison of two refusals.
        #[tokio::test]
        async fn should_add_an_ml_dsa_44_authentication_key_and_transfer_key() {
            let platform_version = PlatformVersion::latest();
            for (purpose, security_level) in [
                (Purpose::AUTHENTICATION, SecurityLevel::HIGH),
                (Purpose::TRANSFER, SecurityLevel::CRITICAL),
            ] {
                let platform = new_platform(platform_version);
                let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
                let transition = update_for_purpose(
                    &owner,
                    KeyType::ML_DSA_44,
                    purpose,
                    security_level,
                    added_key_data(),
                    prove_with(ADDED_KEY_SEED),
                )
                .await;
                let errors = check_tx(&platform, &transition, platform_version);
                assert!(errors.is_empty(), "{purpose:?}: {errors:?}");
                assert_matches!(
                    process_block(&platform, &transition, platform_version),
                    StateTransitionExecutionResult::SuccessfulExecution { .. },
                    "{purpose:?}"
                );
            }
        }

        /// An identity whose master key is an ML_DSA_44 key signs its transitions with it: the
        /// signature is 2,420 bytes over the transition's signable bytes, and the update is
        /// charged at least one ML_DSA_44 check for it.
        #[tokio::test]
        async fn should_accept_an_identity_update_signed_by_an_ml_dsa_44_master_key() {
            let platform_version = PlatformVersion::latest();
            let platform = new_platform(platform_version);
            let owner = owner(&platform, KeyType::ML_DSA_44, platform_version);
            let transition = update_adding_a_key(&owner).await;
            assert_eq!(
                transition.signature().expect("expected a signature").len(),
                ml_dsa_44::SIGNATURE_SIZE
            );

            let errors = check_tx(&platform, &transition, platform_version);
            assert!(errors.is_empty(), "{errors:?}");
            let StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. } =
                process_block(&platform, &transition, platform_version)
            else {
                panic!("expected the update to succeed");
            };
            assert!(
                fee_result.processing_fee
                    > platform_version
                        .fee_version
                        .signature
                        .verify_signature_ml_dsa_44,
                "{fee_result:?}"
            );
            let identity = stored_identity(&platform, &owner, platform_version);
            assert_eq!(identity.revision(), 1);
            assert!(identity.public_keys().contains_key(&ADDED_KEY_ID));
        }

        /// A transition whose ML_DSA_44 signature does not verify is refused like one with a bad
        /// signature of any other type: by check_tx, and unpaid by a block, which leaves the
        /// identity as it was. That holds for an altered signature and for the signature the
        /// ML_DSA_65 key of the same seed makes over the same transition.
        #[tokio::test]
        async fn should_refuse_unpaid_an_identity_update_whose_ml_dsa_44_signature_does_not_verify()
        {
            let platform_version = PlatformVersion::latest();
            let platform = new_platform(platform_version);
            let owner = owner(&platform, KeyType::ML_DSA_44, platform_version);
            let identity_before = stored_identity(&platform, &owner, platform_version);

            let signed = update_adding_a_key(&owner).await;
            let mut altered = signed.signature().expect("expected a signature").to_vec();
            altered[100] ^= 0x01;
            let by_the_ml_dsa_65_key_of_the_seed = ml_dsa_65::sign(
                &signed.signable_bytes().expect("expected signable bytes"),
                &super::ml_dsa_65_keys::MASTER_KEY_SEED,
            )
            .expect("expected to sign");

            for (signature, label) in [
                (altered, "an altered signature"),
                (
                    by_the_ml_dsa_65_key_of_the_seed,
                    "the signature of the ML_DSA_65 key of the same seed",
                ),
            ] {
                let mut transition = signed.clone();
                transition.set_signature(signature.into());
                let errors = check_tx(&platform, &transition, platform_version);
                assert_matches!(
                    errors.as_slice(),
                    [ConsensusError::SignatureError(
                        SignatureError::InvalidStateTransitionSignatureError(_)
                    )],
                    "{label}: {errors:?}"
                );
                assert_matches!(
                    process_block(&platform, &transition, platform_version),
                    StateTransitionExecutionResult::UnpaidConsensusError(
                        ConsensusError::SignatureError(
                            SignatureError::InvalidStateTransitionSignatureError(_)
                        )
                    ),
                    "{label}"
                );
                assert_eq!(
                    stored_identity(&platform, &owner, platform_version),
                    identity_before,
                    "{label}"
                );
            }
        }

        /// The proof of possession of an added ML_DSA_44 key must be that key's signature. One
        /// made by another ML_DSA_44 key, and one made by the ML_DSA_65 key of the added key's
        /// seed, are refused by check_tx and unpaid by a block, as `BasicMLDSA44Error` (20023).
        #[tokio::test]
        async fn should_refuse_unpaid_an_ml_dsa_44_key_whose_proof_of_possession_does_not_verify() {
            let platform_version = PlatformVersion::latest();
            let by_another_key: Box<dyn FnOnce(&[u8]) -> Vec<u8>> =
                Box::new(prove_with([0x66; 32]));
            let by_the_ml_dsa_65_key_of_the_seed: Box<dyn FnOnce(&[u8]) -> Vec<u8>> =
                Box::new(|signable_bytes| {
                    ml_dsa_65::sign(signable_bytes, &ADDED_KEY_SEED).expect("expected to sign")
                });
            for (prove, label) in [
                (by_another_key, "another ML_DSA_44 key"),
                (
                    by_the_ml_dsa_65_key_of_the_seed,
                    "the ML_DSA_65 key of the same seed",
                ),
            ] {
                let platform = new_platform(platform_version);
                let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
                let identity_before = stored_identity(&platform, &owner, platform_version);
                let transition = update(&owner, KeyType::ML_DSA_44, added_key_data(), prove).await;

                let errors = check_tx(&platform, &transition, platform_version);
                assert_matches!(
                    errors.as_slice(),
                    [ConsensusError::SignatureError(
                        SignatureError::BasicMLDSA44Error(_)
                    )],
                    "{label}: {errors:?}"
                );
                assert_eq!(errors[0].code(), 20023, "{label}");
                assert_matches!(
                    process_block(&platform, &transition, platform_version),
                    StateTransitionExecutionResult::UnpaidConsensusError(
                        ConsensusError::SignatureError(SignatureError::BasicMLDSA44Error(_))
                    ),
                    "{label}"
                );
                assert_eq!(
                    stored_identity(&platform, &owner, platform_version),
                    identity_before,
                    "{label}"
                );
            }
        }

        /// Adding an ML_DSA_44 key records exactly one operation: the check of its proof of
        /// possession, at the ML_DSA_44 rate.
        #[tokio::test]
        async fn should_record_one_ml_dsa_44_signature_check_for_the_added_keys_proof() {
            use crate::execution::types::execution_operation::{
                OperationLike, ValidationOperation,
            };
            use crate::execution::types::state_transition_execution_context::{
                StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
            };
            use crate::execution::validation::state_transition::processor::advanced_structure_without_state::StateTransitionAdvancedStructureValidationV0;
            use dpp::identity::PartialIdentity;
            use dpp::version::DefaultForPlatformVersion;
            use std::collections::{BTreeMap, BTreeSet};

            let platform_version = PlatformVersion::latest();
            let platform = new_platform(platform_version);
            let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
            let transition = update(
                &owner,
                KeyType::ML_DSA_44,
                added_key_data(),
                prove_with(ADDED_KEY_SEED),
            )
            .await;
            let identity = PartialIdentity {
                id: owner.identity.id(),
                loaded_public_keys: BTreeMap::new(),
                balance: None,
                revision: Some(0),
                not_found_public_keys: BTreeSet::new(),
            };
            let mut execution_context =
                StateTransitionExecutionContext::default_for_platform_version(platform_version)
                    .expect("expected an execution context");
            let result = transition
                .validate_advanced_structure(&identity, &mut execution_context, platform_version)
                .expect("expected to validate the advanced structure");
            assert!(result.is_valid(), "{:?}", result.errors);

            let costs: Vec<_> = execution_context
                .operations_slice()
                .iter()
                .map(|operation| match operation {
                    ValidationOperation::SignatureVerification(verification) => verification
                        .processing_cost(platform_version)
                        .expect("expected a cost"),
                    other => panic!("unexpected operation {other:?}"),
                })
                .collect();
            assert_eq!(costs, vec![60_000]);
            assert_eq!(
                costs,
                vec![
                    platform_version
                        .fee_version
                        .signature
                        .verify_signature_ml_dsa_44
                ]
            );
        }

        /// An ML_DSA_44 public key is 1,312 bytes. Key data of any other size, the 1,952 bytes
        /// of an ML-DSA-65 key included, fails basic structure validation, before any signature
        /// is checked.
        #[tokio::test]
        async fn should_refuse_unpaid_an_ml_dsa_44_key_whose_data_is_not_1312_bytes() {
            let platform_version = PlatformVersion::latest();
            for data_len in [33, 1311, 1313, 1952] {
                let platform = new_platform(platform_version);
                let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
                let transition = update(
                    &owner,
                    KeyType::ML_DSA_44,
                    vec![0x5a; data_len],
                    prove_with(ADDED_KEY_SEED),
                )
                .await;

                let errors = check_tx(&platform, &transition, platform_version);
                assert_matches!(
                    errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::InvalidIdentityPublicKeyDataError(error)
                    )] if error.public_key_id() == ADDED_KEY_ID,
                    "{data_len} bytes: {errors:?}"
                );
                assert_matches!(
                    process_block(&platform, &transition, platform_version),
                    StateTransitionExecutionResult::UnpaidConsensusError(
                        ConsensusError::BasicError(BasicError::InvalidIdentityPublicKeyDataError(
                            _
                        ))
                    ),
                    "{data_len} bytes"
                );
            }
        }

        /// An ML_DSA_44 key signs and cannot encrypt or decrypt. One added for either purpose,
        /// with a proof of possession that verifies, fails basic structure validation: check_tx
        /// refuses it and a block refuses it unpaid, and the identity is left as it was.
        #[tokio::test]
        async fn should_refuse_unpaid_an_ml_dsa_44_key_for_encryption_or_decryption() {
            let platform_version = PlatformVersion::latest();
            for purpose in [Purpose::ENCRYPTION, Purpose::DECRYPTION] {
                let platform = new_platform(platform_version);
                let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
                let identity_before = stored_identity(&platform, &owner, platform_version);
                let transition = update_for_purpose(
                    &owner,
                    KeyType::ML_DSA_44,
                    purpose,
                    SecurityLevel::MEDIUM,
                    added_key_data(),
                    prove_with(ADDED_KEY_SEED),
                )
                .await;

                let errors = check_tx(&platform, &transition, platform_version);
                assert_matches!(
                    errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::IdentityPublicKeyTypeNotAllowedForPurposeError(error)
                    )] if error.public_key_id() == ADDED_KEY_ID
                        && error.purpose() == purpose
                        && error.key_type() == KeyType::ML_DSA_44,
                    "{purpose:?}: {errors:?}"
                );
                assert_matches!(
                    process_block(&platform, &transition, platform_version),
                    StateTransitionExecutionResult::UnpaidConsensusError(
                        ConsensusError::BasicError(
                            BasicError::IdentityPublicKeyTypeNotAllowedForPurposeError(_)
                        )
                    ),
                    "{purpose:?}"
                );
                assert_eq!(
                    stored_identity(&platform, &owner, platform_version),
                    identity_before,
                    "{purpose:?}"
                );
            }
        }

        /// The key type exists from protocol version 16. Before it an identity update adding an
        /// ML_DSA_44 key is not active: check_tx refuses it and a block refuses it unpaid, as
        /// software that cannot decode the key type does, and the identity is left as it was.
        #[tokio::test]
        async fn should_refuse_unpaid_an_ml_dsa_44_key_before_protocol_version_16() {
            let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
            let platform = new_platform(platform_version);
            let owner = owner(&platform, ECDSA_SECP256K1, platform_version);
            let identity_before = stored_identity(&platform, &owner, platform_version);
            let transition = update(
                &owner,
                KeyType::ML_DSA_44,
                added_key_data(),
                prove_with(ADDED_KEY_SEED),
            )
            .await;

            let errors = check_tx(&platform, &transition, platform_version);
            assert_matches!(
                errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::StateTransitionNotActiveError(_)
                )],
                "{errors:?}"
            );
            assert_matches!(
                process_block(&platform, &transition, platform_version),
                StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::BasicError(
                    BasicError::StateTransitionNotActiveError(_)
                ))
            );
            assert_eq!(
                stored_identity(&platform, &owner, platform_version),
                identity_before
            );
        }
    }

    mod proofs_of_possession_of_added_keys {
        use super::*;
        use crate::execution::check_tx::CheckTxLevel;
        use crate::execution::types::execution_event::ExecutionEvent;
        use crate::execution::types::execution_operation::signature_verification_operation::SignatureVerificationOperation;
        use crate::execution::types::execution_operation::ValidationOperation;
        use crate::execution::types::state_transition_execution_context::{
            StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
        };
        use crate::execution::validation::state_transition::check_tx_verification::state_transition_to_execution_event_for_check_tx;
        use crate::execution::validation::state_transition::processor::advanced_structure_without_state::StateTransitionAdvancedStructureValidationV0;
        use crate::platform_types::platform::PlatformRef;
        use crate::platform_types::platform_state::PlatformStateV0Methods;
        use crate::platform_types::state_transitions_processing_result::StateTransitionsProcessingResult;
        use crate::rpc::core::MockCoreRPCLike;
        use crate::test::helpers::setup::TempPlatform;
        use dpp::consensus::signature::SignatureError;
        use dpp::consensus::state::state_error::StateError;
        use dpp::identity::{Identity, IdentityPublicKey, IdentityV0, KeyID, PartialIdentity};
        use dpp::version::DefaultForPlatformVersion;
        use std::collections::BTreeSet;
        use dpp::prelude::{IdentityNonce, Revision};
        use dpp::serialization::PlatformMessageSignable;
        use dpp::state_transition::public_key_in_creation::accessors::{
            IdentityPublicKeyInCreationV0Getters, IdentityPublicKeyInCreationV0Setters,
        };
        use dpp::version::ProtocolVersion;
        /// The last protocol version these tests run at: 15, the last where the classical keys
        /// they add (ECDSA_SECP256K1 and BLS12_381 keys without an expiry, ECDSA_HASH160 keys)
        /// may still be added. From 16 key structure validation 2 refuses such keys before their
        /// proofs of possession are looked at; the proofs of the key types that may be added
        /// there are tested with those types.
        const LAST_VERSION_ADDING_CLASSICAL_KEYS: ProtocolVersion = 15;
        use simple_signer::signer::SimpleSigner;
        use std::collections::BTreeMap;

        /// The protocol versions the check_tx tests run at: 1 (the first), 13 and 14 (whose
        /// identity update advanced structure charges these faults) and 15 (which refuses them
        /// unpaid, and is the last to let these keys be added).
        const CHECK_TX_PROTOCOL_VERSIONS: [ProtocolVersion; 4] =
            [1, 13, 14, LAST_VERSION_ADDING_CLASSICAL_KEYS];

        /// Protocol versions whose identity update advanced structure charges these faults: the
        /// first, and the two before they are refused unpaid.
        const CHARGING_PROTOCOL_VERSIONS: [ProtocolVersion; 3] = [1, 13, 14];

        const AUTHENTICATION_KEY_ID: KeyID = 1;
        const HASH_KEY_ID: KeyID = 2;

        /// What is wrong with the keys an update adds. The hash key follows the authentication
        /// key, so `SignatureOnAHashKey` is a failure on a later key after a valid one.
        #[derive(Clone, Copy, Debug)]
        enum Fault {
            /// The added authentication key's proof of possession does not verify
            InvalidProofOfPossession,
            /// The added authentication key is a BLS key whose public key data does not decode
            UndecodableBlsKeyData,
            /// The added hash key, which must not reveal its public key, carries a signature
            SignatureOnAHashKey,
            /// The added authentication key is an ECDSA key whose data is 20 bytes, the size of a
            /// key hash
            HashSizedEcdsaKeyData,
            /// The added authentication key is an ECDSA key whose 33 bytes are not a curve point
            OffCurveEcdsaKeyData,
            /// The added authentication key is a BLS key whose data is a byte short of a public
            /// key
            ShortBlsKeyData,
        }

        const FAULTS: [Fault; 3] = [
            Fault::InvalidProofOfPossession,
            Fault::UndecodableBlsKeyData,
            Fault::SignatureOnAHashKey,
        ];

        impl Fault {
            fn is_reported_by(self, error: &ConsensusError) -> bool {
                match self {
                    Fault::InvalidProofOfPossession
                    | Fault::HashSizedEcdsaKeyData
                    | Fault::OffCurveEcdsaKeyData => matches!(
                        error,
                        ConsensusError::SignatureError(SignatureError::BasicECDSAError(_))
                    ),
                    Fault::UndecodableBlsKeyData | Fault::ShortBlsKeyData => matches!(
                        error,
                        ConsensusError::SignatureError(SignatureError::BasicBLSError(_))
                    ),
                    Fault::SignatureOnAHashKey => matches!(
                        error,
                        ConsensusError::SignatureError(
                            SignatureError::SignatureShouldNotBePresentError(_)
                        )
                    ),
                }
            }
        }

        /// An identity with a master key alone, and the signer holding that key.
        struct Owner {
            identity: Identity,
            master_key: IdentityPublicKey,
            signer: SimpleSigner,
        }

        fn new_platform(protocol_version: ProtocolVersion) -> TempPlatform<MockCoreRPCLike> {
            TestPlatformBuilder::new()
                .with_initial_protocol_version(protocol_version)
                .build_with_mock_rpc()
                .set_genesis_state()
        }

        /// Adds to the platform an identity with a master key alone, at revision 0.
        fn owner(
            platform: &TempPlatform<MockCoreRPCLike>,
            platform_version: &PlatformVersion,
        ) -> Owner {
            let mut rng = StdRng::seed_from_u64(831);
            let (master_key, master_private_key) =
                IdentityPublicKey::random_ecdsa_master_authentication_key_with_rng(
                    0,
                    &mut rng,
                    platform_version,
                )
                .expect("expected to get key pair");
            let mut signer = SimpleSigner::default();
            signer.add_identity_public_key(master_key.clone(), master_private_key);
            let identity: Identity = IdentityV0 {
                id: Identifier::random_with_rng(&mut rng),
                public_keys: BTreeMap::from([(master_key.id(), master_key.clone())]),
                balance: dash_to_credits!(0.1),
                revision: 0,
            }
            .into();
            platform
                .drive
                .add_new_identity(
                    identity.clone(),
                    false,
                    &BlockInfo::default(),
                    true,
                    None,
                    platform_version,
                )
                .expect("expected to add a new identity");
            Owner {
                identity,
                master_key,
                signer,
            }
        }

        /// An identity update at `revision` and `nonce` adding an ECDSA authentication key with
        /// its proof of possession and a hash key, with `fault` in the added keys if any, then
        /// signed by the owner's master key.
        async fn update(
            owner: &Owner,
            fault: Option<Fault>,
            revision: Revision,
            nonce: IdentityNonce,
        ) -> StateTransition {
            let mut rng = SecpStdRng::seed_from_u64(292);
            let authentication_key_pair = random_secret_key(&mut rng);
            let (authentication_key_type, authentication_key_data) = match fault {
                Some(Fault::UndecodableBlsKeyData) => (KeyType::BLS12_381, vec![0xff; 48]),
                Some(Fault::ShortBlsKeyData) => (KeyType::BLS12_381, vec![0xa0; 47]),
                Some(Fault::HashSizedEcdsaKeyData) => (ECDSA_SECP256K1, vec![0x02; 20]),
                // An x coordinate above the field prime, which no curve point has
                Some(Fault::OffCurveEcdsaKeyData) => {
                    (ECDSA_SECP256K1, [vec![0x02], vec![0xff; 32]].concat())
                }
                _ => (
                    ECDSA_SECP256K1,
                    authentication_key_pair
                        .public_key()
                        .to_compressed()
                        .to_vec(),
                ),
            };
            let update_transition: IdentityUpdateTransition = IdentityUpdateTransitionV0 {
                identity_id: owner.identity.id(),
                revision,
                nonce,
                add_public_keys: vec![
                    IdentityPublicKeyInCreationV0 {
                        id: AUTHENTICATION_KEY_ID,
                        purpose: Purpose::AUTHENTICATION,
                        security_level: SecurityLevel::HIGH,
                        key_type: authentication_key_type,
                        read_only: false,
                        data: authentication_key_data.into(),
                        signature: Default::default(),
                        contract_bounds: None,
                    }
                    .into(),
                    IdentityPublicKeyInCreationV0 {
                        id: HASH_KEY_ID,
                        purpose: Purpose::AUTHENTICATION,
                        security_level: SecurityLevel::HIGH,
                        key_type: KeyType::ECDSA_HASH160,
                        read_only: false,
                        data: vec![0x5a; 20].into(),
                        signature: Default::default(),
                        contract_bounds: None,
                    }
                    .into(),
                ],
                disable_public_keys: vec![],
                user_fee_increase: 0,
                signature_public_key_id: owner.master_key.id(),
                signature: Default::default(),
            }
            .into();
            let mut transition: StateTransition = update_transition.into();
            let signable_bytes = transition
                .signable_bytes()
                .expect("expected signable bytes");

            let StateTransition::IdentityUpdate(IdentityUpdateTransition::V0(update_v0)) =
                &mut transition
            else {
                panic!("expected an identity update v0 transition");
            };
            let proof_of_possession =
                signer::sign(&signable_bytes, authentication_key_pair.to_bytes().as_ref())
                    .expect("expected to sign");
            update_v0.add_public_keys[0].set_signature(proof_of_possession.to_vec().into());
            match fault {
                None => {}
                Some(Fault::InvalidProofOfPossession) => {
                    let key = &mut update_v0.add_public_keys[0];
                    let mut proof_of_possession = key.signature().to_vec();
                    proof_of_possession[32] ^= 0x01;
                    key.set_signature(proof_of_possession.into());
                    assert!(!signable_bytes
                        .as_slice()
                        .verify_signature(
                            key.key_type(),
                            key.data().as_slice(),
                            key.signature().as_slice()
                        )
                        .is_valid());
                }
                Some(Fault::UndecodableBlsKeyData | Fault::ShortBlsKeyData) => {
                    let key = &mut update_v0.add_public_keys[0];
                    key.set_signature(vec![0xa0; 96].into());
                    assert!(!signable_bytes
                        .as_slice()
                        .verify_signature(
                            key.key_type(),
                            key.data().as_slice(),
                            key.signature().as_slice()
                        )
                        .is_valid());
                }
                Some(Fault::SignatureOnAHashKey) => {
                    update_v0.add_public_keys[1].set_signature(vec![1u8; 65].into());
                }
                // The proof is a well-formed signature by a real key, so only the key data fails
                Some(Fault::HashSizedEcdsaKeyData | Fault::OffCurveEcdsaKeyData) => {
                    let key = &update_v0.add_public_keys[0];
                    assert!(!signable_bytes
                        .as_slice()
                        .verify_signature(
                            key.key_type(),
                            key.data().as_slice(),
                            key.signature().as_slice()
                        )
                        .is_valid());
                }
            }

            transition.set_signature(
                owner
                    .signer
                    .sign(&owner.master_key, signable_bytes.as_slice())
                    .await
                    .expect("expected to sign"),
            );
            transition
        }

        fn check_tx(
            platform: &TempPlatform<MockCoreRPCLike>,
            transition: &StateTransition,
        ) -> Vec<ConsensusError> {
            let state = platform.state.load();
            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };
            platform
                .check_tx(
                    &transition
                        .serialize_to_bytes()
                        .expect("expected to serialize"),
                    CheckTxLevel::FirstTimeCheck,
                    &platform_ref,
                    state
                        .current_platform_version()
                        .expect("expected a platform version"),
                )
                .expect("expected to check tx")
                .errors
        }

        /// An identity update at revision 1 and nonce 1 adding `key_count` ECDSA authentication
        /// keys, each with its proof of possession, signed by the owner's master key.
        async fn update_adding_ecdsa_keys(owner: &Owner, key_count: usize) -> StateTransition {
            let mut rng = SecpStdRng::seed_from_u64(517);
            let key_pairs: Vec<EcdsaSecretKey> = (0..key_count)
                .map(|_| random_secret_key(&mut rng))
                .collect();
            let update_transition: IdentityUpdateTransition = IdentityUpdateTransitionV0 {
                identity_id: owner.identity.id(),
                revision: 1,
                nonce: 1,
                add_public_keys: key_pairs
                    .iter()
                    .zip(1..)
                    .map(|(key_pair, id)| {
                        IdentityPublicKeyInCreationV0 {
                            id,
                            purpose: Purpose::AUTHENTICATION,
                            security_level: SecurityLevel::HIGH,
                            key_type: ECDSA_SECP256K1,
                            read_only: false,
                            data: key_pair.public_key().to_compressed().to_vec().into(),
                            signature: Default::default(),
                            contract_bounds: None,
                        }
                        .into()
                    })
                    .collect(),
                disable_public_keys: vec![],
                user_fee_increase: 0,
                signature_public_key_id: owner.master_key.id(),
                signature: Default::default(),
            }
            .into();
            let mut transition: StateTransition = update_transition.into();
            let signable_bytes = transition
                .signable_bytes()
                .expect("expected signable bytes");

            let StateTransition::IdentityUpdate(IdentityUpdateTransition::V0(update_v0)) =
                &mut transition
            else {
                panic!("expected an identity update v0 transition");
            };
            for (key, key_pair) in update_v0.add_public_keys.iter_mut().zip(&key_pairs) {
                let proof_of_possession =
                    signer::sign(&signable_bytes, key_pair.to_bytes().as_ref())
                        .expect("expected to sign");
                key.set_signature(proof_of_possession.to_vec().into());
            }

            transition.set_signature(
                owner
                    .signer
                    .sign(&owner.master_key, signable_bytes.as_slice())
                    .await
                    .expect("expected to sign"),
            );
            transition
        }

        /// Processes the transition as a block and commits it.
        fn process_block(
            platform: &TempPlatform<MockCoreRPCLike>,
            transition: &StateTransition,
            platform_version: &PlatformVersion,
        ) -> StateTransitionsProcessingResult {
            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();
            let result = platform
                .platform
                .process_raw_state_transitions(
                    &[transition
                        .serialize_to_bytes()
                        .expect("expected to serialize")],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transitions");
            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit");
            result
        }

        /// The identity as stored: its balance, revision and keys.
        fn stored_identity(
            platform: &TempPlatform<MockCoreRPCLike>,
            owner: &Owner,
            platform_version: &PlatformVersion,
        ) -> Identity {
            platform
                .drive
                .fetch_full_identity(owner.identity.id().to_buffer(), None, platform_version)
                .expect("expected to fetch the identity")
                .expect("expected the identity to exist")
        }

        fn stored_nonce(
            platform: &TempPlatform<MockCoreRPCLike>,
            owner: &Owner,
            platform_version: &PlatformVersion,
        ) -> Option<IdentityNonce> {
            platform
                .drive
                .fetch_identity_nonce(
                    owner.identity.id().to_buffer(),
                    true,
                    None,
                    platform_version,
                )
                .expect("expected to fetch the identity nonce")
        }

        /// The identity's signature does not cover the proofs of possession of the keys it adds,
        /// so a block refuses an update whose proof fails without charging the identity: its
        /// balance, revision, keys and nonce are left as they were. An update with valid proofs
        /// at the same nonce then adds the keys.
        async fn assert_refused_unpaid_leaving_the_identity_untouched(fault: Fault) {
            let platform_version = PlatformVersion::get(LAST_VERSION_ADDING_CLASSICAL_KEYS)
                .expect("expected protocol version 15");
            let platform = new_platform(platform_version.protocol_version);
            let owner = owner(&platform, platform_version);
            let identity_before = stored_identity(&platform, &owner, platform_version);
            let nonce_before = stored_nonce(&platform, &owner, platform_version);

            let refused = process_block(
                &platform,
                &update(&owner, Some(fault), 1, 1).await,
                platform_version,
            );
            assert_matches!(
                refused.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(error)]
                    if fault.is_reported_by(error),
                "{:?}",
                refused.execution_results()
            );
            assert_eq!(
                stored_identity(&platform, &owner, platform_version),
                identity_before
            );
            assert_eq!(
                stored_nonce(&platform, &owner, platform_version),
                nonce_before
            );

            let added = process_block(
                &platform,
                &update(&owner, None, 1, 1).await,
                platform_version,
            );
            assert_matches!(
                added.execution_results().as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }],
                "{:?}",
                added.execution_results()
            );
            let identity_after = stored_identity(&platform, &owner, platform_version);
            assert_eq!(identity_after.revision(), 1);
            assert!(identity_after
                .public_keys()
                .contains_key(&AUTHENTICATION_KEY_ID));
            assert!(identity_after.public_keys().contains_key(&HASH_KEY_ID));
        }

        #[tokio::test]
        async fn should_refuse_unpaid_an_identity_update_whose_added_key_proof_of_possession_does_not_verify(
        ) {
            assert_refused_unpaid_leaving_the_identity_untouched(Fault::InvalidProofOfPossession)
                .await;
        }

        #[tokio::test]
        async fn should_refuse_unpaid_an_identity_update_adding_a_bls_key_whose_data_does_not_decode(
        ) {
            assert_refused_unpaid_leaving_the_identity_untouched(Fault::UndecodableBlsKeyData)
                .await;
        }

        #[tokio::test]
        async fn should_refuse_unpaid_an_identity_update_with_a_signature_on_an_added_hash_key() {
            assert_refused_unpaid_leaving_the_identity_untouched(Fault::SignatureOnAHashKey).await;
        }

        /// The signature verifications of a valid update's added keys are charged, one per key,
        /// at protocol version 14 and at the latest: the generation that refuses a failed proof
        /// unpaid charges a valid update what the previous one does.
        #[tokio::test]
        async fn should_charge_a_signature_verification_for_each_key_a_valid_identity_update_adds()
        {
            for protocol_version in [14, LAST_VERSION_ADDING_CLASSICAL_KEYS] {
                let platform_version =
                    PlatformVersion::get(protocol_version).expect("expected a platform version");
                let platform = new_platform(protocol_version);
                let owner = owner(&platform, platform_version);
                let identity = PartialIdentity {
                    id: owner.identity.id(),
                    loaded_public_keys: BTreeMap::new(),
                    balance: None,
                    revision: Some(0),
                    not_found_public_keys: BTreeSet::new(),
                };
                let mut execution_context =
                    StateTransitionExecutionContext::default_for_platform_version(platform_version)
                        .expect("expected an execution context");

                let result = update(&owner, None, 1, 1)
                    .await
                    .validate_advanced_structure(
                        &identity,
                        &mut execution_context,
                        platform_version,
                    )
                    .expect("expected to validate the advanced structure");
                assert!(
                    result.is_valid(),
                    "at protocol version {protocol_version}: {:?}",
                    result.errors
                );
                assert_eq!(
                    execution_context.operations_slice(),
                    [
                        ValidationOperation::SignatureVerification(
                            SignatureVerificationOperation::for_proof_of_possession(
                                ECDSA_SECP256K1
                            )
                        ),
                        ValidationOperation::SignatureVerification(
                            SignatureVerificationOperation::for_proof_of_possession(
                                KeyType::ECDSA_HASH160
                            )
                        ),
                    ],
                    "at protocol version {protocol_version}"
                );
            }
        }

        /// Before protocol version 15 these faults are charged to the identity and use its nonce,
        /// and the keys are not added, as advanced structure v0 does; those protocol versions keep
        /// this so their history replays unchanged.
        #[tokio::test]
        async fn should_charge_an_identity_update_whose_added_key_proof_of_possession_does_not_verify_before_protocol_version_15(
        ) {
            for protocol_version in CHARGING_PROTOCOL_VERSIONS {
                let platform_version =
                    PlatformVersion::get(protocol_version).expect("expected a platform version");
                for fault in FAULTS {
                    let platform = new_platform(protocol_version);
                    let owner = owner(&platform, platform_version);
                    let identity_before = stored_identity(&platform, &owner, platform_version);
                    let nonce_before = stored_nonce(&platform, &owner, platform_version);

                    let charged = process_block(
                        &platform,
                        &update(&owner, Some(fault), 1, 1).await,
                        platform_version,
                    );
                    let [StateTransitionExecutionResult::PaidConsensusError {
                        error,
                        actual_fees,
                        ..
                    }] = charged.execution_results().as_slice()
                    else {
                        panic!(
                            "at protocol version {protocol_version} with {fault:?}: {:?}",
                            charged.execution_results()
                        );
                    };
                    assert!(
                        fault.is_reported_by(error),
                        "at protocol version {protocol_version} with {fault:?}: {error:?}"
                    );
                    assert!(actual_fees.processing_fee > 0);

                    let identity_after = stored_identity(&platform, &owner, platform_version);
                    assert_eq!(
                        identity_after.balance(),
                        identity_before.balance() - actual_fees.total_base_fee(),
                        "at protocol version {protocol_version} with {fault:?}"
                    );
                    assert_eq!(identity_after.revision(), identity_before.revision());
                    assert_eq!(identity_after.public_keys(), identity_before.public_keys());
                    assert_ne!(
                        stored_nonce(&platform, &owner, platform_version),
                        nonce_before,
                        "at protocol version {protocol_version} with {fault:?}"
                    );
                }
            }
        }

        /// The revision is signed by the identity and checked before the added keys, so an
        /// update at a wrong revision is charged whatever its added keys hold.
        #[tokio::test]
        async fn should_charge_an_identity_update_for_a_wrong_revision_whatever_its_added_keys() {
            let platform_version = PlatformVersion::get(LAST_VERSION_ADDING_CLASSICAL_KEYS)
                .expect("expected protocol version 15");
            let platform = new_platform(platform_version.protocol_version);
            let owner = owner(&platform, platform_version);
            let identity_before = stored_identity(&platform, &owner, platform_version);
            let nonce_before = stored_nonce(&platform, &owner, platform_version);

            let charged = process_block(
                &platform,
                &update(&owner, Some(Fault::InvalidProofOfPossession), 2, 1).await,
                platform_version,
            );
            assert_matches!(
                charged.execution_results().as_slice(),
                [StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(StateError::InvalidIdentityRevisionError(_)),
                    ..
                }],
                "{:?}",
                charged.execution_results()
            );
            let identity_after = stored_identity(&platform, &owner, platform_version);
            assert!(identity_after.balance() < identity_before.balance());
            assert_eq!(identity_after.revision(), identity_before.revision());
            assert_eq!(identity_after.public_keys(), identity_before.public_keys());
            assert_ne!(
                stored_nonce(&platform, &owner, platform_version),
                nonce_before
            );
        }

        /// check_tx verifies the proofs of possession of an identity update's added keys at every
        /// protocol version, so an update with the fault never enters the mempool, while the same
        /// update with valid proofs is admitted.
        async fn assert_refused_at_check_tx(fault: Fault) {
            for protocol_version in CHECK_TX_PROTOCOL_VERSIONS {
                let platform_version =
                    PlatformVersion::get(protocol_version).expect("expected a platform version");
                let platform = new_platform(protocol_version);
                let owner = owner(&platform, platform_version);

                let errors = check_tx(&platform, &update(&owner, Some(fault), 1, 1).await);
                assert_matches!(
                    errors.as_slice(),
                    [error] if fault.is_reported_by(error),
                    "at protocol version {protocol_version} with {fault:?}: {errors:?}"
                );
                assert_eq!(
                    check_tx(&platform, &update(&owner, None, 1, 1).await),
                    vec![],
                    "at protocol version {protocol_version} with {fault:?}"
                );
            }
        }

        #[tokio::test]
        async fn should_refuse_at_check_tx_an_identity_update_whose_added_key_proof_of_possession_does_not_verify(
        ) {
            assert_refused_at_check_tx(Fault::InvalidProofOfPossession).await;
        }

        #[tokio::test]
        async fn should_refuse_at_check_tx_an_identity_update_adding_a_bls_key_whose_data_does_not_decode(
        ) {
            assert_refused_at_check_tx(Fault::UndecodableBlsKeyData).await;
        }

        #[tokio::test]
        async fn should_refuse_at_check_tx_an_identity_update_with_a_signature_on_an_added_hash_key(
        ) {
            assert_refused_at_check_tx(Fault::SignatureOnAHashKey).await;
        }

        /// The fee estimate hashes the data of every added key. check_tx must refuse an update
        /// whose ECDSA or BLS key data is not a public key with a consensus error before that
        /// estimate, rather than failing it with an internal error.
        #[tokio::test]
        async fn should_refuse_at_check_tx_with_a_consensus_error_an_identity_update_adding_ecdsa_or_bls_key_data_that_is_not_a_public_key(
        ) {
            for fault in [
                Fault::HashSizedEcdsaKeyData,
                Fault::OffCurveEcdsaKeyData,
                Fault::ShortBlsKeyData,
            ] {
                assert_refused_at_check_tx(fault).await;
            }
        }

        /// check_tx's fee estimate for an identity update counts one signature verification per
        /// added key after the identity signature's, as a block charges them.
        #[tokio::test]
        async fn should_count_the_added_keys_signature_verifications_in_the_check_tx_fee_estimate()
        {
            for protocol_version in CHECK_TX_PROTOCOL_VERSIONS {
                let platform_version =
                    PlatformVersion::get(protocol_version).expect("expected a platform version");
                let platform = new_platform(protocol_version);
                let owner = owner(&platform, platform_version);
                let state = platform.state.load();
                let platform_ref = PlatformRef {
                    drive: &platform.drive,
                    state: &state,
                    config: &platform.config,
                    core_rpc: &platform.core_rpc,
                };

                let event = state_transition_to_execution_event_for_check_tx(
                    &platform_ref,
                    &update(&owner, None, 1, 1).await,
                    Default::default(),
                    CheckTxLevel::FirstTimeCheck,
                    &platform.check_tx_proof_verifier,
                    platform_version,
                )
                .expect("expected to check tx")
                .into_data()
                .expect("expected an execution event")
                .map(|admitted| admitted.event);
                let Some(ExecutionEvent::Paid {
                    execution_operations,
                    ..
                }) = event
                else {
                    panic!("at protocol version {protocol_version}: expected a paid event");
                };
                let signature_verifications: Vec<KeyType> = execution_operations
                    .iter()
                    .filter_map(|operation| match operation {
                        ValidationOperation::SignatureVerification(verification) => {
                            Some(verification.signature_type)
                        }
                        _ => None,
                    })
                    .collect();
                assert_eq!(
                    signature_verifications,
                    [ECDSA_SECP256K1, ECDSA_SECP256K1, KeyType::ECDSA_HASH160],
                    "at protocol version {protocol_version}"
                );
            }
        }

        /// The identity's signature is verified before the proofs of possession of the added keys,
        /// at check_tx and in a block, so an update whose identity signature does not verify is
        /// refused unpaid for that signature whatever its added keys hold.
        #[tokio::test]
        async fn should_refuse_unpaid_an_identity_update_whose_identity_signature_does_not_verify_whatever_its_added_keys(
        ) {
            for protocol_version in [14, LAST_VERSION_ADDING_CLASSICAL_KEYS] {
                let platform_version =
                    PlatformVersion::get(protocol_version).expect("expected a platform version");
                let platform = new_platform(protocol_version);
                let owner = owner(&platform, platform_version);
                let identity_before = stored_identity(&platform, &owner, platform_version);

                let mut transition =
                    update(&owner, Some(Fault::InvalidProofOfPossession), 1, 1).await;
                let mut signature = transition
                    .signature()
                    .expect("expected a signature")
                    .to_vec();
                signature[32] ^= 0x01;
                transition.set_signature(signature.into());

                let errors = check_tx(&platform, &transition);
                assert_matches!(
                    errors.as_slice(),
                    [ConsensusError::SignatureError(
                        SignatureError::InvalidStateTransitionSignatureError(_)
                    )],
                    "at protocol version {protocol_version}: {errors:?}"
                );
                let refused = process_block(&platform, &transition, platform_version);
                assert_matches!(
                    refused.execution_results().as_slice(),
                    [StateTransitionExecutionResult::UnpaidConsensusError(
                        ConsensusError::SignatureError(
                            SignatureError::InvalidStateTransitionSignatureError(_)
                        )
                    )],
                    "at protocol version {protocol_version}: {:?}",
                    refused.execution_results()
                );
                assert_eq!(
                    stored_identity(&platform, &owner, platform_version),
                    identity_before
                );
            }
        }

        /// A shielded transition holds the node's check_tx proof capacity while its shielded proof
        /// is verified. The proofs of possession of an identity update's added keys are
        /// signatures, verified at check_tx as identity create verifies the same proofs, without
        /// that capacity: while shielded proofs hold all of it a valid update adding keys is
        /// admitted rather than answered busy, and one whose proof does not verify is still
        /// refused.
        #[tokio::test]
        async fn should_admit_a_valid_key_adding_identity_update_while_shielded_proofs_hold_the_verifier(
        ) {
            for protocol_version in CHECK_TX_PROTOCOL_VERSIONS {
                let platform_version =
                    PlatformVersion::get(protocol_version).expect("expected a platform version");
                let platform = new_platform(protocol_version);
                let owner = owner(&platform, platform_version);
                let _shielded_proofs = platform
                    .check_tx_proof_verifier
                    .try_acquire(usize::MAX)
                    .expect("expected the proof capacity to be free");

                assert_eq!(
                    check_tx(&platform, &update(&owner, None, 1, 1).await),
                    vec![],
                    "at protocol version {protocol_version}"
                );
                let errors = check_tx(
                    &platform,
                    &update(&owner, Some(Fault::InvalidProofOfPossession), 1, 1).await,
                );
                assert_matches!(
                    errors.as_slice(),
                    [error] if Fault::InvalidProofOfPossession.is_reported_by(error),
                    "at protocol version {protocol_version}: {errors:?}"
                );
            }
        }

        /// check_tx verifies the proof of possession of each key an identity update adds, up to the
        /// most keys an update may add, and refuses an update adding more.
        #[tokio::test]
        async fn should_admit_at_check_tx_an_identity_update_adding_the_most_keys_allowed() {
            let platform_version = PlatformVersion::get(LAST_VERSION_ADDING_CLASSICAL_KEYS)
                .expect("expected protocol version 15");
            let platform = new_platform(platform_version.protocol_version);
            let owner = owner(&platform, platform_version);
            let most_keys = platform_version
                .dpp
                .state_transitions
                .identities
                .max_public_keys_in_creation as usize;

            assert_eq!(
                check_tx(
                    &platform,
                    &update_adding_ecdsa_keys(&owner, most_keys).await
                ),
                vec![]
            );
            assert_matches!(
                check_tx(
                    &platform,
                    &update_adding_ecdsa_keys(&owner, most_keys + 1).await
                )
                .as_slice(),
                [ConsensusError::StateError(
                    StateError::MaxIdentityPublicKeyLimitReachedError(_)
                )]
            );
        }
    }
}
