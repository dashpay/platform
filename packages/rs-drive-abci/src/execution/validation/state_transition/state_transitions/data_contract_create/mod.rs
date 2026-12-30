mod advanced_structure;
mod basic_structure;
#[cfg(test)]
mod contract_group_tests;
#[cfg(test)]
mod contract_structure_error_tests;
#[cfg(test)]
mod document_permissions_tests;
mod gained_requirements;
mod identity_nonce;
mod state;
mod transform_into_action;

use advanced_structure::v1::DataContractCreatedStateTransitionAdvancedStructureValidationV1;
use basic_structure::v0::DataContractCreateStateTransitionBasicStructureValidationV0;
use basic_structure::v1::DataContractCreateStateTransitionBasicStructureValidationV1;
use basic_structure::v2::DataContractCreateStateTransitionBasicStructureValidationV2;
use basic_structure::v3::DataContractCreateStateTransitionBasicStructureValidationV3;
use basic_structure::v4::DataContractCreateStateTransitionBasicStructureValidationV4;
use dpp::address_funds::PlatformAddress;
use dpp::block::block_info::BlockInfo;
use dpp::dashcore::Network;
use dpp::fee::Credits;
use dpp::identity::PartialIdentity;
use dpp::prelude::{AddressNonce, ConsensusValidationResult};
use dpp::state_transition::data_contract_create_transition::DataContractCreateTransition;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use std::collections::BTreeMap;

use drive::grovedb::TransactionArg;
use drive::state_transition_action::StateTransitionAction;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;

use crate::execution::validation::state_transition::data_contract_create::advanced_structure::v0::DataContractCreatedStateTransitionAdvancedStructureValidationV0;
use crate::execution::validation::state_transition::data_contract_create::state::v0::DataContractCreateStateTransitionStateValidationV0;
use crate::execution::validation::state_transition::data_contract_create::state::v1::DataContractCreateStateTransitionStateValidationV1;
use crate::execution::validation::state_transition::data_contract_create::state::v2::DataContractCreateStateTransitionStateValidationV2;
use crate::execution::validation::state_transition::data_contract_create::state::v3::DataContractCreateStateTransitionStateValidationV3;
use crate::execution::validation::state_transition::data_contract_create::transform_into_action::v1::DataContractCreateStateTransitionTransformIntoActionV1;
use crate::execution::validation::state_transition::processor::advanced_structure_without_state::StateTransitionAdvancedStructureValidationV0;
use crate::execution::validation::state_transition::processor::basic_structure::StateTransitionBasicStructureValidationV0;
use crate::execution::validation::state_transition::processor::state::StateTransitionStateValidation;
use crate::execution::validation::state_transition::transformer::StateTransitionActionTransformer;
use crate::execution::validation::state_transition::ValidationMode;
use crate::platform_types::platform::PlatformRef;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::rpc::core::CoreRPCLike;

impl ValidationMode {
    /// Returns if we should validate the contract when we transform it from its serialized form
    pub fn should_fully_validate_contract_on_transform_into_action(&self) -> bool {
        match self {
            ValidationMode::CheckTx => false,
            ValidationMode::RecheckTx => false,
            ValidationMode::Validator => true,
            ValidationMode::NoValidation => false,
        }
    }
}

impl StateTransitionActionTransformer for DataContractCreateTransition {
    fn transform_into_action<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        block_info: &BlockInfo,
        _remaining_address_input_balances: &Option<
            BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        >,
        validation_mode: ValidationMode,
        execution_context: &mut StateTransitionExecutionContext,
        _tx: TransactionArg,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        let platform_version = platform.state.current_platform_version()?;

        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .contract_create_state_transition
            .transform_into_action
        {
            0 => self.transform_into_action_v0::<C>(
                block_info,
                validation_mode,
                execution_context,
                platform_version,
            ),
            1 => self.transform_into_action_v1::<C>(
                block_info,
                validation_mode,
                execution_context,
                platform_version,
            ),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "data contract create transition: transform_into_action".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }
}

impl StateTransitionBasicStructureValidationV0 for DataContractCreateTransition {
    fn validate_basic_structure(
        &self,
        network_type: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .contract_create_state_transition
            .basic_structure
        {
            Some(0) => self.validate_basic_structure_v0(network_type, platform_version),
            Some(1) => self.validate_basic_structure_v1(network_type, platform_version),
            Some(2) => self.validate_basic_structure_v2(network_type, platform_version),
            Some(3) => self.validate_basic_structure_v3(network_type, platform_version),
            Some(4) => self.validate_basic_structure_v4(network_type, platform_version),
            Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "data contract create transition: validate_basic_structure".to_string(),
                known_versions: vec![0, 1, 2, 3, 4],
                received: version,
            })),
            None => Err(Error::Execution(ExecutionError::VersionNotActive {
                method: "data contract create transition: validate_basic_structure".to_string(),
                known_versions: vec![0, 1, 2, 3, 4],
            })),
        }
    }
}

impl StateTransitionAdvancedStructureValidationV0 for DataContractCreateTransition {
    fn validate_advanced_structure(
        &self,
        _identity: &PartialIdentity,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .contract_create_state_transition
            .advanced_structure
        {
            Some(0) => self.validate_advanced_structure_v0(execution_context),
            Some(1) => self.validate_advanced_structure_v1(execution_context),
            Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "data contract create transition: validate_advanced_structure".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
            None => Err(Error::Execution(ExecutionError::VersionNotActive {
                method: "data contract create transition: validate_advanced_structure".to_string(),
                known_versions: vec![0, 1],
            })),
        }
    }

    fn has_advanced_structure_validation_without_state(&self) -> bool {
        true
    }
}

impl StateTransitionStateValidation for DataContractCreateTransition {
    fn validate_state<C: CoreRPCLike>(
        &self,
        _action: Option<StateTransitionAction>,
        platform: &PlatformRef<C>,
        validation_mode: ValidationMode,
        block_info: &BlockInfo,
        execution_context: &mut StateTransitionExecutionContext,
        tx: TransactionArg,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        let platform_version = platform.state.current_platform_version()?;

        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .contract_create_state_transition
            .state
        {
            0 => self.validate_state_v0(
                platform,
                block_info,
                validation_mode,
                tx,
                execution_context,
                platform_version,
            ),
            1 => self.validate_state_v1(
                platform,
                block_info,
                validation_mode,
                tx,
                execution_context,
                platform_version,
            ),
            2 => self.validate_state_v2(
                platform,
                block_info,
                validation_mode,
                tx,
                execution_context,
                platform_version,
            ),
            3 => self.validate_state_v3(
                platform,
                block_info,
                validation_mode,
                tx,
                execution_context,
                platform_version,
            ),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "data contract create transition: validate_state".to_string(),
                known_versions: vec![0, 1, 2, 3],
                received: version,
            })),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::execution::validation::state_transition::state_transitions::tests::setup_identity;
    use crate::execution::validation::state_transition::tests::create_token_contract_with_owner_identity;
    use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
    use crate::test::helpers::setup::TestPlatformBuilder;
    use assert_matches::assert_matches;
    use dpp::balances::credits::TokenAmount;
    use dpp::block::block_info::BlockInfo;
    use dpp::consensus::basic::BasicError;
    use dpp::consensus::ConsensusError;
    use dpp::dash_to_credits;
    use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
    use dpp::data_contract::accessors::v1::DataContractV1Getters;
    use dpp::data_contract::associated_token::token_configuration::accessors::v0::TokenConfigurationV0Setters;
    use dpp::data_contract::change_control_rules::authorized_action_takers::AuthorizedActionTakers;
    use dpp::data_contract::change_control_rules::v0::ChangeControlRulesV0;
    use dpp::data_contract::change_control_rules::ChangeControlRules;
    use dpp::data_contract::config::DataContractConfig;
    use dpp::data_contract::document_type::accessors::{
        DocumentTypeV0MutGetters, DocumentTypeV1Setters,
    };
    use dpp::data_contract::errors::DataContractError;
    use dpp::data_contract::group::v0::GroupV0;
    use dpp::data_contract::group::Group;
    use dpp::data_contract::DataContract;
    use dpp::data_contract::TokenConfiguration;
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::TimestampMillis;
    use dpp::platform_value::Value;
    use dpp::prelude::Identifier;
    use dpp::serialization::PlatformSerializable;
    use dpp::state_transition::data_contract_create_transition::accessors::DataContractCreateTransitionAccessorsV0;
    use dpp::state_transition::data_contract_create_transition::methods::DataContractCreateTransitionMethodsV0;
    use dpp::state_transition::data_contract_create_transition::DataContractCreateTransition;
    use dpp::state_transition::StateTransition;
    use dpp::tests::json_document::json_document_to_contract_with_ids;
    use dpp::tokens::calculate_token_id;
    use dpp::tokens::gas_fees_paid_by::GasFeesPaidBy;
    use dpp::tokens::token_amount_on_contract_token::{
        DocumentActionTokenCost, DocumentActionTokenEffect,
    };
    use platform_version::version::PlatformVersion;
    use std::collections::BTreeMap;

    #[tokio::test]
    async fn test_data_contract_creation_with_contested_unique_index() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();

        let platform_state = platform.state.load();

        let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(2.0));

        let mut data_contract = json_document_to_contract_with_ids(
            "tests/supporting_files/contract/dpns/dpns-contract-contested-unique-index.json",
            None,
            None,
            false, //no need to validate the data contracts in tests for drive
            platform_version,
        )
        .expect("expected to get json based contract");

        // Upgrade config to V1 (required since protocol version 12)
        data_contract
            .set_config(DataContractConfig::default_for_version(platform_version).unwrap());

        let data_contract_create_transition = DataContractCreateTransition::new_from_data_contract(
            data_contract,
            1,
            &identity.into_partial_identity_info(),
            key.id(),
            &signer,
            platform_version,
            None,
        )
        .await
        .expect("expect to create documents batch transition");

        let data_contract_create_serialized_transition = data_contract_create_transition
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &[data_contract_create_serialized_transition.clone()],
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
            [StateTransitionExecutionResult::SuccessfulExecution { .. }]
        );

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit transaction");
    }

    /// End-to-end regression test for the nested-property `position` chain-halt.
    ///
    /// A `DataContractCreate` whose document schema has a nested object property with a
    /// zero-fraction float `position` used to panic in `insert_values_nested` during block
    /// execution (`ValidationMode::Validator`), which would shut the node down. Driving the exact
    /// bytes a validator processes through `process_raw_state_transitions` must now complete and
    /// return a deterministic result without panicking: from protocol version 15, whose
    /// registration holds an object's members to integer positions, the create's basic structure
    /// refuses it.
    ///
    /// Pinned to protocol version 15, the last one whose transitions carry schemas: a float
    /// `position` lives only in a schema. From protocol version 16 a transition carries typed
    /// definitions, whose `position` is an integer, so no transition can carry this schema.
    #[tokio::test]
    async fn nested_float_position_does_not_halt_block_execution() {
        let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
        let mut platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(platform_version.protocol_version)
            .build_with_mock_rpc()
            .set_genesis_state();
        let platform_state = platform.state.load();

        let (identity, signer, key) = setup_identity(&mut platform, 9001, dash_to_credits!(2.0));

        // Start from a valid contract, then overwrite its serialized document schemas with one
        // whose nested `inner_a.position` is a float `0.0` (the float can only live in the
        // serialized form), and re-sign so the malformed bytes are what a validator verifies and
        // parses.
        let mut data_contract = json_document_to_contract_with_ids(
            "tests/supporting_files/contract/dpns/dpns-contract-contested-unique-index.json",
            None,
            None,
            false,
            platform_version,
        )
        .expect("expected to get json based contract");
        data_contract
            .set_config(DataContractConfig::default_for_version(platform_version).unwrap());

        let mut state_transition = DataContractCreateTransition::new_from_data_contract(
            data_contract,
            1,
            &identity.into_partial_identity_info(),
            key.id(),
            &signer,
            platform_version,
            None,
        )
        .await
        .expect("expected to create data contract create transition");

        let string_prop = |position: Value| {
            Value::Map(vec![
                (Value::Text("type".into()), Value::Text("string".into())),
                (Value::Text("position".into()), position),
                (Value::Text("maxLength".into()), Value::U64(10)),
            ])
        };
        // outer(object, pos 0) -> { inner_a(string, position 0.0), inner_b(string, position 1) }
        let malicious_schema = Value::Map(vec![
            (Value::Text("type".into()), Value::Text("object".into())),
            (
                Value::Text("properties".into()),
                Value::Map(vec![(
                    Value::Text("outer".into()),
                    Value::Map(vec![
                        (Value::Text("type".into()), Value::Text("object".into())),
                        (Value::Text("position".into()), Value::U64(0)),
                        (
                            Value::Text("properties".into()),
                            Value::Map(vec![
                                (
                                    Value::Text("inner_a".into()),
                                    string_prop(Value::Float(0.0)),
                                ),
                                (Value::Text("inner_b".into()), string_prop(Value::U64(1))),
                            ]),
                        ),
                        (
                            Value::Text("additionalProperties".into()),
                            Value::Bool(false),
                        ),
                    ]),
                )]),
            ),
            (
                Value::Text("additionalProperties".into()),
                Value::Bool(false),
            ),
        ]);

        match &mut state_transition {
            StateTransition::DataContractCreate(create) => {
                let mut data_contract = create.data_contract().clone();
                let schemas = data_contract
                    .document_schemas_mut()
                    .expect("expected a transport format's schemas");
                schemas.clear();
                schemas.insert("note".to_string(), malicious_schema);
                create.set_data_contract(data_contract);
            }
            _ => panic!("expected a DataContractCreate"),
        }

        state_transition
            .sign_external(
                &key,
                &signer,
                None::<
                    fn(
                        Identifier,
                        String,
                    )
                        -> Result<dpp::identity::SecurityLevel, dpp::ProtocolError>,
                >,
            )
            .await
            .expect("expected to re-sign");

        let serialized = state_transition
            .serialize_to_bytes()
            .expect("expected to serialize state transition");

        let transaction = platform.drive.grove.start_transaction();

        // This is the exact call a validator runs while executing a block. Before the fix it
        // panicked here (node shutdown via the panic hook); it must now return without panicking.
        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &[serialized],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("block execution must not panic/error on a nested float position");

        // The float `0.0` is an integer to the meta-schema, but from protocol version 15
        // registration requires an object's member positions to be integer values, so the
        // create's basic structure refuses it deterministically. The point of the test is that
        // block execution completed without the node-killing panic the old `.expect()` raised.
        assert_matches!(
            processing_result.execution_results().as_slice(),
            [StateTransitionExecutionResult::UnpaidConsensusError(
                ConsensusError::BasicError(BasicError::ContractError(
                    DataContractError::InvalidContractStructure(message)
                )),
            )] if message.contains("needs a position")
        );

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit transaction");
    }

    #[tokio::test]
    async fn test_data_contract_creation_with_contested_unique_index_old_version_has_low_fees() {
        let platform_version = PlatformVersion::get(8).unwrap();
        let mut platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(8)
            .build_with_mock_rpc()
            .set_genesis_state();

        let platform_state = platform.state.load();

        let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(0.1));

        let mut data_contract = json_document_to_contract_with_ids(
            "tests/supporting_files/contract/dpns/dpns-contract-contested-unique-index.json",
            None,
            None,
            false, //no need to validate the data contracts in tests for drive
            platform_version,
        )
        .expect("expected to get json based contract");

        // Upgrade config to V1 (required since protocol version 12)
        data_contract
            .set_config(DataContractConfig::default_for_version(platform_version).unwrap());

        let data_contract_create_transition = DataContractCreateTransition::new_from_data_contract(
            data_contract,
            1,
            &identity.into_partial_identity_info(),
            key.id(),
            &signer,
            platform_version,
            None,
        )
        .await
        .expect("expect to create documents batch transition");

        let data_contract_create_serialized_transition = data_contract_create_transition
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &[data_contract_create_serialized_transition.clone()],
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
            [StateTransitionExecutionResult::SuccessfulExecution { .. }]
        );

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit transaction");
    }

    #[tokio::test]
    async fn test_dpns_contract_creation_with_contract_id_non_contested() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();

        let platform_state = platform.state.load();

        let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(2.0));

        let mut data_contract = json_document_to_contract_with_ids(
            "tests/supporting_files/contract/dpns/dpns-contract-contested-unique-index-with-contract-id.json",
            None,
            None,
            false, //no need to validate the data contracts in tests for drive
            platform_version,
        )
            .expect("expected to get json based contract");

        // Upgrade config to V1 (required since protocol version 12)
        data_contract
            .set_config(DataContractConfig::default_for_version(platform_version).unwrap());

        let data_contract_create_transition = DataContractCreateTransition::new_from_data_contract(
            data_contract,
            1,
            &identity.into_partial_identity_info(),
            key.id(),
            &signer,
            platform_version,
            None,
        )
        .await
        .expect("expect to create documents batch transition");

        let data_contract_create_serialized_transition = data_contract_create_transition
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &[data_contract_create_serialized_transition.clone()],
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
            [StateTransitionExecutionResult::SuccessfulExecution { .. }]
        );

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit transaction");
    }

    #[tokio::test]
    async fn test_data_contract_creation_with_contested_unique_index_and_unique_index_should_fail()
    {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();

        let platform_state = platform.state.load();

        let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(2.0));

        let mut data_contract = json_document_to_contract_with_ids(
            "tests/supporting_files/contract/dpns/dpns-contract-contested-unique-index-and-other-unique-index.json",
            None,
            None,
            false, //no need to validate the data contracts in tests for drive
            platform_version,
        )
            .expect("expected to get json based contract");

        // Upgrade config to V1 (required since protocol version 12)
        data_contract
            .set_config(DataContractConfig::default_for_version(platform_version).unwrap());

        let data_contract_create_transition = DataContractCreateTransition::new_from_data_contract(
            data_contract,
            1,
            &identity.into_partial_identity_info(),
            key.id(),
            &signer,
            platform_version,
            None,
        )
        .await
        .expect("expect to create documents batch transition");

        let data_contract_create_serialized_transition = data_contract_create_transition
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &[data_contract_create_serialized_transition.clone()],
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
            [StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::BasicError(
                    BasicError::ContestedUniqueIndexWithUniqueIndexError(_)
                ),
                ..
            }]
        );

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit transaction");
    }
    #[cfg(test)]
    mod tokens {
        use super::*;
        use dpp::data_contract::associated_token::token_configuration::accessors::v0::TokenConfigurationV0Getters;
        use dpp::data_contract::associated_token::token_distribution_rules::accessors::v0::TokenDistributionRulesV0Setters;

        mod basic_creation {
            use dpp::data_contract::associated_token::token_perpetual_distribution::distribution_function::{DistributionFunction, MAX_DISTRIBUTION_PARAM};
            use dpp::data_contract::associated_token::token_perpetual_distribution::distribution_recipient::TokenDistributionRecipient;
            use dpp::data_contract::associated_token::token_perpetual_distribution::reward_distribution_type::RewardDistributionType;
            use dpp::data_contract::associated_token::token_perpetual_distribution::TokenPerpetualDistribution;
            use dpp::data_contract::associated_token::token_perpetual_distribution::v0::TokenPerpetualDistributionV0;
            use super::*;
            #[tokio::test]
            async fn test_data_contract_creation_with_single_token() {
                let platform_version = PlatformVersion::latest();
                let mut platform = TestPlatformBuilder::new()
                    .build_with_mock_rpc()
                    .set_genesis_state();

                let platform_state = platform.state.load();

                let (identity, signer, key) =
                    setup_identity(&mut platform, 958, dash_to_credits!(1.0));

                let mut data_contract = json_document_to_contract_with_ids(
                    "tests/supporting_files/contract/basic-token/basic-token.json",
                    None,
                    None,
                    false, //no need to validate the data contracts in tests for drive
                    platform_version,
                )
                .expect("expected to get json based contract");

                let identity_id = identity.id();

                let base_supply_start_amount = 0;

                {
                    let token_config = data_contract
                        .tokens_mut()
                        .expect("expected tokens")
                        .get_mut(&0)
                        .expect("expected first token");
                    token_config.set_base_supply(base_supply_start_amount);
                }

                let data_contract_id = DataContract::generate_data_contract_id_v0(identity_id, 1);

                let token_id = calculate_token_id(data_contract_id.as_bytes(), 0);

                let data_contract_create_transition =
                    DataContractCreateTransition::new_from_data_contract(
                        data_contract,
                        1,
                        &identity.into_partial_identity_info(),
                        key.id(),
                        &signer,
                        platform_version,
                        None,
                    )
                    .await
                    .expect("expect to create documents batch transition");

                let data_contract_create_serialized_transition = data_contract_create_transition
                    .serialize_to_bytes()
                    .expect("expected documents batch serialized state transition");

                let transaction = platform.drive.grove.start_transaction();

                let processing_result = platform
                    .platform
                    .process_raw_state_transitions(
                        &[data_contract_create_serialized_transition.clone()],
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
                    [StateTransitionExecutionResult::SuccessfulExecution { .. }]
                );

                platform
                    .drive
                    .grove
                    .commit_transaction(transaction)
                    .unwrap()
                    .expect("expected to commit transaction");

                let token_balance = platform
                    .drive
                    .fetch_identity_token_balance(
                        token_id,
                        identity_id.to_buffer(),
                        None,
                        platform_version,
                    )
                    .expect("expected to fetch token balance");
                assert_eq!(token_balance, None);
            }

            #[tokio::test]
            async fn test_data_contract_creation_with_single_token_and_group() {
                let platform_version = PlatformVersion::latest();
                let mut platform = TestPlatformBuilder::new()
                    .build_with_mock_rpc()
                    .set_genesis_state();

                let platform_state = platform.state.load();

                let (identity, signer, key) =
                    setup_identity(&mut platform, 958, dash_to_credits!(1.0));

                let (identity_2, _, _) = setup_identity(&mut platform, 234, dash_to_credits!(0.1));

                let (identity_3, _, _) = setup_identity(&mut platform, 45, dash_to_credits!(0.1));

                let mut data_contract = json_document_to_contract_with_ids(
                    "tests/supporting_files/contract/basic-token/basic-token.json",
                    None,
                    None,
                    false, //no need to validate the data contracts in tests for drive
                    platform_version,
                )
                .expect("expected to get json based contract");

                let identity_id = identity.id();

                let base_supply_start_amount = 0;

                {
                    let groups = data_contract.groups_mut().expect("expected tokens");
                    groups.insert(
                        0,
                        Group::V0(GroupV0 {
                            members: [(identity.id(), 1), (identity_2.id(), 1)].into(),
                            required_power: 2,
                        }),
                    );
                    groups.insert(
                        1,
                        Group::V0(GroupV0 {
                            members: [
                                (identity.id(), 1),
                                (identity_3.id(), 1),
                                (identity_2.id(), 2),
                            ]
                            .into(),
                            required_power: 2,
                        }),
                    );
                    let token_config = data_contract
                        .tokens_mut()
                        .expect("expected tokens")
                        .get_mut(&0)
                        .expect("expected first token");
                    token_config.set_main_control_group(Some(1));
                    token_config.set_base_supply(base_supply_start_amount);
                    token_config.set_manual_minting_rules(ChangeControlRules::V0(
                        ChangeControlRulesV0 {
                            authorized_to_make_change: AuthorizedActionTakers::Group(0),
                            // We have no group at position 1, we should get an error
                            admin_action_takers: AuthorizedActionTakers::MainGroup,
                            changing_authorized_action_takers_to_no_one_allowed: false,
                            changing_admin_action_takers_to_no_one_allowed: false,
                            self_changing_admin_action_takers_allowed: false,
                        },
                    ));
                }

                let data_contract_id = DataContract::generate_data_contract_id_v0(identity_id, 1);

                let token_id = calculate_token_id(data_contract_id.as_bytes(), 0);

                let data_contract_create_transition =
                    DataContractCreateTransition::new_from_data_contract(
                        data_contract,
                        1,
                        &identity.into_partial_identity_info(),
                        key.id(),
                        &signer,
                        platform_version,
                        None,
                    )
                    .await
                    .expect("expect to create documents batch transition");

                let data_contract_create_serialized_transition = data_contract_create_transition
                    .serialize_to_bytes()
                    .expect("expected documents batch serialized state transition");

                let transaction = platform.drive.grove.start_transaction();

                let processing_result = platform
                    .platform
                    .process_raw_state_transitions(
                        &[data_contract_create_serialized_transition.clone()],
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
                    [StateTransitionExecutionResult::SuccessfulExecution { .. }]
                );

                platform
                    .drive
                    .grove
                    .commit_transaction(transaction)
                    .unwrap()
                    .expect("expected to commit transaction");

                let token_balance = platform
                    .drive
                    .fetch_identity_token_balance(
                        token_id,
                        identity_id.to_buffer(),
                        None,
                        platform_version,
                    )
                    .expect("expected to fetch token balance");
                assert_eq!(token_balance, None);
            }

            #[tokio::test]
            async fn test_data_contract_creation_with_single_token_with_starting_balance() {
                let platform_version = PlatformVersion::latest();
                let mut platform = TestPlatformBuilder::new()
                    .build_with_mock_rpc()
                    .set_genesis_state();

                let platform_state = platform.state.load();

                let (identity, signer, key) =
                    setup_identity(&mut platform, 958, dash_to_credits!(1.0));

                let mut data_contract = json_document_to_contract_with_ids(
                    "tests/supporting_files/contract/basic-token/basic-token.json",
                    None,
                    None,
                    false, //no need to validate the data contracts in tests for drive
                    platform_version,
                )
                .expect("expected to get json based contract");

                let base_supply_start_amount = 10000;

                {
                    let token_config = data_contract
                        .tokens_mut()
                        .expect("expected tokens")
                        .get_mut(&0)
                        .expect("expected first token");
                    token_config.set_base_supply(base_supply_start_amount);
                }

                let identity_id = identity.id();

                let data_contract_id = DataContract::generate_data_contract_id_v0(identity_id, 1);

                let data_contract_create_transition =
                    DataContractCreateTransition::new_from_data_contract(
                        data_contract,
                        1,
                        &identity.into_partial_identity_info(),
                        key.id(),
                        &signer,
                        platform_version,
                        None,
                    )
                    .await
                    .expect("expect to create documents batch transition");

                let token_id = calculate_token_id(data_contract_id.as_bytes(), 0);

                let data_contract_create_serialized_transition = data_contract_create_transition
                    .serialize_to_bytes()
                    .expect("expected documents batch serialized state transition");

                let transaction = platform.drive.grove.start_transaction();

                let processing_result = platform
                    .platform
                    .process_raw_state_transitions(
                        &[data_contract_create_serialized_transition.clone()],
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
                    [StateTransitionExecutionResult::SuccessfulExecution { .. }]
                );

                platform
                    .drive
                    .grove
                    .commit_transaction(transaction)
                    .unwrap()
                    .expect("expected to commit transaction");

                let token_balance = platform
                    .drive
                    .fetch_identity_token_balance(
                        token_id,
                        identity_id.to_buffer(),
                        None,
                        platform_version,
                    )
                    .expect("expected to fetch token balance");
                assert_eq!(token_balance, Some(base_supply_start_amount));
            }

            #[tokio::test]
            async fn test_data_contract_creation_with_single_token_setting_burn_of_internal_token_on_nft_purchase_should_be_allowed(
            ) {
                let platform_version = PlatformVersion::latest();
                let mut platform = TestPlatformBuilder::new()
                    .build_with_mock_rpc()
                    .set_genesis_state();

                let platform_state = platform.state.load();

                let (identity, contract_signer, contract_key) =
                    setup_identity(&mut platform, 958, dash_to_credits!(1.0));

                let mut data_contract = json_document_to_contract_with_ids(
                    "tests/supporting_files/contract/crypto-card-game/crypto-card-game-in-game-currency.json",
                    None,
                    None,
                    false, //no need to validate the data contracts in tests for drive
                    platform_version,
                )
                    .expect("expected to get json based contract");

                {
                    let document_type = data_contract
                        .document_types_mut()
                        .get_mut("card")
                        .expect("expected a document type with name card");
                    document_type.set_document_creation_token_cost(Some(DocumentActionTokenCost {
                        contract_id: None,
                        token_contract_position: 0,
                        token_amount: 5,
                        effect: DocumentActionTokenEffect::BurnToken,
                        gas_fees_paid_by: GasFeesPaidBy::DocumentOwner,
                        optional: false,
                    }));
                    let gas_fees_paid_by_int: u8 = GasFeesPaidBy::DocumentOwner.into();
                    let schema = document_type.schema_mut();
                    let token_cost = schema
                        .get_mut("tokenCost")
                        .expect("expected to get token cost")
                        .expect("expected token cost to be set");
                    let creation_token_cost = token_cost
                        .get_mut("create")
                        .expect("expected to get creation token cost")
                        .expect("expected creation token cost to be set");
                    creation_token_cost
                        .set_value("tokenPosition", 0.into())
                        .expect("expected to set token position");
                    creation_token_cost
                        .set_value("amount", 5.into())
                        .expect("expected to set token amount");
                    creation_token_cost
                        .set_value(
                            "effect",
                            Value::U8(DocumentActionTokenEffect::BurnToken.into()),
                        )
                        .expect("expected to set token pay effect");
                    creation_token_cost
                        .set_value("gasFeesPaidBy", gas_fees_paid_by_int.into())
                        .expect("expected to set token amount");
                }

                let data_contract_create_transition =
                    DataContractCreateTransition::new_from_data_contract(
                        data_contract,
                        1,
                        &identity.into_partial_identity_info(),
                        contract_key.id(),
                        &contract_signer,
                        platform_version,
                        None,
                    )
                    .await
                    .expect("expect to create data contract create batch transition");

                let data_contract_create_serialized_transition = data_contract_create_transition
                    .serialize_to_bytes()
                    .expect("expected documents batch serialized state transition");

                let transaction = platform.drive.grove.start_transaction();

                let processing_result = platform
                    .platform
                    .process_raw_state_transitions(
                        &[data_contract_create_serialized_transition.clone()],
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
                    [StateTransitionExecutionResult::SuccessfulExecution { .. }]
                );

                platform
                    .drive
                    .grove
                    .commit_transaction(transaction)
                    .unwrap()
                    .expect("expected to commit transaction");
            }

            #[tokio::test]
            async fn test_data_contract_creation_with_single_token_setting_transfer_on_nft_purchase_with_internal_token_should_be_allowed(
            ) {
                let platform_version = PlatformVersion::latest();
                let mut platform = TestPlatformBuilder::new()
                    .build_with_mock_rpc()
                    .set_genesis_state();

                let platform_state = platform.state.load();

                let (identity, contract_signer, contract_key) =
                    setup_identity(&mut platform, 958, dash_to_credits!(1.0));

                let mut data_contract = json_document_to_contract_with_ids(
                    "tests/supporting_files/contract/crypto-card-game/crypto-card-game-in-game-currency.json",
                    None,
                    None,
                    false, //no need to validate the data contracts in tests for drive
                    platform_version,
                )
                    .expect("expected to get json based contract");

                {
                    let document_type = data_contract
                        .document_types_mut()
                        .get_mut("card")
                        .expect("expected a document type with name card");
                    document_type.set_document_creation_token_cost(Some(DocumentActionTokenCost {
                        contract_id: None,
                        token_contract_position: 0,
                        token_amount: 5,
                        effect: DocumentActionTokenEffect::TransferTokenToContractOwner,
                        gas_fees_paid_by: GasFeesPaidBy::DocumentOwner,
                        optional: false,
                    }));
                    let gas_fees_paid_by_int: u8 = GasFeesPaidBy::DocumentOwner.into();
                    let schema = document_type.schema_mut();
                    let token_cost = schema
                        .get_mut("tokenCost")
                        .expect("expected to get token cost")
                        .expect("expected token cost to be set");
                    let creation_token_cost = token_cost
                        .get_mut("create")
                        .expect("expected to get creation token cost")
                        .expect("expected creation token cost to be set");
                    creation_token_cost
                        .set_value("tokenPosition", 0.into())
                        .expect("expected to set token position");
                    creation_token_cost
                        .set_value("amount", 5.into())
                        .expect("expected to set token amount");
                    creation_token_cost
                        .set_value(
                            "effect",
                            Value::U8(
                                DocumentActionTokenEffect::TransferTokenToContractOwner.into(),
                            ),
                        )
                        .expect("expected to set token pay effect");
                    creation_token_cost
                        .set_value("gasFeesPaidBy", gas_fees_paid_by_int.into())
                        .expect("expected to set token amount");
                }

                let data_contract_create_transition =
                    DataContractCreateTransition::new_from_data_contract(
                        data_contract,
                        1,
                        &identity.into_partial_identity_info(),
                        contract_key.id(),
                        &contract_signer,
                        platform_version,
                        None,
                    )
                    .await
                    .expect("expect to create data contract create batch transition");

                let data_contract_create_serialized_transition = data_contract_create_transition
                    .serialize_to_bytes()
                    .expect("expected documents batch serialized state transition");

                let transaction = platform.drive.grove.start_transaction();

                let processing_result = platform
                    .platform
                    .process_raw_state_transitions(
                        &[data_contract_create_serialized_transition.clone()],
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
                    [StateTransitionExecutionResult::SuccessfulExecution { .. }]
                );

                platform
                    .drive
                    .grove
                    .commit_transaction(transaction)
                    .unwrap()
                    .expect("expected to commit transaction");
            }

            #[tokio::test]
            async fn test_data_contract_creation_with_single_token_setting_identifier_that_does_exist(
            ) {
                let platform_version = PlatformVersion::latest();
                let mut platform = TestPlatformBuilder::new()
                    .build_with_mock_rpc()
                    .set_genesis_state();

                let platform_state = platform.state.load();

                let (identity, signer, key) =
                    setup_identity(&mut platform, 958, dash_to_credits!(1.0));

                let (identity_2, _signer_2, _key_2) =
                    setup_identity(&mut platform, 93, dash_to_credits!(0.5));

                let mut data_contract = json_document_to_contract_with_ids(
                    "tests/supporting_files/contract/basic-token/basic-token.json",
                    None,
                    None,
                    false, //no need to validate the data contracts in tests for drive
                    platform_version,
                )
                .expect("expected to get json based contract");

                let identity_id = identity.id();

                {
                    let token_config = data_contract
                        .tokens_mut()
                        .expect("expected tokens")
                        .get_mut(&0)
                        .expect("expected first token");
                    token_config.set_manual_minting_rules(ChangeControlRules::V0(
                        ChangeControlRulesV0 {
                            authorized_to_make_change: AuthorizedActionTakers::Identity(
                                identity_2.id(),
                            ),
                            // We have no group at position 1, we should get an error
                            admin_action_takers: AuthorizedActionTakers::ContractOwner,
                            changing_authorized_action_takers_to_no_one_allowed: false,
                            changing_admin_action_takers_to_no_one_allowed: false,
                            self_changing_admin_action_takers_allowed: false,
                        },
                    ));
                }

                let data_contract_id = DataContract::generate_data_contract_id_v0(identity_id, 1);

                let token_id = calculate_token_id(data_contract_id.as_bytes(), 0);

                let data_contract_create_transition =
                    DataContractCreateTransition::new_from_data_contract(
                        data_contract,
                        1,
                        &identity.into_partial_identity_info(),
                        key.id(),
                        &signer,
                        platform_version,
                        None,
                    )
                    .await
                    .expect("expect to create documents batch transition");

                let data_contract_create_serialized_transition = data_contract_create_transition
                    .serialize_to_bytes()
                    .expect("expected documents batch serialized state transition");

                let transaction = platform.drive.grove.start_transaction();

                let processing_result = platform
                    .platform
                    .process_raw_state_transitions(
                        &[data_contract_create_serialized_transition.clone()],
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
                    [StateTransitionExecutionResult::SuccessfulExecution { .. }]
                );

                platform
                    .drive
                    .grove
                    .commit_transaction(transaction)
                    .unwrap()
                    .expect("expected to commit transaction");

                let token_balance = platform
                    .drive
                    .fetch_identity_token_balance(
                        token_id,
                        identity_id.to_buffer(),
                        None,
                        platform_version,
                    )
                    .expect("expected to fetch token balance");
                assert_eq!(token_balance, Some(100_000));
            }

            #[tokio::test]
            async fn test_data_contract_creation_with_single_token_setting_transfer_on_nft_purchase_with_external_token_should_be_allowed(
            ) {
                let platform_version = PlatformVersion::latest();
                let mut platform = TestPlatformBuilder::new()
                    .build_with_mock_rpc()
                    .set_genesis_state();

                let platform_state = platform.state.load();

                let (identity, contract_signer, contract_key) =
                    setup_identity(&mut platform, 958, dash_to_credits!(1.0));

                let (token_contract_owner_id, _, _) =
                    setup_identity(&mut platform, 11, dash_to_credits!(0.1));

                let (token_contract, _) = create_token_contract_with_owner_identity(
                    &mut platform,
                    token_contract_owner_id.id(),
                    None::<fn(&mut TokenConfiguration)>,
                    None,
                    None,
                    None,
                    platform_version,
                );

                let token_contract_id = token_contract.id();

                let mut data_contract = json_document_to_contract_with_ids(
                    "tests/supporting_files/contract/crypto-card-game/crypto-card-game-in-game-currency.json",
                    None,
                    None,
                    false, //no need to validate the data contracts in tests for drive
                    platform_version,
                )
                    .expect("expected to get json based contract");

                {
                    let document_type = data_contract
                        .document_types_mut()
                        .get_mut("card")
                        .expect("expected a document type with name card");
                    document_type.set_document_creation_token_cost(Some(DocumentActionTokenCost {
                        contract_id: Some(token_contract_id),
                        token_contract_position: 0,
                        token_amount: 5,
                        effect: DocumentActionTokenEffect::TransferTokenToContractOwner,
                        gas_fees_paid_by: GasFeesPaidBy::DocumentOwner,
                        optional: false,
                    }));
                    let gas_fees_paid_by_int: u8 = GasFeesPaidBy::DocumentOwner.into();
                    let schema = document_type.schema_mut();
                    let token_cost = schema
                        .get_mut("tokenCost")
                        .expect("expected to get token cost")
                        .expect("expected token cost to be set");
                    let creation_token_cost = token_cost
                        .get_mut("create")
                        .expect("expected to get creation token cost")
                        .expect("expected creation token cost to be set");
                    creation_token_cost
                        .set_value("contractId", token_contract_id.into())
                        .expect("expected to set token contract id");
                    creation_token_cost
                        .set_value("tokenPosition", 0.into())
                        .expect("expected to set token position");
                    creation_token_cost
                        .set_value("amount", 5.into())
                        .expect("expected to set token amount");
                    creation_token_cost
                        .set_value(
                            "effect",
                            Value::U8(
                                DocumentActionTokenEffect::TransferTokenToContractOwner.into(),
                            ),
                        )
                        .expect("expected to set token pay effect");
                    creation_token_cost
                        .set_value("gasFeesPaidBy", gas_fees_paid_by_int.into())
                        .expect("expected to set token amount");
                }

                let data_contract_create_transition =
                    DataContractCreateTransition::new_from_data_contract(
                        data_contract,
                        1,
                        &identity.into_partial_identity_info(),
                        contract_key.id(),
                        &contract_signer,
                        platform_version,
                        None,
                    )
                    .await
                    .expect("expect to create data contract create batch transition");

                let data_contract_create_serialized_transition = data_contract_create_transition
                    .serialize_to_bytes()
                    .expect("expected documents batch serialized state transition");

                let transaction = platform.drive.grove.start_transaction();

                let processing_result = platform
                    .platform
                    .process_raw_state_transitions(
                        &[data_contract_create_serialized_transition.clone()],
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
                    [StateTransitionExecutionResult::SuccessfulExecution { .. }]
                );

                platform
                    .drive
                    .grove
                    .commit_transaction(transaction)
                    .unwrap()
                    .expect("expected to commit transaction");
            }

            #[tokio::test]
            async fn test_data_contract_creation_with_single_token_with_valid_perpetual_distribution(
            ) {
                let platform_version = PlatformVersion::latest();
                let mut platform = TestPlatformBuilder::new()
                    .build_with_mock_rpc()
                    .set_genesis_state();

                let platform_state = platform.state.load();

                let (identity, signer, key) =
                    setup_identity(&mut platform, 958, dash_to_credits!(1.0));

                let mut data_contract = json_document_to_contract_with_ids(
                    "tests/supporting_files/contract/basic-token/basic-token.json",
                    None,
                    None,
                    false, //no need to validate the data contracts in tests for drive
                    platform_version,
                )
                .expect("expected to get json based contract");

                {
                    let token_config = data_contract
                        .tokens_mut()
                        .expect("expected tokens")
                        .get_mut(&0)
                        .expect("expected first token");
                    token_config
                        .distribution_rules_mut()
                        .set_perpetual_distribution(Some(TokenPerpetualDistribution::V0(
                            TokenPerpetualDistributionV0 {
                                distribution_type: RewardDistributionType::BlockBasedDistribution {
                                    interval: 100,
                                    function: DistributionFunction::Exponential {
                                        a: 1,
                                        d: 1,
                                        m: 1,
                                        n: 1,
                                        o: 0,
                                        start_moment: None,
                                        b: 10,
                                        min_value: None,
                                        max_value: Some(MAX_DISTRIBUTION_PARAM),
                                    },
                                },
                                // we give to identity 2
                                distribution_recipient: TokenDistributionRecipient::Identity(
                                    identity.id(),
                                ),
                            },
                        )));
                }

                let identity_id = identity.id();

                let data_contract_id = DataContract::generate_data_contract_id_v0(identity_id, 1);

                let data_contract_create_transition =
                    DataContractCreateTransition::new_from_data_contract(
                        data_contract,
                        1,
                        &identity.into_partial_identity_info(),
                        key.id(),
                        &signer,
                        platform_version,
                        None,
                    )
                    .await
                    .expect("expect to create documents batch transition");

                let token_id = calculate_token_id(data_contract_id.as_bytes(), 0);

                let data_contract_create_serialized_transition = data_contract_create_transition
                    .serialize_to_bytes()
                    .expect("expected documents batch serialized state transition");

                let transaction = platform.drive.grove.start_transaction();

                let processing_result = platform
                    .platform
                    .process_raw_state_transitions(
                        &[data_contract_create_serialized_transition.clone()],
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
                    [StateTransitionExecutionResult::SuccessfulExecution { .. }]
                );

                platform
                    .drive
                    .grove
                    .commit_transaction(transaction)
                    .unwrap()
                    .expect("expected to commit transaction");

                let token_balance = platform
                    .drive
                    .fetch_identity_token_balance(
                        token_id,
                        identity_id.to_buffer(),
                        None,
                        platform_version,
                    )
                    .expect("expected to fetch token balance");
                assert_eq!(token_balance, Some(100_000));
            }
        }

        mod pre_programmed_distribution {
            use super::*;
            use crate::platform_types::state_transitions_processing_result::StateTransitionsProcessingResult;
            use crate::rpc::core::MockCoreRPCLike;
            use crate::test::helpers::setup::TempPlatform;
            use dpp::data_contract::accessors::v1::DataContractV1Setters;
            use dpp::data_contract::associated_token::token_pre_programmed_distribution::v0::TokenPreProgrammedDistributionV0;
            use dpp::data_contract::associated_token::token_pre_programmed_distribution::TokenPreProgrammedDistribution;
            use drive::drive::Drive;

            #[tokio::test]
            async fn test_data_contract_pre_programmed_distribution() {
                let platform_version = PlatformVersion::latest();
                let mut platform = TestPlatformBuilder::new()
                    .build_with_mock_rpc()
                    .set_genesis_state();

                let platform_state = platform.state.load();

                let (identity, signer, key) =
                    setup_identity(&mut platform, 958, dash_to_credits!(1.0));

                let (identity_2, _, _) = setup_identity(&mut platform, 5456, dash_to_credits!(0.1));

                let (identity_3, _, _) = setup_identity(&mut platform, 123, dash_to_credits!(0.1));

                let (identity_4, _, _) = setup_identity(&mut platform, 548, dash_to_credits!(0.1));

                let (identity_5, _, _) = setup_identity(&mut platform, 467, dash_to_credits!(0.1));

                let mut data_contract = json_document_to_contract_with_ids(
                    "tests/supporting_files/contract/basic-token/basic-token.json",
                    None,
                    None,
                    false, //no need to validate the data contracts in tests for drive
                    platform_version,
                )
                .expect("expected to get json based contract");

                let identity_id = identity.id();

                let base_supply_start_amount = 0;

                let token_config = data_contract
                    .tokens_mut()
                    .expect("expected tokens")
                    .get_mut(&0)
                    .expect("expected first token");
                token_config.set_base_supply(base_supply_start_amount);

                // Create a new BTreeMap to store distributions
                let mut distributions: BTreeMap<
                    TimestampMillis,
                    BTreeMap<Identifier, TokenAmount>,
                > = BTreeMap::new();

                // Create distributions for different timestamps
                distributions.insert(
                    1700000000000, // Example timestamp (milliseconds)
                    BTreeMap::from([
                        (identity.id(), 10),  // Identity 1 gets 10 tokens
                        (identity_2.id(), 5), // Identity 2 gets 5 tokens
                    ]),
                );

                distributions.insert(
                    1700005000000, // Another timestamp
                    BTreeMap::from([
                        (identity_3.id(), 15), // Identity 3 gets 15 tokens
                        (identity_4.id(), 20), // Identity 4 gets 20 tokens
                        (identity_5.id(), 25), // Identity 5 gets 25 tokens
                    ]),
                );

                token_config
                    .distribution_rules_mut()
                    .set_pre_programmed_distribution(Some(TokenPreProgrammedDistribution::V0(
                        TokenPreProgrammedDistributionV0 {
                            distributions: distributions.clone(),
                        },
                    )));

                let data_contract_id = DataContract::generate_data_contract_id_v0(identity_id, 1);

                let token_id = calculate_token_id(data_contract_id.as_bytes(), 0);

                let data_contract_create_transition =
                    DataContractCreateTransition::new_from_data_contract(
                        data_contract,
                        1,
                        &identity.into_partial_identity_info(),
                        key.id(),
                        &signer,
                        platform_version,
                        None,
                    )
                    .await
                    .expect("expect to create documents batch transition");

                let data_contract_create_serialized_transition = data_contract_create_transition
                    .serialize_to_bytes()
                    .expect("expected documents batch serialized state transition");

                let transaction = platform.drive.grove.start_transaction();

                let processing_result = platform
                    .platform
                    .process_raw_state_transitions(
                        &[data_contract_create_serialized_transition.clone()],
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
                    [StateTransitionExecutionResult::SuccessfulExecution { .. }]
                );

                platform
                    .drive
                    .grove
                    .commit_transaction(transaction)
                    .unwrap()
                    .expect("expected to commit transaction");

                let token_balance = platform
                    .drive
                    .fetch_identity_token_balance(
                        token_id,
                        identity_id.to_buffer(),
                        None,
                        platform_version,
                    )
                    .expect("expected to fetch token balance");
                assert_eq!(token_balance, None);

                let fetched_distributions = platform
                    .drive
                    .fetch_token_pre_programmed_distributions(
                        token_id,
                        None,
                        None,
                        None,
                        platform_version,
                    )
                    .expect("expected to fetch pre-programmed distributions");

                assert_eq!(fetched_distributions, distributions);

                let proved_distributions = platform
                    .drive
                    .prove_token_pre_programmed_distributions(
                        token_id,
                        None,
                        None,
                        None,
                        platform_version,
                    )
                    .expect("expected to prove pre-programmed distributions");

                let verified_pre_programmed_distributions: BTreeMap<
                    TimestampMillis,
                    BTreeMap<Identifier, TokenAmount>,
                > = Drive::verify_token_pre_programmed_distributions(
                    proved_distributions.as_slice(),
                    token_id,
                    None,
                    None,
                    false,
                    platform_version,
                )
                .expect("expected to verify proof")
                .1;

                assert_eq!(verified_pre_programmed_distributions, distributions);
            }

            const RELEASE_TIME: TimestampMillis = 1700000000000;

            /// Processes the creation of the basic token contract given one token per entry
            /// of `releases`. Each token releases its amounts at `RELEASE_TIME`, the first to
            /// the contract owner and the others to further identities. Returns the
            /// processing result, committed, and the token ids.
            async fn process_create_with_tokens_releasing(
                releases: &[&[TokenAmount]],
                platform: &mut TempPlatform<MockCoreRPCLike>,
                platform_version: &PlatformVersion,
            ) -> (StateTransitionsProcessingResult, Vec<[u8; 32]>) {
                let platform_state = platform.state.load();

                let (identity, signer, key) = setup_identity(platform, 958, dash_to_credits!(1.0));

                let recipient_count = releases.iter().map(|amounts| amounts.len()).max();
                let mut recipients = vec![identity.id()];
                for seed in 1..recipient_count.unwrap_or_default() {
                    let (recipient, _, _) =
                        setup_identity(platform, 958 + seed as u64, dash_to_credits!(0.1));
                    recipients.push(recipient.id());
                }

                let mut data_contract = json_document_to_contract_with_ids(
                    "tests/supporting_files/contract/basic-token/basic-token.json",
                    None,
                    None,
                    false, //no need to validate the data contracts in tests for drive
                    platform_version,
                )
                .expect("expected to get json based contract");

                let base_token_configuration = data_contract
                    .tokens()
                    .get(&0)
                    .expect("expected first token")
                    .clone();

                for (position, amounts) in releases.iter().enumerate() {
                    let mut token_configuration = base_token_configuration.clone();
                    token_configuration.set_base_supply(0);
                    token_configuration
                        .distribution_rules_mut()
                        .set_pre_programmed_distribution(Some(TokenPreProgrammedDistribution::V0(
                            TokenPreProgrammedDistributionV0 {
                                distributions: BTreeMap::from([(
                                    RELEASE_TIME,
                                    recipients
                                        .iter()
                                        .copied()
                                        .zip(amounts.iter().copied())
                                        .collect(),
                                )]),
                            },
                        )));
                    data_contract.add_token(position as u16, token_configuration);
                }

                let data_contract_id = DataContract::generate_data_contract_id_v0(identity.id(), 1);
                let token_ids = (0..releases.len())
                    .map(|position| {
                        calculate_token_id(data_contract_id.as_bytes(), position as u16)
                    })
                    .collect();

                let data_contract_create_transition =
                    DataContractCreateTransition::new_from_data_contract(
                        data_contract,
                        1,
                        &identity.into_partial_identity_info(),
                        key.id(),
                        &signer,
                        platform_version,
                        None,
                    )
                    .await
                    .expect("expect to create data contract create transition");

                let data_contract_create_serialized_transition = data_contract_create_transition
                    .serialize_to_bytes()
                    .expect("expected serialized state transition");

                let transaction = platform.drive.grove.start_transaction();

                let processing_result = platform
                    .platform
                    .process_raw_state_transitions(
                        &[data_contract_create_serialized_transition],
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
                    .expect("expected to commit transaction");

                (processing_result, token_ids)
            }

            /// Every token releasing at one time keeps its references under one shared
            /// release-time tree, which the create has to queue once however many of the
            /// contract's tokens release at that time.
            #[tokio::test]
            async fn should_create_contract_whose_tokens_share_a_pre_programmed_release_time() {
                let platform_version = PlatformVersion::latest();
                let mut platform = TestPlatformBuilder::new()
                    .build_with_mock_rpc()
                    .set_genesis_state();

                let (processing_result, token_ids) = process_create_with_tokens_releasing(
                    &[&[10], &[20]],
                    &mut platform,
                    platform_version,
                )
                .await;

                assert_matches!(
                    processing_result.execution_results().as_slice(),
                    [StateTransitionExecutionResult::SuccessfulExecution { .. }]
                );

                for (token_id, release_amount) in token_ids.into_iter().zip([10, 20]) {
                    let fetched_distributions = platform
                        .drive
                        .fetch_token_pre_programmed_distributions(
                            token_id,
                            None,
                            None,
                            None,
                            platform_version,
                        )
                        .expect("expected to fetch pre-programmed distributions");

                    assert_eq!(
                        fetched_distributions
                            .get(&RELEASE_TIME)
                            .map(|release| release.values().copied().collect::<Vec<_>>()),
                        Some(vec![release_amount])
                    );
                }
            }

            /// A release is stored as a sum tree, so neither an amount above `i64::MAX` nor
            /// amounts totalling more can be written. Nothing validated them, so the create
            /// failed inside Drive as an internal error instead of being rejected.
            #[tokio::test]
            async fn should_reject_contract_with_pre_programmed_release_over_the_limit() {
                let platform_version = PlatformVersion::latest();
                let over_limit_releases: [&[TokenAmount]; 2] = [
                    &[i64::MAX as TokenAmount + 1],
                    &[i64::MAX as TokenAmount, 1],
                ];

                for over_limit_release in over_limit_releases {
                    let mut platform = TestPlatformBuilder::new()
                        .build_with_mock_rpc()
                        .set_genesis_state();

                    let (processing_result, _) = process_create_with_tokens_releasing(
                        &[&[10], over_limit_release],
                        &mut platform,
                        platform_version,
                    )
                    .await;

                    assert_matches!(
                        processing_result.execution_results().as_slice(),
                        [StateTransitionExecutionResult::UnpaidConsensusError(
                            ConsensusError::BasicError(
                                BasicError::PreProgrammedDistributionAmountOverLimitError(error)
                            )
                        )] if error.token_position() == 1 && error.timestamp() == RELEASE_TIME
                    );
                }
            }
        }

        mod token_errors {
            use dpp::data_contract::associated_token::token_perpetual_distribution::distribution_function::DistributionFunction;
            use dpp::data_contract::associated_token::token_perpetual_distribution::distribution_recipient::TokenDistributionRecipient;
            use dpp::data_contract::associated_token::token_perpetual_distribution::reward_distribution_type::RewardDistributionType;
            use dpp::data_contract::associated_token::token_perpetual_distribution::TokenPerpetualDistribution;
            use dpp::data_contract::associated_token::token_perpetual_distribution::v0::TokenPerpetualDistributionV0;
            use super::*;
            use dpp::consensus::state::state_error::StateError;
            use dpp::data_contract::associated_token::token_pre_programmed_distribution::TokenPreProgrammedDistribution;
            use dpp::data_contract::associated_token::token_pre_programmed_distribution::v0::TokenPreProgrammedDistributionV0;

            #[tokio::test]
            async fn test_data_contract_creation_with_single_token_with_starting_balance_over_limit_should_cause_error(
            ) {
                let platform_version = PlatformVersion::latest();
                let mut platform = TestPlatformBuilder::new()
                    .build_with_mock_rpc()
                    .set_genesis_state();

                let platform_state = platform.state.load();

                let (identity, signer, key) =
                    setup_identity(&mut platform, 958, dash_to_credits!(1.0));

                let mut data_contract = json_document_to_contract_with_ids(
                    "tests/supporting_files/contract/basic-token/basic-token.json",
                    None,
                    None,
                    false, //no need to validate the data contracts in tests for drive
                    platform_version,
                )
                .expect("expected to get json based contract");

                let base_supply_start_amount = u64::MAX;

                {
                    let token_config = data_contract
                        .tokens_mut()
                        .expect("expected tokens")
                        .get_mut(&0)
                        .expect("expected first token");
                    token_config.set_base_supply(base_supply_start_amount);
                }

                let identity_id = identity.id();

                let data_contract_id = DataContract::generate_data_contract_id_v0(identity_id, 1);

                let data_contract_create_transition =
                    DataContractCreateTransition::new_from_data_contract(
                        data_contract,
                        1,
                        &identity.into_partial_identity_info(),
                        key.id(),
                        &signer,
                        platform_version,
                        None,
                    )
                    .await
                    .expect("expect to create documents batch transition");

                let token_id = calculate_token_id(data_contract_id.as_bytes(), 0);

                let data_contract_create_serialized_transition = data_contract_create_transition
                    .serialize_to_bytes()
                    .expect("expected documents batch serialized state transition");

                let transaction = platform.drive.grove.start_transaction();

                let processing_result = platform
                    .platform
                    .process_raw_state_transitions(
                        &[data_contract_create_serialized_transition.clone()],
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
                    [StateTransitionExecutionResult::UnpaidConsensusError(
                        ConsensusError::BasicError(BasicError::InvalidTokenBaseSupplyError(_)),
                    )]
                );

                platform
                    .drive
                    .grove
                    .commit_transaction(transaction)
                    .unwrap()
                    .expect("expected to commit transaction");

                let token_balance = platform
                    .drive
                    .fetch_identity_token_balance(
                        token_id,
                        identity_id.to_buffer(),
                        None,
                        platform_version,
                    )
                    .expect("expected to fetch token balance");
                assert_eq!(token_balance, None);
            }

            #[tokio::test]
            #[ignore = "documents missing creation-time guard: base_supply > max_supply is currently allowed (no production guard exists). Such a token is created already over its cap, base_supply is immutable, and every mint is then blocked by TokenMintPastMaxSupplyError. Remove #[ignore] once the guard is added in data_contract_create/basic_structure (alongside the base_supply > i64::MAX check)."]
            async fn test_data_contract_creation_with_base_supply_over_max_supply_should_cause_error(
            ) {
                // INTENDED behavior: a contract whose base_supply exceeds its own
                // max_supply must be REJECTED at creation. Today there is no guard
                // comparing the two (the create validator only rejects
                // base_supply > i64::MAX, data_contract_create/basic_structure/v0/mod.rs),
                // so this currently FAILS: the contract is created with total supply equal
                // to base_supply, already over the cap. This is the real validation-path
                // analogue of the gap (it runs an actual DataContractCreateTransition
                // through process_raw_state_transitions, not the setup_contract helper).
                let platform_version = PlatformVersion::latest();
                let mut platform = TestPlatformBuilder::new()
                    .build_with_mock_rpc()
                    .set_genesis_state();

                let platform_state = platform.state.load();

                let (identity, signer, key) =
                    setup_identity(&mut platform, 958, dash_to_credits!(1.0));

                let mut data_contract = json_document_to_contract_with_ids(
                    "tests/supporting_files/contract/basic-token/basic-token.json",
                    None,
                    None,
                    false, //no need to validate the data contracts in tests for drive
                    platform_version,
                )
                .expect("expected to get json based contract");

                {
                    let token_config = data_contract
                        .tokens_mut()
                        .expect("expected tokens")
                        .get_mut(&0)
                        .expect("expected first token");
                    // base_supply (100_000) exceeds max_supply (50_000): inconsistent.
                    token_config.set_base_supply(100000);
                    token_config.set_max_supply(Some(50000));
                }

                let identity_id = identity.id();

                let data_contract_id = DataContract::generate_data_contract_id_v0(identity_id, 1);

                let data_contract_create_transition =
                    DataContractCreateTransition::new_from_data_contract(
                        data_contract,
                        1,
                        &identity.into_partial_identity_info(),
                        key.id(),
                        &signer,
                        platform_version,
                        None,
                    )
                    .await
                    .expect("expect to create data contract create transition");

                let token_id = calculate_token_id(data_contract_id.as_bytes(), 0);

                let serialized = data_contract_create_transition
                    .serialize_to_bytes()
                    .expect("expected to serialize");

                let transaction = platform.drive.grove.start_transaction();

                let processing_result = platform
                    .platform
                    .process_raw_state_transitions(
                        &[serialized],
                        &platform_state,
                        &BlockInfo::default(),
                        &transaction,
                        platform_version,
                        false,
                        None,
                    )
                    .expect("expected to process state transition");

                // INTENDED: creation is rejected during basic structure validation,
                // before paid execution can run.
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
                    .expect("expected to commit transaction");

                // INTENDED: the token must not exist, so its supply is absent (not the
                // over-cap value). This is non-vacuous: today the token IS created with
                // supply Some(100000), failing this assertion.
                let total_supply = platform
                    .drive
                    .fetch_token_total_supply(token_id, None, platform_version)
                    .expect("expected to fetch total supply");
                assert_eq!(total_supply, None);
            }

            #[tokio::test]
            async fn test_data_contract_creation_with_single_token_needing_group_that_does_not_exist(
            ) {
                let platform_version = PlatformVersion::latest();
                let mut platform = TestPlatformBuilder::new()
                    .build_with_mock_rpc()
                    .set_genesis_state();

                let platform_state = platform.state.load();

                let (identity, signer, key) =
                    setup_identity(&mut platform, 958, dash_to_credits!(1.0));

                let (identity_2, _, _) = setup_identity(&mut platform, 564, dash_to_credits!(0.1));

                let mut data_contract = json_document_to_contract_with_ids(
                    "tests/supporting_files/contract/basic-token/basic-token.json",
                    None,
                    None,
                    false, //no need to validate the data contracts in tests for drive
                    platform_version,
                )
                .expect("expected to get json based contract");

                let identity_id = identity.id();

                {
                    let groups = data_contract.groups_mut().expect("expected tokens");
                    groups.insert(
                        0,
                        Group::V0(GroupV0 {
                            members: [(identity.id(), 1), (identity_2.id(), 1)].into(),
                            required_power: 2,
                        }),
                    );
                    let token_config = data_contract
                        .tokens_mut()
                        .expect("expected tokens")
                        .get_mut(&0)
                        .expect("expected first token");
                    token_config.set_manual_minting_rules(ChangeControlRules::V0(
                        ChangeControlRulesV0 {
                            authorized_to_make_change: AuthorizedActionTakers::Group(0),
                            // We have no group at position 1, we should get an error
                            admin_action_takers: AuthorizedActionTakers::Group(1),
                            changing_authorized_action_takers_to_no_one_allowed: false,
                            changing_admin_action_takers_to_no_one_allowed: false,
                            self_changing_admin_action_takers_allowed: false,
                        },
                    ));
                }

                let data_contract_id = DataContract::generate_data_contract_id_v0(identity_id, 1);

                let token_id = calculate_token_id(data_contract_id.as_bytes(), 0);

                let data_contract_create_transition =
                    DataContractCreateTransition::new_from_data_contract(
                        data_contract,
                        1,
                        &identity.into_partial_identity_info(),
                        key.id(),
                        &signer,
                        platform_version,
                        None,
                    )
                    .await
                    .expect("expect to create documents batch transition");

                let data_contract_create_serialized_transition = data_contract_create_transition
                    .serialize_to_bytes()
                    .expect("expected documents batch serialized state transition");

                let transaction = platform.drive.grove.start_transaction();

                let processing_result = platform
                    .platform
                    .process_raw_state_transitions(
                        &[data_contract_create_serialized_transition.clone()],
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
                    [StateTransitionExecutionResult::UnpaidConsensusError(
                        ConsensusError::BasicError(BasicError::GroupPositionDoesNotExistError(_)),
                    )]
                );

                platform
                    .drive
                    .grove
                    .commit_transaction(transaction)
                    .unwrap()
                    .expect("expected to commit transaction");

                let token_balance = platform
                    .drive
                    .fetch_identity_token_balance(
                        token_id,
                        identity_id.to_buffer(),
                        None,
                        platform_version,
                    )
                    .expect("expected to fetch token balance");
                assert_eq!(token_balance, None);
            }

            #[tokio::test]
            async fn test_data_contract_creation_with_single_token_setting_main_group_that_does_not_exist(
            ) {
                let platform_version = PlatformVersion::latest();
                let mut platform = TestPlatformBuilder::new()
                    .build_with_mock_rpc()
                    .set_genesis_state();

                let platform_state = platform.state.load();

                let (identity, signer, key) =
                    setup_identity(&mut platform, 958, dash_to_credits!(1.0));

                let (identity_2, _, _) = setup_identity(&mut platform, 564, dash_to_credits!(0.1));

                let mut data_contract = json_document_to_contract_with_ids(
                    "tests/supporting_files/contract/basic-token/basic-token.json",
                    None,
                    None,
                    false, //no need to validate the data contracts in tests for drive
                    platform_version,
                )
                .expect("expected to get json based contract");

                let identity_id = identity.id();

                {
                    let groups = data_contract.groups_mut().expect("expected tokens");
                    groups.insert(
                        0,
                        Group::V0(GroupV0 {
                            members: [(identity.id(), 1), (identity_2.id(), 1)].into(),
                            required_power: 2,
                        }),
                    );
                    let token_config = data_contract
                        .tokens_mut()
                        .expect("expected tokens")
                        .get_mut(&0)
                        .expect("expected first token");
                    token_config.set_main_control_group(Some(1));
                    token_config.set_manual_minting_rules(ChangeControlRules::V0(
                        ChangeControlRulesV0 {
                            authorized_to_make_change: AuthorizedActionTakers::Group(0),
                            // We have no group at position 1, we should get an error
                            admin_action_takers: AuthorizedActionTakers::MainGroup,
                            changing_authorized_action_takers_to_no_one_allowed: false,
                            changing_admin_action_takers_to_no_one_allowed: false,
                            self_changing_admin_action_takers_allowed: false,
                        },
                    ));
                }

                let data_contract_id = DataContract::generate_data_contract_id_v0(identity_id, 1);

                let token_id = calculate_token_id(data_contract_id.as_bytes(), 0);

                let data_contract_create_transition =
                    DataContractCreateTransition::new_from_data_contract(
                        data_contract,
                        1,
                        &identity.into_partial_identity_info(),
                        key.id(),
                        &signer,
                        platform_version,
                        None,
                    )
                    .await
                    .expect("expect to create documents batch transition");

                let data_contract_create_serialized_transition = data_contract_create_transition
                    .serialize_to_bytes()
                    .expect("expected documents batch serialized state transition");

                let transaction = platform.drive.grove.start_transaction();

                let processing_result = platform
                    .platform
                    .process_raw_state_transitions(
                        &[data_contract_create_serialized_transition.clone()],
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
                    [StateTransitionExecutionResult::UnpaidConsensusError(
                        ConsensusError::BasicError(BasicError::GroupPositionDoesNotExistError(_)),
                    )]
                );

                platform
                    .drive
                    .grove
                    .commit_transaction(transaction)
                    .unwrap()
                    .expect("expected to commit transaction");

                let token_balance = platform
                    .drive
                    .fetch_identity_token_balance(
                        token_id,
                        identity_id.to_buffer(),
                        None,
                        platform_version,
                    )
                    .expect("expected to fetch token balance");
                assert_eq!(token_balance, None);
            }

            #[tokio::test]
            async fn test_data_contract_creation_with_single_token_setting_authorization_to_non_defined_main_group(
            ) {
                let platform_version = PlatformVersion::latest();
                let mut platform = TestPlatformBuilder::new()
                    .build_with_mock_rpc()
                    .set_genesis_state();

                let platform_state = platform.state.load();

                let (identity, signer, key) =
                    setup_identity(&mut platform, 958, dash_to_credits!(1.0));

                let (identity_2, _, _) = setup_identity(&mut platform, 564, dash_to_credits!(0.1));

                let mut data_contract = json_document_to_contract_with_ids(
                    "tests/supporting_files/contract/basic-token/basic-token.json",
                    None,
                    None,
                    false, //no need to validate the data contracts in tests for drive
                    platform_version,
                )
                .expect("expected to get json based contract");

                let identity_id = identity.id();

                {
                    let groups = data_contract.groups_mut().expect("expected tokens");
                    groups.insert(
                        0,
                        Group::V0(GroupV0 {
                            members: [(identity.id(), 1), (identity_2.id(), 1)].into(),
                            required_power: 2,
                        }),
                    );
                    let token_config = data_contract
                        .tokens_mut()
                        .expect("expected tokens")
                        .get_mut(&0)
                        .expect("expected first token");
                    token_config.set_manual_minting_rules(ChangeControlRules::V0(
                        ChangeControlRulesV0 {
                            authorized_to_make_change: AuthorizedActionTakers::MainGroup,
                            // We have no group at position 1, we should get an error
                            admin_action_takers: AuthorizedActionTakers::MainGroup,
                            changing_authorized_action_takers_to_no_one_allowed: false,
                            changing_admin_action_takers_to_no_one_allowed: false,
                            self_changing_admin_action_takers_allowed: false,
                        },
                    ));
                }

                let data_contract_id = DataContract::generate_data_contract_id_v0(identity_id, 1);

                let token_id = calculate_token_id(data_contract_id.as_bytes(), 0);

                let data_contract_create_transition =
                    DataContractCreateTransition::new_from_data_contract(
                        data_contract,
                        1,
                        &identity.into_partial_identity_info(),
                        key.id(),
                        &signer,
                        platform_version,
                        None,
                    )
                    .await
                    .expect("expect to create documents batch transition");

                let data_contract_create_serialized_transition = data_contract_create_transition
                    .serialize_to_bytes()
                    .expect("expected documents batch serialized state transition");

                let transaction = platform.drive.grove.start_transaction();

                let processing_result = platform
                    .platform
                    .process_raw_state_transitions(
                        &[data_contract_create_serialized_transition.clone()],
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
                    [StateTransitionExecutionResult::UnpaidConsensusError(
                        ConsensusError::BasicError(BasicError::MainGroupIsNotDefinedError(_)),
                    )]
                );

                platform
                    .drive
                    .grove
                    .commit_transaction(transaction)
                    .unwrap()
                    .expect("expected to commit transaction");

                let token_balance = platform
                    .drive
                    .fetch_identity_token_balance(
                        token_id,
                        identity_id.to_buffer(),
                        None,
                        platform_version,
                    )
                    .expect("expected to fetch token balance");
                assert_eq!(token_balance, None);
            }

            #[tokio::test]
            async fn test_data_contract_creation_with_single_token_setting_identifier_that_does_not_exist(
            ) {
                let platform_version = PlatformVersion::latest();
                let mut platform = TestPlatformBuilder::new()
                    .build_with_mock_rpc()
                    .set_genesis_state();

                let platform_state = platform.state.load();

                let (identity, signer, key) =
                    setup_identity(&mut platform, 958, dash_to_credits!(1.0));

                let mut data_contract = json_document_to_contract_with_ids(
                    "tests/supporting_files/contract/basic-token/basic-token.json",
                    None,
                    None,
                    false, //no need to validate the data contracts in tests for drive
                    platform_version,
                )
                .expect("expected to get json based contract");

                let identity_id = identity.id();

                {
                    let token_config = data_contract
                        .tokens_mut()
                        .expect("expected tokens")
                        .get_mut(&0)
                        .expect("expected first token");
                    token_config.set_manual_minting_rules(ChangeControlRules::V0(
                        ChangeControlRulesV0 {
                            authorized_to_make_change: AuthorizedActionTakers::Identity(
                                Identifier::from([4; 32]),
                            ),
                            // We have no group at position 1, we should get an error
                            admin_action_takers: AuthorizedActionTakers::ContractOwner,
                            changing_authorized_action_takers_to_no_one_allowed: false,
                            changing_admin_action_takers_to_no_one_allowed: false,
                            self_changing_admin_action_takers_allowed: false,
                        },
                    ));
                }

                let data_contract_id = DataContract::generate_data_contract_id_v0(identity_id, 1);

                let token_id = calculate_token_id(data_contract_id.as_bytes(), 0);

                let data_contract_create_transition =
                    DataContractCreateTransition::new_from_data_contract(
                        data_contract,
                        1,
                        &identity.into_partial_identity_info(),
                        key.id(),
                        &signer,
                        platform_version,
                        None,
                    )
                    .await
                    .expect("expect to create documents batch transition");

                let data_contract_create_serialized_transition = data_contract_create_transition
                    .serialize_to_bytes()
                    .expect("expected documents batch serialized state transition");

                let transaction = platform.drive.grove.start_transaction();

                let processing_result = platform
                    .platform
                    .process_raw_state_transitions(
                        &[data_contract_create_serialized_transition.clone()],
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
                    [StateTransitionExecutionResult::PaidConsensusError {
                        error: ConsensusError::StateError(
                            StateError::IdentityInTokenConfigurationNotFoundError(_)
                        ),
                        ..
                    }]
                );

                platform
                    .drive
                    .grove
                    .commit_transaction(transaction)
                    .unwrap()
                    .expect("expected to commit transaction");

                let token_balance = platform
                    .drive
                    .fetch_identity_token_balance(
                        token_id,
                        identity_id.to_buffer(),
                        None,
                        platform_version,
                    )
                    .expect("expected to fetch token balance");
                assert_eq!(token_balance, None);
            }

            #[tokio::test]
            async fn test_data_contract_creation_with_single_token_setting_minting_recipient_to_identity_that_does_not_exist(
            ) {
                let platform_version = PlatformVersion::latest();
                let mut platform = TestPlatformBuilder::new()
                    .build_with_mock_rpc()
                    .set_genesis_state();

                let platform_state = platform.state.load();

                let (identity, signer, key) =
                    setup_identity(&mut platform, 958, dash_to_credits!(1.0));

                let mut data_contract = json_document_to_contract_with_ids(
                    "tests/supporting_files/contract/basic-token/basic-token.json",
                    None,
                    None,
                    false, //no need to validate the data contracts in tests for drive
                    platform_version,
                )
                .expect("expected to get json based contract");

                let identity_id = identity.id();

                {
                    let token_config = data_contract
                        .tokens_mut()
                        .expect("expected tokens")
                        .get_mut(&0)
                        .expect("expected first token");
                    token_config
                        .distribution_rules_mut()
                        .set_new_tokens_destination_identity(Some(Identifier::from([4; 32])));
                }

                let data_contract_id = DataContract::generate_data_contract_id_v0(identity_id, 1);

                let token_id = calculate_token_id(data_contract_id.as_bytes(), 0);

                let data_contract_create_transition =
                    DataContractCreateTransition::new_from_data_contract(
                        data_contract,
                        1,
                        &identity.into_partial_identity_info(),
                        key.id(),
                        &signer,
                        platform_version,
                        None,
                    )
                    .await
                    .expect("expect to create documents batch transition");

                let data_contract_create_serialized_transition = data_contract_create_transition
                    .serialize_to_bytes()
                    .expect("expected documents batch serialized state transition");

                let transaction = platform.drive.grove.start_transaction();

                let processing_result = platform
                    .platform
                    .process_raw_state_transitions(
                        &[data_contract_create_serialized_transition.clone()],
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
                    [StateTransitionExecutionResult::PaidConsensusError {
                        error: ConsensusError::StateError(
                            StateError::IdentityInTokenConfigurationNotFoundError(_)
                        ),
                        ..
                    }]
                );

                platform
                    .drive
                    .grove
                    .commit_transaction(transaction)
                    .unwrap()
                    .expect("expected to commit transaction");

                let token_balance = platform
                    .drive
                    .fetch_identity_token_balance(
                        token_id,
                        identity_id.to_buffer(),
                        None,
                        platform_version,
                    )
                    .expect("expected to fetch token balance");
                assert_eq!(token_balance, None);
            }

            #[tokio::test]
            async fn test_data_contract_creation_with_single_token_setting_pre_programmed_distribution_to_identity_that_does_not_exist(
            ) {
                let platform_version = PlatformVersion::latest();
                let mut platform = TestPlatformBuilder::new()
                    .build_with_mock_rpc()
                    .set_genesis_state();

                let platform_state = platform.state.load();

                let (identity, signer, key) =
                    setup_identity(&mut platform, 958, dash_to_credits!(1.0));

                let mut data_contract = json_document_to_contract_with_ids(
                    "tests/supporting_files/contract/basic-token/basic-token.json",
                    None,
                    None,
                    false, //no need to validate the data contracts in tests for drive
                    platform_version,
                )
                .expect("expected to get json based contract");

                let (identity_2, _, _) = setup_identity(&mut platform, 5456, dash_to_credits!(0.1));

                let (identity_3, _, _) = setup_identity(&mut platform, 123, dash_to_credits!(0.1));

                let (identity_4, _, _) = setup_identity(&mut platform, 548, dash_to_credits!(0.1));

                let identity_id = identity.id();

                let base_supply_start_amount = 0;

                let token_config = data_contract
                    .tokens_mut()
                    .expect("expected tokens")
                    .get_mut(&0)
                    .expect("expected first token");
                token_config.set_base_supply(base_supply_start_amount);

                // Create a new BTreeMap to store distributions
                let mut distributions: BTreeMap<
                    TimestampMillis,
                    BTreeMap<Identifier, TokenAmount>,
                > = BTreeMap::new();

                // Create distributions for different timestamps
                distributions.insert(
                    1700000000000, // Example timestamp (milliseconds)
                    BTreeMap::from([
                        (identity.id(), 10),  // Identity 1 gets 10 tokens
                        (identity_2.id(), 5), // Identity 2 gets 5 tokens
                    ]),
                );

                distributions.insert(
                    1700005000000, // Another timestamp
                    BTreeMap::from([
                        (identity_3.id(), 15),          // Identity 3 gets 15 tokens
                        (identity_4.id(), 20),          // Identity 4 gets 20 tokens
                        (Identifier::new([6; 32]), 25), // Identifier does not exist
                    ]),
                );

                token_config
                    .distribution_rules_mut()
                    .set_pre_programmed_distribution(Some(TokenPreProgrammedDistribution::V0(
                        TokenPreProgrammedDistributionV0 {
                            distributions: distributions.clone(),
                        },
                    )));

                let data_contract_id = DataContract::generate_data_contract_id_v0(identity_id, 1);

                let token_id = calculate_token_id(data_contract_id.as_bytes(), 0);

                let data_contract_create_transition =
                    DataContractCreateTransition::new_from_data_contract(
                        data_contract,
                        1,
                        &identity.into_partial_identity_info(),
                        key.id(),
                        &signer,
                        platform_version,
                        None,
                    )
                    .await
                    .expect("expect to create documents batch transition");

                let data_contract_create_serialized_transition = data_contract_create_transition
                    .serialize_to_bytes()
                    .expect("expected documents batch serialized state transition");

                let transaction = platform.drive.grove.start_transaction();

                let processing_result = platform
                    .platform
                    .process_raw_state_transitions(
                        &[data_contract_create_serialized_transition.clone()],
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
                    [StateTransitionExecutionResult::PaidConsensusError {
                        error: ConsensusError::StateError(
                            StateError::IdentityInTokenConfigurationNotFoundError(_)
                        ),
                        ..
                    }]
                );

                platform
                    .drive
                    .grove
                    .commit_transaction(transaction)
                    .unwrap()
                    .expect("expected to commit transaction");

                let token_balance = platform
                    .drive
                    .fetch_identity_token_balance(
                        token_id,
                        identity_id.to_buffer(),
                        None,
                        platform_version,
                    )
                    .expect("expected to fetch token balance");
                assert_eq!(token_balance, None);
            }

            #[tokio::test]
            async fn test_data_contract_creation_with_single_token_setting_burn_of_external_token_not_allowed(
            ) {
                let platform_version = PlatformVersion::latest();
                let mut platform = TestPlatformBuilder::new()
                    .build_with_mock_rpc()
                    .set_genesis_state();

                let platform_state = platform.state.load();

                let (identity, contract_signer, contract_key) =
                    setup_identity(&mut platform, 958, dash_to_credits!(1.0));

                let (token_contract_owner_id, _, _) =
                    setup_identity(&mut platform, 11, dash_to_credits!(0.1));

                let (token_contract, _) = create_token_contract_with_owner_identity(
                    &mut platform,
                    token_contract_owner_id.id(),
                    None::<fn(&mut TokenConfiguration)>,
                    None,
                    None,
                    None,
                    platform_version,
                );

                let token_contract_id = token_contract.id();

                let mut data_contract = json_document_to_contract_with_ids(
                    "tests/supporting_files/contract/crypto-card-game/crypto-card-game-use-external-currency.json",
                    None,
                    None,
                    false, //no need to validate the data contracts in tests for drive
                    platform_version,
                )
                    .expect("expected to get json based contract");

                {
                    let document_type = data_contract
                        .document_types_mut()
                        .get_mut("card")
                        .expect("expected a document type with name card");
                    document_type.set_document_creation_token_cost(Some(DocumentActionTokenCost {
                        contract_id: Some(token_contract_id),
                        token_contract_position: 0,
                        token_amount: 5,
                        effect: DocumentActionTokenEffect::BurnToken,
                        gas_fees_paid_by: GasFeesPaidBy::DocumentOwner,
                        optional: false,
                    }));
                    let gas_fees_paid_by_int: u8 = GasFeesPaidBy::DocumentOwner.into();
                    let schema = document_type.schema_mut();
                    let token_cost = schema
                        .get_mut("tokenCost")
                        .expect("expected to get token cost")
                        .expect("expected token cost to be set");
                    let creation_token_cost = token_cost
                        .get_mut("create")
                        .expect("expected to get creation token cost")
                        .expect("expected creation token cost to be set");
                    creation_token_cost
                        .set_value("contractId", token_contract_id.into())
                        .expect("expected to set token contract id");
                    creation_token_cost
                        .set_value("tokenPosition", 0.into())
                        .expect("expected to set token position");
                    creation_token_cost
                        .set_value("amount", 5.into())
                        .expect("expected to set token amount");
                    creation_token_cost
                        .set_value(
                            "effect",
                            Value::U8(DocumentActionTokenEffect::BurnToken.into()),
                        )
                        .expect("expected to set token pay effect");
                    creation_token_cost
                        .set_value("gasFeesPaidBy", gas_fees_paid_by_int.into())
                        .expect("expected to set token amount");
                }

                let data_contract_create_transition =
                    DataContractCreateTransition::new_from_data_contract(
                        data_contract,
                        1,
                        &identity.into_partial_identity_info(),
                        contract_key.id(),
                        &contract_signer,
                        platform_version,
                        None,
                    )
                    .await
                    .expect("expect to create data contract create batch transition");

                let data_contract_create_serialized_transition = data_contract_create_transition
                    .serialize_to_bytes()
                    .expect("expected documents batch serialized state transition");

                let transaction = platform.drive.grove.start_transaction();

                let processing_result = platform
                    .platform
                    .process_raw_state_transitions(
                        &[data_contract_create_serialized_transition.clone()],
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
                    [StateTransitionExecutionResult::PaidConsensusError {
                        error: ConsensusError::BasicError(
                            BasicError::TokenPaymentByBurningOnlyAllowedOnInternalTokenError(_)
                        ),
                        ..
                    }]
                );

                platform
                    .drive
                    .grove
                    .commit_transaction(transaction)
                    .unwrap()
                    .expect("expected to commit transaction");
            }

            #[tokio::test]
            async fn test_data_contract_creation_with_single_token_setting_transfer_of_external_token_that_does_not_exist(
            ) {
                let platform_version = PlatformVersion::latest();
                let mut platform = TestPlatformBuilder::new()
                    .build_with_mock_rpc()
                    .set_genesis_state();

                let platform_state = platform.state.load();

                let (identity, contract_signer, contract_key) =
                    setup_identity(&mut platform, 958, dash_to_credits!(1.0));

                let mut data_contract = json_document_to_contract_with_ids(
                    "tests/supporting_files/contract/crypto-card-game/crypto-card-game-use-external-currency.json",
                    None,
                    None,
                    false, //no need to validate the data contracts in tests for drive
                    platform_version,
                )
                    .expect("expected to get json based contract");

                {
                    let document_type = data_contract
                        .document_types_mut()
                        .get_mut("card")
                        .expect("expected a document type with name card");
                    document_type.set_document_creation_token_cost(Some(DocumentActionTokenCost {
                        contract_id: Some(Identifier::new([0; 32])),
                        token_contract_position: 0,
                        token_amount: 5,
                        effect: DocumentActionTokenEffect::TransferTokenToContractOwner,
                        gas_fees_paid_by: GasFeesPaidBy::DocumentOwner,
                        optional: false,
                    }));
                    let gas_fees_paid_by_int: u8 = GasFeesPaidBy::DocumentOwner.into();
                    let schema = document_type.schema_mut();
                    let token_cost = schema
                        .get_mut("tokenCost")
                        .expect("expected to get token cost")
                        .expect("expected token cost to be set");
                    let creation_token_cost = token_cost
                        .get_mut("create")
                        .expect("expected to get creation token cost")
                        .expect("expected creation token cost to be set");
                    creation_token_cost
                        .set_value("contractId", Identifier::new([0; 32]).into())
                        .expect("expected to set token contract id");
                    creation_token_cost
                        .set_value("tokenPosition", 0.into())
                        .expect("expected to set token position");
                    creation_token_cost
                        .set_value("amount", 5.into())
                        .expect("expected to set token amount");
                    creation_token_cost
                        .set_value(
                            "effect",
                            Value::U8(
                                DocumentActionTokenEffect::TransferTokenToContractOwner.into(),
                            ),
                        )
                        .expect("expected to set token pay effect");
                    creation_token_cost
                        .set_value("gasFeesPaidBy", gas_fees_paid_by_int.into())
                        .expect("expected to set token amount");
                }

                let data_contract_create_transition =
                    DataContractCreateTransition::new_from_data_contract(
                        data_contract,
                        1,
                        &identity.into_partial_identity_info(),
                        contract_key.id(),
                        &contract_signer,
                        platform_version,
                        None,
                    )
                    .await
                    .expect("expect to create data contract create batch transition");

                let data_contract_create_serialized_transition = data_contract_create_transition
                    .serialize_to_bytes()
                    .expect("expected documents batch serialized state transition");

                let transaction = platform.drive.grove.start_transaction();

                let processing_result = platform
                    .platform
                    .process_raw_state_transitions(
                        &[data_contract_create_serialized_transition.clone()],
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
                    [StateTransitionExecutionResult::PaidConsensusError {
                        error: ConsensusError::StateError(StateError::DataContractNotFoundError(_)),
                        ..
                    }]
                );

                platform
                    .drive
                    .grove
                    .commit_transaction(transaction)
                    .unwrap()
                    .expect("expected to commit transaction");
            }

            #[tokio::test]
            async fn test_data_contract_creation_with_single_token_setting_transfer_of_external_token_that_does_not_exist_in_contract_that_does_exist(
            ) {
                let platform_version = PlatformVersion::latest();
                let mut platform = TestPlatformBuilder::new()
                    .build_with_mock_rpc()
                    .set_genesis_state();

                let platform_state = platform.state.load();

                let (identity, contract_signer, contract_key) =
                    setup_identity(&mut platform, 958, dash_to_credits!(1.0));

                let (token_contract_owner_id, _, _) =
                    setup_identity(&mut platform, 11, dash_to_credits!(0.1));

                let (token_contract, _) = create_token_contract_with_owner_identity(
                    &mut platform,
                    token_contract_owner_id.id(),
                    None::<fn(&mut TokenConfiguration)>,
                    None,
                    None,
                    None,
                    platform_version,
                );

                let token_contract_id = token_contract.id();

                let mut data_contract = json_document_to_contract_with_ids(
                    "tests/supporting_files/contract/crypto-card-game/crypto-card-game-use-external-currency.json",
                    None,
                    None,
                    false, //no need to validate the data contracts in tests for drive
                    platform_version,
                )
                    .expect("expected to get json based contract");

                {
                    let document_type = data_contract
                        .document_types_mut()
                        .get_mut("card")
                        .expect("expected a document type with name card");
                    document_type.set_document_creation_token_cost(Some(DocumentActionTokenCost {
                        contract_id: Some(token_contract_id),
                        token_contract_position: 4,
                        token_amount: 5,
                        effect: DocumentActionTokenEffect::TransferTokenToContractOwner,
                        gas_fees_paid_by: GasFeesPaidBy::DocumentOwner,
                        optional: false,
                    }));
                    let gas_fees_paid_by_int: u8 = GasFeesPaidBy::DocumentOwner.into();
                    let schema = document_type.schema_mut();
                    let token_cost = schema
                        .get_mut("tokenCost")
                        .expect("expected to get token cost")
                        .expect("expected token cost to be set");
                    let creation_token_cost = token_cost
                        .get_mut("create")
                        .expect("expected to get creation token cost")
                        .expect("expected creation token cost to be set");
                    creation_token_cost
                        .set_value("contractId", token_contract_id.into())
                        .expect("expected to set token contract id");
                    creation_token_cost
                        .set_value("tokenPosition", 4.into())
                        .expect("expected to set token position");
                    creation_token_cost
                        .set_value("amount", 5.into())
                        .expect("expected to set token amount");
                    creation_token_cost
                        .set_value(
                            "effect",
                            Value::U8(
                                DocumentActionTokenEffect::TransferTokenToContractOwner.into(),
                            ),
                        )
                        .expect("expected to set token pay effect");
                    creation_token_cost
                        .set_value("gasFeesPaidBy", gas_fees_paid_by_int.into())
                        .expect("expected to set token amount");
                }

                let data_contract_create_transition =
                    DataContractCreateTransition::new_from_data_contract(
                        data_contract,
                        1,
                        &identity.into_partial_identity_info(),
                        contract_key.id(),
                        &contract_signer,
                        platform_version,
                        None,
                    )
                    .await
                    .expect("expect to create data contract create batch transition");

                let data_contract_create_serialized_transition = data_contract_create_transition
                    .serialize_to_bytes()
                    .expect("expected documents batch serialized state transition");

                let transaction = platform.drive.grove.start_transaction();

                let processing_result = platform
                    .platform
                    .process_raw_state_transitions(
                        &[data_contract_create_serialized_transition.clone()],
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
                    [StateTransitionExecutionResult::PaidConsensusError {
                        error: ConsensusError::StateError(
                            StateError::InvalidTokenPositionStateError(_)
                        ),
                        ..
                    }]
                );

                platform
                    .drive
                    .grove
                    .commit_transaction(transaction)
                    .unwrap()
                    .expect("expected to commit transaction");
            }

            #[tokio::test]
            async fn test_data_contract_creation_with_single_token_with_invalid_perpetual_distribution_should_cause_error(
            ) {
                let platform_version = PlatformVersion::latest();
                let mut platform = TestPlatformBuilder::new()
                    .build_with_mock_rpc()
                    .set_genesis_state();

                let platform_state = platform.state.load();

                let (identity, signer, key) =
                    setup_identity(&mut platform, 958, dash_to_credits!(1.0));

                let mut data_contract = json_document_to_contract_with_ids(
                    "tests/supporting_files/contract/basic-token/basic-token.json",
                    None,
                    None,
                    false, //no need to validate the data contracts in tests for drive
                    platform_version,
                )
                .expect("expected to get json based contract");

                {
                    let token_config = data_contract
                        .tokens_mut()
                        .expect("expected tokens")
                        .get_mut(&0)
                        .expect("expected first token");
                    token_config
                        .distribution_rules_mut()
                        .set_perpetual_distribution(Some(TokenPerpetualDistribution::V0(
                            TokenPerpetualDistributionV0 {
                                distribution_type: RewardDistributionType::BlockBasedDistribution {
                                    interval: 100,
                                    function: DistributionFunction::Exponential {
                                        a: 0,
                                        d: 0,
                                        m: 0,
                                        n: 0,
                                        o: 0,
                                        start_moment: None,
                                        b: 0,
                                        min_value: None,
                                        max_value: None,
                                    },
                                },
                                // we give to identity 2
                                distribution_recipient: TokenDistributionRecipient::Identity(
                                    identity.id(),
                                ),
                            },
                        )));
                }

                let identity_id = identity.id();

                let data_contract_id = DataContract::generate_data_contract_id_v0(identity_id, 1);

                let data_contract_create_transition =
                    DataContractCreateTransition::new_from_data_contract(
                        data_contract,
                        1,
                        &identity.into_partial_identity_info(),
                        key.id(),
                        &signer,
                        platform_version,
                        None,
                    )
                    .await
                    .expect("expect to create documents batch transition");

                let token_id = calculate_token_id(data_contract_id.as_bytes(), 0);

                let data_contract_create_serialized_transition = data_contract_create_transition
                    .serialize_to_bytes()
                    .expect("expected documents batch serialized state transition");

                let transaction = platform.drive.grove.start_transaction();

                let processing_result = platform
                    .platform
                    .process_raw_state_transitions(
                        &[data_contract_create_serialized_transition.clone()],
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
                    [StateTransitionExecutionResult::UnpaidConsensusError(
                        ConsensusError::BasicError(
                            BasicError::InvalidTokenDistributionFunctionDivideByZeroError(_)
                        ),
                    )]
                );

                platform
                    .drive
                    .grove
                    .commit_transaction(transaction)
                    .unwrap()
                    .expect("expected to commit transaction");

                let token_balance = platform
                    .drive
                    .fetch_identity_token_balance(
                        token_id,
                        identity_id.to_buffer(),
                        None,
                        platform_version,
                    )
                    .expect("expected to fetch token balance");
                assert_eq!(token_balance, None);
            }

            /// A zero epoch interval registered fine up to protocol version 13 and then made
            /// every claim fail as an internal error; version 14 refuses it at registration.
            async fn register_token_with_zero_epoch_interval(
                protocol_version: dpp::version::ProtocolVersion,
            ) -> StateTransitionExecutionResult {
                let platform_version = PlatformVersion::get(protocol_version)
                    .expect("expected platform version for the requested protocol version");
                let mut platform = TestPlatformBuilder::new()
                    .with_initial_protocol_version(protocol_version)
                    .build_with_mock_rpc()
                    .set_genesis_state();

                let platform_state = platform.state.load();

                let (identity, signer, key) =
                    setup_identity(&mut platform, 958, dash_to_credits!(1.0));

                let mut data_contract = json_document_to_contract_with_ids(
                    "tests/supporting_files/contract/basic-token/basic-token.json",
                    None,
                    None,
                    false, //no need to validate the data contracts in tests for drive
                    platform_version,
                )
                .expect("expected to get json based contract");

                {
                    let token_config = data_contract
                        .tokens_mut()
                        .expect("expected tokens")
                        .get_mut(&0)
                        .expect("expected first token");
                    token_config
                        .distribution_rules_mut()
                        .set_perpetual_distribution(Some(TokenPerpetualDistribution::V0(
                            TokenPerpetualDistributionV0 {
                                distribution_type: RewardDistributionType::EpochBasedDistribution {
                                    interval: 0,
                                    function: DistributionFunction::FixedAmount { amount: 50 },
                                },
                                distribution_recipient: TokenDistributionRecipient::ContractOwner,
                            },
                        )));
                }

                let data_contract_create_transition =
                    DataContractCreateTransition::new_from_data_contract(
                        data_contract,
                        1,
                        &identity.into_partial_identity_info(),
                        key.id(),
                        &signer,
                        platform_version,
                        None,
                    )
                    .await
                    .expect("expect to create documents batch transition");

                let data_contract_create_serialized_transition = data_contract_create_transition
                    .serialize_to_bytes()
                    .expect("expected documents batch serialized state transition");

                let transaction = platform.drive.grove.start_transaction();

                let processing_result = platform
                    .platform
                    .process_raw_state_transitions(
                        &[data_contract_create_serialized_transition.clone()],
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
                    .expect("expected to commit transaction");

                processing_result
                    .execution_results()
                    .first()
                    .expect("expected one execution result")
                    .clone()
            }

            #[tokio::test]
            async fn should_reject_a_zero_epoch_interval_from_protocol_version_14() {
                assert_matches!(
                    register_token_with_zero_epoch_interval(
                        PlatformVersion::latest().protocol_version
                    )
                    .await,
                    StateTransitionExecutionResult::UnpaidConsensusError(
                        ConsensusError::BasicError(
                            BasicError::InvalidTokenDistributionEpochIntervalTooShortError(_)
                        ),
                    )
                );
            }

            #[tokio::test]
            async fn should_keep_registering_a_zero_epoch_interval_at_protocol_version_13() {
                assert_matches!(
                    register_token_with_zero_epoch_interval(13).await,
                    StateTransitionExecutionResult::SuccessfulExecution { .. }
                );
            }

            #[tokio::test]
            async fn test_data_contract_creation_with_single_token_with_random_perpetual_distribution_should_cause_error(
            ) {
                let platform_version = PlatformVersion::latest();
                let mut platform = TestPlatformBuilder::new()
                    .build_with_mock_rpc()
                    .set_genesis_state();

                let platform_state = platform.state.load();

                let (identity, signer, key) =
                    setup_identity(&mut platform, 958, dash_to_credits!(1.0));

                let mut data_contract = json_document_to_contract_with_ids(
                    "tests/supporting_files/contract/basic-token/basic-token.json",
                    None,
                    None,
                    false, //no need to validate the data contracts in tests for drive
                    platform_version,
                )
                .expect("expected to get json based contract");

                {
                    let token_config = data_contract
                        .tokens_mut()
                        .expect("expected tokens")
                        .get_mut(&0)
                        .expect("expected first token");
                    token_config
                        .distribution_rules_mut()
                        .set_perpetual_distribution(Some(TokenPerpetualDistribution::V0(
                            TokenPerpetualDistributionV0 {
                                distribution_type: RewardDistributionType::BlockBasedDistribution {
                                    interval: 100,
                                    function: DistributionFunction::Random { min: 0, max: 10 },
                                },
                                // we give to identity 2
                                distribution_recipient: TokenDistributionRecipient::Identity(
                                    identity.id(),
                                ),
                            },
                        )));
                }

                let identity_id = identity.id();

                let data_contract_id = DataContract::generate_data_contract_id_v0(identity_id, 1);

                let data_contract_create_transition =
                    DataContractCreateTransition::new_from_data_contract(
                        data_contract,
                        1,
                        &identity.into_partial_identity_info(),
                        key.id(),
                        &signer,
                        platform_version,
                        None,
                    )
                    .await
                    .expect("expect to create documents batch transition");

                let token_id = calculate_token_id(data_contract_id.as_bytes(), 0);

                let data_contract_create_serialized_transition = data_contract_create_transition
                    .serialize_to_bytes()
                    .expect("expected documents batch serialized state transition");

                let transaction = platform.drive.grove.start_transaction();

                let processing_result = platform
                    .platform
                    .process_raw_state_transitions(
                        &[data_contract_create_serialized_transition.clone()],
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
                    [StateTransitionExecutionResult::UnpaidConsensusError(
                        ConsensusError::BasicError(BasicError::UnsupportedFeatureError(_)),
                    )]
                );

                platform
                    .drive
                    .grove
                    .commit_transaction(transaction)
                    .unwrap()
                    .expect("expected to commit transaction");

                let token_balance = platform
                    .drive
                    .fetch_identity_token_balance(
                        token_id,
                        identity_id.to_buffer(),
                        None,
                        platform_version,
                    )
                    .expect("expected to fetch token balance");
                assert_eq!(token_balance, None);
            }
        }
    }

    /// A non-transferable token (protocol version 14) may pay only for its own contract's
    /// documents, and only by being burned; it cannot have a shielded pool.
    mod non_transferable_tokens {
        use super::*;
        use crate::execution::validation::state_transition::tests::make_token_non_transferable;
        use crate::rpc::core::MockCoreRPCLike;
        use crate::test::helpers::setup::TempPlatform;
        use dpp::consensus::codes::ErrorWithCode;
        use dpp::consensus::state::state_error::StateError;
        use dpp::data_contract::associated_token::token_configuration::accessors::v1::TokenConfigurationV1Setters;

        /// Registers the card game with its gold token (position 0) changed by
        /// `modify_gold_token`, and the card's create cost set to `card_cost` in both the parsed
        /// type and its schema. The fixture's purchase cost, which pays the owner in gold too, is
        /// taken out so that the create cost is the only one charging gold.
        async fn register_card_game(
            platform: &mut TempPlatform<MockCoreRPCLike>,
            modify_gold_token: impl FnOnce(&mut TokenConfiguration),
            card_cost: DocumentActionTokenCost,
            platform_version: &PlatformVersion,
        ) -> Vec<StateTransitionExecutionResult> {
            let platform_state = platform.state.load();

            let (identity, contract_signer, contract_key) =
                setup_identity(platform, 958, dash_to_credits!(1.0));

            let mut data_contract = json_document_to_contract_with_ids(
                "tests/supporting_files/contract/crypto-card-game/crypto-card-game-in-game-currency.json",
                None,
                None,
                false, //no need to validate the data contracts in tests for drive
                platform_version,
            )
            .expect("expected to get json based contract");

            modify_gold_token(
                data_contract
                    .tokens_mut()
                    .expect("expected tokens")
                    .get_mut(&0)
                    .expect("expected the gold token"),
            );

            {
                let document_type = data_contract
                    .document_types_mut()
                    .get_mut("card")
                    .expect("expected a document type with name card");
                document_type.set_document_creation_token_cost(Some(card_cost));
                document_type.set_document_purchase_token_cost(None);
                let gas_fees_paid_by_int: u8 = card_cost.gas_fees_paid_by.into();
                let token_cost = document_type
                    .schema_mut()
                    .get_mut("tokenCost")
                    .expect("expected to get token cost")
                    .expect("expected token cost to be set");
                token_cost
                    .as_map_mut()
                    .expect("expected token cost to be a map")
                    .retain(|(action, _)| action.as_text() != Some("purchase"));
                let creation_token_cost = token_cost
                    .get_mut("create")
                    .expect("expected to get creation token cost")
                    .expect("expected creation token cost to be set");
                if let Some(contract_id) = card_cost.contract_id {
                    creation_token_cost
                        .set_value("contractId", contract_id.into())
                        .expect("expected to set token contract id");
                }
                creation_token_cost
                    .set_value("tokenPosition", card_cost.token_contract_position.into())
                    .expect("expected to set token position");
                creation_token_cost
                    .set_value("amount", card_cost.token_amount.into())
                    .expect("expected to set token amount");
                creation_token_cost
                    .set_value("effect", Value::U8(card_cost.effect.into()))
                    .expect("expected to set token pay effect");
                creation_token_cost
                    .set_value("gasFeesPaidBy", gas_fees_paid_by_int.into())
                    .expect("expected to set gas fees paid by");
            }

            let data_contract_create_transition =
                DataContractCreateTransition::new_from_data_contract(
                    data_contract,
                    1,
                    &identity.into_partial_identity_info(),
                    contract_key.id(),
                    &contract_signer,
                    platform_version,
                    None,
                )
                .await
                .expect("expect to create data contract create transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[data_contract_create_transition
                        .serialize_to_bytes()
                        .expect("expected serialized state transition")],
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
                .expect("expected to commit transaction");

            processing_result.execution_results().to_vec()
        }

        fn own_gold_cost(effect: DocumentActionTokenEffect) -> DocumentActionTokenCost {
            DocumentActionTokenCost {
                contract_id: None,
                token_contract_position: 0,
                token_amount: 5,
                effect,
                gas_fees_paid_by: GasFeesPaidBy::DocumentOwner,
                optional: false,
            }
        }

        /// The in-place edits behind these refusals (the token cost parser and the create and
        /// update state validation 0) cannot change protocol version 13: a non-transferable
        /// token is a format 1 configuration, which the pre-activation gate refuses there,
        /// unpaid, before any of them runs.
        #[tokio::test]
        async fn should_still_refuse_a_non_transferable_token_as_an_unsupported_format_at_protocol_version_13(
        ) {
            let platform_version = PlatformVersion::get(13).expect("expected protocol version 13");
            let mut platform = TestPlatformBuilder::new()
                .with_initial_protocol_version(13)
                .build_with_mock_rpc()
                .set_genesis_state();

            let results = register_card_game(
                &mut platform,
                make_token_non_transferable,
                own_gold_cost(DocumentActionTokenEffect::TransferTokenToContractOwner),
                platform_version,
            )
            .await;

            assert_matches!(
                results.as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(BasicError::UnsupportedVersionError(error))
                )] if error.received_version() == 1 && error.max_version() == 0
            );
        }

        #[tokio::test]
        async fn should_register_a_contract_burning_its_own_non_transferable_token() {
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();

            let results = register_card_game(
                &mut platform,
                make_token_non_transferable,
                own_gold_cost(DocumentActionTokenEffect::BurnToken),
                PlatformVersion::latest(),
            )
            .await;

            assert_matches!(
                results.as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
        }

        #[tokio::test]
        async fn should_refuse_a_contract_paying_its_own_non_transferable_token_to_its_owner() {
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();

            let results = register_card_game(
                &mut platform,
                make_token_non_transferable,
                own_gold_cost(DocumentActionTokenEffect::TransferTokenToContractOwner),
                PlatformVersion::latest(),
            )
            .await;

            assert_matches!(
                results.as_slice(),
                [StateTransitionExecutionResult::PaidConsensusError {
                    error: error @ ConsensusError::BasicError(
                        BasicError::NonTransferableTokenPaymentMustBurnError(inner)
                    ),
                    ..
                }] if inner.token_contract_position() == 0
                    && inner.action() == "create"
                    && error.code() == 10280
            );
        }

        #[tokio::test]
        async fn should_refuse_a_contract_paying_an_external_non_transferable_token() {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();

            let (token_contract_owner, _, _) =
                setup_identity(&mut platform, 11, dash_to_credits!(0.1));
            let (token_contract, token_id) = create_token_contract_with_owner_identity(
                &mut platform,
                token_contract_owner.id(),
                Some(make_token_non_transferable),
                None,
                None,
                None,
                platform_version,
            );

            let results = register_card_game(
                &mut platform,
                |_| {},
                DocumentActionTokenCost {
                    contract_id: Some(token_contract.id()),
                    token_contract_position: 0,
                    token_amount: 5,
                    effect: DocumentActionTokenEffect::TransferTokenToContractOwner,
                    gas_fees_paid_by: GasFeesPaidBy::DocumentOwner,
                    optional: false,
                },
                PlatformVersion::latest(),
            )
            .await;

            assert_matches!(
                results.as_slice(),
                [StateTransitionExecutionResult::PaidConsensusError {
                    error: error @ ConsensusError::StateError(
                        StateError::TokenNotTransferableError(inner)
                    ),
                    ..
                }] if *inner.token_id() == token_id
                    && inner.action() == "document type card's create token cost (it pays the contract owner)"
                    && error.code() == 40726
            );
        }

        #[tokio::test]
        async fn should_refuse_a_non_transferable_token_with_a_shielded_pool_unpaid() {
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();

            let results = register_card_game(
                &mut platform,
                |gold| {
                    gold.set_has_shielded_pool(true);
                    gold.set_transferable(false);
                },
                own_gold_cost(DocumentActionTokenEffect::BurnToken),
                PlatformVersion::latest(),
            )
            .await;

            assert_matches!(
                results.as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    error @ ConsensusError::BasicError(
                        BasicError::NonTransferableTokenShieldedPoolError(inner)
                    )
                )] if inner.token_contract_position() == 0 && error.code() == 10279
            );
        }
    }

    mod group_errors {
        use super::*;
        #[tokio::test]
        async fn test_data_contract_creation_with_non_contiguous_groups_should_error() {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();

            let platform_state = platform.state.load();

            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));

            let (identity_2, _, _) = setup_identity(&mut platform, 234, dash_to_credits!(0.1));

            let (identity_3, _, _) = setup_identity(&mut platform, 45, dash_to_credits!(0.1));

            let mut data_contract = json_document_to_contract_with_ids(
                "tests/supporting_files/contract/basic-token/basic-token.json",
                None,
                None,
                false, //no need to validate the data contracts in tests for drive
                platform_version,
            )
            .expect("expected to get json based contract");

            let identity_id = identity.id();

            let base_supply_start_amount = 0;

            {
                let groups = data_contract.groups_mut().expect("expected tokens");
                groups.insert(
                    0,
                    Group::V0(GroupV0 {
                        members: [(identity.id(), 1), (identity_2.id(), 1)].into(),
                        required_power: 2,
                    }),
                );
                groups.insert(
                    2,
                    Group::V0(GroupV0 {
                        members: [
                            (identity.id(), 1),
                            (identity_3.id(), 1),
                            (identity_2.id(), 2),
                        ]
                        .into(),
                        required_power: 2,
                    }),
                );
                let token_config = data_contract
                    .tokens_mut()
                    .expect("expected tokens")
                    .get_mut(&0)
                    .expect("expected first token");
                token_config.set_main_control_group(Some(2));
                token_config.set_base_supply(base_supply_start_amount);
                token_config.set_manual_minting_rules(ChangeControlRules::V0(
                    ChangeControlRulesV0 {
                        authorized_to_make_change: AuthorizedActionTakers::Group(0),
                        // We have no group at position 1, we should get an error
                        admin_action_takers: AuthorizedActionTakers::MainGroup,
                        changing_authorized_action_takers_to_no_one_allowed: false,
                        changing_admin_action_takers_to_no_one_allowed: false,
                        self_changing_admin_action_takers_allowed: false,
                    },
                ));
            }

            let data_contract_id = DataContract::generate_data_contract_id_v0(identity_id, 1);

            let token_id = calculate_token_id(data_contract_id.as_bytes(), 0);

            let data_contract_create_transition =
                DataContractCreateTransition::new_from_data_contract(
                    data_contract,
                    1,
                    &identity.into_partial_identity_info(),
                    key.id(),
                    &signer,
                    platform_version,
                    None,
                )
                .await
                .expect("expect to create documents batch transition");

            let data_contract_create_serialized_transition = data_contract_create_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[data_contract_create_serialized_transition.clone()],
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
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(
                        BasicError::NonContiguousContractGroupPositionsError(_)
                    ),
                )]
            );

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");

            let token_balance = platform
                .drive
                .fetch_identity_token_balance(
                    token_id,
                    identity_id.to_buffer(),
                    None,
                    platform_version,
                )
                .expect("expected to fetch token balance");
            assert_eq!(token_balance, None);
        }

        #[tokio::test]
        async fn test_data_contract_creation_with_group_with_member_with_zero_power_should_error() {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();

            let platform_state = platform.state.load();

            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));

            let (identity_2, _, _) = setup_identity(&mut platform, 234, dash_to_credits!(0.1));

            let (identity_3, _, _) = setup_identity(&mut platform, 45, dash_to_credits!(0.1));

            let mut data_contract = json_document_to_contract_with_ids(
                "tests/supporting_files/contract/basic-token/basic-token.json",
                None,
                None,
                false, //no need to validate the data contracts in tests for drive
                platform_version,
            )
            .expect("expected to get json based contract");

            let identity_id = identity.id();

            let base_supply_start_amount = 0;

            {
                let groups = data_contract.groups_mut().expect("expected tokens");
                groups.insert(
                    0,
                    Group::V0(GroupV0 {
                        members: [(identity.id(), 1), (identity_2.id(), 1)].into(),
                        required_power: 2,
                    }),
                );
                groups.insert(
                    1,
                    Group::V0(GroupV0 {
                        members: [
                            (identity.id(), 1),
                            (identity_3.id(), 0), //error
                            (identity_2.id(), 2),
                        ]
                        .into(),
                        required_power: 2,
                    }),
                );
                let token_config = data_contract
                    .tokens_mut()
                    .expect("expected tokens")
                    .get_mut(&0)
                    .expect("expected first token");
                token_config.set_main_control_group(Some(1));
                token_config.set_base_supply(base_supply_start_amount);
                token_config.set_manual_minting_rules(ChangeControlRules::V0(
                    ChangeControlRulesV0 {
                        authorized_to_make_change: AuthorizedActionTakers::Group(0),
                        admin_action_takers: AuthorizedActionTakers::MainGroup,
                        changing_authorized_action_takers_to_no_one_allowed: false,
                        changing_admin_action_takers_to_no_one_allowed: false,
                        self_changing_admin_action_takers_allowed: false,
                    },
                ));
            }

            let data_contract_id = DataContract::generate_data_contract_id_v0(identity_id, 1);

            let token_id = calculate_token_id(data_contract_id.as_bytes(), 0);

            let data_contract_create_transition =
                DataContractCreateTransition::new_from_data_contract(
                    data_contract,
                    1,
                    &identity.into_partial_identity_info(),
                    key.id(),
                    &signer,
                    platform_version,
                    None,
                )
                .await
                .expect("expect to create documents batch transition");

            let data_contract_create_serialized_transition = data_contract_create_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[data_contract_create_serialized_transition.clone()],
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
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(BasicError::GroupMemberHasPowerOfZeroError(_)),
                )]
            );

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");

            let token_balance = platform
                .drive
                .fetch_identity_token_balance(
                    token_id,
                    identity_id.to_buffer(),
                    None,
                    platform_version,
                )
                .expect("expected to fetch token balance");
            assert_eq!(token_balance, None);
        }

        #[tokio::test]
        async fn test_data_contract_creation_with_group_with_single_member_should_error() {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();

            let platform_state = platform.state.load();

            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));

            let mut data_contract = json_document_to_contract_with_ids(
                "tests/supporting_files/contract/basic-token/basic-token.json",
                None,
                None,
                false, //no need to validate the data contracts in tests for drive
                platform_version,
            )
            .expect("expected to get json based contract");

            let identity_id = identity.id();

            let base_supply_start_amount = 0;

            {
                let groups = data_contract.groups_mut().expect("expected tokens");
                groups.insert(
                    0,
                    Group::V0(GroupV0 {
                        members: [(identity.id(), 1)].into(),
                        required_power: 1,
                    }),
                );
                let token_config = data_contract
                    .tokens_mut()
                    .expect("expected tokens")
                    .get_mut(&0)
                    .expect("expected first token");
                token_config.set_main_control_group(Some(0));
                token_config.set_base_supply(base_supply_start_amount);
                token_config.set_manual_minting_rules(ChangeControlRules::V0(
                    ChangeControlRulesV0 {
                        authorized_to_make_change: AuthorizedActionTakers::Group(0),
                        admin_action_takers: AuthorizedActionTakers::MainGroup,
                        changing_authorized_action_takers_to_no_one_allowed: false,
                        changing_admin_action_takers_to_no_one_allowed: false,
                        self_changing_admin_action_takers_allowed: false,
                    },
                ));
            }

            let data_contract_id = DataContract::generate_data_contract_id_v0(identity_id, 1);

            let token_id = calculate_token_id(data_contract_id.as_bytes(), 0);

            let data_contract_create_transition =
                DataContractCreateTransition::new_from_data_contract(
                    data_contract,
                    1,
                    &identity.into_partial_identity_info(),
                    key.id(),
                    &signer,
                    platform_version,
                    None,
                )
                .await
                .expect("expect to create documents batch transition");

            let data_contract_create_serialized_transition = data_contract_create_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[data_contract_create_serialized_transition.clone()],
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
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(BasicError::GroupHasTooFewMembersError(_)),
                )]
            );

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");

            let token_balance = platform
                .drive
                .fetch_identity_token_balance(
                    token_id,
                    identity_id.to_buffer(),
                    None,
                    platform_version,
                )
                .expect("expected to fetch token balance");
            assert_eq!(token_balance, None);
        }

        #[tokio::test]
        async fn test_data_contract_creation_with_group_with_member_with_too_big_power_should_error(
        ) {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();

            let platform_state = platform.state.load();

            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));

            let (identity_2, _, _) = setup_identity(&mut platform, 234, dash_to_credits!(0.1));

            let (identity_3, _, _) = setup_identity(&mut platform, 45, dash_to_credits!(0.1));

            let mut data_contract = json_document_to_contract_with_ids(
                "tests/supporting_files/contract/basic-token/basic-token.json",
                None,
                None,
                false, //no need to validate the data contracts in tests for drive
                platform_version,
            )
            .expect("expected to get json based contract");

            let identity_id = identity.id();

            let base_supply_start_amount = 0;

            {
                let groups = data_contract.groups_mut().expect("expected tokens");
                groups.insert(
                    0,
                    Group::V0(GroupV0 {
                        members: [(identity.id(), 1), (identity_2.id(), 1)].into(),
                        required_power: 2,
                    }),
                );
                groups.insert(
                    1,
                    Group::V0(GroupV0 {
                        members: [
                            (identity.id(), 50000),
                            (identity_3.id(), 100000), //error
                            (identity_2.id(), 50000),
                        ]
                        .into(),
                        required_power: 100000,
                    }),
                );
                let token_config = data_contract
                    .tokens_mut()
                    .expect("expected tokens")
                    .get_mut(&0)
                    .expect("expected first token");
                token_config.set_main_control_group(Some(1));
                token_config.set_base_supply(base_supply_start_amount);
                token_config.set_manual_minting_rules(ChangeControlRules::V0(
                    ChangeControlRulesV0 {
                        authorized_to_make_change: AuthorizedActionTakers::Group(0),
                        admin_action_takers: AuthorizedActionTakers::MainGroup,
                        changing_authorized_action_takers_to_no_one_allowed: false,
                        changing_admin_action_takers_to_no_one_allowed: false,
                        self_changing_admin_action_takers_allowed: false,
                    },
                ));
            }

            let data_contract_id = DataContract::generate_data_contract_id_v0(identity_id, 1);

            let token_id = calculate_token_id(data_contract_id.as_bytes(), 0);

            let data_contract_create_transition =
                DataContractCreateTransition::new_from_data_contract(
                    data_contract,
                    1,
                    &identity.into_partial_identity_info(),
                    key.id(),
                    &signer,
                    platform_version,
                    None,
                )
                .await
                .expect("expect to create documents batch transition");

            let data_contract_create_serialized_transition = data_contract_create_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[data_contract_create_serialized_transition.clone()],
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
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(BasicError::GroupMemberHasPowerOverLimitError(_)),
                )]
            );

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");

            let token_balance = platform
                .drive
                .fetch_identity_token_balance(
                    token_id,
                    identity_id.to_buffer(),
                    None,
                    platform_version,
                )
                .expect("expected to fetch token balance");
            assert_eq!(token_balance, None);
        }

        #[tokio::test]
        async fn test_data_contract_creation_with_group_with_member_with_power_over_required_should_error(
        ) {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();

            let platform_state = platform.state.load();

            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));

            let (identity_2, _, _) = setup_identity(&mut platform, 234, dash_to_credits!(0.1));

            let (identity_3, _, _) = setup_identity(&mut platform, 45, dash_to_credits!(0.1));

            let mut data_contract = json_document_to_contract_with_ids(
                "tests/supporting_files/contract/basic-token/basic-token.json",
                None,
                None,
                false, //no need to validate the data contracts in tests for drive
                platform_version,
            )
            .expect("expected to get json based contract");

            let identity_id = identity.id();

            let base_supply_start_amount = 0;

            {
                let groups = data_contract.groups_mut().expect("expected tokens");
                groups.insert(
                    0,
                    Group::V0(GroupV0 {
                        members: [(identity.id(), 1), (identity_2.id(), 1)].into(),
                        required_power: 2,
                    }),
                );
                groups.insert(
                    1,
                    Group::V0(GroupV0 {
                        members: [
                            (identity.id(), 3),
                            (identity_3.id(), 6), //error
                            (identity_2.id(), 3),
                        ]
                        .into(),
                        required_power: 5,
                    }),
                );
                let token_config = data_contract
                    .tokens_mut()
                    .expect("expected tokens")
                    .get_mut(&0)
                    .expect("expected first token");
                token_config.set_main_control_group(Some(1));
                token_config.set_base_supply(base_supply_start_amount);
                token_config.set_manual_minting_rules(ChangeControlRules::V0(
                    ChangeControlRulesV0 {
                        authorized_to_make_change: AuthorizedActionTakers::Group(0),
                        admin_action_takers: AuthorizedActionTakers::MainGroup,
                        changing_authorized_action_takers_to_no_one_allowed: false,
                        changing_admin_action_takers_to_no_one_allowed: false,
                        self_changing_admin_action_takers_allowed: false,
                    },
                ));
            }

            let data_contract_id = DataContract::generate_data_contract_id_v0(identity_id, 1);

            let token_id = calculate_token_id(data_contract_id.as_bytes(), 0);

            let data_contract_create_transition =
                DataContractCreateTransition::new_from_data_contract(
                    data_contract,
                    1,
                    &identity.into_partial_identity_info(),
                    key.id(),
                    &signer,
                    platform_version,
                    None,
                )
                .await
                .expect("expect to create documents batch transition");

            let data_contract_create_serialized_transition = data_contract_create_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[data_contract_create_serialized_transition.clone()],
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
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(BasicError::GroupMemberHasPowerOverLimitError(_)),
                )]
            );

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");

            let token_balance = platform
                .drive
                .fetch_identity_token_balance(
                    token_id,
                    identity_id.to_buffer(),
                    None,
                    platform_version,
                )
                .expect("expected to fetch token balance");
            assert_eq!(token_balance, None);
        }

        #[tokio::test]
        async fn test_dcc_group_with_member_power_not_reaching_threshold() {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();

            let platform_state = platform.state.load();

            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));

            let (identity_2, _, _) = setup_identity(&mut platform, 234, dash_to_credits!(0.1));

            let (identity_3, _, _) = setup_identity(&mut platform, 45, dash_to_credits!(0.1));

            let mut data_contract = json_document_to_contract_with_ids(
                "tests/supporting_files/contract/basic-token/basic-token.json",
                None,
                None,
                false, //no need to validate the data contracts in tests for drive
                platform_version,
            )
            .expect("expected to get json based contract");

            let identity_id = identity.id();

            let base_supply_start_amount = 0;

            {
                let groups = data_contract.groups_mut().expect("expected tokens");
                groups.insert(
                    0,
                    Group::V0(GroupV0 {
                        members: [(identity.id(), 1), (identity_2.id(), 1)].into(),
                        required_power: 2,
                    }),
                );
                groups.insert(
                    1,
                    Group::V0(GroupV0 {
                        members: [
                            (identity.id(), 1),
                            (identity_3.id(), 1),
                            (identity_2.id(), 1),
                        ]
                        .into(),
                        required_power: 5, // 1 + 1 + 1 < 5 so we should error
                    }),
                );
                let token_config = data_contract
                    .tokens_mut()
                    .expect("expected tokens")
                    .get_mut(&0)
                    .expect("expected first token");
                token_config.set_main_control_group(Some(1));
                token_config.set_base_supply(base_supply_start_amount);
                token_config.set_manual_minting_rules(ChangeControlRules::V0(
                    ChangeControlRulesV0 {
                        authorized_to_make_change: AuthorizedActionTakers::Group(0),
                        admin_action_takers: AuthorizedActionTakers::MainGroup,
                        changing_authorized_action_takers_to_no_one_allowed: false,
                        changing_admin_action_takers_to_no_one_allowed: false,
                        self_changing_admin_action_takers_allowed: false,
                    },
                ));
            }

            let data_contract_id = DataContract::generate_data_contract_id_v0(identity_id, 1);

            let token_id = calculate_token_id(data_contract_id.as_bytes(), 0);

            let data_contract_create_transition =
                DataContractCreateTransition::new_from_data_contract(
                    data_contract,
                    1,
                    &identity.into_partial_identity_info(),
                    key.id(),
                    &signer,
                    platform_version,
                    None,
                )
                .await
                .expect("expect to create documents batch transition");

            let data_contract_create_serialized_transition = data_contract_create_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[data_contract_create_serialized_transition.clone()],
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
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(BasicError::GroupTotalPowerLessThanRequiredError(_)),
                )]
            );

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");

            let token_balance = platform
                .drive
                .fetch_identity_token_balance(
                    token_id,
                    identity_id.to_buffer(),
                    None,
                    platform_version,
                )
                .expect("expected to fetch token balance");
            assert_eq!(token_balance, None);
        }

        #[tokio::test]
        async fn test_dcc_group_with_non_unilateral_member_power_not_reaching_threshold() {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();

            let platform_state = platform.state.load();

            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));

            let (identity_2, _, _) = setup_identity(&mut platform, 234, dash_to_credits!(0.1));

            let (identity_3, _, _) = setup_identity(&mut platform, 45, dash_to_credits!(0.1));

            let mut data_contract = json_document_to_contract_with_ids(
                "tests/supporting_files/contract/basic-token/basic-token.json",
                None,
                None,
                false, //no need to validate the data contracts in tests for drive
                platform_version,
            )
            .expect("expected to get json based contract");

            let identity_id = identity.id();

            let base_supply_start_amount = 0;

            {
                let groups = data_contract.groups_mut().expect("expected tokens");
                groups.insert(
                    0,
                    Group::V0(GroupV0 {
                        members: [(identity.id(), 1), (identity_2.id(), 1)].into(),
                        required_power: 2,
                    }),
                );
                groups.insert(
                    1,
                    Group::V0(GroupV0 {
                        members: [
                            (identity.id(), 1),
                            (identity_3.id(), 5),
                            (identity_2.id(), 1),
                        ]
                        .into(),
                        required_power: 5, // 1 + 1 < 5 so we should error
                    }),
                );
                let token_config = data_contract
                    .tokens_mut()
                    .expect("expected tokens")
                    .get_mut(&0)
                    .expect("expected first token");
                token_config.set_main_control_group(Some(1));
                token_config.set_base_supply(base_supply_start_amount);
                token_config.set_manual_minting_rules(ChangeControlRules::V0(
                    ChangeControlRulesV0 {
                        authorized_to_make_change: AuthorizedActionTakers::Group(0),
                        admin_action_takers: AuthorizedActionTakers::MainGroup,
                        changing_authorized_action_takers_to_no_one_allowed: false,
                        changing_admin_action_takers_to_no_one_allowed: false,
                        self_changing_admin_action_takers_allowed: false,
                    },
                ));
            }

            let data_contract_id = DataContract::generate_data_contract_id_v0(identity_id, 1);

            let token_id = calculate_token_id(data_contract_id.as_bytes(), 0);

            let data_contract_create_transition =
                DataContractCreateTransition::new_from_data_contract(
                    data_contract,
                    1,
                    &identity.into_partial_identity_info(),
                    key.id(),
                    &signer,
                    platform_version,
                    None,
                )
                .await
                .expect("expect to create documents batch transition");

            let data_contract_create_serialized_transition = data_contract_create_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[data_contract_create_serialized_transition.clone()],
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
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(
                        BasicError::GroupNonUnilateralMemberPowerHasLessThanRequiredPowerError(_)
                    ),
                )]
            );

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");

            let token_balance = platform
                .drive
                .fetch_identity_token_balance(
                    token_id,
                    identity_id.to_buffer(),
                    None,
                    platform_version,
                )
                .expect("expected to fetch token balance");
            assert_eq!(token_balance, None);
        }
    }

    mod keywords {
        use super::*;
        use dpp::{
            data_contract::conversion::value::v0::DataContractValueConversionMethodsV0,
            data_contracts::SystemDataContract, document::DocumentV0Getters,
            platform_value::string_encoding::Encoding,
            system_data_contracts::load_system_data_contract,
        };
        use drive::{
            drive::document::query::QueryDocumentsOutcomeV0Methods, query::DriveDocumentQuery,
        };

        #[tokio::test]
        async fn test_data_contract_creation_fails_with_more_than_fifty_keywords() {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();

            let platform_state = platform.state.load();

            // Create a test identity and keys
            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));

            // Load the base contract JSON and convert it to `DataContract`
            let data_contract = json_document_to_contract_with_ids(
                "tests/supporting_files/contract/keyword_test/keyword_base_contract.json",
                None,
                None,
                false,
                platform_version,
            )
            .expect("expected to load contract");

            // Convert the contract back to Value so we can mutate its fields
            let mut contract_value = data_contract
                .to_value(platform_version)
                .expect("to_value failed");

            // Insert 21 keywords to exceed the max limit
            let mut excessive_keywords: Vec<Value> = vec![];
            for i in 0..51 {
                excessive_keywords.push(Value::Text(format!("keyword{}", i)));
            }
            contract_value["keywords"] = Value::Array(excessive_keywords);

            // Build a new DataContract from the mutated Value
            let data_contract_with_excessive_keywords =
                DataContract::from_value(contract_value, true, platform_version)
                    .expect("failed to create DataContract from Value");

            // Create the DataContractCreateTransition
            let data_contract_create_transition =
                DataContractCreateTransition::new_from_data_contract(
                    data_contract_with_excessive_keywords,
                    1,
                    &identity.into_partial_identity_info(),
                    key.id(),
                    &signer,
                    platform_version,
                    None,
                )
                .await
                .expect("expect to create data contract transition");

            // Serialize the transition
            let data_contract_create_serialized_transition = data_contract_create_transition
                .serialize_to_bytes()
                .expect("expected a serialized data contract transition");

            let transaction = platform.drive.grove.start_transaction();

            // Process the state transition
            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[data_contract_create_serialized_transition],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transition");

            // We expect a failure due to the JSON schema rejecting >20 keywords
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(BasicError::TooManyKeywordsError(_))
                )]
            );
        }

        #[tokio::test]
        async fn test_data_contract_creation_fails_with_duplicate_keywords() {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();

            let platform_state = platform.state.load();

            // Create a test identity and keys
            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));

            // Load the base contract JSON and convert it to `DataContract`
            let data_contract = json_document_to_contract_with_ids(
                "tests/supporting_files/contract/keyword_test/keyword_base_contract.json",
                None,
                None,
                false,
                platform_version,
            )
            .expect("expected to load contract");

            // Convert to Value to mutate fields
            let mut contract_value = data_contract
                .to_value(platform_version)
                .expect("to_value failed");

            // Insert some duplicates
            let duplicated_keywords = vec!["keyword1", "keyword2", "keyword2"];
            contract_value["keywords"] = Value::Array(
                duplicated_keywords
                    .into_iter()
                    .map(|str| Value::Text(str.to_string()))
                    .collect(),
            );

            // Build a new DataContract from the mutated Value
            let data_contract_with_duplicates =
                DataContract::from_value(contract_value, true, platform_version)
                    .expect("failed to create DataContract from Value");

            // Create the DataContractCreateTransition
            let data_contract_create_transition =
                DataContractCreateTransition::new_from_data_contract(
                    data_contract_with_duplicates,
                    1,
                    &identity.into_partial_identity_info(),
                    key.id(),
                    &signer,
                    platform_version,
                    None,
                )
                .await
                .expect("expect to create data contract transition");

            // Serialize the transition
            let data_contract_create_serialized_transition = data_contract_create_transition
                .serialize_to_bytes()
                .expect("expected a serialized data contract transition");

            let transaction = platform.drive.grove.start_transaction();

            // Process the state transition
            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[data_contract_create_serialized_transition],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transition");

            // Expect failure
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(BasicError::DuplicateKeywordsError(_))
                )]
            );
        }

        #[tokio::test]
        async fn test_data_contract_creation_fails_with_keyword_too_short() {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();

            let platform_state = platform.state.load();

            // Create identity
            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));

            // Load the base contract JSON and convert it to `DataContract`
            let data_contract = json_document_to_contract_with_ids(
                "tests/supporting_files/contract/keyword_test/keyword_base_contract.json",
                None,
                None,
                false,
                platform_version,
            )
            .expect("expected to load contract");

            // Convert to Value for mutation
            let mut contract_value = data_contract
                .to_value(platform_version)
                .expect("to_value failed");

            // Insert a keyword with length < 3
            contract_value["keywords"] = Value::Array(vec![Value::Text("hi".to_string())]);

            // Build a new DataContract
            let data_contract_invalid =
                DataContract::from_value(contract_value, true, platform_version)
                    .expect("failed to create DataContract");

            // Create DataContractCreateTransition
            let data_contract_create_transition =
                DataContractCreateTransition::new_from_data_contract(
                    data_contract_invalid,
                    1,
                    &identity.into_partial_identity_info(),
                    key.id(),
                    &signer,
                    platform_version,
                    None,
                )
                .await
                .expect("expect to create transition");

            // Process
            let data_contract_create_serialized_transition = data_contract_create_transition
                .serialize_to_bytes()
                .expect("expected to serialize");
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[data_contract_create_serialized_transition],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transition");

            // Assert that we get the correct error
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(BasicError::InvalidKeywordLengthError(_))
                )]
            );
        }

        #[tokio::test]
        async fn test_data_contract_creation_fails_with_keyword_too_long() {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();

            let platform_state = platform.state.load();
            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));

            let data_contract = json_document_to_contract_with_ids(
                "tests/supporting_files/contract/keyword_test/keyword_base_contract.json",
                None,
                None,
                false,
                platform_version,
            )
            .expect("expected to load contract");

            let mut contract_value = data_contract
                .to_value(platform_version)
                .expect("to_value failed");

            // Create a 51-char keyword
            let too_long_keyword = "x".repeat(51);
            contract_value["keywords"] = Value::Array(vec![Value::Text(too_long_keyword)]);

            let data_contract_invalid =
                DataContract::from_value(contract_value, true, platform_version)
                    .expect("failed to create DataContract");

            let data_contract_create_transition =
                DataContractCreateTransition::new_from_data_contract(
                    data_contract_invalid,
                    1,
                    &identity.into_partial_identity_info(),
                    key.id(),
                    &signer,
                    platform_version,
                    None,
                )
                .await
                .expect("expect to create transition");

            let data_contract_create_serialized_transition = data_contract_create_transition
                .serialize_to_bytes()
                .expect("expected to serialize");

            let transaction = platform.drive.grove.start_transaction();
            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[data_contract_create_serialized_transition],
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
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(BasicError::InvalidKeywordLengthError(_))
                )]
            );
        }

        #[tokio::test]
        async fn test_data_contract_creation_succeeds_with_valid_keywords() {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();

            let platform_state = platform.state.load();

            // Create a test identity and keys
            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));

            // Load the base contract JSON and convert to `DataContract`
            let data_contract = json_document_to_contract_with_ids(
                "tests/supporting_files/contract/keyword_test/keyword_base_contract.json",
                None,
                None,
                false,
                platform_version,
            )
            .expect("expected to load contract");

            // Convert to Value so we can adjust fields if needed
            let mut contract_value = data_contract
                .to_value(platform_version)
                .expect("to_value failed");

            // Insert a valid set of keywords: all distinct, fewer than 20
            let valid_keywords = vec!["key1", "key2", "key3"];
            contract_value["keywords"] = Value::Array(
                valid_keywords
                    .into_iter()
                    .map(|str| Value::Text(str.to_string()))
                    .collect(),
            );

            // Build a new DataContract from the mutated Value
            let data_contract_valid =
                DataContract::from_value(contract_value, true, platform_version)
                    .expect("failed to create DataContract from Value");

            // Create the DataContractCreateTransition
            let data_contract_create_transition =
                DataContractCreateTransition::new_from_data_contract(
                    data_contract_valid,
                    1,
                    &identity.into_partial_identity_info(),
                    key.id(),
                    &signer,
                    platform_version,
                    None,
                )
                .await
                .expect("expect to create data contract transition");

            // Serialize the transition
            let data_contract_create_serialized_transition = data_contract_create_transition
                .serialize_to_bytes()
                .expect("expected a serialized data contract transition");

            let transaction = platform.drive.grove.start_transaction();

            // Process the state transition
            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[data_contract_create_serialized_transition],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transition");

            // This time we expect success
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );

            // Commit the transaction since it's valid
            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");

            // Get the data contract ID from the transition
            // Is there a simpler way to get the ID?
            let unique_identifiers = data_contract_create_transition.unique_identifiers();
            let unique_identifier = unique_identifiers
                .first()
                .expect("expected at least one unique identifier");
            let unique_identifier_str = unique_identifier.as_str();
            let data_contract_id_str = unique_identifier_str
                .split('-')
                .last()
                .expect("expected to extract data contract id from unique identifier");
            let data_contract_id = Identifier::from_string(data_contract_id_str, Encoding::Base58)
                .expect("failed to create Identifier from string");

            // Fetch the contract from the platform
            let contract = platform
                .drive
                .fetch_contract(data_contract_id.into(), None, None, None, platform_version)
                .value
                .expect("expected to get contract")
                .expect("expected to find the contract");

            // Check the keywords in the contract
            let keywords = contract.contract.keywords();
            assert_eq!(keywords.len(), 3);
            assert_eq!(keywords[0], "key1");
            assert_eq!(keywords[1], "key2");
            assert_eq!(keywords[2], "key3");

            // Now check the Search Contract has the keyword documents
            let search_contract = load_system_data_contract(
                SystemDataContract::KeywordSearch,
                PlatformVersion::latest(),
            )
            .expect("expected to load search contract");
            let document_type = search_contract
                .document_type_for_name("contractKeywords")
                .expect("expected to get document type");

            let drive_query =
                DriveDocumentQuery::all_items_query(&search_contract, document_type, None);

            let documents_result = platform
                .drive
                .query_documents(drive_query, None, false, None, None)
                .expect("expected to query documents");

            let documents = documents_result.documents();

            assert_eq!(documents.len(), 3);

            let mut valid_keywords_for_verification = vec!["key1", "key2", "key3"];
            for document in documents {
                let keyword = document
                    .get("keyword")
                    .expect("expected to get keyword")
                    .as_str()
                    .expect("expected to get string");

                assert!(valid_keywords_for_verification.contains(&keyword));
                assert_eq!(
                    document
                        .get("contractId")
                        .expect("expected to get data contract id")
                        .clone()
                        .into_identifier()
                        .expect("expected to get identifier")
                        .to_string(Encoding::Base58),
                    data_contract_id_str
                );
                valid_keywords_for_verification.retain(|&x| x != keyword);
            }
        }

        #[test]
        fn test_document_type_keywords_rejected_by_v1_meta_schema() {
            use dpp::ProtocolError;

            // `keywords` is a contract-level field only. The v1 document-type
            // meta schema (active as of protocol v12) must reject it on any
            // document type via its root-level `additionalProperties: false`.
            // Pinned to v12 because this is the specific version that introduced
            // v1 meta schema enforcement.
            //
            // No platform/identity setup: this test exercises meta-schema
            // validation inside `DataContract::from_value`, which is a pure DPP
            // call and never reaches Drive or the state-transition pipeline.
            let platform_version = PlatformVersion::get(12).expect("expected v12");

            let data_contract = json_document_to_contract_with_ids(
                "tests/supporting_files/contract/keyword_test/keyword_base_contract.json",
                None,
                None,
                false,
                platform_version,
            )
            .expect("expected to load contract");

            let mut contract_value = data_contract
                .to_value(platform_version)
                .expect("to_value failed");

            // Inject `keywords` onto the `preorder` document type schema — the
            // wrong place for it. This should be rejected by the v1 meta
            // schema during `DataContract::from_value` full validation.
            contract_value["documentSchemas"]["preorder"]["keywords"] =
                Value::Array(vec![Value::Text("invalid".to_string())]);

            let err = DataContract::from_value(contract_value, true, platform_version)
                .expect_err("meta schema validation must reject document-type keywords");

            // Assert the failure is specifically a JSON schema validation error
            // (i.e. the meta schema rejected the unknown `keywords` property),
            // not an unrelated error such as a serialization or structural issue.
            match err {
                ProtocolError::ConsensusError(consensus_err) => match *consensus_err {
                    ConsensusError::BasicError(BasicError::JsonSchemaError(js_err)) => {
                        // The rejection must be driven by `additionalProperties`
                        // / `unevaluatedProperties`, and the offending property
                        // name must be `keywords` — not just any schema error
                        // whose summary happens to mention the string.
                        let keyword = js_err.keyword();
                        assert!(
                            matches!(
                                keyword,
                                "additionalProperties" | "unevaluatedProperties"
                            ),
                            "expected additionalProperties/unevaluatedProperties rejection, got keyword={keyword:?}, summary={}",
                            js_err.error_summary()
                        );

                        let param_key = if keyword == "additionalProperties" {
                            "additionalProperties"
                        } else {
                            "unexpected"
                        };
                        let unexpected = js_err
                            .params()
                            .get(param_key)
                            .ok()
                            .flatten()
                            .and_then(|v| v.as_array())
                            .unwrap_or_else(|| {
                                panic!(
                                    "expected params[{param_key:?}] array, got params={:?}",
                                    js_err.params()
                                )
                            });
                        assert!(
                            unexpected.iter().any(|v| v.as_str() == Some("keywords")),
                            "expected `keywords` in rejected properties, got {unexpected:?}"
                        );
                    }
                    other => panic!(
                        "expected BasicError::JsonSchemaError, got ConsensusError: {other:?}"
                    ),
                },
                other => panic!("expected ProtocolError::ConsensusError, got: {other:?}"),
            }
        }
    }

    mod descriptions {
        use dpp::{
            data_contract::conversion::value::v0::DataContractValueConversionMethodsV0,
            data_contracts::SystemDataContract, document::DocumentV0Getters,
            platform_value::string_encoding::Encoding,
            system_data_contracts::load_system_data_contract,
        };
        use drive::{
            drive::document::query::QueryDocumentsOutcomeV0Methods, query::DriveDocumentQuery,
        };

        use super::*;

        /// Returns a `DataContract` value that already contains at least one keyword
        fn base_contract_value_with_keyword(platform_version: &PlatformVersion) -> Value {
            let data_contract = json_document_to_contract_with_ids(
                // Re‑use the same fixture you already have; it doesn’t need
                // to contain a description field – we mutate it below.
                "tests/supporting_files/contract/keyword_test/keyword_base_contract.json",
                None,
                None,
                false,
                platform_version,
            )
            .expect("expected to load contract");

            let mut contract_value = data_contract
                .to_value(platform_version)
                .expect("to_value failed");

            // Ensure the `keywords` array is not empty so that Drive will attempt
            // to create the description documents.
            contract_value["keywords"] = Value::Array(vec![Value::Text("key1".to_string())]);

            contract_value
        }

        #[tokio::test]
        async fn test_data_contract_creation_fails_with_description_too_short() {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();

            let platform_state = platform.state.load();
            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));

            // --- mutate the contract ---
            let mut contract_value = base_contract_value_with_keyword(platform_version);
            contract_value["description"] = Value::Text("hi".to_string()); // < 3 chars

            let data_contract_invalid =
                DataContract::from_value(contract_value, true, platform_version)
                    .expect("failed to create DataContract from Value");

            let transition = DataContractCreateTransition::new_from_data_contract(
                data_contract_invalid,
                1,
                &identity.into_partial_identity_info(),
                key.id(),
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expected to create transition");

            let serialized = transition
                .serialize_to_bytes()
                .expect("expected to serialize");

            let tx = platform.drive.grove.start_transaction();
            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[serialized],
                    &platform_state,
                    &BlockInfo::default(),
                    &tx,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected processing");

            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(BasicError::InvalidDescriptionLengthError(_))
                )]
            );
        }

        #[tokio::test]
        async fn test_data_contract_creation_fails_with_description_too_long() {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();

            let platform_state = platform.state.load();
            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));

            let mut contract_value = base_contract_value_with_keyword(platform_version);
            // 101 chars – valid for the contract (max 10 000) but exceeds the
            // 100‑char limit of the autogenerated **shortDescription** document.
            let too_long = "x".repeat(101);
            contract_value["description"] = Value::Text(too_long);

            let data_contract_invalid =
                DataContract::from_value(contract_value, true, platform_version)
                    .expect("failed to create DataContract");

            let transition = DataContractCreateTransition::new_from_data_contract(
                data_contract_invalid,
                1,
                &identity.into_partial_identity_info(),
                key.id(),
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expected to create transition");

            let serialized = transition
                .serialize_to_bytes()
                .expect("expected to serialize");

            let tx = platform.drive.grove.start_transaction();
            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[serialized],
                    &platform_state,
                    &BlockInfo::default(),
                    &tx,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected processing");

            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(BasicError::InvalidDescriptionLengthError(_))
                )]
            );
        }

        #[tokio::test]
        async fn test_data_contract_creation_succeeds_with_valid_description() {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();

            let platform_state = platform.state.load();
            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));

            let mut contract_value = base_contract_value_with_keyword(platform_version);
            contract_value["description"] =
                Value::Text("A perfectly valid description.".to_string());

            let data_contract_valid =
                DataContract::from_value(contract_value, true, platform_version)
                    .expect("failed to create DataContract");

            let transition = DataContractCreateTransition::new_from_data_contract(
                data_contract_valid,
                1,
                &identity.into_partial_identity_info(),
                key.id(),
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expected to create transition");

            let serialized = transition
                .serialize_to_bytes()
                .expect("expected to serialize");

            let tx = platform.drive.grove.start_transaction();
            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[serialized],
                    &platform_state,
                    &BlockInfo::default(),
                    &tx,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected processing");

            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );

            // Commit so we can query the state afterward
            platform
                .drive
                .grove
                .commit_transaction(tx)
                .unwrap()
                .expect("expected commit");

            // ---- Verify description persisted in the contract ----
            let unique_identifiers = transition.unique_identifiers();
            let unique_identifier = unique_identifiers
                .first()
                .expect("expected at least one unique identifier");
            let data_contract_id_str = unique_identifier
                .as_str()
                .split('-')
                .last()
                .expect("split contract id");
            let data_contract_id = Identifier::from_string(data_contract_id_str, Encoding::Base58)
                .expect("identifier");

            let contract = platform
                .drive
                .fetch_contract(data_contract_id.into(), None, None, None, platform_version)
                .value
                .expect("expected contract")
                .expect("contract exists");

            let desc = contract
                .contract
                .description()
                .expect("description should exist");

            assert_eq!(desc, "A perfectly valid description.");

            // Now check the Search Contract has the short and full description documents
            let search_contract = load_system_data_contract(
                SystemDataContract::KeywordSearch,
                PlatformVersion::latest(),
            )
            .expect("expected to load search contract");
            let short_description_document_type = search_contract
                .document_type_for_name("shortDescription")
                .expect("expected to get document type");
            let full_description_document_type = search_contract
                .document_type_for_name("fullDescription")
                .expect("expected to get document type");

            let drive_query_short_description = DriveDocumentQuery::all_items_query(
                &search_contract,
                short_description_document_type,
                None,
            );

            let short_description_documents_result = platform
                .drive
                .query_documents(drive_query_short_description, None, false, None, None)
                .expect("expected to query documents");

            let short_description_documents = short_description_documents_result.documents();

            assert_eq!(short_description_documents.len(), 1);
            let short_description_document = short_description_documents
                .first()
                .expect("expected to get first document");
            let short_description = short_description_document
                .get("description")
                .expect("expected to get description")
                .as_str()
                .expect("expected to get string");
            assert_eq!(short_description, "A perfectly valid description.");
            assert_eq!(
                short_description_document
                    .get("contractId")
                    .expect("expected to get data contract id")
                    .clone()
                    .into_identifier()
                    .expect("expected to get identifier")
                    .to_string(Encoding::Base58),
                data_contract_id_str
            );

            let drive_query_full_description = DriveDocumentQuery::all_items_query(
                &search_contract,
                full_description_document_type,
                None,
            );
            let full_description_documents_result = platform
                .drive
                .query_documents(drive_query_full_description, None, false, None, None)
                .expect("expected to query documents");

            let full_description_documents = full_description_documents_result.documents();

            assert_eq!(full_description_documents.len(), 1);
            let full_description_document = full_description_documents
                .first()
                .expect("expected to get first document");
            let full_description = full_description_document
                .get("description")
                .expect("expected to get description")
                .as_str()
                .expect("expected to get string");
            assert_eq!(full_description, "A perfectly valid description.");
            assert_eq!(
                full_description_document
                    .get("contractId")
                    .expect("expected to get data contract id")
                    .clone()
                    .into_identifier()
                    .expect("expected to get identifier")
                    .to_string(Encoding::Base58),
                data_contract_id_str
            );
        }
    }

    #[cfg(test)]
    mod creator_id {
        use super::*;
        use crate::execution::validation::state_transition::tests::setup_identity;
        use crate::test::helpers::setup::TestPlatformBuilder;
        use assert_matches::assert_matches;
        use dpp::block::block_info::BlockInfo;
        use dpp::dash_to_credits;
        use dpp::state_transition::data_contract_create_transition::DataContractCreateTransition;
        use dpp::tests::json_document::json_document_to_contract_with_ids;
        use platform_version::version::PlatformVersion;

        #[tokio::test]
        async fn test_data_contract_creation_with_creator_id_index() {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();

            let platform_state = platform.state.load();

            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(2.0));

            let data_contract = json_document_to_contract_with_ids(
                "tests/supporting_files/contract/crypto-card-game/crypto-card-game-all-transferable.json",
                None,
                None,
                false, //no need to validate the data contracts in tests for drive
                platform_version,
            )
                .expect("expected to get json based contract");

            let data_contract_create_transition =
                DataContractCreateTransition::new_from_data_contract(
                    data_contract,
                    1,
                    &identity.into_partial_identity_info(),
                    key.id(),
                    &signer,
                    platform_version,
                    None,
                )
                .await
                .expect("expect to create documents batch transition");

            let data_contract_create_serialized_transition = data_contract_create_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[data_contract_create_serialized_transition.clone()],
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
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");
        }

        #[tokio::test]
        async fn test_data_contract_creation_with_creator_id_index_not_available_on_protocol_version_9(
        ) {
            let platform_version = PlatformVersion::get(9).unwrap();
            let mut platform = TestPlatformBuilder::new()
                .with_initial_protocol_version(9)
                .build_with_mock_rpc()
                .set_genesis_state();

            let platform_state = platform.state.load();

            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(2.0));

            let data_contract = json_document_to_contract_with_ids(
                "tests/supporting_files/contract/crypto-card-game/crypto-card-game-all-transferable.json",
                None,
                None,
                false, //no need to validate the data contracts in tests for drive
                platform_version,
            )
                .expect("expected to get json based contract");

            let data_contract_create_transition =
                DataContractCreateTransition::new_from_data_contract(
                    data_contract,
                    1,
                    &identity.into_partial_identity_info(),
                    key.id(),
                    &signer,
                    platform_version,
                    None,
                )
                .await
                .expect("expect to create documents batch transition");

            let data_contract_create_serialized_transition = data_contract_create_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[data_contract_create_serialized_transition.clone()],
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
                [StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::BasicError(BasicError::UndefinedIndexPropertyError(_)),
                    ..
                }]
            );

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");
        }
    }

    #[tokio::test]
    async fn test_data_contract_creation_with_countable_index() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();

        let platform_state = platform.state.load();

        let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(2.0));

        let mut data_contract = json_document_to_contract_with_ids(
            "tests/supporting_files/contract/family/family-contract-countable.json",
            None,
            None,
            false,
            platform_version,
        )
        .expect("expected to get json based contract");

        data_contract.set_owner_id(identity.id());
        data_contract
            .set_config(DataContractConfig::default_for_version(platform_version).unwrap());

        let data_contract_create_transition = DataContractCreateTransition::new_from_data_contract(
            data_contract,
            1,
            &identity.into_partial_identity_info(),
            key.id(),
            &signer,
            platform_version,
            None,
        )
        .await
        .expect("expect to create data contract create transition");

        let data_contract_create_serialized_transition = data_contract_create_transition
            .serialize_to_bytes()
            .expect("expected serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &[data_contract_create_serialized_transition],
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
            [StateTransitionExecutionResult::SuccessfulExecution { .. }]
        );
    }

    mod permanent_document_reference_declarations {
        use super::*;
        use drive::drive::RootTree;
        use drive::grovedb::Element;
        use drive::grovedb_path::SubtreePath;
        use crate::execution::validation::state_transition::state_transitions::data_contract_common::contract_structure_test_harness::check_and_process;
        use dpp::consensus::state::state_error::StateError;
        use dpp::data_contract::config::moderation::{
            ContractModerationConfig, ContractModerators,
        };
        use dpp::data_contract::conversion::json::DataContractJsonConversionMethodsV0;
        use dpp::data_contract::document_type::accessors::DocumentTypeV2Getters;
        use dpp::data_contract::errors::DataContractError;
        use dpp::identity::identity_nonce::IDENTITY_NONCE_VALUE_FILTER;
        use dpp::platform_value::string_encoding::Encoding;
        use dpp::tests::json_document::{json_document_to_json_value, written_for_protocol_version};
        use drive::util::storage_flags::StorageFlags;
        use drive::util::test_helpers::setup_contract;
        use serde_json::json;

        const FOREIGN_CONTRACT_PATH: &str =
            "tests/supporting_files/contract/reference-validation/reference-validation-contract-permanent-doc-foreign.json";

        /// Yappr's post and like, the like counting likes per tag of a post.
        const TAG_COUNTERS_CONTRACT_PATH: &str =
            "../rs-drive/tests/supporting_files/contract/yappr-likes/yappr-likes-tags-counters-contract.json";

        /// The default config, moderated by the contract owner.
        fn owner_moderated_config() -> DataContractConfig {
            DataContractConfig::default_for_version(PlatformVersion::latest())
                .unwrap()
                .with_moderation(Some(ContractModerationConfig {
                    banlist: false,
                    suspensions: false,
                    moderators: ContractModerators::ContractOwner,
                    warnings: false,
                }))
        }

        /// Processes a data contract create transition built from the given
        /// fixture, with the foreign permanent-document fixture contract
        /// already in state, and returns the execution result.
        async fn run_contract_create(fixture_path: &str) -> StateTransitionExecutionResult {
            run_contract_create_with_foreign(fixture_path, FOREIGN_CONTRACT_PATH).await
        }

        /// [`run_contract_create`] with the contract at `foreign_contract_path`
        /// in state instead.
        async fn run_contract_create_with_foreign(
            fixture_path: &str,
            foreign_contract_path: &str,
        ) -> StateTransitionExecutionResult {
            run_contract_create_with_foreign_and_config(
                fixture_path,
                foreign_contract_path,
                DataContractConfig::default_for_version(PlatformVersion::latest()).unwrap(),
            )
            .await
        }

        /// [`run_contract_create_with_foreign`] with the contract created under
        /// `config`.
        async fn run_contract_create_with_foreign_and_config(
            fixture_path: &str,
            foreign_contract_path: &str,
            config: DataContractConfig,
        ) -> StateTransitionExecutionResult {
            let contract_json = json_document_to_json_value(fixture_path)
                .expect("expected to read the fixture contract");
            run_contract_json_create(contract_json, foreign_contract_path, config).await
        }

        /// [`run_contract_create_with_foreign_and_config`] for the contract
        /// `contract_json`, such as a fixture changed by the test.
        async fn run_contract_json_create(
            mut contract_json: serde_json::Value,
            foreign_contract_path: &str,
            config: DataContractConfig,
        ) -> StateTransitionExecutionResult {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();

            let platform_state = platform.state.load();

            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(2.0));

            setup_contract(
                &platform.drive,
                foreign_contract_path,
                None,
                None,
                None::<fn(&mut DataContract)>,
                None,
                None,
            );

            // The config goes in before the parse, since a type may use what it
            // declares (moderation)
            contract_json["config"] =
                serde_json::to_value(&config).expect("expected the config to serialize");
            let data_contract = DataContract::from_json(
                contract_json,
                false, //no need to validate the data contracts in tests for drive
                platform_version,
            )
            .expect("expected to get json based contract");
            // The fixtures say `"type": "integer"`; a contract registered from protocol
            // version 16 names the type each integer property is stored as
            let data_contract = written_for_protocol_version(data_contract, platform_version)
                .expect("expected the contract to name its integer types");

            let data_contract_create_transition =
                DataContractCreateTransition::new_from_data_contract(
                    data_contract,
                    1,
                    &identity.into_partial_identity_info(),
                    key.id(),
                    &signer,
                    platform_version,
                    None,
                )
                .await
                .expect("expect to create data contract create transition");

            let data_contract_create_serialized_transition = data_contract_create_transition
                .serialize_to_bytes()
                .expect("expected serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[data_contract_create_serialized_transition],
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
                .expect("expected to commit transaction");

            processing_result
                .execution_results()
                .first()
                .expect("expected one execution result")
                .clone()
        }

        #[tokio::test]
        async fn should_register_contract_with_valid_permanent_document_references() {
            // A self reference (no contractId) and a reference into the
            // registered foreign contract are both valid declarations
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-permanent-doc-registration-valid.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
        }

        #[tokio::test]
        async fn should_reject_contract_referencing_deletable_document_type() {
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-permanent-doc-registration-deletable.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentTypeDeletableError(_)
                    ),
                    ..
                }
            );
        }

        #[tokio::test]
        async fn should_reject_a_permanent_reference_to_a_type_whose_documents_expire() {
            // The target forbids its owners to delete, but declares a `ttl`: the platform
            // deletes its documents, so a permanentDocument reference could dangle.
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-permanent-doc-registration-expiring.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentTypeDeletableError(_)
                    ),
                    ..
                }
            );
        }

        #[tokio::test]
        async fn should_register_a_deletable_reference_to_a_type_whose_documents_expire() {
            // `canBeDeleted: false` alone would refuse a deletableDocument reference; the
            // `ttl` makes the target deletable, so it is accepted.
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-deletable-doc-registration-expiring.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
        }

        #[tokio::test]
        async fn should_reject_a_permanent_reference_to_a_type_whose_documents_a_consume_deletes() {
            // The target forbids its owners to delete, but `"onlyWhenConsumed"` lets a create
            // consume its documents, so a permanentDocument reference could dangle.
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-permanent-doc-registration-consumed.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentTypeDeletableError(_)
                    ),
                    ..
                }
            );
        }

        #[tokio::test]
        async fn should_register_a_deletable_reference_to_a_type_whose_documents_a_consume_deletes()
        {
            // `canBeDeleted: false` alone would refuse a deletableDocument reference;
            // `"onlyWhenConsumed"` makes the target deletable, so it is accepted.
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-deletable-doc-registration-consumed.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
        }

        #[tokio::test]
        async fn should_reject_contract_referencing_unknown_own_document_type() {
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-permanent-doc-registration-unknown-type.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentTypeNotFoundError(_)
                    ),
                    ..
                }
            );
        }

        #[tokio::test]
        async fn should_register_contract_with_owner_references() {
            // `ownerRefersTo` on three types: a findBy into a permanent type of
            // the same contract, the same with a where entry whose
            // referring value is the writer (`$ownerId`, the reference's own
            // value), and an identity target; `creatorRefersTo` on two
            // transferable types, a lookup and an identity target
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-owner-refers-to.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
        }

        #[tokio::test]
        async fn should_register_contract_with_reference_expressions() {
            // `anyOf`s of two lookups on a property and on the elements of a
            // typed array, of an identity and a document id, and of two findBy
            // leaves one of which carries a where, an `allOf`, and nested
            // expressions down to the depth limit: every leaf is checked as it
            // would be declared alone
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-reference-expression.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
        }

        #[tokio::test]
        async fn should_reject_an_owner_reference_to_an_unknown_document_type_at_its_owner_path() {
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-owner-refers-to-registration-unknown-type.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentTypeNotFoundError(e)
                    ),
                    ..
                } if e.path() == "note.$ownerId" && e.document_type_name() == "ghost"
            );
        }

        #[tokio::test]
        async fn should_reject_contract_whose_expression_leaf_names_an_unknown_document_type() {
            // A leaf nested in `anyOf[1].allOf[1]` names `removedModerator`,
            // which the contract does not define: every leaf must be a
            // declaration that could hold, and the error names it by where it
            // sits
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-reference-expression-registration-unknown-type.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentTypeNotFoundError(e)
                    ),
                    ..
                } if e.path() == "resignation.memberId.anyOf[1].allOf[1]"
                    && e.document_type_name() == "removedModerator"
            );
        }

        #[tokio::test]
        async fn should_reject_a_creator_reference_to_an_unknown_document_type_at_its_creator_path()
        {
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-creator-refers-to-registration-unknown-type.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentTypeNotFoundError(e)
                    ),
                    ..
                } if e.path() == "note.$creatorId" && e.document_type_name() == "ghost"
            );
        }

        #[tokio::test]
        async fn should_reject_an_owner_reference_to_a_deletable_type_at_its_owner_path() {
            // A permanentDocument lookup into a type of the same contract that
            // allows deletion: the contract parse leaves it to registration
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-owner-refers-to-registration-deletable-target.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentTypeDeletableError(e)
                    ),
                    ..
                } if e.path() == "note.$ownerId" && e.document_type_name() == "moderator"
            );
        }

        #[tokio::test]
        async fn should_reject_an_owner_reference_property_agreement_at_its_owner_path() {
            // The referring side names a property the declaring type does not
            // have; `$ownerId` there would have been admitted
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-owner-refers-to-registration-agreement-invalid.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentPropertyAgreementInvalidError(e)
                    ),
                    ..
                } if e.path() == "note.$ownerId" && e.referring_property() == "missing"
            );
        }

        #[tokio::test]
        async fn should_register_contract_with_deletable_document_references() {
            // A deletableDocument reference targets a document type that
            // allows deletion (`draft`), which a permanentDocument one
            // refuses; its where and writer gate declarations
            // are validated like a permanentDocument reference's
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-deletable-doc.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
        }

        #[tokio::test]
        async fn should_reject_contract_with_deletable_document_reference_to_a_permanent_type() {
            // The two document references are disjoint: `note` forbids
            // deletion, so it is a permanentDocument target and nothing else
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-deletable-doc-registration-not-deletable.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentTypeNotDeletableError(_)
                    ),
                    ..
                }
            );
        }

        #[tokio::test]
        async fn should_reject_contract_with_deletable_document_reference_to_unknown_type() {
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-deletable-doc-registration-unknown-type.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentTypeNotFoundError(_)
                    ),
                    ..
                }
            );
        }

        #[tokio::test]
        async fn should_register_contract_with_valid_property_agreement() {
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-agreement-valid.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
        }

        #[tokio::test]
        async fn should_reject_agreement_on_missing_referenced_property() {
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-agreement-missing-property.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentPropertyAgreementInvalidError(_)
                    ),
                    ..
                }
            );
        }

        #[tokio::test]
        async fn should_reject_agreement_between_different_value_kinds() {
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-agreement-kind-mismatch.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentPropertyAgreementInvalidError(_)
                    ),
                    ..
                }
            );
        }

        /// Two typed arrays of one element kind are equal as lists, element by
        /// element, so an agreement between them registers.
        #[tokio::test]
        async fn should_register_an_agreement_between_typed_arrays_of_one_element_kind() {
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-agreement-typed-array.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
        }

        const WHERE_TYPED_ARRAYS_CONTRACT_PATH: &str = "tests/supporting_files/contract/reference-validation/reference-validation-contract-where-typed-arrays.json";

        /// Creates the typed array `where` fixture after `change`, under the
        /// default config, or `config`.
        async fn run_where_typed_arrays_create(
            change: impl FnOnce(&mut serde_json::Value),
            config: Option<DataContractConfig>,
        ) -> StateTransitionExecutionResult {
            let mut contract_json = json_document_to_json_value(WHERE_TYPED_ARRAYS_CONTRACT_PATH)
                .expect("expected to read the fixture contract");
            change(&mut contract_json);
            let config = config.unwrap_or_else(|| {
                DataContractConfig::default_for_version(PlatformVersion::latest())
                    .expect("default config available")
            });
            run_contract_json_create(contract_json, FOREIGN_CONTRACT_PATH, config).await
        }

        fn assert_where_entry_refused(result: &StateTransitionExecutionResult, reason: &str) {
            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentPropertyAgreementInvalidError(error)
                    ),
                    ..
                } if error.reason().contains(reason),
                "expected the where entry refused for {reason:?}, got {result:?}"
            );
        }

        /// The `where` of a document type's `postId` reference.
        fn post_reference_where<'a>(
            contract_json: &'a mut serde_json::Value,
            document_type: &str,
        ) -> &'a mut serde_json::Value {
            &mut contract_json["documentSchemas"][document_type]["properties"]["postId"]["refersTo"]
                ["where"]
        }

        /// An equality between two typed arrays, a `contains` of a property
        /// and of the writer, and a `containsAll` register.
        #[tokio::test]
        async fn should_register_where_entries_over_typed_arrays() {
            let result = run_where_typed_arrays_create(|_| {}, None).await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
        }

        /// Lists compare element by element, so the elements must be of one
        /// value kind a `where` entry compares, and a typed array is equal to
        /// nothing else.
        #[tokio::test]
        async fn should_reject_lists_a_where_equality_can_not_compare() {
            let result = run_where_typed_arrays_create(
                |contract| {
                    contract["documentSchemas"]["like"]["properties"]["tags"]["items"] =
                        json!({ "type": "integer", "minimum": 0, "maximum": 10 });
                },
                None,
            )
            .await;
            assert_where_entry_refused(&result, "share one value kind");

            let result = run_where_typed_arrays_create(
                |contract| {
                    *post_reference_where(contract, "like") = json!({ "tags": "note" });
                },
                None,
            )
            .await;
            assert_where_entry_refused(&result, "equal only to a typed array");

            let result = run_where_typed_arrays_create(
                |contract| {
                    let ratings = |position: u32| {
                        json!({
                            "type": "array",
                            "items": { "type": "number" },
                            "maxItems": 4,
                            "position": position
                        })
                    };
                    contract["documentSchemas"]["post"]["properties"]["ratings"] = ratings(4);
                    contract["documentSchemas"]["like"]["properties"]["ratings"] = ratings(3);
                    *post_reference_where(contract, "like") = json!({ "ratings": "ratings" });
                },
                None,
            )
            .await;
            assert_where_entry_refused(&result, "floats");

            // The list compared is one the referring document stores
            let result = run_where_typed_arrays_create(
                |contract| {
                    contract["documentSchemas"]["like"]["transient"] = json!(["tags"]);
                },
                None,
            )
            .await;
            assert_where_entry_refused(&result, "transient");
        }

        /// A `contains` reads a list and is bounded by one value of its
        /// element kind (the writer for identifiers), never by the reference
        /// itself; a `containsAll` is bounded by a list of the same kind; and
        /// the conditions comparing one value read no list.
        #[tokio::test]
        async fn should_reject_list_conditions_that_can_not_hold() {
            for (document_type, where_value, reason) in [
                (
                    "tagged",
                    json!({ "tags": { "contains": "count" } }),
                    "contains reads one value",
                ),
                (
                    "tagged",
                    json!({ "label": { "contains": "tag" } }),
                    "the referenced property is none",
                ),
                (
                    "tagged",
                    json!({ "members": { "contains": "postId" } }),
                    "the reference property itself",
                ),
                (
                    "tagged",
                    json!({ "tags": { "contains": "missing" } }),
                    "does not define the referring property",
                ),
                (
                    "memberNote",
                    json!({ "tags": { "contains": "$ownerId" } }),
                    "must hold identifiers",
                ),
                (
                    "subset",
                    json!({ "tags": { "containsAll": "postId" } }),
                    "the reference property itself",
                ),
                (
                    "tagged",
                    json!({ "tags": { "containsAll": "tag" } }),
                    "containsAll reads a typed array",
                ),
                (
                    "copy",
                    json!({ "tags": { "containsAll": "members" } }),
                    "share one value kind",
                ),
                (
                    "tagged",
                    json!({ "tags": { "const": "news" } }),
                    "holds no single value",
                ),
                (
                    "tagged",
                    json!({ "tags": { "notEqual": "tag" } }),
                    "holds no single value",
                ),
            ] {
                let result = run_where_typed_arrays_create(
                    |contract| {
                        *post_reference_where(contract, document_type) = where_value.clone();
                    },
                    None,
                )
                .await;
                assert_where_entry_refused(&result, reason);
            }
        }

        /// Through a `moderatedDocument` reference, a `contains` of the writer
        /// is asked about on every replace, so once a moderator removes the
        /// post it reads the removal record, which must keep the list.
        #[tokio::test]
        async fn should_reject_a_moderated_contains_of_the_writer_the_record_does_not_keep() {
            let moderated = |kept: serde_json::Value| {
                move |contract: &mut serde_json::Value| {
                    let post = &mut contract["documentSchemas"]["post"];
                    post["moderatorAbilities"] =
                        json!({ "delete": true, "deleteKeepsFields": kept });
                    contract["documentSchemas"]["memberNote"]["properties"]["postId"]["refersTo"]
                        ["type"] = json!("moderatedDocument");
                    // The other references stay permanent, into another post type
                    let mut permanent_post = contract["documentSchemas"]["post"].clone();
                    if let Some(schema) = permanent_post.as_object_mut() {
                        schema.remove("moderatorAbilities");
                    }
                    contract["documentSchemas"]["permanentPost"] = permanent_post;
                    for document_type in ["like", "copy", "tagged", "subset", "scoreSubset"] {
                        contract["documentSchemas"][document_type]["properties"]["postId"]
                            ["refersTo"]["documentType"] = json!("permanentPost");
                    }
                }
            };
            let config = || {
                Some(
                    DataContractConfig::default_for_version(PlatformVersion::latest())
                        .expect("default config available")
                        .with_moderation(Some(ContractModerationConfig {
                            banlist: false,
                            suspensions: false,
                            moderators: ContractModerators::ContractOwner,
                            warnings: false,
                        })),
                )
            };

            let result = run_where_typed_arrays_create(moderated(json!(["tags"])), config()).await;
            assert_where_entry_refused(&result, "checked on every replace");

            let result =
                run_where_typed_arrays_create(moderated(json!(["members"])), config()).await;
            assert_matches!(
                result,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
        }

        /// No index bounds these agreement properties, so their values may be
        /// longer than a tree key: the pair compares values, not keys.
        #[tokio::test]
        async fn should_register_an_agreement_on_strings_longer_than_a_tree_key() {
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-agreement-long-values.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
        }

        /// No stored document carries a transient value, so an agreement with
        /// one on the referenced side could only hold for a referring document
        /// omitting its own side, and a required one never. A property inside a
        /// transient object is dropped with the object.
        #[tokio::test]
        async fn should_reject_agreement_on_a_transient_referenced_property() {
            for fixture in [
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-agreement-transient-referenced.json",
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-agreement-transient-referenced-object.json",
            ] {
                let result = run_contract_create(fixture).await;

                assert_matches!(
                    result,
                    StateTransitionExecutionResult::PaidConsensusError {
                        error: ConsensusError::StateError(
                            StateError::ReferencedDocumentPropertyAgreementInvalidError(error)
                        ),
                        ..
                    } if error.reason().contains("the referenced property is transient"),
                    "{fixture}"
                );
            }
        }

        /// The referring side is judged on the transition, so a transient one is
        /// a write gate and registers.
        #[tokio::test]
        async fn should_register_agreement_on_a_transient_referring_property() {
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-agreement-transient-referring.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
        }

        /// A preallocated index keyed through an agreement pair makes the
        /// referenced property's value a tree key when a referenced document is
        /// created. A `post.hashtag` of up to 280 characters can take 1,120
        /// bytes, past the 255 a tree key holds, so every post carrying a long
        /// one could never be created: the contract is refused instead.
        #[tokio::test]
        async fn should_reject_an_agreement_keying_a_preallocated_index_by_a_property_wider_than_a_tree_key(
        ) {
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-agreement-preallocated-too-wide.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentPropertyAgreementInvalidError(error)
                    ),
                    ..
                } if error.referring_property() == "hashtag"
                    && error.reason().contains("preallocated index byHashtagPost")
                    && error.reason().contains("up to 1120 bytes")
            );
        }

        /// The Yappr shape: a like whose `tags` the `where` makes equal to its
        /// post's keeps a preallocated counter per tag of the post
        /// (`byTagPost`, a `summableOffCountIndex` index of `byPost`), the
        /// post's tags immutable and kept by a moderator's removal. It
        /// registers.
        #[tokio::test]
        async fn should_register_a_counter_per_tag_keyed_through_a_list_equality() {
            let result = run_contract_create_with_foreign_and_config(
                TAG_COUNTERS_CONTRACT_PATH,
                FOREIGN_CONTRACT_PATH,
                owner_moderated_config(),
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
        }

        /// Creating a post preallocates a tree keyed by each of its tags, so
        /// every element the post's `tags` can hold must fit a tree key: tags
        /// of up to 280 characters can take 1,120 bytes, and the contract is
        /// refused.
        #[tokio::test]
        async fn should_reject_a_list_keying_a_preallocated_index_by_elements_wider_than_a_tree_key(
        ) {
            let mut contract_json = json_document_to_json_value(TAG_COUNTERS_CONTRACT_PATH)
                .expect("expected to read the fixture contract");
            let post = &mut contract_json["documentSchemas"]["post"];
            post["properties"]["tags"]["items"] = json!({ "type": "string", "maxLength": 280 });
            post.as_object_mut()
                .expect("the post schema")
                .remove("indices");
            let result = run_contract_json_create(
                contract_json,
                FOREIGN_CONTRACT_PATH,
                owner_moderated_config(),
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentPropertyAgreementInvalidError(error)
                    ),
                    ..
                } if error.referring_property() == "tags"
                    && error.reason().contains("preallocated index byTagPost")
                    && error.reason().contains("an element of the referenced typed array")
                    && error.reason().contains("up to 1120 bytes")
            );
        }

        /// At most 63 characters, 252 bytes: every `post.hashtag` fits a tree
        /// key.
        #[tokio::test]
        async fn should_register_an_agreement_keying_a_preallocated_index_by_a_property_that_fits_a_tree_key(
        ) {
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-agreement-preallocated-fits.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
        }

        /// `refersTo` on the items of a typed array registers with every target
        /// the fixture uses: permanent and deletable document elements, an
        /// agreement keyed by the writer and one on a schema property.
        #[tokio::test]
        async fn should_register_contract_with_typed_array_element_references() {
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-typed-array-elements.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
        }

        /// An element declaration is checked at registration as a single
        /// reference is: the referring side of an agreement is a property of
        /// the declaring document type, and the error names the declaration
        /// by its list path.
        #[tokio::test]
        async fn should_reject_an_element_agreement_on_a_missing_referring_property() {
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-typed-array-elements-agreement-missing-referring.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentPropertyAgreementInvalidError(error)
                    ),
                    ..
                } if error.path() == "topicCharter.reasons[]"
                    && error.referring_property() == "subject"
                    && error.reason().contains("does not define the referring property")
            );
        }

        /// The referenced side is a property of the referenced document type.
        #[tokio::test]
        async fn should_reject_an_element_agreement_on_a_missing_referenced_property() {
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-typed-array-elements-agreement-missing-referenced.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentPropertyAgreementInvalidError(error)
                    ),
                    ..
                } if error.path() == "topicCharter.reasons[]"
                    && error.referenced_property() == "subject"
                    && error.reason().contains("does not define the referenced property")
            );
        }

        /// `$ownerId` and `$creatorId` may sit on the referenced side of an
        /// agreement when the referring side is an identifier and, for
        /// `$creatorId`, the referenced type records creator ids
        /// (transferable, on a format-1 contract).
        #[tokio::test]
        async fn should_register_contract_with_agreements_on_referenced_system_identifiers() {
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-agreement-system-valid.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
        }

        /// The same declaration against a non-transferable note: the note
        /// never carries a creator id, so no message could ever agree.
        #[tokio::test]
        async fn should_reject_creator_id_agreement_when_the_referenced_type_records_no_creator() {
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-agreement-creator-id-not-recorded.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentPropertyAgreementInvalidError(_)
                    ),
                    ..
                }
            );
        }

        /// A string `authorId` can never equal the note's `$ownerId`.
        #[tokio::test]
        async fn should_reject_system_identifier_agreement_against_a_non_identifier_property() {
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-agreement-system-kind-mismatch.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentPropertyAgreementInvalidError(_)
                    ),
                    ..
                }
            );
        }

        /// `$id`, the referenced document's own id, is an identifier like
        /// `$ownerId` and `$creatorId`: an agreement pair facing it with a
        /// string could never hold.
        #[tokio::test]
        async fn should_reject_an_id_agreement_facing_a_non_identifier_property() {
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-agreement-id-kind-mismatch.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentPropertyAgreementInvalidError(e)
                    ),
                    ..
                } if e.referring_property() == "authorId"
                    && e.referenced_property() == "$id"
                    && e.reason().contains("$ownerId, $creatorId and $id are identifiers")
            );
        }

        /// `{ "$ownerId": "$ownerId" }` makes the writer the referring side:
        /// only the note's current owner may write a message on it.
        #[tokio::test]
        async fn should_register_contract_with_writer_owner_agreement() {
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-agreement-writer-valid.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
        }

        /// The writer is an identifier, so the referenced side must be one too.
        #[tokio::test]
        async fn should_reject_writer_owner_agreement_against_a_non_identifier_property() {
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-agreement-writer-kind-mismatch.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentPropertyAgreementInvalidError(_)
                    ),
                    ..
                }
            );
        }

        #[tokio::test]
        async fn should_register_contract_with_valid_identity_key_reference() {
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-identity-key-registration-valid.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
        }

        #[tokio::test]
        async fn should_reject_contract_with_undefined_key_id_property() {
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-identity-key-registration-missing-prop.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedKeyIdPropertyInvalidError(_)
                    ),
                    ..
                }
            );
        }

        #[tokio::test]
        async fn should_reject_contract_with_non_integer_key_id_property() {
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-identity-key-registration-non-integer.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedKeyIdPropertyInvalidError(_)
                    ),
                    ..
                }
            );
        }

        /// The key id form: `senderKeyId` names the writer's own key. Nothing
        /// is checked at registration beyond the parse and the meta-schema,
        /// which a real create runs, unlike the fixture insertion the
        /// document tests use.
        #[tokio::test]
        async fn should_register_contract_with_owner_key_reference() {
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-owner-key.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
        }

        /// A key id that already names whose key it is (the writer's) can not
        /// also be named as a key of a referenced identity: one value would
        /// have to be a key of two identities.
        #[tokio::test]
        async fn should_reject_contract_whose_key_id_property_carries_its_own_key_reference() {
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-identity-key-registration-key-id-with-reference.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedKeyIdPropertyInvalidError(e)
                    ),
                    ..
                } if e.key_id_property() == "senderKeyId"
            );
        }

        /// `$creatorId` needs a document type that records creator ids: a
        /// transferable type of a format-1 contract does, a plain one does not.
        #[tokio::test]
        async fn should_register_contract_with_creator_key_reference_on_a_type_recording_creators()
        {
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-creator-key.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
        }

        #[tokio::test]
        async fn should_reject_creator_key_reference_on_a_type_not_recording_creators() {
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-creator-key-registration-not-recorded.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedKeyIdPropertyInvalidError(e)
                    ),
                    ..
                } if e.key_id_property() == "senderKeyId" && e.message().contains("$creatorId")
            );
        }

        /// A property path names an identifier property of the same type that
        /// carries the identity; it must exist, be an identifier, and not
        /// declare the same (identity, key id) pair from its own side.
        #[tokio::test]
        async fn should_register_contract_with_key_reference_naming_an_identity_property() {
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-identity-property-key.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
        }

        #[tokio::test]
        async fn should_reject_key_reference_naming_an_undefined_identity_property() {
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-identity-property-registration-missing.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedKeyIdPropertyInvalidError(e)
                    ),
                    ..
                } if e.message().contains("does not define")
            );
        }

        #[tokio::test]
        async fn should_reject_key_reference_naming_a_non_identifier_identity_property() {
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-identity-property-registration-non-identifier.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedKeyIdPropertyInvalidError(e)
                    ),
                    ..
                } if e.message().contains("must be an identifier")
            );
        }

        /// A stored key id whose identity is transient names no key a reader
        /// could find, whichever side declares the pair: `identityProperty` on
        /// the key id, or `keyIdProperty` on the identity.
        #[tokio::test]
        async fn should_reject_a_stored_key_id_paired_with_a_transient_identity() {
            for (fixture, key_id_property) in [
                (
                    "tests/supporting_files/contract/reference-validation/reference-validation-contract-identity-property-key-transient-identity.json",
                    "recipientKeyId",
                ),
                (
                    "tests/supporting_files/contract/reference-validation/reference-validation-contract-identity-key-registration-transient-identity.json",
                    "toKeyIndex",
                ),
                (
                    "tests/supporting_files/contract/reference-validation/reference-validation-contract-identity-property-key-transient-object.json",
                    "recipientKeyId",
                ),
            ] {
                let result = run_contract_create(fixture).await;

                assert_matches!(
                    result,
                    StateTransitionExecutionResult::PaidConsensusError {
                        error: ConsensusError::StateError(
                            StateError::ReferencedKeyIdPropertyInvalidError(e)
                        ),
                        ..
                    } if e.key_id_property() == key_id_property
                        && e.message().contains("transient or inside a transient object"),
                    "{fixture}"
                );
            }
        }

        /// With the key id transient too, nothing unreadable is stored: the
        /// pair is judged on the transition alone, in either form.
        #[tokio::test]
        async fn should_register_a_key_reference_whose_key_id_and_identity_are_both_transient() {
            for fixture in [
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-identity-property-key-transient-pair.json",
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-identity-key-registration-transient-pair.json",
            ] {
                let result = run_contract_create(fixture).await;

                assert_matches!(
                    result,
                    StateTransitionExecutionResult::SuccessfulExecution { .. },
                    "{fixture}"
                );
            }
        }

        #[tokio::test]
        async fn should_reject_key_reference_naming_an_identity_property_with_its_own_key_reference(
        ) {
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-identity-property-registration-double-reference.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedKeyIdPropertyInvalidError(_)
                    ),
                    ..
                }
            );
        }

        #[tokio::test]
        async fn should_reject_contract_referencing_missing_contract() {
            let result = run_contract_create(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-permanent-doc-registration-missing-contract.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentTypeNotFoundError(_)
                    ),
                    ..
                }
            );
        }

        /// The contract whose `joinRequest` type, unique on
        /// (`submittedCharterId`, `$ownerId`), the lookup registration
        /// fixtures reference from another contract.
        const LOOKUP_CONTRACT_PATH: &str =
            "tests/supporting_files/contract/reference-validation/reference-validation-contract-lookup.json";

        #[tokio::test]
        async fn should_reject_an_owner_lookup_into_another_contract_at_its_owner_path() {
            // `joinRequest` of the lookup contract has no unique index over `message`
            let result = run_contract_create_with_foreign(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-owner-refers-to-registration-foreign-lookup-invalid.json",
                LOOKUP_CONTRACT_PATH,
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentLookupInvalidError(e)
                    ),
                    ..
                } if e.path() == "note.$ownerId" && e.find_by() == "message"
            );
        }

        #[tokio::test]
        async fn should_register_a_lookup_into_a_unique_index_of_another_contract() {
            let result = run_contract_create_with_foreign(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-lookup-registration-foreign-valid.json",
                LOOKUP_CONTRACT_PATH,
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
        }

        /// Consuming deletes the found document with the create, an operation on the create's
        /// own contract, so a lookup into another contract's `preorder`, a type a lookup of its
        /// own contract consumes, registers only without `consume`. The create conversion relies
        /// on it: it deletes a consumed document from the type of that name in the creating
        /// contract, from protocol version 15 without reading it there again.
        #[tokio::test]
        async fn should_reject_a_consuming_lookup_into_another_contract() {
            const COMMIT_REVEAL_CONTRACT_PATH: &str =
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-commit-reveal.json";
            let claim_contract = |consume: bool| {
                let mut reference = json!({
                    "type": "deletableDocument",
                    "contractId": "548jb4wcUtpbNS1TAva8TXJmeXd5QpCCXUzNVogwpzMR",
                    "documentType": "preorder",
                    "findBy": {
                        "saltedDomainHash": {
                            "function": "sys.hash.sha256d",
                            "params": ["preorderSalt", "label"]
                        }
                    },
                    "where": { "$ownerId": "$ownerId" }
                });
                if consume {
                    reference["consume"] = json!(true);
                }
                json!({
                    "$formatVersion": "1",
                    "id": "HBpE9BP7v9czi2hmsozHXSJdtVGcmykvAhBuYfm2r4Xi",
                    "ownerId": "2b994p95akyNFKtkDnDvBRUotDbkH54MHwGbhQLr5gcU",
                    "version": 1,
                    "documentSchemas": {
                        "claim": {
                            "type": "object",
                            "documentsMutable": false,
                            "canBeDeleted": false,
                            "properties": {
                                "label": {
                                    "type": "string",
                                    "minLength": 1,
                                    "maxLength": 63,
                                    "position": 0
                                },
                                "preorderSalt": {
                                    "type": "array",
                                    "byteArray": true,
                                    "minItems": 32,
                                    "maxItems": 32,
                                    "position": 1,
                                    "refersTo": reference
                                }
                            },
                            "required": ["label", "preorderSalt"],
                            "transient": ["preorderSalt"],
                            "additionalProperties": false
                        }
                    }
                })
            };
            let config = || {
                DataContractConfig::default_for_version(PlatformVersion::latest())
                    .expect("expected the default config")
            };

            let result = run_contract_json_create(
                claim_contract(false),
                COMMIT_REVEAL_CONTRACT_PATH,
                config(),
            )
            .await;
            assert_matches!(
                result,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );

            let result = run_contract_json_create(
                claim_contract(true),
                COMMIT_REVEAL_CONTRACT_PATH,
                config(),
            )
            .await;
            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentLookupInvalidError(e)
                    ),
                    ..
                } if e.path() == "claim.preorderSalt"
                    && e.reason().contains("only allowed beside a findBy into the declaring contract")
            );
        }

        /// The contract whose `auction` type the referenced-rules registration
        /// fixtures read from another contract.
        const REFERENCED_RULES_CONTRACT_PATH: &str =
            "tests/supporting_files/contract/reference-validation/reference-validation-contract-referenced-rules.json";

        #[tokio::test]
        async fn should_register_a_rule_reading_another_contracts_document() {
            // `foreignBid` reads the reserve price of an auction of another
            // contract, and its `where` lists the auction's statuses and orders
            // the reserve by the bid's amount
            let result = run_contract_create_with_foreign(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-referenced-rules-registration-foreign-valid.json",
                REFERENCED_RULES_CONTRACT_PATH,
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
        }

        #[tokio::test]
        async fn should_reject_a_rule_reading_another_contracts_property_as_another_kind() {
            // Only registration sees another contract's type: the auction's
            // status is a string, which a rule can not read as a number
            let result = run_contract_create_with_foreign(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-referenced-rules-registration-foreign-wrong-kind.json",
                REFERENCED_RULES_CONTRACT_PATH,
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentRuleReadInvalidError(e)
                    ),
                    ..
                } if e.document_type_name() == "foreignBid"
                    && e.rule() == "statusAsNumber"
                    && e.reference() == "auctionId"
                    && e.reason().contains("has type string, not integer")
            );
        }

        #[tokio::test]
        async fn should_reject_a_rule_comparing_another_contracts_enum_with_a_value_it_lacks() {
            let result = run_contract_create_with_foreign(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-referenced-rules-registration-foreign-enum.json",
                REFERENCED_RULES_CONTRACT_PATH,
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentRuleReadInvalidError(e)
                    ),
                    ..
                } if e.reason().contains("not one of its enum values")
            );
        }

        #[tokio::test]
        async fn should_reject_a_rule_reading_a_referenced_document_beside_a_total_moderators_move()
        {
            // Moderators approve an entry, which moves the count of a poll's
            // approved entries the rule bounds by the poll's capacity; their
            // change judges no rule reading a referenced document, so the
            // contract is refused
            let config = DataContractConfig::default_for_version(PlatformVersion::latest())
                .unwrap()
                .with_moderation(Some(ContractModerationConfig {
                    banlist: false,
                    suspensions: false,
                    moderators: ContractModerators::ContractOwner,
                    warnings: false,
                }));
            let result = run_contract_create_with_foreign_and_config(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-referenced-rules-registration-moderated-total.json",
                REFERENCED_RULES_CONTRACT_PATH,
                config,
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::BasicError(BasicError::ContractError(
                        DataContractError::InvalidContractStructure(message)
                    )),
                    ..
                } if message.contains("rule \"cap\"")
                    && message.contains("depends on \"status\"")
            );
        }

        #[tokio::test]
        async fn should_reject_a_rule_reading_a_referenced_document_beside_a_total_a_restore_moves()
        {
            // A moderator's restore is judged against every rule reading a total,
            // which may have moved while the entry was gone (here the count of its
            // room's entries, bounded by the room's capacity), and judges no rule
            // reading a referenced document, so the contract is refused before any
            // restore could pass the capacity
            let config = DataContractConfig::default_for_version(PlatformVersion::latest())
                .unwrap()
                .with_moderation(Some(ContractModerationConfig {
                    banlist: false,
                    suspensions: false,
                    moderators: ContractModerators::ContractOwner,
                    warnings: false,
                }));
            let result = run_contract_create_with_foreign_and_config(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-referenced-rules-registration-restored-total.json",
                REFERENCED_RULES_CONTRACT_PATH,
                config,
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::BasicError(BasicError::ContractError(
                        DataContractError::InvalidContractStructure(message)
                    )),
                    ..
                } if message.contains("rule \"cap\"")
                    && message.contains("and a total, which a moderator's restore is judged against")
            );
        }

        /// A where entry that can never hold refuses at registration, as one
        /// of another kind does: a notEqual bounded by the reference's own
        /// value, which found the document; a literal no value of the
        /// referenced property equals; an ordering no value of it meets.
        #[tokio::test]
        async fn should_reject_a_where_entry_that_can_never_hold() {
            for (fixture, referenced_property, reason) in [
                (
                    "where-not-equal-reference",
                    "$id",
                    "the referring property cannot be the reference property itself",
                ),
                (
                    "where-literal-enum",
                    "status",
                    "is not one of the referenced property's enum values",
                ),
                (
                    "where-ordering-range",
                    "reservePrice",
                    "no value the referenced property holds",
                ),
            ] {
                let result = run_contract_create_with_foreign(
                    &format!(
                        "tests/supporting_files/contract/reference-validation/reference-validation-contract-referenced-rules-registration-{fixture}.json"
                    ),
                    REFERENCED_RULES_CONTRACT_PATH,
                )
                .await;

                assert_matches!(
                    result,
                    StateTransitionExecutionResult::PaidConsensusError {
                        error: ConsensusError::StateError(
                            StateError::ReferencedDocumentPropertyAgreementInvalidError(e)
                        ),
                        ..
                    } if e.referenced_property() == referenced_property
                        && e.reason().contains(reason),
                    "{fixture}"
                );
            }
        }

        #[tokio::test]
        async fn should_reject_a_rule_comparing_fields_of_another_contracts_documents_of_two_kinds()
        {
            // An auction's status, a string, never equals an event's
            // capacity, an integer, and only registration sees both types
            let result = run_contract_create_with_foreign(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-referenced-rules-registration-peer-kinds.json",
                REFERENCED_RULES_CONTRACT_PATH,
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentRuleReadInvalidError(e)
                    ),
                    ..
                } if e.rule() == "statusIsCapacity"
                    && e.reason().contains("which hold different kinds of value")
            );
        }

        #[tokio::test]
        async fn should_reject_a_where_entry_a_removal_record_lacks_on_a_reference_a_rule_reads() {
            // The reply's rule reads the post through its moderatedDocument
            // reference, so every replace checks the reference's where, which a
            // removal record answers only for what it keeps: not the status
            let config = DataContractConfig::default_for_version(PlatformVersion::latest())
                .unwrap()
                .with_moderation(Some(ContractModerationConfig {
                    banlist: false,
                    suspensions: false,
                    moderators: ContractModerators::ContractOwner,
                    warnings: false,
                }));
            let result = run_contract_create_with_foreign_and_config(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-referenced-rules-registration-moderated-where-unkept.json",
                REFERENCED_RULES_CONTRACT_PATH,
                config,
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentPropertyAgreementInvalidError(e)
                    ),
                    ..
                } if e.referenced_property() == "status"
                    && e.reason().contains("a rule reads the document through this \
                       moderatedDocument reference")
            );
        }

        #[tokio::test]
        async fn should_reject_a_where_literal_of_another_kind_than_the_referenced_property() {
            let result = run_contract_create_with_foreign(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-referenced-rules-registration-where-literal-kind.json",
                REFERENCED_RULES_CONTRACT_PATH,
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentPropertyAgreementInvalidError(e)
                    ),
                    ..
                } if e.referenced_property() == "reservePrice"
                    && e.referring_property() == "{ \"const\": \"high\" }"
            );
        }

        #[tokio::test]
        async fn should_reject_a_where_ordering_of_a_string() {
            let result = run_contract_create_with_foreign(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-referenced-rules-registration-where-ordering-kind.json",
                REFERENCED_RULES_CONTRACT_PATH,
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentPropertyAgreementInvalidError(e)
                    ),
                    ..
                } if e.referenced_property() == "status"
                    && e.reason().contains("an ordering compares integers")
            );
        }

        #[tokio::test]
        async fn should_reject_find_by_naming_no_unique_index_another_contract_has() {
            // Only registration sees the other contract's indexes: the contract
            // parse cannot, so this is a state error
            let result = run_contract_create_with_foreign(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-lookup-registration-foreign-missing-index.json",
                LOOKUP_CONTRACT_PATH,
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentLookupInvalidError(e)
                    ),
                    ..
                } if e.path() == "vote.voterId"
                    && e.find_by() == "message"
                    && e.reason().contains("has no unique index over exactly (message)")
            );
        }

        /// The contract whose `namePreorder` type holds two hashes, `ownerNameHash` unique per
        /// owner and `nameHash` under a non-unique index with `$createdAtBlockHeight`, and whose
        /// `unindexedPreorder` lacks that second index.
        const CHOOSE_FIRST_PREORDERS_PATH: &str =
            "tests/supporting_files/contract/reference-validation/reference-validation-contract-choose-first-preorders.json";

        #[tokio::test]
        async fn should_register_choose_first_into_a_preorder_type_of_another_contract() {
            let result = run_contract_create_with_foreign(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-choose-first-registration-foreign-valid.json",
                CHOOSE_FIRST_PREORDERS_PATH,
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
        }

        /// What `chooseFirst` names on a type of another contract only registration sees, with
        /// the rest of the `findBy` it sits beside: a type without the index over the property
        /// and `$createdAtBlockHeight` can not list a commitment's competitors.
        #[tokio::test]
        async fn should_reject_choose_first_into_a_type_of_another_contract_without_its_index() {
            let result = run_contract_create_with_foreign(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-choose-first-registration-foreign-missing-index.json",
                CHOOSE_FIRST_PREORDERS_PATH,
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentLookupInvalidError(e)
                    ),
                    ..
                } if e.path() == "name.$creatorId"
                    && e.reason().contains(
                        "chooseFirst among \"nameHash\" reads the commitments holding the same \
                         value"
                    )
                    && e.reason().contains("which it does not have")
            );
        }

        /// A type of another contract whose owner-bound hash, the one the `findBy` function
        /// fills, is unique without `$ownerId`: a copy of a pending commitment's hash landing
        /// first under another identity would keep the commitment out, without its copier
        /// knowing the values.
        #[tokio::test]
        async fn should_reject_choose_first_into_a_type_of_another_contract_unique_over_the_owner_hash(
        ) {
            let result = run_contract_create_with_foreign(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-choose-first-registration-foreign-copyable-owner-hash.json",
                CHOOSE_FIRST_PREORDERS_PATH,
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentLookupInvalidError(e)
                    ),
                    ..
                } if e.path() == "name.$creatorId"
                    && e.reason().contains(
                        "index \"ownerNameHashAlone\" of \"copyablePreorder\" is unique over \
                         \"ownerNameHash\" without $ownerId"
                    )
            );
        }

        #[tokio::test]
        async fn should_reject_a_lookup_into_a_non_unique_index_of_the_same_contract() {
            // The contract parse sees the referenced type of the same contract,
            // and refuses the declaration before any state is read
            let result = run_contract_create_with_foreign(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-lookup-registration-own-not-unique.json",
                LOOKUP_CONTRACT_PATH,
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::BasicError(BasicError::ContractError(
                        DataContractError::InvalidContractStructure(message)
                    )),
                    ..
                } if message.contains("index \"byCharter\" of \"ballot\" over (submittedCharterId) is not unique")
            );
        }

        /// The contract whose immutable, permanent `electedCharter` type holds the
        /// `members` list the list element registration fixtures read from another
        /// contract.
        const LIST_ELEMENT_CONTRACT_PATH: &str =
            "tests/supporting_files/contract/reference-validation/reference-validation-contract-list-element.json";

        #[tokio::test]
        async fn should_register_a_list_element_reading_a_list_of_another_contract() {
            let result = run_contract_create_with_foreign(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-list-element-registration-foreign-valid.json",
                LIST_ELEMENT_CONTRACT_PATH,
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
        }

        #[tokio::test]
        async fn should_reject_a_list_element_naming_a_property_of_another_contract_that_is_no_list(
        ) {
            // Only registration sees the other contract's document type: the
            // contract parse cannot, so this is a state error
            let result = run_contract_create_with_foreign(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-list-element-registration-foreign-not-a-list.json",
                LIST_ELEMENT_CONTRACT_PATH,
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentListInvalidError(e)
                    ),
                    ..
                } if e.path() == "ballot.voterId"
                    && e.in_list() == "submittedCharterId"
                    && e.reason().contains("is not a typed array of identifiers")
            );
        }

        #[tokio::test]
        async fn should_reject_a_list_element_reading_a_replaceable_list_of_the_same_contract() {
            // The contract parse sees the list's document type of the same
            // contract, and refuses the declaration before any state is read
            let result = run_contract_create_with_foreign(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-list-element-registration-own-mutable.json",
                LIST_ELEMENT_CONTRACT_PATH,
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::BasicError(BasicError::ContractError(
                        DataContractError::InvalidContractStructure(message)
                    )),
                    ..
                } if message.contains(
                    "refersTo inList: \"members\" of \"electedCharter\" can be changed by a replace"
                )
            );
        }

        /// The contract whose indexOnly `like` (deletable) and `vote` (permanent)
        /// document types the indexOnly registration fixtures reference from another
        /// contract.
        const INDEX_ONLY_CONTRACT_PATH: &str =
            "tests/supporting_files/contract/reference-validation/reference-validation-contract-index-only-foreign.json";

        #[tokio::test]
        async fn should_reject_a_permanent_reference_by_id_to_an_index_only_type_of_the_same_contract(
        ) {
            // `pin` forbids deletion, so it admits a permanentDocument reference's kind, but
            // its documents are index entries alone: no write could fetch one by its id
            let result = run_contract_create_with_foreign(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-permanent-doc-registration-index-only.json",
                INDEX_ONLY_CONTRACT_PATH,
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentTypeIndexOnlyError(e)
                    ),
                    ..
                } if e.path() == "note.pinId" && e.document_type_name() == "pin"
            );
        }

        #[tokio::test]
        async fn should_reject_a_deletable_reference_by_id_to_an_index_only_type_of_another_contract(
        ) {
            // `like` of the other contract allows deletion, so it admits a deletableDocument
            // reference's kind, but it is indexOnly
            let result = run_contract_create_with_foreign(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-deletable-doc-registration-index-only.json",
                INDEX_ONLY_CONTRACT_PATH,
            )
            .await;

            let index_only_contract_id = Identifier::from_string(
                "AwW2H8VLdwJ9crM8utk3Ym5x8GxCurB89HCEEmRRP9fg",
                Encoding::Base58,
            )
            .expect("expected the indexOnly contract's id");

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentTypeIndexOnlyError(e)
                    ),
                    ..
                } if e.path() == "note.likeId"
                    && e.document_type_name() == "like"
                    && *e.contract_id() == index_only_contract_id
            );
        }

        #[tokio::test]
        async fn should_keep_refusing_a_find_by_into_an_index_only_type_as_an_invalid_lookup() {
            // A `findBy` does not resolve by id: the lookup's own check refuses it, since an
            // indexOnly type has no unique index to find a document through (`byBallot`
            // covers exactly the key but is not unique)
            let result = run_contract_create_with_foreign(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-lookup-registration-index-only.json",
                INDEX_ONLY_CONTRACT_PATH,
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentLookupInvalidError(e)
                    ),
                    ..
                } if e.path() == "note.ballotId"
                    && e.find_by() == "ballotId"
                    && e.reason().contains("index \"byBallot\" of \"vote\" over (ballotId) is not unique")
            );
        }

        /// The contract whose private `secret` type the private registration tests reference
        /// from another contract.
        const PRIVATE_CONTRACT_PATH: &str =
            "tests/supporting_files/contract/reference-validation/reference-validation-contract-private-foreign.json";

        /// A contract whose `note` type's `secretId` declares `refers_to`, beside a private
        /// `secret` type of its own.
        fn contract_referring_to_a_private_type(refers_to: serde_json::Value) -> serde_json::Value {
            serde_json::json!({
                "$formatVersion": "1",
                "id": "B2uGhCTw8nuSmD5PMuYia1SJw77Tsou6eftKbCiGHUx5",
                "ownerId": "2b994p95akyNFKtkDnDvBRUotDbkH54MHwGbhQLr5gcU",
                "version": 1,
                "documentSchemas": {
                    "note": {
                        "type": "object",
                        "properties": {
                            "secretId": {
                                "type": "array",
                                "byteArray": true,
                                "minItems": 32,
                                "maxItems": 32,
                                "contentMediaType": "application/x.dash.dpp.identifier",
                                "position": 0,
                                "refersTo": refers_to
                            }
                        },
                        "required": ["secretId"],
                        "additionalProperties": false
                    },
                    "secret": {
                        "type": "object",
                        "private": { "entrySize": 512 },
                        "documentsMutable": false,
                        "canBeDeleted": false,
                        "properties": {
                            "note": { "type": "string", "maxLength": 63, "position": 0 }
                        },
                        "additionalProperties": false
                    }
                }
            })
        }

        #[tokio::test]
        async fn should_reject_a_reference_by_id_to_a_private_type_of_the_same_contract() {
            // `secret` can not lose its entries, so it admits a permanentDocument reference's
            // kind, but they are encrypted entries no write could read
            let result = run_contract_json_create(
                contract_referring_to_a_private_type(serde_json::json!({
                    "type": "permanentDocument",
                    "documentType": "secret"
                })),
                PRIVATE_CONTRACT_PATH,
                DataContractConfig::default_for_version(PlatformVersion::latest()).unwrap(),
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentTypePrivateError(e)
                    ),
                    ..
                } if e.path() == "note.secretId" && e.document_type_name() == "secret"
            );
        }

        #[tokio::test]
        async fn should_reject_a_reference_to_a_private_type_of_another_contract_before_its_kind() {
            // A deletableDocument reference does not fit `secret`'s kind either: the private
            // type is refused first, whatever the reference's kind
            let private_contract_id = Identifier::from_string(
                "5Kp1LuqoQ7KugvbaJy8cReoJhKSMj2oB7cqVuHLQtvJD",
                Encoding::Base58,
            )
            .expect("expected the private contract's id");
            let result = run_contract_json_create(
                contract_referring_to_a_private_type(serde_json::json!({
                    "type": "deletableDocument",
                    "contractId": "5Kp1LuqoQ7KugvbaJy8cReoJhKSMj2oB7cqVuHLQtvJD",
                    "documentType": "secret"
                })),
                PRIVATE_CONTRACT_PATH,
                DataContractConfig::default_for_version(PlatformVersion::latest()).unwrap(),
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentTypePrivateError(e)
                    ),
                    ..
                } if e.path() == "note.secretId"
                    && e.document_type_name() == "secret"
                    && *e.contract_id() == private_contract_id
            );
        }

        /// A contract declaring a private type registers through check_tx, whose fee estimate
        /// prices the store the registration creates, and a block, which creates the type's
        /// private document store at its key `[0]`.
        #[tokio::test]
        async fn should_register_a_private_type_and_create_its_store() {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();
            let (identity, signer, key) = setup_identity(&mut platform, 959, dash_to_credits!(2.0));

            let mut contract_json = json_document_to_json_value(PRIVATE_CONTRACT_PATH)
                .expect("expected to read the private contract");
            contract_json["config"] = serde_json::to_value(
                DataContractConfig::default_for_version(platform_version)
                    .expect("expected the default config"),
            )
            .expect("expected the config to serialize");
            let data_contract = DataContract::from_json(contract_json, true, platform_version)
                .expect("expected the contract to register");

            let transition = DataContractCreateTransition::new_from_data_contract(
                data_contract,
                1,
                &identity.clone().into_partial_identity_info(),
                key.id(),
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expected the data contract create transition");
            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize the transition");

            let owner_id = identity.id();
            let outcome = check_and_process(
                &platform,
                owner_id,
                transition_bytes,
                |platform| {
                    platform
                        .drive
                        .fetch_identity_nonce(owner_id.to_buffer(), true, None, platform_version)
                        .expect("expected to fetch the identity nonce")
                },
                platform_version,
            );
            assert_matches!(
                outcome.check_tx.as_deref(),
                Ok([]),
                "check_tx: {:?}",
                outcome.check_tx
            );
            assert_matches!(
                &outcome.block,
                StateTransitionExecutionResult::SuccessfulExecution { .. },
                "block: {:?}",
                outcome.block
            );

            let data_contract_id = DataContract::generate_data_contract_id_v0(owner_id, 1);
            let type_path: [&[u8]; 4] = [
                &[RootTree::DataContractDocuments as u8],
                data_contract_id.as_bytes(),
                &[1],
                b"secret",
            ];
            let store = platform
                .drive
                .grove
                .get_raw(
                    SubtreePath::from(&type_path[..]),
                    &[0],
                    None,
                    &platform_version.drive.grove_version,
                )
                .unwrap()
                .expect("expected the store of the private type");
            assert!(
                matches!(store, Element::PrivateDocumentStore(0, 528, _, _)),
                "expected an empty store of 16 + 512 byte entries, got {store:?}"
            );
        }

        /// Protocol version 14 still refuses the `private` key at registration, paid, with
        /// meta-schema v3, as before the keyword existed.
        #[tokio::test]
        async fn should_keep_refusing_the_private_keyword_at_protocol_version_14() {
            let platform_version = PlatformVersion::get(14).expect("expected protocol version 14");
            let mut platform = TestPlatformBuilder::new()
                .with_initial_protocol_version(14)
                .build_with_mock_rpc()
                .set_genesis_state();
            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(2.0));

            let mut contract_json = json_document_to_json_value(PRIVATE_CONTRACT_PATH)
                .expect("expected to read the private contract");
            contract_json["config"] = serde_json::to_value(
                DataContractConfig::default_for_version(platform_version)
                    .expect("expected the default config"),
            )
            .expect("expected the config to serialize");
            // Protocol version 14 does not parse the keyword, so a parse that does not validate
            // keeps it in the schema without reading it
            let data_contract = DataContract::from_json(contract_json, false, platform_version)
                .expect("expected the contract to parse without validation");
            assert!(!data_contract
                .document_type_for_name("secret")
                .expect("expected the secret type")
                .is_private());

            let transition = DataContractCreateTransition::new_from_data_contract(
                data_contract,
                1,
                &identity.clone().into_partial_identity_info(),
                key.id(),
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expected the data contract create transition");
            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize the transition");

            let owner_id = identity.id();
            let outcome = check_and_process(
                &platform,
                owner_id,
                transition_bytes,
                |platform| {
                    platform
                        .drive
                        .fetch_identity_nonce(owner_id.to_buffer(), true, None, platform_version)
                        .expect("expected to fetch the identity nonce")
                },
                platform_version,
            );

            // check_tx parses without validation, so the meta-schema runs in the block alone
            assert_matches!(
                outcome.check_tx.as_deref(),
                Ok([]),
                "check_tx: {:?}",
                outcome.check_tx
            );
            assert_matches!(
                &outcome.block,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::BasicError(BasicError::JsonSchemaError(e)),
                    ..
                } if e.keyword() == "additionalProperties"
                    && e.params()
                        .get("additionalProperties")
                        .ok()
                        .flatten()
                        .and_then(|value| value.as_array())
                        .is_some_and(|names| {
                            names.iter().any(|name| name.as_str() == Some("private"))
                        }),
                "block: {:?}",
                outcome.block
            );
            assert_eq!(outcome.nonce_before, Some(0));
            assert_eq!(
                outcome
                    .nonce_after
                    .map(|nonce| nonce & IDENTITY_NONCE_VALUE_FILTER),
                Some(1),
                "the refusal bumps the nonce"
            );
            assert!(
                outcome.balance_after < outcome.balance_before,
                "the refusal is charged: {:?} -> {:?}",
                outcome.balance_before,
                outcome.balance_after
            );
        }

        /// Protocol version 14 has no private types: its parse switch, `parse_private_document`,
        /// is unset, so a contract stored with the key parses with `secret` public there, and
        /// reference validation, edited in place, judges a reference to it as before the keyword
        /// existed. `secret` never loses a document, so a permanentDocument reference registers.
        #[tokio::test]
        async fn should_register_a_reference_to_a_stored_type_carrying_the_private_key_at_protocol_version_14(
        ) {
            let platform_version = PlatformVersion::get(14).expect("expected protocol version 14");
            let mut platform = TestPlatformBuilder::new()
                .with_initial_protocol_version(14)
                .build_with_mock_rpc()
                .set_genesis_state();
            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(2.0));
            let config = serde_json::to_value(
                DataContractConfig::default_for_version(platform_version)
                    .expect("expected the default config"),
            )
            .expect("expected the config to serialize");

            // The stored path: parsed without validation, as a contract read back from state is
            let mut private_contract_json = json_document_to_json_value(PRIVATE_CONTRACT_PATH)
                .expect("expected to read the private contract");
            private_contract_json["config"] = config.clone();
            let private_contract =
                DataContract::from_json(private_contract_json, false, platform_version)
                    .expect("expected the contract to parse without validation");
            platform
                .drive
                .apply_contract(
                    &private_contract,
                    BlockInfo::default(),
                    true,
                    StorageFlags::optional_default_as_cow(),
                    None,
                    platform_version,
                )
                .expect("expected to apply the private contract");

            // Read back from storage, as reference validation reads it, not from the cache the
            // write filled
            platform.drive.cache.data_contracts.clear();
            let stored = platform
                .drive
                .fetch_contract(
                    private_contract.id().to_buffer(),
                    None,
                    None,
                    None,
                    platform_version,
                )
                .unwrap()
                .expect("expected to fetch the private contract")
                .expect("expected the private contract to exist");
            assert!(!stored
                .contract
                .document_type_for_name("secret")
                .expect("expected the secret type")
                .is_private());

            // The referring contract without a private type of its own, which protocol version
            // 14 refuses at registration
            let mut contract_json = contract_referring_to_a_private_type(json!({
                "type": "permanentDocument",
                "contractId": "5Kp1LuqoQ7KugvbaJy8cReoJhKSMj2oB7cqVuHLQtvJD",
                "documentType": "secret"
            }));
            contract_json["documentSchemas"]
                .as_object_mut()
                .expect("expected the document schemas")
                .remove("secret")
                .expect("expected the referring contract's own secret type");
            contract_json["config"] = config;
            let data_contract = DataContract::from_json(contract_json, false, platform_version)
                .expect("expected the referring contract to parse");

            let transition = DataContractCreateTransition::new_from_data_contract(
                data_contract,
                1,
                &identity.clone().into_partial_identity_info(),
                key.id(),
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expected the data contract create transition");
            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize the transition");

            let owner_id = identity.id();
            let outcome = check_and_process(
                &platform,
                owner_id,
                transition_bytes,
                |platform| {
                    platform
                        .drive
                        .fetch_identity_nonce(owner_id.to_buffer(), true, None, platform_version)
                        .expect("expected to fetch the identity nonce")
                },
                platform_version,
            );

            assert_matches!(
                outcome.check_tx.as_deref(),
                Ok([]),
                "check_tx: {:?}",
                outcome.check_tx
            );
            assert_matches!(
                &outcome.block,
                StateTransitionExecutionResult::SuccessfulExecution { .. },
                "block: {:?}",
                outcome.block
            );
        }
    }
}
