mod basic_structure;
#[cfg(test)]
mod contract_structure_error_tests;
mod identity_contract_nonce;
mod state;
mod transform_into_action;

use basic_structure::v0::DataContractUpdateStateTransitionBasicStructureValidationV0;
use basic_structure::v1::DataContractUpdateStateTransitionBasicStructureValidationV1;
use basic_structure::v2::DataContractUpdateStateTransitionBasicStructureValidationV2;
use basic_structure::v3::DataContractUpdateStateTransitionBasicStructureValidationV3;
use dpp::address_funds::PlatformAddress;
use dpp::block::block_info::BlockInfo;
use dpp::dashcore::Network;
use dpp::fee::Credits;
use dpp::prelude::AddressNonce;
use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransition;
use dpp::validation::{ConsensusValidationResult, SimpleConsensusValidationResult};
use std::collections::BTreeMap;

use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;

use crate::error::execution::ExecutionError;
use crate::error::Error;

use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::processor::basic_structure::StateTransitionBasicStructureValidationV0;

use drive::state_transition_action::StateTransitionAction;

use crate::execution::validation::state_transition::data_contract_update::state::v0::DataContractUpdateStateTransitionStateValidationV0;
use crate::execution::validation::state_transition::data_contract_update::transform_into_action::v1::DataContractUpdateStateTransitionTransformIntoActionV1;
use crate::execution::validation::state_transition::transformer::StateTransitionActionTransformer;
use crate::execution::validation::state_transition::ValidationMode;
use crate::platform_types::platform::PlatformRef;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::rpc::core::CoreRPCLike;

impl StateTransitionBasicStructureValidationV0 for DataContractUpdateTransition {
    fn validate_basic_structure(
        &self,
        network_type: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .contract_update_state_transition
            .basic_structure
        {
            Some(0) => self.validate_basic_structure_v0(network_type, platform_version),
            Some(1) => self.validate_basic_structure_v1(network_type, platform_version),
            Some(2) => self.validate_basic_structure_v2(network_type, platform_version),
            Some(3) => self.validate_basic_structure_v3(network_type, platform_version),
            Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "data contract update transition: validate_basic_structure".to_string(),
                known_versions: vec![0, 1, 2, 3],
                received: version,
            })),
            None => Err(Error::Execution(ExecutionError::VersionNotActive {
                method: "data contract update transition: validate_basic_structure".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}

impl StateTransitionActionTransformer for DataContractUpdateTransition {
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
            .contract_update_state_transition
            .transform_into_action
        {
            0 => self.transform_into_action_v0(
                block_info,
                validation_mode,
                execution_context,
                platform_version,
            ),
            1 => self.transform_into_action_v1(
                block_info,
                validation_mode,
                execution_context,
                platform_version,
            ),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "data contract update transition: transform_into_action".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::config::{ExecutionConfig, PlatformConfig, PlatformTestConfig, ValidatorSetConfig};
    use crate::platform_types::platform::PlatformRef;
    use crate::rpc::core::MockCoreRPCLike;
    use crate::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
    use dpp::block::block_info::BlockInfo;
    use dpp::consensus::state::state_error::StateError;
    use dpp::consensus::ConsensusError;
    use dpp::dash_to_credits;
    use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
    use dpp::data_contract::config::DataContractConfig;
    use rand::prelude::StdRng;
    use rand::SeedableRng;
    use std::collections::BTreeMap;

    use dpp::data_contract::DataContract;
    use dpp::fee::Credits;
    use dpp::identifier::Identifier;
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::{Identity, IdentityPublicKey, IdentityV0};
    use dpp::platform_value::BinaryData;
    use dpp::serialization::{
        PlatformDeserializableWithPotentialValidationFromVersionedStructureTrusted,
        PlatformSerializable, PlatformSerializableWithPlatformVersion,
    };
    use dpp::state_transition::data_contract_update_transition::methods::DataContractUpdateTransitionMethodsV0;
    use dpp::state_transition::data_contract_update_transition::{
        DataContractUpdateTransition, DataContractUpdateTransitionV0,
    };

    use crate::platform_types::platform_state::PlatformStateV0Methods;
    use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
    use assert_matches::assert_matches;
    use dpp::consensus::basic::BasicError;
    use dpp::data_contract::accessors::v1::DataContractV1Getters;
    use dpp::data_contract::group::v0::GroupV0;
    use dpp::data_contract::group::Group;
    use dpp::tests::fixtures::get_data_contract_fixture;
    use dpp::tests::json_document::json_document_to_contract;
    use dpp::version::PlatformVersion;
    use drive::util::storage_flags::StorageFlags;
    use simple_signer::signer::SimpleSigner;

    struct TestData<T> {
        data_contract: DataContract,
        platform: TempPlatform<T>,
    }

    fn setup_identity(
        platform: &mut TempPlatform<MockCoreRPCLike>,
        seed: u64,
        credits: Credits,
    ) -> (Identity, SimpleSigner, IdentityPublicKey) {
        let platform_version = PlatformVersion::latest();
        let mut signer = SimpleSigner::default();

        let mut rng = StdRng::seed_from_u64(seed);

        let (master_key, master_private_key) =
            IdentityPublicKey::random_ecdsa_master_authentication_key_with_rng(
                0,
                &mut rng,
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(master_key.clone(), master_private_key);

        let (critical_public_key, private_key) =
            IdentityPublicKey::random_ecdsa_critical_level_authentication_key_with_rng(
                1,
                &mut rng,
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(critical_public_key.clone(), private_key);

        let identity: Identity = IdentityV0 {
            id: Identifier::random_with_rng(&mut rng),
            public_keys: BTreeMap::from([
                (0, master_key.clone()),
                (1, critical_public_key.clone()),
            ]),
            balance: credits,
            revision: 0,
        }
        .into();

        // We just add this identity to the system first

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

        (identity, signer, critical_public_key)
    }

    fn apply_contract(
        platform: &TempPlatform<MockCoreRPCLike>,
        data_contract: &DataContract,
        block_info: BlockInfo,
    ) {
        let platform_version = PlatformVersion::latest();
        platform
            .drive
            .apply_contract(
                data_contract,
                block_info,
                true,
                None,
                None,
                platform_version,
            )
            .expect("to apply contract");
    }

    fn setup_test() -> TestData<MockCoreRPCLike> {
        let platform_version = PlatformVersion::latest();
        let data_contract = get_data_contract_fixture(None, 0, platform_version.protocol_version)
            .data_contract_owned();

        let config = PlatformConfig {
            validator_set: ValidatorSetConfig {
                quorum_size: 10,
                ..Default::default()
            },
            execution: ExecutionConfig {
                verify_sum_trees: true,
                ..Default::default()
            },
            block_spacing_ms: 300,
            testing_configs: PlatformTestConfig::default_minimal_verifications(),
            ..Default::default()
        };
        let platform = TestPlatformBuilder::new()
            .with_config(config)
            .build_with_mock_rpc();

        TestData {
            data_contract,
            platform: platform.set_initial_state_structure(),
        }
    }

    mod validate_state {
        use super::*;
        use serde_json::json;

        use dpp::assert_state_consensus_errors;
        use dpp::consensus::state::state_error::StateError;
        use dpp::consensus::state::state_error::StateError::DataContractIsReadonlyError;
        use dpp::errors::consensus::ConsensusError;

        use crate::execution::validation::state_transition::processor::traits::state::StateTransitionStateValidation;
        use dpp::block::block_info::BlockInfo;
        use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};

        use dpp::data_contract::config::v0::DataContractConfigSettersV0;
        use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
        use dpp::data_contract::schema::DataContractSchemaMethodsV0;

        use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
        use dpp::platform_value::platform_value;
        use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransition;

        use crate::error::Error;
        use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
        use crate::execution::validation::state_transition::ValidationMode;
        use dpp::platform_value::Value;
        use dpp::validation::ConsensusValidationResult;
        use dpp::version::TryFromPlatformVersioned;
        use drive::state_transition_action::StateTransitionAction;
        use platform_version::{DefaultForPlatformVersion, TryIntoPlatformVersioned};

        #[test]
        pub fn should_return_error_if_trying_to_update_document_schema_in_a_readonly_contract() {
            let platform_version = PlatformVersion::latest();
            let TestData {
                mut data_contract,
                platform,
            } = setup_test();

            data_contract.config_mut().set_readonly(true);
            apply_contract(&platform, &data_contract, Default::default());

            let updated_document = platform_value!({
                "type": "object",
                "properties": {
                    "name": {
                        "type": "string",
                        "position": 0
                    },
                    "newProp": {
                        "type": "integer",
                        "minimum": 0,
                        "position": 1
                    }
                },
                "required": [
                "$createdAt"
                ],
                "additionalProperties": false
            });

            data_contract.increment_version();
            data_contract
                .set_document_schema(
                    "niceDocument",
                    updated_document,
                    true,
                    &mut vec![],
                    platform_version,
                )
                .expect("to be able to set document schema");

            let state_transition = DataContractUpdateTransitionV0 {
                identity_contract_nonce: 1,
                data_contract: DataContractInSerializationFormat::try_from_platform_versioned(
                    data_contract,
                    platform_version,
                )
                .expect("to be able to convert data contract to serialization format"),
                user_fee_increase: 0,
                signature: BinaryData::new(vec![0; 65]),
                signature_public_key_id: 0,
            };

            let state = platform.state.load();

            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };

            let mut execution_context =
                StateTransitionExecutionContext::default_for_platform_version(platform_version)
                    .expect("expected a platform version");

            let result = DataContractUpdateTransition::V0(state_transition)
                .validate_state(
                    None,
                    &platform_ref,
                    ValidationMode::Validator,
                    &BlockInfo::default(),
                    &mut execution_context,
                    None,
                )
                .expect("state transition to be validated");

            assert!(!result.is_valid());
            assert_state_consensus_errors!(result, DataContractIsReadonlyError, 1);
        }

        /// Stored documents are encoded by the `transient` list, so an update
        /// may not change it. The schema compatibility check had no rule for
        /// the keyword and failed with an internal error, dropping the
        /// transition unpaid; it now reports an incompatible schema change.
        #[test]
        pub fn should_refuse_an_update_changing_the_transient_list_as_an_incompatible_schema() {
            let result = validate_state_of_nice_document_update(platform_value!({
                "transient": ["name"],
            }))
            .expect("a transient change is a consensus error, not an internal one");

            assert_matches!(
                result.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::IncompatibleDocumentTypeSchemaError(e)
                )] if e.document_type_name() == "niceDocument"
                    && e.operation() == "add"
                    && e.property_path() == "/transient"
            );
        }

        /// Validates the state of an update giving the fixture's `niceDocument`
        /// every `(key, value)` of `keywords` on top of its stored schema.
        fn validate_state_of_nice_document_update(
            keywords: Value,
        ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
            let platform_version = PlatformVersion::latest();
            let TestData {
                mut data_contract,
                platform,
            } = setup_test();
            apply_contract(&platform, &data_contract, Default::default());

            let mut updated_document = data_contract
                .document_type_for_name("niceDocument")
                .expect("the fixture's niceDocument")
                .schema()
                .clone();
            for (key, value) in keywords
                .into_btree_string_map()
                .expect("the keywords are a map")
            {
                updated_document
                    .set_value(&key, value)
                    .expect("the keyword sets");
            }

            data_contract.increment_version();
            data_contract
                .set_document_schema(
                    "niceDocument",
                    updated_document,
                    true,
                    &mut vec![],
                    platform_version,
                )
                .expect("to be able to set document schema");

            let state_transition = DataContractUpdateTransitionV0 {
                identity_contract_nonce: 1,
                data_contract: DataContractInSerializationFormat::try_from_platform_versioned(
                    data_contract,
                    platform_version,
                )
                .expect("to be able to convert data contract to serialization format"),
                user_fee_increase: 0,
                signature: BinaryData::new(vec![0; 65]),
                signature_public_key_id: 0,
            };

            let state = platform.state.load();

            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };

            let mut execution_context =
                StateTransitionExecutionContext::default_for_platform_version(platform_version)
                    .expect("expected a platform version");

            DataContractUpdateTransition::V0(state_transition).validate_state(
                None,
                &platform_ref,
                ValidationMode::Validator,
                &BlockInfo::default(),
                &mut execution_context,
                None,
            )
        }

        /// Token costs are fixed when a document type is published. The schema
        /// compatibility check had no rule for `tokenCost` and failed with an
        /// internal error, dropping the transition unpaid; the parsed costs are
        /// now compared first and the update is refused with a consensus error.
        #[test]
        pub fn should_refuse_an_update_adding_a_token_cost_as_a_document_type_update_error() {
            let result = validate_state_of_nice_document_update(platform_value!({
                "tokenCost": {
                    "create": {
                        "contractId": Identifier::new([7; 32]).to_buffer(),
                        "tokenPosition": 0_u64,
                        "amount": 1_u64,
                    }
                }
            }))
            .expect("a token cost change is a consensus error, not an internal one");

            assert_matches!(
                result.errors.as_slice(),
                [ConsensusError::StateError(StateError::DocumentTypeUpdateError(e))]
                    if e.document_type_name() == "niceDocument"
                        && e.additional_message().contains(
                            "can not add the token cost of its create action"
                        )
            );
        }

        /// Writing out a default leaves the parsed document type as it was but
        /// changes its schema. The schema compatibility check had no rule for
        /// the keyword and failed with an internal error; the keyword is frozen
        /// now, and the update is refused as an incompatible schema change.
        #[test]
        pub fn should_refuse_an_update_writing_out_a_default_as_an_incompatible_schema() {
            let result = validate_state_of_nice_document_update(platform_value!({
                "keepsTransferHistory": false,
            }))
            .expect("writing out a default is a consensus error, not an internal one");

            assert_matches!(
                result.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::IncompatibleDocumentTypeSchemaError(e)
                )] if e.document_type_name() == "niceDocument"
                    && e.operation() == "add"
                    && e.property_path() == "/keepsTransferHistory"
            );
        }

        #[test]
        pub fn should_keep_history_if_contract_config_keeps_history_is_true() {
            let TestData {
                mut data_contract,
                platform,
            } = setup_test();

            let platform_version = PlatformVersion::latest();

            data_contract.config_mut().set_keeps_history(true);
            data_contract.config_mut().set_readonly(false);

            apply_contract(
                &platform,
                &data_contract,
                BlockInfo {
                    time_ms: 1000,
                    height: 100,
                    core_height: 10,
                    epoch: Default::default(),
                },
            );

            let updated_document = platform_value!({
                "type": "object",
                "properties": {
                    "name": {
                        "type": "string",
                        "position": 0
                    },
                    "newProp": {
                        "type": "integer",
                        "minimum": 0,
                        "position": 1
                    }
                },
                "required": [
                "$createdAt"
                ],
                "additionalProperties": false
            });

            data_contract.increment_version();
            data_contract
                .set_document_schema(
                    "niceDocument",
                    updated_document,
                    true,
                    &mut vec![],
                    platform_version,
                )
                .expect("to be able to set document schema");

            // TODO: add a data contract stop transition
            let state_transition = DataContractUpdateTransitionV0 {
                identity_contract_nonce: 1,
                data_contract: DataContractInSerializationFormat::try_from_platform_versioned(
                    data_contract.clone(),
                    platform_version,
                )
                .expect("to be able to convert data contract to serialization format"),
                user_fee_increase: 0,
                signature: BinaryData::new(vec![0; 65]),
                signature_public_key_id: 0,
            };

            let state = platform.state.load();

            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };

            let mut execution_context =
                StateTransitionExecutionContext::default_for_platform_version(platform_version)
                    .expect("expected a platform version");

            let result = DataContractUpdateTransition::V0(state_transition)
                .validate_state(
                    None,
                    &platform_ref,
                    ValidationMode::Validator,
                    &BlockInfo::default(),
                    &mut execution_context,
                    None,
                )
                .expect("state transition to be validated");

            assert!(result.is_valid());

            // This should store update and history
            apply_contract(
                &platform,
                &data_contract,
                BlockInfo {
                    time_ms: 2000,
                    height: 110,
                    core_height: 11,
                    epoch: Default::default(),
                },
            );

            // Fetch from time 0 without a limit or offset
            let contract_history = platform
                .drive
                .fetch_contract_with_history(
                    *data_contract.id().as_bytes(),
                    None,
                    0,
                    None,
                    None,
                    platform_version,
                )
                .expect("to get contract history");

            let keys = contract_history.keys().copied().collect::<Vec<u64>>();

            // Check that keys sorted from oldest to newest
            assert_eq!(contract_history.len(), 2);
            assert_eq!(keys[0], 1000);
            assert_eq!(keys[1], 2000);

            // Fetch with an offset should offset from the newest to oldest
            let contract_history = platform
                .drive
                .fetch_contract_with_history(
                    *data_contract.id().as_bytes(),
                    None,
                    0,
                    None,
                    Some(1),
                    platform_version,
                )
                .expect("to get contract history");

            let keys = contract_history.keys().copied().collect::<Vec<u64>>();

            assert_eq!(contract_history.len(), 1);
            assert_eq!(keys[0], 1000);

            // Check that when we limit ny 1 we get only the most recent contract
            let contract_history = platform
                .drive
                .fetch_contract_with_history(
                    *data_contract.id().as_bytes(),
                    None,
                    0,
                    Some(1),
                    None,
                    platform_version,
                )
                .expect("to get contract history");

            let keys = contract_history.keys().copied().collect::<Vec<u64>>();

            // Check that when we limit ny 1 we get only the most recent contract
            assert_eq!(contract_history.len(), 1);
            assert_eq!(keys[0], 2000);
        }

        #[test]
        fn should_return_invalid_result_if_trying_to_update_config() {
            let TestData {
                mut data_contract,
                platform,
            } = setup_test();

            let platform_version = PlatformVersion::latest();

            data_contract.config_mut().set_keeps_history(true);
            data_contract.config_mut().set_readonly(false);

            apply_contract(
                &platform,
                &data_contract,
                BlockInfo {
                    time_ms: 1000,
                    height: 100,
                    core_height: 10,
                    epoch: Default::default(),
                },
            );

            let updated_document_type = json!({
                "type": "object",
                "properties": {
                    "name": {
                        "type": "string",
                        "position": 0,
                    },
                    "newProp": {
                        "type": "u64",
                        "minimum": 0,
                        "position": 1,
                    }
                },
                "required": [
                "$createdAt"
                ],
                "additionalProperties": false
            });

            data_contract.increment_version();
            data_contract
                .set_document_schema(
                    "niceDocument",
                    updated_document_type.into(),
                    true,
                    &mut vec![],
                    platform_version,
                )
                .expect("to be able to set document schema");

            // It should be not possible to modify this
            data_contract.config_mut().set_keeps_history(false);

            let state_transition: DataContractUpdateTransitionV0 = (data_contract, 1)
                .try_into_platform_versioned(platform_version)
                .expect("expected an update transition");

            let state_transition: DataContractUpdateTransition = state_transition.into();

            let state = platform.state.load();

            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };

            let mut execution_context =
                StateTransitionExecutionContext::default_for_platform_version(platform_version)
                    .expect("expected a platform version");

            let result = state_transition
                .validate_state(
                    None,
                    &platform_ref,
                    ValidationMode::Validator,
                    &BlockInfo::default(),
                    &mut execution_context,
                    None,
                )
                .expect("state transition to be validated");

            assert!(!result.is_valid());
            let errors = assert_state_consensus_errors!(
                result,
                StateError::DataContractConfigUpdateError,
                1
            );
            let error = errors.first().expect("to have an error");
            assert_eq!(
                error.additional_message(),
                "contract can not change whether it keeps history: changing from true to false"
            );
        }
    }

    #[tokio::test]
    async fn test_data_contract_update_changing_various_document_type_options() {
        let mut platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_initial_state_structure();

        let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));

        let card_game_path = "tests/supporting_files/contract/crypto-card-game/crypto-card-game-direct-purchase-creation-restricted-to-owner.json";

        let platform_state = platform.state.load();
        let platform_version = platform_state
            .current_platform_version()
            .expect("expected to get current platform version");

        // let's construct the grovedb structure for the card game data contract
        let mut contract = json_document_to_contract(card_game_path, true, platform_version)
            .expect("expected to get data contract");

        contract.set_owner_id(identity.id());
        // Upgrade config to V1 (required since protocol version 12)
        contract.set_config(DataContractConfig::default_for_version(platform_version).unwrap());
        // The document types were parsed under the fixture's config, and integer widths
        // follow the config: parse them again under the one set, as a transition carrying
        // the contract would be, since Drive stores the types as they are
        let contract = DataContract::versioned_deserialize_trusted(
            &contract
                .serialize_to_bytes_with_platform_version(platform_version)
                .expect("expected to serialize the contract"),
            true,
            platform_version,
        )
        .expect("expected the contract to parse again");

        platform
            .drive
            .apply_contract(
                &contract,
                BlockInfo::default(),
                true,
                StorageFlags::optional_default_as_cow(),
                None,
                platform_version,
            )
            .expect("expected to apply contract successfully");

        let updated_card_game_path = "tests/supporting_files/contract/crypto-card-game/crypto-card-game-direct-purchase.json";

        // let's construct the grovedb structure for the card game data contract
        let mut contract_not_restricted_to_owner =
            json_document_to_contract(updated_card_game_path, true, platform_version)
                .expect("expected to get data contract");

        contract_not_restricted_to_owner.set_owner_id(identity.id());
        // Upgrade config to V1 (required since protocol version 12), with the document types
        // built from it, as the contract registered above was parsed again under it: a client
        // does not build a transition of a contract holding types of another config
        contract_not_restricted_to_owner
            .set_config_and_rebuild_document_types(
                DataContractConfig::default_for_version(platform_version).unwrap(),
                platform_version,
            )
            .expect("expected the config to be set");

        contract_not_restricted_to_owner.set_version(2);

        let data_contract_update_transition = DataContractUpdateTransition::new_from_data_contract(
            contract_not_restricted_to_owner,
            &identity.into_partial_identity_info(),
            key.id(),
            2,
            0,
            &signer,
            platform_version,
            None,
        )
        .await
        .expect("expect to create documents batch transition");

        let data_contract_update_serialized_transition = data_contract_update_transition
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &[data_contract_update_serialized_transition.clone()],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        // There is no issue because the creator of the contract made the document

        assert_eq!(processing_result.invalid_paid_count(), 1);

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit transaction");

        let result = processing_result.into_execution_results().remove(0);

        assert!(matches!(
            result,
            StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::StateError(
                    StateError::DocumentTypeUpdateError(ref error)
                ), ..
            } if error.data_contract_id() == &contract.id()
                && error.document_type_name() == "card"
                && error.additional_message() == "document type can not change creation restriction mode: changing from Owner Only to No Restrictions"
        ));
    }

    /// The data contract cache must hand block execution the definition its transaction holds,
    /// never a committed copy a concurrent reader put back, and must not keep the definition
    /// of an update the proposer rolled back.
    mod contract_cache_coherence {
        use super::*;
        use crate::execution::platform_events::state_transition_processing::test_fault_injection::FAIL_NEXT_SUCCESSFUL_EXECUTION;
        use dpp::serialization::{
            PlatformDeserializableWithPotentialValidationFromVersionedStructureTrusted,
            PlatformSerializableWithPlatformVersion,
        };
        use drive::grovedb::Transaction;

        /// A platform with a funded identity that owns a committed contract at version 1, and
        /// signed updates of that contract to versions 2 and 3.
        struct Scenario {
            platform: TempPlatform<MockCoreRPCLike>,
            contract_id: Identifier,
            update_to_v2: Vec<u8>,
            update_to_v3: Vec<u8>,
        }

        async fn setup_scenario() -> Scenario {
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_initial_state_structure();

            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));

            let platform_state = platform.state.load();
            let platform_version = platform_state
                .current_platform_version()
                .expect("expected to get current platform version");

            let card_game_path = "tests/supporting_files/contract/crypto-card-game/crypto-card-game-direct-purchase.json";
            let mut contract = json_document_to_contract(card_game_path, true, platform_version)
                .expect("expected to get data contract");
            contract.set_owner_id(identity.id());
            contract.set_config(DataContractConfig::default_for_version(platform_version).unwrap());
            // The document types were parsed under the fixture's config, and integer widths
            // follow the config: parse them again under the one set, as a transition carrying
            // the contract would be, since Drive stores the types as they are
            let contract = DataContract::versioned_deserialize_trusted(
                &contract
                    .serialize_to_bytes_with_platform_version(platform_version)
                    .expect("expected to serialize the contract"),
                true,
                platform_version,
            )
            .expect("expected the contract to parse again");

            platform
                .drive
                .apply_contract(
                    &contract,
                    BlockInfo::default(),
                    true,
                    StorageFlags::optional_default_as_cow(),
                    None,
                    platform_version,
                )
                .expect("expected to apply contract successfully");

            let partial_identity = identity.into_partial_identity_info();

            let mut contract_v2 = contract.clone();
            contract_v2.set_version(2);
            let update_to_v2 = DataContractUpdateTransition::new_from_data_contract(
                contract_v2,
                &partial_identity,
                key.id(),
                1,
                0,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expected to create the update to version 2")
            .serialize_to_bytes()
            .expect("expected to serialize the update to version 2");

            let mut contract_v3 = contract.clone();
            contract_v3.set_version(3);
            let update_to_v3 = DataContractUpdateTransition::new_from_data_contract(
                contract_v3,
                &partial_identity,
                key.id(),
                2,
                0,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expected to create the update to version 3")
            .serialize_to_bytes()
            .expect("expected to serialize the update to version 3");

            Scenario {
                platform,
                contract_id: contract.id(),
                update_to_v2,
                update_to_v3,
            }
        }

        fn execute(
            platform: &TempPlatform<MockCoreRPCLike>,
            transaction: &Transaction,
            raw_state_transitions: &[Vec<u8>],
            proposing: bool,
        ) -> Vec<StateTransitionExecutionResult> {
            let platform_state = platform.state.load();
            let platform_version = platform_state
                .current_platform_version()
                .expect("expected to get current platform version");

            platform
                .platform
                .process_raw_state_transitions(
                    raw_state_transitions,
                    &platform_state,
                    &BlockInfo::default(),
                    transaction,
                    platform_version,
                    proposing,
                    None,
                )
                .expect("expected to process state transitions")
                .into_execution_results()
        }

        fn contract_version_in(
            platform: &TempPlatform<MockCoreRPCLike>,
            contract_id: Identifier,
            transaction: Option<&Transaction>,
        ) -> u32 {
            let platform_version = PlatformVersion::latest();
            platform
                .drive
                .get_contract_with_fetch_info(
                    contract_id.to_buffer(),
                    false,
                    transaction,
                    platform_version,
                )
                .expect("expected to resolve the contract")
                .expect("expected the contract to be present")
                .contract
                .version()
        }

        fn root_hash(
            platform: &TempPlatform<MockCoreRPCLike>,
            transaction: &Transaction,
        ) -> [u8; 32] {
            let platform_version = PlatformVersion::latest();
            platform
                .drive
                .grove
                .root_hash(Some(transaction), &platform_version.drive.grove_version)
                .unwrap()
                .expect("expected the root hash")
        }

        /// Two validators execute a block that carries two sequential updates of the same
        /// contract. On one of them a committed-state read of the contract lands between the
        /// two updates, which is what a public `getDocuments` request does on a validator; the
        /// other is quiet. Before the fix the raced validator resolved the second update's
        /// "current" contract to the committed version 1 the query had put back into the
        /// global cache, rejected the update as a version mismatch, and computed a different
        /// app hash from the quiet one.
        #[tokio::test]
        async fn raced_and_quiet_validators_must_execute_two_sequential_updates_identically() {
            let raced = setup_scenario().await;
            let quiet = setup_scenario().await;
            let platform_version = PlatformVersion::latest();

            let raced_transaction = raced.platform.drive.grove.start_transaction();
            let quiet_transaction = quiet.platform.drive.grove.start_transaction();

            // The quiet validator: both updates back to back.
            let quiet_results = execute(
                &quiet.platform,
                &quiet_transaction,
                &[quiet.update_to_v2.clone(), quiet.update_to_v3.clone()],
                false,
            );
            assert!(
                matches!(
                    quiet_results.as_slice(),
                    [
                        StateTransitionExecutionResult::SuccessfulExecution { .. },
                        StateTransitionExecutionResult::SuccessfulExecution { .. }
                    ]
                ),
                "precondition: both updates are valid in sequence, got {quiet_results:?}"
            );

            // The raced validator: the first update, then the query, then the second update.
            let first = execute(
                &raced.platform,
                &raced_transaction,
                &[raced.update_to_v2.clone()],
                false,
            );
            assert!(
                matches!(
                    first.as_slice(),
                    [StateTransitionExecutionResult::SuccessfulExecution { .. }]
                ),
                "precondition: the first update is valid, got {first:?}"
            );

            let queried = raced
                .platform
                .drive
                .get_contract_with_fetch_info(
                    raced.contract_id.to_buffer(),
                    true,
                    None,
                    platform_version,
                )
                .expect("expected the query to succeed")
                .expect("expected the committed contract");
            assert_eq!(
                queried.contract.version(),
                1,
                "precondition: the query reads committed state, which still holds version 1"
            );

            let second = execute(
                &raced.platform,
                &raced_transaction,
                &[raced.update_to_v3.clone()],
                false,
            );
            assert!(
                matches!(
                    second.as_slice(),
                    [StateTransitionExecutionResult::SuccessfulExecution { .. }]
                ),
                "the raced validator must accept the second update like the quiet one, got {second:?}"
            );

            assert_eq!(
                contract_version_in(&raced.platform, raced.contract_id, Some(&raced_transaction)),
                3
            );
            assert_eq!(
                root_hash(&raced.platform, &raced_transaction),
                root_hash(&quiet.platform, &quiet_transaction),
                "both validators must compute the same app hash for the block"
            );
        }

        /// The proposer strips a transition whose result is an internal error and rolls its
        /// writes back. A contract update that got as far as applying had its definition
        /// re-seeded into the block cache; the rollback must take that phantom definition with
        /// it, or the rest of the proposal validates against a contract the block does not
        /// contain.
        #[tokio::test]
        async fn a_rolled_back_contract_update_must_not_leave_its_definition_in_the_block_cache() {
            let scenario = setup_scenario().await;
            let transaction = scenario.platform.drive.grove.start_transaction();

            FAIL_NEXT_SUCCESSFUL_EXECUTION.with(|flag| flag.set(true));
            let results = execute(
                &scenario.platform,
                &transaction,
                &[scenario.update_to_v2.clone()],
                true,
            );
            assert!(
                matches!(
                    results.as_slice(),
                    [StateTransitionExecutionResult::InternalError(_)]
                ),
                "precondition: the injected fault must strip the update, got {results:?}"
            );

            assert_eq!(
                contract_version_in(&scenario.platform, scenario.contract_id, Some(&transaction)),
                1,
                "the rollback must undo the update in what the block reads"
            );
            if let Some(cached) = scenario
                .platform
                .drive
                .cache
                .data_contracts
                .get(scenario.contract_id.to_buffer(), true)
            {
                assert_eq!(
                    cached.contract.version(),
                    1,
                    "no phantom definition may remain in the block cache after the rollback"
                );
            }

            // The same update must then apply cleanly onto the rolled-back state, exactly as
            // it would have had the failed attempt never run.
            let results = execute(
                &scenario.platform,
                &transaction,
                &[scenario.update_to_v2.clone()],
                true,
            );
            assert!(
                matches!(
                    results.as_slice(),
                    [StateTransitionExecutionResult::SuccessfulExecution { .. }]
                ),
                "the update must apply onto the rolled-back state, got {results:?}"
            );
            assert_eq!(
                contract_version_in(&scenario.platform, scenario.contract_id, Some(&transaction)),
                2
            );
        }
    }

    /// A contract update refused by the document type comparison or the schema
    /// comparison is a paid consensus error: the transition stays in the block,
    /// its identity contract nonce is bumped and its fee is charged. Protocol
    /// version 14 used to fail these updates with an internal error, which
    /// left the transition out of the block.
    mod refused_keyword_updates {
        use super::*;
        use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
        use dpp::data_contract::schema::DataContractSchemaMethodsV0;
        use dpp::identity::identity_nonce::IDENTITY_NONCE_VALUE_FILTER;
        use dpp::platform_value::{platform_value, Value};

        /// Processes an update, signed with identity contract nonce 1, giving
        /// the fixture's `niceDocument` every `(key, value)` of `keywords` on
        /// top of its stored schema. Returns the execution result, then the
        /// identity's contract nonce and the credits it was charged once the
        /// block is committed.
        async fn process_nice_document_update(
            keywords: Value,
        ) -> (StateTransitionExecutionResult, Option<u64>, Credits) {
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_initial_state_structure();
            let initial_balance = dash_to_credits!(1.0);
            let (identity, signer, key) = setup_identity(&mut platform, 958, initial_balance);
            let identity_id = identity.id();

            let platform_state = platform.state.load();
            let platform_version = platform_state
                .current_platform_version()
                .expect("expected to get current platform version");

            let mut data_contract =
                get_data_contract_fixture(None, 0, platform_version.protocol_version)
                    .data_contract_owned();
            data_contract.set_owner_id(identity_id);
            apply_contract(&platform, &data_contract, BlockInfo::default());

            let mut updated_document = data_contract
                .document_type_for_name("niceDocument")
                .expect("the fixture's niceDocument")
                .schema()
                .clone();
            for (key, value) in keywords
                .into_btree_string_map()
                .expect("the keywords are a map")
            {
                updated_document
                    .set_value(&key, value)
                    .expect("the keyword sets");
            }
            let mut updated_data_contract = data_contract.clone();
            updated_data_contract.set_version(2);
            updated_data_contract
                .set_document_schema(
                    "niceDocument",
                    updated_document,
                    true,
                    &mut vec![],
                    platform_version,
                )
                .expect("to be able to set document schema");

            let transition = DataContractUpdateTransition::new_from_data_contract(
                updated_data_contract,
                &identity.into_partial_identity_info(),
                key.id(),
                1,
                0,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create data contract update transition");
            let serialized_transition = transition
                .serialize_to_bytes()
                .expect("expected serialized state transition");

            let transaction = platform.drive.grove.start_transaction();
            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[serialized_transition],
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

            let mut execution_results = processing_result.into_execution_results();
            assert_eq!(execution_results.len(), 1, "{execution_results:?}");

            let nonce = platform
                .drive
                .fetch_identity_contract_nonce(
                    identity_id.to_buffer(),
                    data_contract.id().to_buffer(),
                    true,
                    None,
                    platform_version,
                )
                .expect("expected to fetch the identity contract nonce")
                .map(|nonce| nonce & IDENTITY_NONCE_VALUE_FILTER);
            let balance = platform
                .drive
                .fetch_identity_balance(identity_id.to_buffer(), None, platform_version)
                .expect("expected to fetch the balance")
                .expect("the identity has a balance");

            (
                execution_results.remove(0),
                nonce,
                initial_balance - balance,
            )
        }

        #[tokio::test]
        async fn should_charge_a_refused_token_cost_change_as_a_paid_consensus_error() {
            let (result, nonce, charged) = process_nice_document_update(platform_value!({
                "tokenCost": {
                    "create": {
                        "contractId": Identifier::new([7; 32]).to_buffer(),
                        "tokenPosition": 0_u64,
                        "amount": 1_u64,
                    }
                }
            }))
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(StateError::DocumentTypeUpdateError(e)),
                    ..
                } if e.additional_message().contains("can not add the token cost of its create action")
            );
            assert_eq!(nonce, Some(1));
            assert!(charged > 0, "the fee is charged");
        }

        #[tokio::test]
        async fn should_charge_a_refused_schema_edit_as_a_paid_consensus_error() {
            let (result, nonce, charged) = process_nice_document_update(platform_value!({
                "keepsTransferHistory": false,
            }))
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::BasicError(
                        BasicError::IncompatibleDocumentTypeSchemaError(e)
                    ),
                    ..
                } if e.operation() == "add" && e.property_path() == "/keepsTransferHistory"
            );
            assert_eq!(nonce, Some(1));
            assert!(charged > 0, "the fee is charged");
        }
    }

    mod group_tests {
        use super::*;
        use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult::UnpaidConsensusError;

        #[tokio::test]
        async fn test_data_contract_update_can_not_remove_groups() {
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_initial_state_structure();

            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));

            let (identity_2, _, _) = setup_identity(&mut platform, 123, dash_to_credits!(1.0));

            let platform_state = platform.state.load();
            let platform_version = platform_state
                .current_platform_version()
                .expect("expected to get current platform version");

            // Create an initial data contract with groups
            let mut data_contract =
                get_data_contract_fixture(None, 0, platform_version.protocol_version)
                    .data_contract_owned();

            data_contract.set_owner_id(identity.id());

            {
                // Add groups to the contract
                let groups = data_contract.groups_mut().expect("expected groups");
                groups.insert(
                    0,
                    Group::V0(GroupV0 {
                        members: [(identity.id(), 1), (identity_2.id(), 1)].into(),
                        required_power: 1,
                    }),
                );
                groups.insert(
                    1,
                    Group::V0(GroupV0 {
                        members: [(identity.id(), 1), (identity_2.id(), 1)].into(),
                        required_power: 1,
                    }),
                );
            }

            platform
                .drive
                .apply_contract(
                    &data_contract,
                    BlockInfo::default(),
                    true,
                    StorageFlags::optional_default_as_cow(),
                    None,
                    platform_version,
                )
                .expect("expected to apply contract successfully");

            // Create an updated contract with one group removed
            let mut updated_data_contract = data_contract.clone();
            updated_data_contract.set_version(2);

            {
                // Remove a group from the updated contract
                let groups = updated_data_contract.groups_mut().expect("expected groups");
                groups.remove(&1).expect("expected to remove group");
            }

            let data_contract_update_transition =
                DataContractUpdateTransition::new_from_data_contract(
                    updated_data_contract,
                    &identity.into_partial_identity_info(),
                    key.id(),
                    2,
                    0,
                    &signer,
                    platform_version,
                    None,
                )
                .await
                .expect("expect to create data contract update transition");

            let data_contract_update_serialized_transition = data_contract_update_transition
                .serialize_to_bytes()
                .expect("expected serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[data_contract_update_serialized_transition.clone()],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transition");

            // Extract the error and check the message
            if let [StateTransitionExecutionResult::PaidConsensusError {
                error:
                    ConsensusError::StateError(StateError::DataContractUpdateActionNotAllowedError(
                        error,
                    )),
                ..
            }] = processing_result.execution_results().as_slice()
            {
                assert_eq!(
                    error.action(),
                    "remove group",
                    "expected error message to match 'remove group'"
                );
                assert_eq!(
                    error.data_contract_id(),
                    data_contract.id(),
                    "expected the error to reference the correct data contract ID"
                );
            } else {
                panic!("Expected a DataContractUpdateActionNotAllowedError");
            }

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");
        }

        #[tokio::test]
        async fn test_data_contract_update_can_not_alter_group() {
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_initial_state_structure();

            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));

            let (identity_2, _, _) = setup_identity(&mut platform, 123, dash_to_credits!(1.0));

            let platform_state = platform.state.load();
            let platform_version = platform_state
                .current_platform_version()
                .expect("expected to get current platform version");

            // Create an initial data contract with groups
            let mut data_contract =
                get_data_contract_fixture(None, 0, platform_version.protocol_version)
                    .data_contract_owned();

            data_contract.set_owner_id(identity.id());

            {
                // Add groups to the contract
                let groups = data_contract.groups_mut().expect("expected groups");
                groups.insert(
                    0,
                    Group::V0(GroupV0 {
                        members: [(identity.id(), 1), (identity_2.id(), 1)].into(),
                        required_power: 1,
                    }),
                );
                groups.insert(
                    1,
                    Group::V0(GroupV0 {
                        members: [(identity.id(), 1), (identity_2.id(), 1)].into(),
                        required_power: 1,
                    }),
                );
            }

            platform
                .drive
                .apply_contract(
                    &data_contract,
                    BlockInfo::default(),
                    true,
                    StorageFlags::optional_default_as_cow(),
                    None,
                    platform_version,
                )
                .expect("expected to apply contract successfully");

            // Create an updated contract with one group removed
            let mut updated_data_contract = data_contract.clone();
            updated_data_contract.set_version(2);

            {
                // Add a group to the updated contract
                let groups = updated_data_contract.groups_mut().expect("expected groups");
                groups.insert(
                    1,
                    Group::V0(GroupV0 {
                        members: [(identity.id(), 1), (identity_2.id(), 1)].into(),
                        required_power: 2,
                    }),
                );
            }

            let data_contract_update_transition =
                DataContractUpdateTransition::new_from_data_contract(
                    updated_data_contract,
                    &identity.into_partial_identity_info(),
                    key.id(),
                    2,
                    0,
                    &signer,
                    platform_version,
                    None,
                )
                .await
                .expect("expect to create data contract update transition");

            let data_contract_update_serialized_transition = data_contract_update_transition
                .serialize_to_bytes()
                .expect("expected serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[data_contract_update_serialized_transition.clone()],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transition");

            // Extract the error and check the message
            if let [StateTransitionExecutionResult::PaidConsensusError {
                error:
                    ConsensusError::StateError(StateError::DataContractUpdateActionNotAllowedError(
                        error,
                    )),
                ..
            }] = processing_result.execution_results().as_slice()
            {
                assert_eq!(
                    error.action(),
                    "change group at position 1 is not allowed",
                    "expected error message to match 'change group at position 1 is not allowed'"
                );
                assert_eq!(
                    error.data_contract_id(),
                    data_contract.id(),
                    "expected the error to reference the correct data contract ID"
                );
            } else {
                panic!("Expected a DataContractUpdateActionNotAllowedError");
            }

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");
        }

        #[tokio::test]
        async fn test_data_contract_update_can_not_add_new_group_with_gap() {
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_initial_state_structure();

            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));

            let platform_state = platform.state.load();
            let platform_version = platform_state
                .current_platform_version()
                .expect("expected to get current platform version");

            // Create an initial data contract with groups
            let mut data_contract =
                get_data_contract_fixture(None, 0, platform_version.protocol_version)
                    .data_contract_owned();

            data_contract.set_owner_id(identity.id());

            {
                // Add groups to the contract
                let groups = data_contract.groups_mut().expect("expected groups");
                groups.insert(
                    0,
                    Group::V0(GroupV0 {
                        members: [(identity.id(), 1)].into(),
                        required_power: 1,
                    }),
                );
                groups.insert(
                    1,
                    Group::V0(GroupV0 {
                        members: [(identity.id(), 1)].into(),
                        required_power: 1,
                    }),
                );
            }

            platform
                .drive
                .apply_contract(
                    &data_contract,
                    BlockInfo::default(),
                    true,
                    StorageFlags::optional_default_as_cow(),
                    None,
                    platform_version,
                )
                .expect("expected to apply contract successfully");

            // Create an updated contract with one group removed
            let mut updated_data_contract = data_contract.clone();
            updated_data_contract.set_version(2);

            {
                // Remove a group from the updated contract
                let groups = updated_data_contract.groups_mut().expect("expected groups");
                groups.insert(
                    3,
                    Group::V0(GroupV0 {
                        members: [(identity.id(), 2)].into(),
                        required_power: 2,
                    }),
                );
            }

            let data_contract_update_transition =
                DataContractUpdateTransition::new_from_data_contract(
                    updated_data_contract,
                    &identity.into_partial_identity_info(),
                    key.id(),
                    2,
                    0,
                    &signer,
                    platform_version,
                    None,
                )
                .await
                .expect("expect to create data contract update transition");

            let data_contract_update_serialized_transition = data_contract_update_transition
                .serialize_to_bytes()
                .expect("expected serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[data_contract_update_serialized_transition.clone()],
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
                [UnpaidConsensusError(ConsensusError::BasicError(
                    BasicError::NonContiguousContractGroupPositionsError(_)
                ))]
            );

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");
        }

        #[tokio::test]
        async fn test_data_contract_update_can_add_new_group() {
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_initial_state_structure();

            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));

            let (identity_2, _, _) = setup_identity(&mut platform, 928, dash_to_credits!(0.1));

            let (identity_3, _, _) = setup_identity(&mut platform, 8, dash_to_credits!(0.1));

            let platform_state = platform.state.load();
            let platform_version = platform_state
                .current_platform_version()
                .expect("expected to get current platform version");

            // Create an initial data contract with groups
            let mut data_contract =
                get_data_contract_fixture(None, 0, platform_version.protocol_version)
                    .data_contract_owned();

            data_contract.set_owner_id(identity.id());

            {
                // Add groups to the contract
                let groups = data_contract.groups_mut().expect("expected groups");
                groups.insert(
                    0,
                    Group::V0(GroupV0 {
                        members: [
                            (identity.id(), 1),
                            (identity_2.id(), 1),
                            (identity_3.id(), 1),
                        ]
                        .into(),
                        required_power: 3,
                    }),
                );
                groups.insert(
                    1,
                    Group::V0(GroupV0 {
                        members: [
                            (identity.id(), 1),
                            (identity_2.id(), 2),
                            (identity_3.id(), 1),
                        ]
                        .into(),
                        required_power: 3,
                    }),
                );
            }

            platform
                .drive
                .apply_contract(
                    &data_contract,
                    BlockInfo::default(),
                    true,
                    StorageFlags::optional_default_as_cow(),
                    None,
                    platform_version,
                )
                .expect("expected to apply contract successfully");

            // Create an updated contract with one group removed
            let mut updated_data_contract = data_contract.clone();
            updated_data_contract.set_version(2);

            {
                // Remove a group from the updated contract
                let groups = updated_data_contract.groups_mut().expect("expected groups");
                groups.insert(
                    2,
                    Group::V0(GroupV0 {
                        members: [
                            (identity.id(), 1),
                            (identity_2.id(), 2),
                            (identity_3.id(), 2),
                        ]
                        .into(),
                        required_power: 3,
                    }),
                );
            }

            let data_contract_update_transition =
                DataContractUpdateTransition::new_from_data_contract(
                    updated_data_contract,
                    &identity.into_partial_identity_info(),
                    key.id(),
                    2,
                    0,
                    &signer,
                    platform_version,
                    None,
                )
                .await
                .expect("expect to create data contract update transition");

            let data_contract_update_serialized_transition = data_contract_update_transition
                .serialize_to_bytes()
                .expect("expected serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[data_contract_update_serialized_transition.clone()],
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
    }

    mod token_tests {
        use super::*;
        use crate::execution::validation::state_transition::tests::{
            create_token_contract_with_owner_identity, make_token_non_transferable,
        };
        use dpp::consensus::codes::ErrorWithCode;
        use dpp::data_contract::schema::DataContractSchemaMethodsV0;
        use dpp::platform_value::platform_value;
        use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult::UnpaidConsensusError;
        use crate::platform_types::state_transitions_processing_result::StateTransitionsProcessingResult;
        use dpp::balances::credits::TokenAmount;
        use dpp::block::epoch::Epoch;
        use dpp::data_contract::accessors::v1::DataContractV1Setters;
        use dpp::data_contract::associated_token::token_distribution_key::TokenDistributionType;
        use dpp::data_contract::associated_token::token_pre_programmed_distribution::v0::TokenPreProgrammedDistributionV0;
        use dpp::data_contract::associated_token::token_pre_programmed_distribution::TokenPreProgrammedDistribution;
        use dpp::state_transition::batch_transition::methods::v1::DocumentsBatchTransitionMethodsV1;
        use dpp::state_transition::batch_transition::BatchTransition;
        use dpp::util::deserializer::ProtocolVersion;
        use dpp::data_contract::associated_token::token_configuration::accessors::v0::{TokenConfigurationV0Getters, TokenConfigurationV0Setters};
        use dpp::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
        use dpp::data_contract::associated_token::token_configuration::TokenConfiguration;
        use dpp::data_contract::associated_token::token_configuration_convention::accessors::v0::TokenConfigurationConventionV0Getters;
        use dpp::data_contract::associated_token::token_configuration_convention::v0::TokenConfigurationConventionV0;
        use dpp::data_contract::associated_token::token_configuration_convention::TokenConfigurationConvention;
        use dpp::data_contract::associated_token::token_configuration_localization::v0::TokenConfigurationLocalizationV0;
        use dpp::data_contract::associated_token::token_configuration_localization::TokenConfigurationLocalization;
        use dpp::data_contract::associated_token::token_distribution_rules::accessors::v0::TokenDistributionRulesV0Setters;
        use dpp::data_contract::associated_token::token_perpetual_distribution::distribution_function::DistributionFunction;
        use dpp::data_contract::associated_token::token_perpetual_distribution::distribution_recipient::TokenDistributionRecipient;
        use dpp::data_contract::associated_token::token_perpetual_distribution::reward_distribution_type::RewardDistributionType;
        use dpp::data_contract::associated_token::token_perpetual_distribution::TokenPerpetualDistribution;
        use dpp::data_contract::associated_token::token_perpetual_distribution::v0::TokenPerpetualDistributionV0;
        use dpp::data_contract::change_control_rules::authorized_action_takers::AuthorizedActionTakers;
        use dpp::data_contract::change_control_rules::ChangeControlRules;
        use dpp::data_contract::change_control_rules::v0::ChangeControlRulesV0;
        use dpp::state_transition::proof_result::StateTransitionProofResult;
        use drive::drive::Drive;

        #[tokio::test]
        async fn test_data_contract_update_can_add_new_token() {
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_initial_state_structure();

            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));

            let platform_state = platform.state.load();
            let platform_version = platform_state
                .current_platform_version()
                .expect("expected to get current platform version");

            // ── original contract (no tokens) ─────────────────────────────────
            let mut data_contract =
                get_data_contract_fixture(None, 0, platform_version.protocol_version)
                    .data_contract_owned();
            data_contract.set_owner_id(identity.id());

            platform
                .drive
                .apply_contract(
                    &data_contract,
                    BlockInfo::default(),
                    true,
                    StorageFlags::optional_default_as_cow(),
                    None,
                    platform_version,
                )
                .expect("expected to apply contract successfully");

            // ── updated contract: add a well‑formed token at position 0 ──────
            let mut updated_data_contract = data_contract.clone();
            updated_data_contract.set_version(2);

            let valid_token_cfg = {
                let mut cfg =
                    TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive());
                cfg.set_base_supply(1_000_000);

                cfg.set_conventions(TokenConfigurationConvention::V0(
                    TokenConfigurationConventionV0 {
                        localizations: BTreeMap::from([(
                            "en".to_string(),
                            TokenConfigurationLocalization::V0(TokenConfigurationLocalizationV0 {
                                should_capitalize: true,
                                singular_form: "credit".to_string(),
                                plural_form: "credits".to_string(),
                            }),
                        )]),
                        decimals: 8,
                    },
                ));
                cfg
            };

            updated_data_contract.add_token(0, valid_token_cfg);

            let data_contract_update_transition =
                DataContractUpdateTransition::new_from_data_contract(
                    updated_data_contract.clone(),
                    &identity.into_partial_identity_info(),
                    key.id(),
                    2,
                    0,
                    &signer,
                    platform_version,
                    None,
                )
                .await
                .expect("expect to create data contract update transition");

            let tx_bytes = data_contract_update_transition
                .serialize_to_bytes()
                .expect("expected serialized state transition");

            let transaction = platform.drive.grove.start_transaction();
            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[tx_bytes],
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

            // Prove & verify
            let proof = platform
                .drive
                .prove_state_transition(&data_contract_update_transition, None, platform_version)
                .expect("expect to prove state transition");
            let (_root_hash, result) = Drive::verify_state_transition_was_executed_with_proof(
                &data_contract_update_transition,
                &BlockInfo::default(),
                proof.data.as_ref().expect("expected data"),
                &|_| Ok(None),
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
            .unwrap_or_else(|e| {
                panic!(
                    "expect to verify state transition proof {}, error is {}",
                    hex::encode(proof.data.expect("expected data")),
                    e
                )
            });
            assert_matches!(result, StateTransitionProofResult::VerifiedDataContract(_));
        }

        /// A contract update can only bring an external token cost in with a new document type,
        /// and that cost pays the contract owner, which a non-transferable token refuses
        /// (protocol version 14).
        #[tokio::test]
        async fn should_refuse_an_update_adding_a_type_paying_an_external_non_transferable_token() {
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_initial_state_structure();

            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));
            let (token_contract_owner, _, _) =
                setup_identity(&mut platform, 11, dash_to_credits!(0.1));

            let platform_state = platform.state.load();
            let platform_version = platform_state
                .current_platform_version()
                .expect("expected to get current platform version");

            let (token_contract, token_id) = create_token_contract_with_owner_identity(
                &mut platform,
                token_contract_owner.id(),
                Some(make_token_non_transferable),
                None,
                None,
                None,
                platform_version,
            );

            let mut data_contract =
                get_data_contract_fixture(None, 0, platform_version.protocol_version)
                    .data_contract_owned();
            data_contract.set_owner_id(identity.id());

            platform
                .drive
                .apply_contract(
                    &data_contract,
                    BlockInfo::default(),
                    true,
                    StorageFlags::optional_default_as_cow(),
                    None,
                    platform_version,
                )
                .expect("expected to apply contract successfully");

            let mut updated_data_contract = data_contract.clone();
            updated_data_contract.set_version(2);
            updated_data_contract
                .set_document_schema(
                    "tip",
                    platform_value!({
                        "type": "object",
                        "properties": {
                            "message": {"type": "string", "position": 0, "maxLength": 40_u32},
                        },
                        "tokenCost": {
                            "create": {
                                "contractId": token_contract.id().to_buffer(),
                                "tokenPosition": 0_u64,
                                "amount": 1_u64,
                            }
                        },
                        "additionalProperties": false,
                    }),
                    true,
                    &mut vec![],
                    platform_version,
                )
                .expect("expected to add the tip document type");

            let data_contract_update_transition =
                DataContractUpdateTransition::new_from_data_contract(
                    updated_data_contract,
                    &identity.into_partial_identity_info(),
                    key.id(),
                    2,
                    0,
                    &signer,
                    platform_version,
                    None,
                )
                .await
                .expect("expect to create data contract update transition");

            let transaction = platform.drive.grove.start_transaction();
            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[data_contract_update_transition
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

            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::PaidConsensusError {
                    error: error @ ConsensusError::StateError(
                        StateError::TokenNotTransferableError(inner)
                    ),
                    ..
                }] if *inner.token_id() == token_id
                    && inner.action() == "document type tip's create token cost (it pays the contract owner)"
                    && error.code() == 40726
            );
        }

        #[tokio::test]
        async fn test_data_contract_update_with_token_setting_identifier_that_does_exist() {
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_initial_state_structure();

            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));
            let (identity2, _signer2, _key2) =
                setup_identity(&mut platform, 93, dash_to_credits!(0.2));

            let platform_state = platform.state.load();
            let platform_version = PlatformVersion::latest();

            let mut original_contract =
                get_data_contract_fixture(None, 0, platform_version.protocol_version)
                    .data_contract_owned();
            original_contract.set_owner_id(identity.id());

            platform
                .drive
                .apply_contract(
                    &original_contract,
                    BlockInfo::default(),
                    true,
                    StorageFlags::optional_default_as_cow(),
                    None,
                    platform_version,
                )
                .expect("expected to apply contract");

            let mut updated_contract = original_contract.clone();
            updated_contract.set_version(2);

            let mut token_config =
                TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive());
            token_config.set_base_supply(100_000);
            token_config.set_manual_minting_rules(ChangeControlRules::V0(ChangeControlRulesV0 {
                authorized_to_make_change: AuthorizedActionTakers::Identity(identity2.id()),
                admin_action_takers: AuthorizedActionTakers::ContractOwner,
                changing_authorized_action_takers_to_no_one_allowed: false,
                changing_admin_action_takers_to_no_one_allowed: false,
                self_changing_admin_action_takers_allowed: false,
            }));

            token_config.set_conventions(TokenConfigurationConvention::V0(
                TokenConfigurationConventionV0 {
                    localizations: BTreeMap::from([(
                        "en".to_string(),
                        TokenConfigurationLocalization::V0(TokenConfigurationLocalizationV0 {
                            should_capitalize: true,
                            singular_form: "test".to_string(),
                            plural_form: "tests".to_string(),
                        }),
                    )]),
                    decimals: 8,
                },
            ));

            updated_contract.add_token(0, token_config);

            let transition = DataContractUpdateTransition::new_from_data_contract(
                updated_contract,
                &identity.into_partial_identity_info(),
                key.id(),
                2,
                0,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expected update transition");

            let serialized = transition.serialize_to_bytes().expect("serialize");

            let transaction = platform.drive.grove.start_transaction();
            let result = platform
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
                .expect("expected processing");

            assert_matches!(
                result.execution_results().as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("commit");
        }
        #[tokio::test]
        async fn test_data_contract_update_with_token_setting_identifier_that_does_not_exist() {
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_initial_state_structure();

            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));
            let platform_state = platform.state.load();
            let platform_version = PlatformVersion::latest();

            let mut original_contract =
                get_data_contract_fixture(None, 0, platform_version.protocol_version)
                    .data_contract_owned();
            original_contract.set_owner_id(identity.id());

            platform
                .drive
                .apply_contract(
                    &original_contract,
                    BlockInfo::default(),
                    true,
                    StorageFlags::optional_default_as_cow(),
                    None,
                    platform_version,
                )
                .expect("expected to apply contract");

            let mut updated_contract = original_contract.clone();
            updated_contract.set_version(2);

            let mut token_config =
                TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive());
            token_config.set_base_supply(1_000_000);

            token_config.set_manual_minting_rules(ChangeControlRules::V0(ChangeControlRulesV0 {
                authorized_to_make_change: AuthorizedActionTakers::Identity(Identifier::from(
                    [4; 32],
                )), // doesn't exist
                admin_action_takers: AuthorizedActionTakers::ContractOwner,
                changing_authorized_action_takers_to_no_one_allowed: false,
                changing_admin_action_takers_to_no_one_allowed: false,
                self_changing_admin_action_takers_allowed: false,
            }));

            token_config.set_conventions(TokenConfigurationConvention::V0(
                TokenConfigurationConventionV0 {
                    localizations: BTreeMap::from([(
                        "en".to_string(),
                        TokenConfigurationLocalization::V0(TokenConfigurationLocalizationV0 {
                            should_capitalize: true,
                            singular_form: "test".to_string(),
                            plural_form: "tests".to_string(),
                        }),
                    )]),
                    decimals: 8,
                },
            ));

            updated_contract.add_token(0, token_config);

            let transition = DataContractUpdateTransition::new_from_data_contract(
                updated_contract,
                &identity.into_partial_identity_info(),
                key.id(),
                2,
                0,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expected update transition");

            let serialized = transition.serialize_to_bytes().expect("serialize");

            let transaction = platform.drive.grove.start_transaction();
            let result = platform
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
                .expect("expected processing");

            assert_matches!(
                result.execution_results().as_slice(),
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
                .expect("commit");
        }

        #[tokio::test]
        async fn test_data_contract_update_can_not_add_new_token_with_gap() {
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_initial_state_structure();

            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));

            let platform_state = platform.state.load();
            let platform_version = platform_state
                .current_platform_version()
                .expect("expected to get current platform version");

            // ── original contract with token at position 0 ───────────────────
            let mut data_contract =
                get_data_contract_fixture(None, 0, platform_version.protocol_version)
                    .data_contract_owned();
            data_contract.set_owner_id(identity.id());
            data_contract.add_token(
                0,
                TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive()),
            );
            data_contract
                .tokens_mut()
                .expect("expected tokens")
                .get_mut(&0)
                .expect("expected token")
                .conventions_mut()
                .localizations_mut()
                .insert(
                    "en".to_string(),
                    TokenConfigurationLocalization::V0(TokenConfigurationLocalizationV0 {
                        should_capitalize: true,
                        singular_form: "test".to_string(),
                        plural_form: "tests".to_string(),
                    }),
                );

            platform
                .drive
                .apply_contract(
                    &data_contract,
                    BlockInfo::default(),
                    true,
                    StorageFlags::optional_default_as_cow(),
                    None,
                    platform_version,
                )
                .expect("expected to apply contract successfully");

            // ── updated contract: try to add token at position 2 (gap) ───────
            let mut updated_data_contract = data_contract.clone();
            updated_data_contract.set_version(2);

            updated_data_contract.add_token(
                2, // <‑‑ non‑contiguous
                TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive()),
            );

            let data_contract_update_transition =
                DataContractUpdateTransition::new_from_data_contract(
                    updated_data_contract,
                    &identity.into_partial_identity_info(),
                    key.id(),
                    2,
                    0,
                    &signer,
                    platform_version,
                    None,
                )
                .await
                .expect("expect to create data contract update transition");

            let tx_bytes = data_contract_update_transition
                .serialize_to_bytes()
                .expect("expected serialized state transition");

            let transaction = platform.drive.grove.start_transaction();
            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[tx_bytes],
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
                [UnpaidConsensusError(ConsensusError::BasicError(
                    BasicError::NonContiguousContractTokenPositionsError(_)
                ))]
            );

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");
        }

        #[tokio::test]
        async fn test_data_contract_update_can_not_add_new_token_with_large_base_supply() {
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_initial_state_structure();

            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));

            let platform_state = platform.state.load();
            let platform_version = platform_state
                .current_platform_version()
                .expect("expected to get current platform version");

            // ── original contract (no tokens) ────────────────────────────────
            let mut data_contract =
                get_data_contract_fixture(None, 0, platform_version.protocol_version)
                    .data_contract_owned();
            data_contract.set_owner_id(identity.id());

            platform
                .drive
                .apply_contract(
                    &data_contract,
                    BlockInfo::default(),
                    true,
                    StorageFlags::optional_default_as_cow(),
                    None,
                    platform_version,
                )
                .expect("expected to apply contract successfully");

            // ── updated contract: token with base_supply > i64::MAX ──────────
            let mut updated_data_contract = data_contract.clone();
            updated_data_contract.set_version(2);

            let mut huge_supply_cfg =
                TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive());
            huge_supply_cfg.set_base_supply(i64::MAX as u64 + 1);

            updated_data_contract.add_token(0, huge_supply_cfg);

            let data_contract_update_transition =
                DataContractUpdateTransition::new_from_data_contract(
                    updated_data_contract,
                    &identity.into_partial_identity_info(),
                    key.id(),
                    2,
                    0,
                    &signer,
                    platform_version,
                    None,
                )
                .await
                .expect("expect to create data contract update transition");

            let tx_bytes = data_contract_update_transition
                .serialize_to_bytes()
                .expect("expected serialized state transition");

            let transaction = platform.drive.grove.start_transaction();
            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[tx_bytes],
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
                [UnpaidConsensusError(ConsensusError::BasicError(
                    BasicError::InvalidTokenBaseSupplyError(_)
                ))]
            );

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");
        }

        #[tokio::test]
        async fn test_data_contract_update_can_not_add_new_token_with_invalid_localization() {
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_initial_state_structure();

            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));

            let platform_state = platform.state.load();
            let platform_version = platform_state
                .current_platform_version()
                .expect("expected to get current platform version");

            // ── original contract (no tokens) ────────────────────────────────
            let mut data_contract =
                get_data_contract_fixture(None, 0, platform_version.protocol_version)
                    .data_contract_owned();
            data_contract.set_owner_id(identity.id());

            platform
                .drive
                .apply_contract(
                    &data_contract,
                    BlockInfo::default(),
                    true,
                    StorageFlags::optional_default_as_cow(),
                    None,
                    platform_version,
                )
                .expect("expected to apply contract successfully");

            // ── updated contract: token with empty localization map ──────────
            let mut updated_data_contract = data_contract.clone();
            updated_data_contract.set_version(2);

            let empty_localization_cfg = {
                let mut cfg =
                    TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive());
                cfg.set_conventions(TokenConfigurationConvention::V0(
                    TokenConfigurationConventionV0 {
                        localizations: BTreeMap::new(), // <‑‑ invalid
                        decimals: 8,
                    },
                ));
                cfg
            };

            updated_data_contract.add_token(0, empty_localization_cfg);

            let data_contract_update_transition =
                DataContractUpdateTransition::new_from_data_contract(
                    updated_data_contract,
                    &identity.into_partial_identity_info(),
                    key.id(),
                    2,
                    0,
                    &signer,
                    platform_version,
                    None,
                )
                .await
                .expect("expect to create data contract update transition");

            let tx_bytes = data_contract_update_transition
                .serialize_to_bytes()
                .expect("expected serialized state transition");

            let transaction = platform.drive.grove.start_transaction();
            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[tx_bytes],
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
                    error: ConsensusError::BasicError(BasicError::MissingDefaultLocalizationError(
                        _
                    )),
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
        async fn update_token_with_missing_main_group_should_fail() {
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_initial_state_structure();
            let (identity, signer, key) =
                setup_identity(&mut platform, 1234, dash_to_credits!(1.0));
            let platform_state = platform.state.load();
            let platform_version = PlatformVersion::latest();

            let mut contract =
                get_data_contract_fixture(None, 0, platform_version.protocol_version)
                    .data_contract_owned();
            contract.set_owner_id(identity.id());
            platform
                .drive
                .apply_contract(
                    &contract,
                    BlockInfo::default(),
                    true,
                    StorageFlags::optional_default_as_cow(),
                    None,
                    platform_version,
                )
                .unwrap();

            let mut updated_contract = contract.clone();
            updated_contract.set_version(2);

            let mut config =
                TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive());
            config.set_main_control_group(Some(1)); // Missing group
            config.set_manual_minting_rules(ChangeControlRules::V0(ChangeControlRulesV0 {
                authorized_to_make_change: AuthorizedActionTakers::MainGroup,
                admin_action_takers: AuthorizedActionTakers::MainGroup,
                changing_authorized_action_takers_to_no_one_allowed: false,
                changing_admin_action_takers_to_no_one_allowed: false,
                self_changing_admin_action_takers_allowed: false,
            }));
            config.set_conventions(TokenConfigurationConvention::V0(
                TokenConfigurationConventionV0 {
                    localizations: BTreeMap::from([(
                        "en".to_string(),
                        TokenConfigurationLocalization::V0(TokenConfigurationLocalizationV0 {
                            should_capitalize: true,
                            singular_form: "test".to_string(),
                            plural_form: "tests".to_string(),
                        }),
                    )]),
                    decimals: 8,
                },
            ));
            updated_contract.add_token(0, config);

            let transition = DataContractUpdateTransition::new_from_data_contract(
                updated_contract,
                &identity.into_partial_identity_info(),
                key.id(),
                2,
                0,
                &signer,
                platform_version,
                None,
            )
            .await
            .unwrap();
            let tx = platform.drive.grove.start_transaction();
            let result = platform
                .platform
                .process_raw_state_transitions(
                    &[transition.serialize_to_bytes().unwrap()],
                    &platform_state,
                    &BlockInfo::default(),
                    &tx,
                    platform_version,
                    false,
                    None,
                )
                .unwrap();

            assert_matches!(
                result.execution_results().as_slice(),
                [StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::BasicError(BasicError::GroupPositionDoesNotExistError(
                        _
                    )),
                    ..
                }]
            );
        }

        #[tokio::test]
        async fn update_token_with_invalid_distribution_function_should_fail() {
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_initial_state_structure();
            let (identity, signer, key) =
                setup_identity(&mut platform, 1234, dash_to_credits!(1.0));
            let platform_state = platform.state.load();
            let platform_version = PlatformVersion::latest();

            let mut contract =
                get_data_contract_fixture(None, 0, platform_version.protocol_version)
                    .data_contract_owned();
            contract.set_owner_id(identity.id());
            platform
                .drive
                .apply_contract(
                    &contract,
                    BlockInfo::default(),
                    true,
                    StorageFlags::optional_default_as_cow(),
                    None,
                    platform_version,
                )
                .unwrap();

            let mut updated_contract = contract.clone();
            updated_contract.set_version(2);

            let mut config =
                TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive());
            config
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
                        distribution_recipient: TokenDistributionRecipient::Identity(identity.id()),
                    },
                )));
            config.set_conventions(TokenConfigurationConvention::V0(
                TokenConfigurationConventionV0 {
                    localizations: BTreeMap::from([(
                        "en".to_string(),
                        TokenConfigurationLocalization::V0(TokenConfigurationLocalizationV0 {
                            should_capitalize: true,
                            singular_form: "test".to_string(),
                            plural_form: "tests".to_string(),
                        }),
                    )]),
                    decimals: 8,
                },
            ));
            updated_contract.add_token(0, config);

            let transition = DataContractUpdateTransition::new_from_data_contract(
                updated_contract,
                &identity.into_partial_identity_info(),
                key.id(),
                2,
                0,
                &signer,
                platform_version,
                None,
            )
            .await
            .unwrap();
            let tx = platform.drive.grove.start_transaction();
            let result = platform
                .platform
                .process_raw_state_transitions(
                    &[transition.serialize_to_bytes().unwrap()],
                    &platform_state,
                    &BlockInfo::default(),
                    &tx,
                    platform_version,
                    false,
                    None,
                )
                .unwrap();

            assert_matches!(
                result.execution_results().as_slice(),
                [StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::BasicError(
                        BasicError::InvalidTokenDistributionFunctionDivideByZeroError(_)
                    ),
                    ..
                }]
            );
        }

        #[tokio::test]
        async fn update_token_with_random_distribution_should_fail() {
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_initial_state_structure();
            let (identity, signer, key) =
                setup_identity(&mut platform, 1234, dash_to_credits!(1.0));
            let platform_state = platform.state.load();
            let platform_version = PlatformVersion::latest();

            let mut contract =
                get_data_contract_fixture(None, 0, platform_version.protocol_version)
                    .data_contract_owned();
            contract.set_owner_id(identity.id());
            platform
                .drive
                .apply_contract(
                    &contract,
                    BlockInfo::default(),
                    true,
                    StorageFlags::optional_default_as_cow(),
                    None,
                    platform_version,
                )
                .unwrap();

            let mut updated_contract = contract.clone();
            updated_contract.set_version(2);

            let mut config =
                TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive());
            config
                .distribution_rules_mut()
                .set_perpetual_distribution(Some(TokenPerpetualDistribution::V0(
                    TokenPerpetualDistributionV0 {
                        distribution_type: RewardDistributionType::BlockBasedDistribution {
                            interval: 100,
                            function: DistributionFunction::Random { min: 0, max: 10 },
                        },
                        distribution_recipient: TokenDistributionRecipient::Identity(identity.id()),
                    },
                )));
            config.set_conventions(TokenConfigurationConvention::V0(
                TokenConfigurationConventionV0 {
                    localizations: BTreeMap::from([(
                        "en".to_string(),
                        TokenConfigurationLocalization::V0(TokenConfigurationLocalizationV0 {
                            should_capitalize: true,
                            singular_form: "test".to_string(),
                            plural_form: "tests".to_string(),
                        }),
                    )]),
                    decimals: 8,
                },
            ));
            updated_contract.add_token(0, config);

            let transition = DataContractUpdateTransition::new_from_data_contract(
                updated_contract,
                &identity.into_partial_identity_info(),
                key.id(),
                2,
                0,
                &signer,
                platform_version,
                None,
            )
            .await
            .unwrap();
            let tx = platform.drive.grove.start_transaction();
            let result = platform
                .platform
                .process_raw_state_transitions(
                    &[transition.serialize_to_bytes().unwrap()],
                    &platform_state,
                    &BlockInfo::default(),
                    &tx,
                    platform_version,
                    false,
                    None,
                )
                .unwrap();

            assert_matches!(
                result.execution_results().as_slice(),
                [StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::BasicError(BasicError::UnsupportedFeatureError(_)),
                    ..
                }]
            );
        }

        #[tokio::test]
        async fn update_token_overwriting_existing_position_should_fail() {
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_initial_state_structure();
            let (identity, signer, key) =
                setup_identity(&mut platform, 1234, dash_to_credits!(1.0));
            let platform_state = platform.state.load();
            let platform_version = PlatformVersion::latest();

            let mut contract =
                get_data_contract_fixture(None, 0, platform_version.protocol_version)
                    .data_contract_owned();
            contract.set_owner_id(identity.id());
            let mut config =
                TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive());
            config.set_conventions(TokenConfigurationConvention::V0(
                TokenConfigurationConventionV0 {
                    localizations: BTreeMap::from([(
                        "en".to_string(),
                        TokenConfigurationLocalization::V0(TokenConfigurationLocalizationV0 {
                            should_capitalize: true,
                            singular_form: "test".to_string(),
                            plural_form: "tests".to_string(),
                        }),
                    )]),
                    decimals: 8,
                },
            ));

            let mut config_2 =
                TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive());
            config_2.set_conventions(TokenConfigurationConvention::V0(
                TokenConfigurationConventionV0 {
                    localizations: BTreeMap::from([(
                        "en".to_string(),
                        TokenConfigurationLocalization::V0(TokenConfigurationLocalizationV0 {
                            should_capitalize: true,
                            singular_form: "test_1".to_string(),
                            plural_form: "tests_2".to_string(),
                        }),
                    )]),
                    decimals: 8,
                },
            ));
            contract.add_token(0, config);

            platform
                .drive
                .apply_contract(
                    &contract,
                    BlockInfo::default(),
                    true,
                    StorageFlags::optional_default_as_cow(),
                    None,
                    platform_version,
                )
                .unwrap();

            let mut updated_contract = contract.clone();
            updated_contract.set_version(2);
            updated_contract.add_token(0, config_2);

            let transition = DataContractUpdateTransition::new_from_data_contract(
                updated_contract,
                &identity.into_partial_identity_info(),
                key.id(),
                2,
                0,
                &signer,
                platform_version,
                None,
            )
            .await
            .unwrap();
            let tx = platform.drive.grove.start_transaction();
            let result = platform
                .platform
                .process_raw_state_transitions(
                    &[transition.serialize_to_bytes().unwrap()],
                    &platform_state,
                    &BlockInfo::default(),
                    &tx,
                    platform_version,
                    false,
                    None,
                )
                .unwrap();

            assert_matches!(
                result.execution_results().as_slice(),
                [StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::DataContractUpdateActionNotAllowedError(_)
                    ),
                    ..
                }]
            );
        }

        #[tokio::test]
        async fn test_data_contract_update_token_without_minting_destination_should_fail() {
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_initial_state_structure();

            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));

            let platform_state = platform.state.load();
            let platform_version = platform_state
                .current_platform_version()
                .expect("expected to get current platform version");

            // Create initial contract (no tokens)
            let mut data_contract =
                get_data_contract_fixture(None, 0, platform_version.protocol_version)
                    .data_contract_owned();
            data_contract.set_owner_id(identity.id());

            platform
                .drive
                .apply_contract(
                    &data_contract,
                    BlockInfo::default(),
                    true,
                    StorageFlags::optional_default_as_cow(),
                    None,
                    platform_version,
                )
                .expect("expected to apply contract successfully");

            // Updated contract: add token without minting destination
            // and minting_allow_choosing_destination=false
            // but minting_allow_choosing_destination_rules allow modification (ContractOwner)
            let mut updated_data_contract = data_contract.clone();
            updated_data_contract.set_version(2);

            let mut token_cfg =
                TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive());
            token_cfg.set_base_supply(1_000);
            token_cfg.set_conventions(TokenConfigurationConvention::V0(
                TokenConfigurationConventionV0 {
                    localizations: BTreeMap::from([(
                        "en".to_string(),
                        TokenConfigurationLocalization::V0(TokenConfigurationLocalizationV0 {
                            should_capitalize: true,
                            singular_form: "coin".to_string(),
                            plural_form: "coins".to_string(),
                        }),
                    )]),
                    decimals: 8,
                },
            ));

            // Set no minting destination, disallow choosing, but allow rule changes
            token_cfg
                .distribution_rules_mut()
                .set_new_tokens_destination_identity(None);
            token_cfg
                .distribution_rules_mut()
                .set_minting_allow_choosing_destination(false);
            token_cfg
                .distribution_rules_mut()
                .set_minting_allow_choosing_destination_rules(ChangeControlRules::V0(
                    ChangeControlRulesV0 {
                        authorized_to_make_change: AuthorizedActionTakers::ContractOwner,
                        admin_action_takers: AuthorizedActionTakers::ContractOwner,
                        changing_authorized_action_takers_to_no_one_allowed: false,
                        changing_admin_action_takers_to_no_one_allowed: false,
                        self_changing_admin_action_takers_allowed: false,
                    },
                ));

            updated_data_contract.add_token(0, token_cfg);

            let data_contract_update_transition =
                DataContractUpdateTransition::new_from_data_contract(
                    updated_data_contract,
                    &identity.into_partial_identity_info(),
                    key.id(),
                    2,
                    0,
                    &signer,
                    platform_version,
                    None,
                )
                .await
                .expect("expect to create data contract update transition");

            let tx_bytes = data_contract_update_transition
                .serialize_to_bytes()
                .expect("expected serialized state transition");

            let transaction = platform.drive.grove.start_transaction();
            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[tx_bytes],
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
                        BasicError::NewTokensDestinationIdentityOptionRequiredError(_)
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

        /// Registers a contract without tokens, adds a token at position 0
        /// through a data contract update, then has the contract owner claim
        /// from that token at block height 41 / time 200, all under
        /// `protocol_version`. Returns the claim's processing result and the
        /// owner's resulting token balance.
        async fn claim_from_token_added_by_update(
            protocol_version: ProtocolVersion,
            distribution_type: TokenDistributionType,
            configure_distribution: impl FnOnce(&mut TokenConfiguration, Identifier),
        ) -> (StateTransitionsProcessingResult, Option<TokenAmount>) {
            let platform_version =
                PlatformVersion::get(protocol_version).expect("expected a known protocol version");
            // Genesis state: a claim writes a token history document, so the
            // token history system contract has to be registered.
            let mut platform = TestPlatformBuilder::new()
                .with_initial_protocol_version(protocol_version)
                .build_with_mock_rpc()
                .set_genesis_state();

            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));

            let platform_state = platform.state.load();

            let mut data_contract =
                get_data_contract_fixture(None, 0, platform_version.protocol_version)
                    .data_contract_owned();
            data_contract.set_owner_id(identity.id());
            // A perpetual distribution pays from the contract's creation moment.
            data_contract.set_created_at(Some(0));
            data_contract.set_created_at_block_height(Some(0));
            data_contract.set_created_at_epoch(Some(0));

            platform
                .drive
                .apply_contract(
                    &data_contract,
                    BlockInfo::default(),
                    true,
                    StorageFlags::optional_default_as_cow(),
                    None,
                    platform_version,
                )
                .expect("expected to apply contract successfully");

            let mut updated_data_contract = data_contract.clone();
            updated_data_contract.set_version(2);

            let mut token_configuration =
                TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive());
            // No base supply, so the owner's balance is what the claim paid on
            // every protocol version: from version 14 the update mints the base
            // supply of a token it adds, to the owner here.
            token_configuration.set_base_supply(0);
            token_configuration.set_conventions(TokenConfigurationConvention::V0(
                TokenConfigurationConventionV0 {
                    localizations: BTreeMap::from([(
                        "en".to_string(),
                        TokenConfigurationLocalization::V0(TokenConfigurationLocalizationV0 {
                            should_capitalize: true,
                            singular_form: "credit".to_string(),
                            plural_form: "credits".to_string(),
                        }),
                    )]),
                    decimals: 8,
                },
            ));
            configure_distribution(&mut token_configuration, identity.id());
            updated_data_contract.add_token(0, token_configuration);

            let token_id = updated_data_contract
                .token_id(0)
                .expect("expected the token added at position 0");

            let data_contract_update_transition =
                DataContractUpdateTransition::new_from_data_contract(
                    updated_data_contract.clone(),
                    &identity.clone().into_partial_identity_info(),
                    key.id(),
                    2,
                    0,
                    &signer,
                    platform_version,
                    None,
                )
                .await
                .expect("expect to create data contract update transition");

            let update_bytes = data_contract_update_transition
                .serialize_to_bytes()
                .expect("expected serialized state transition");

            let transaction = platform.drive.grove.start_transaction();
            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[update_bytes],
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
                [StateTransitionExecutionResult::SuccessfulExecution { .. }],
                "the update adding the token must succeed on every protocol version"
            );

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");

            let claim_block_info = BlockInfo {
                time_ms: 200,
                height: 41,
                core_height: 42,
                epoch: Epoch::new(0).unwrap(),
            };

            let claim_transition = BatchTransition::new_token_claim_transition(
                token_id,
                identity.id(),
                data_contract.id(),
                0,
                distribution_type,
                None,
                &key,
                3,
                0,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create the claim transition");

            let claim_bytes = claim_transition
                .serialize_to_bytes()
                .expect("expected serialized state transition");

            let transaction = platform.drive.grove.start_transaction();
            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[claim_bytes],
                    &platform_state,
                    &claim_block_info,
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

            let token_balance = platform
                .drive
                .fetch_identity_token_balance(
                    token_id.to_buffer(),
                    identity.id().to_buffer(),
                    None,
                    platform_version,
                )
                .expect("expected to fetch token balance");

            (processing_result, token_balance)
        }

        /// Pays the claimant 50 tokens every 10 blocks.
        fn set_block_based_perpetual_distribution(
            token_configuration: &mut TokenConfiguration,
            recipient: Identifier,
        ) {
            token_configuration
                .distribution_rules_mut()
                .set_perpetual_distribution(Some(TokenPerpetualDistribution::V0(
                    TokenPerpetualDistributionV0 {
                        distribution_type: RewardDistributionType::BlockBasedDistribution {
                            interval: 10,
                            function: DistributionFunction::FixedAmount { amount: 50 },
                        },
                        distribution_recipient: TokenDistributionRecipient::Identity(recipient),
                    },
                )));
        }

        /// Pays the claimant 445 tokens at time 100.
        fn set_pre_programmed_distribution(
            token_configuration: &mut TokenConfiguration,
            recipient: Identifier,
        ) {
            token_configuration
                .distribution_rules_mut()
                .set_pre_programmed_distribution(Some(TokenPreProgrammedDistribution::V0(
                    TokenPreProgrammedDistributionV0 {
                        distributions: BTreeMap::from([(100, BTreeMap::from([(recipient, 445)]))]),
                    },
                )));
        }

        #[tokio::test]
        async fn should_claim_perpetual_distribution_of_token_added_by_update() {
            let (processing_result, token_balance) = claim_from_token_added_by_update(
                PlatformVersion::latest().protocol_version,
                TokenDistributionType::Perpetual,
                set_block_based_perpetual_distribution,
            )
            .await;

            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
            // Four full 10-block cycles have passed at height 41.
            assert_eq!(token_balance, Some(200));
        }

        #[tokio::test]
        async fn should_claim_pre_programmed_distribution_of_token_added_by_update() {
            let (processing_result, token_balance) = claim_from_token_added_by_update(
                PlatformVersion::latest().protocol_version,
                TokenDistributionType::PreProgrammed,
                set_pre_programmed_distribution,
            )
            .await;

            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
            assert_eq!(token_balance, Some(445));
        }

        /// The frozen side of the gate. Protocol version 13 creates no
        /// distribution storage for a token added by update, so the claim has
        /// nowhere to record itself and fails as an internal error: never a
        /// consensus error, never paid for, and stripped from every proposal.
        #[tokio::test]
        async fn should_fail_to_claim_distributions_of_token_added_by_update_on_protocol_version_13(
        ) {
            for (distribution_type, configure_distribution) in [
                (
                    TokenDistributionType::Perpetual,
                    set_block_based_perpetual_distribution
                        as fn(&mut TokenConfiguration, Identifier),
                ),
                (
                    TokenDistributionType::PreProgrammed,
                    set_pre_programmed_distribution,
                ),
            ] {
                let (processing_result, token_balance) =
                    claim_from_token_added_by_update(13, distribution_type, configure_distribution)
                        .await;

                assert_matches!(
                    processing_result.execution_results().as_slice(),
                    [StateTransitionExecutionResult::InternalError(_)]
                );
                assert_eq!(token_balance, None);
            }
        }

        /// Registers a contract without tokens, then processes a data contract
        /// update that adds one token per entry of `releases`. Each token
        /// releases its amounts at time 100, the first to the contract owner and
        /// the others to further identities.
        async fn process_update_adding_tokens_releasing(
            releases: &[&[TokenAmount]],
            protocol_version: ProtocolVersion,
        ) -> StateTransitionsProcessingResult {
            let platform_version =
                PlatformVersion::get(protocol_version).expect("expected a known protocol version");
            let mut platform = TestPlatformBuilder::new()
                .with_initial_protocol_version(protocol_version)
                .build_with_mock_rpc()
                .set_genesis_state();

            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));

            let recipient_count = releases.iter().map(|amounts| amounts.len()).max();
            let mut recipients = vec![identity.id()];
            for seed in 1..recipient_count.unwrap_or_default() {
                let (recipient, _, _) =
                    setup_identity(&mut platform, 958 + seed as u64, dash_to_credits!(0.1));
                recipients.push(recipient.id());
            }

            let platform_state = platform.state.load();

            let mut data_contract =
                get_data_contract_fixture(None, 0, platform_version.protocol_version)
                    .data_contract_owned();
            data_contract.set_owner_id(identity.id());

            platform
                .drive
                .apply_contract(
                    &data_contract,
                    BlockInfo::default(),
                    true,
                    StorageFlags::optional_default_as_cow(),
                    None,
                    platform_version,
                )
                .expect("expected to apply contract successfully");

            let mut updated_data_contract = data_contract.clone();
            updated_data_contract.set_version(2);

            for (position, amounts) in releases.iter().enumerate() {
                let mut token_configuration =
                    TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive());
                token_configuration
                    .conventions_mut()
                    .localizations_mut()
                    .insert(
                        "en".to_string(),
                        TokenConfigurationLocalization::V0(TokenConfigurationLocalizationV0 {
                            should_capitalize: true,
                            singular_form: "credit".to_string(),
                            plural_form: "credits".to_string(),
                        }),
                    );
                token_configuration
                    .distribution_rules_mut()
                    .set_pre_programmed_distribution(Some(TokenPreProgrammedDistribution::V0(
                        TokenPreProgrammedDistributionV0 {
                            distributions: BTreeMap::from([(
                                100,
                                recipients
                                    .iter()
                                    .copied()
                                    .zip(amounts.iter().copied())
                                    .collect(),
                            )]),
                        },
                    )));
                updated_data_contract.add_token(position as u16, token_configuration);
            }

            let data_contract_update_transition =
                DataContractUpdateTransition::new_from_data_contract(
                    updated_data_contract,
                    &identity.into_partial_identity_info(),
                    key.id(),
                    2,
                    0,
                    &signer,
                    platform_version,
                    None,
                )
                .await
                .expect("expect to create data contract update transition");

            let update_bytes = data_contract_update_transition
                .serialize_to_bytes()
                .expect("expected serialized state transition");

            let transaction = platform.drive.grove.start_transaction();
            platform
                .platform
                .process_raw_state_transitions(
                    &[update_bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transition")
        }

        /// Every token releasing at one time keeps its references under one
        /// shared release-time tree, which the update has to queue once however
        /// many of the added tokens release at that time.
        #[tokio::test]
        async fn should_add_tokens_sharing_a_pre_programmed_release_time_by_update() {
            let processing_result = process_update_adding_tokens_releasing(
                &[&[445], &[445]],
                PlatformVersion::latest().protocol_version,
            )
            .await;

            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
        }

        /// A release is stored as a sum tree, so neither an amount above
        /// `i64::MAX` nor amounts totalling more can be written. Nothing
        /// validated them, so the update failed inside Drive as an internal
        /// error instead of being rejected and paid for.
        #[tokio::test]
        async fn should_reject_update_adding_token_with_pre_programmed_release_over_the_limit() {
            let over_limit_releases: [&[TokenAmount]; 2] = [
                &[i64::MAX as TokenAmount + 1],
                &[i64::MAX as TokenAmount, 1],
            ];

            for over_limit_release in over_limit_releases {
                let processing_result = process_update_adding_tokens_releasing(
                    &[&[445], over_limit_release],
                    PlatformVersion::latest().protocol_version,
                )
                .await;

                assert_matches!(
                    processing_result.execution_results().as_slice(),
                    [StateTransitionExecutionResult::PaidConsensusError {
                        error: ConsensusError::BasicError(
                            BasicError::PreProgrammedDistributionAmountOverLimitError(error)
                        ),
                        ..
                    }] if error.token_position() == 1 && error.timestamp() == 100
                );
            }
        }

        /// Before protocol version 14 an update wrote no distribution storage,
        /// so it admitted a release whose amounts each fit but total over the
        /// limit. That is shipped behaviour and stays; it is why the check only
        /// covers the tokens an update adds.
        #[tokio::test]
        async fn should_still_add_token_with_pre_programmed_release_total_over_the_limit_on_protocol_version_13(
        ) {
            let processing_result =
                process_update_adding_tokens_releasing(&[&[i64::MAX as TokenAmount, 1]], 13).await;

            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
        }

        /// A single amount over the limit never got that far, not even before
        /// protocol version 14: the fee estimation of an update takes the
        /// contract insert path, which refuses the amount as an internal error.
        #[tokio::test]
        async fn should_still_fail_update_adding_token_with_pre_programmed_amount_over_the_limit_on_protocol_version_13(
        ) {
            let processing_result =
                process_update_adding_tokens_releasing(&[&[i64::MAX as TokenAmount + 1]], 13).await;

            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::InternalError(_)]
            );
        }

        /// Registers a contract without tokens and adds a token with a base
        /// supply of 1 000 000 at position 0 through a data contract update,
        /// both under `protocol_version`. Returns the contract owner's resulting
        /// balance of the token and the token's total supply.
        async fn add_token_with_base_supply_by_update(
            protocol_version: ProtocolVersion,
        ) -> (Option<TokenAmount>, Option<TokenAmount>) {
            let platform_version =
                PlatformVersion::get(protocol_version).expect("expected a known protocol version");
            let mut platform = TestPlatformBuilder::new()
                .with_initial_protocol_version(protocol_version)
                .build_with_mock_rpc()
                .set_initial_state_structure();

            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));

            let platform_state = platform.state.load();

            let mut data_contract =
                get_data_contract_fixture(None, 0, platform_version.protocol_version)
                    .data_contract_owned();
            data_contract.set_owner_id(identity.id());

            platform
                .drive
                .apply_contract(
                    &data_contract,
                    BlockInfo::default(),
                    true,
                    StorageFlags::optional_default_as_cow(),
                    None,
                    platform_version,
                )
                .expect("expected to apply contract successfully");

            let mut updated_data_contract = data_contract.clone();
            updated_data_contract.set_version(2);

            let mut token_configuration =
                TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive());
            token_configuration.set_base_supply(1_000_000);
            token_configuration.set_conventions(TokenConfigurationConvention::V0(
                TokenConfigurationConventionV0 {
                    localizations: BTreeMap::from([(
                        "en".to_string(),
                        TokenConfigurationLocalization::V0(TokenConfigurationLocalizationV0 {
                            should_capitalize: true,
                            singular_form: "credit".to_string(),
                            plural_form: "credits".to_string(),
                        }),
                    )]),
                    decimals: 8,
                },
            ));
            updated_data_contract.add_token(0, token_configuration);

            let token_id = updated_data_contract
                .token_id(0)
                .expect("expected the token added at position 0");

            let data_contract_update_transition =
                DataContractUpdateTransition::new_from_data_contract(
                    updated_data_contract,
                    &identity.clone().into_partial_identity_info(),
                    key.id(),
                    2,
                    0,
                    &signer,
                    platform_version,
                    None,
                )
                .await
                .expect("expect to create data contract update transition");

            let update_bytes = data_contract_update_transition
                .serialize_to_bytes()
                .expect("expected serialized state transition");

            let transaction = platform.drive.grove.start_transaction();
            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[update_bytes],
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
                [StateTransitionExecutionResult::SuccessfulExecution { .. }],
                "the update adding the token must succeed on every protocol version"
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
                    token_id.to_buffer(),
                    identity.id().to_buffer(),
                    None,
                    platform_version,
                )
                .expect("expected to fetch the token balance");
            let total_supply = platform
                .drive
                .fetch_token_total_supply(token_id.to_buffer(), None, platform_version)
                .expect("expected to fetch the token total supply");

            (token_balance, total_supply)
        }

        #[tokio::test]
        async fn should_mint_base_supply_of_token_added_by_update() {
            let latest = PlatformVersion::latest().protocol_version;

            assert_eq!(
                add_token_with_base_supply_by_update(latest).await,
                (Some(1_000_000), Some(1_000_000))
            );
        }

        /// The frozen side of the gate: on protocol version 13 the update
        /// creates the token with a total supply of zero and credits nobody.
        #[tokio::test]
        async fn should_not_mint_base_supply_of_token_added_by_update_on_protocol_version_13() {
            assert_eq!(
                add_token_with_base_supply_by_update(13).await,
                (None, Some(0))
            );
        }
    }

    mod keyword_updates {
        use super::*;
        use dpp::document::DocumentV0Setters;
        use dpp::state_transition::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
        use dpp::state_transition::batch_transition::BatchTransition;
        use dpp::{
            data_contract::conversion::value::v0::DataContractValueConversionMethodsV0,
            data_contracts::SystemDataContract,
            document::DocumentV0Getters,
            platform_value::{string_encoding::Encoding, Value},
            prelude::IdentityNonce,
            state_transition::{
                data_contract_create_transition::{
                    methods::DataContractCreateTransitionMethodsV0, DataContractCreateTransition,
                },
                StateTransition,
            },
            system_data_contracts::load_system_data_contract,
            tests::json_document::json_document_to_contract_with_ids,
        };
        use drive::grovedb::query_result_type::QueryResultType;
        use drive::grovedb::{PathQuery, Query};
        use drive::{
            drive::document::query::QueryDocumentsOutcomeV0Methods,
            query::{DriveDocumentQuery, WhereClause, WhereOperator},
        };

        // ────────────────────────────────────────────────────────────────────────
        // helpers
        // ────────────────────────────────────────────────────────────────────────

        /// Creates a contract with the supplied keywords and commits it to Drive.
        /// Returns `(contract_id, create_transition)`.
        async fn create_contract_with_keywords(
            platform: &mut TempPlatform<MockCoreRPCLike>,
            identity: &Identity,
            signer: &SimpleSigner,
            key: &IdentityPublicKey,
            keywords: &[&str],
            platform_version: &PlatformVersion,
        ) -> (Identifier, StateTransition) {
            create_contract(
                platform,
                identity,
                signer,
                key,
                |contract| set_keywords(contract, keywords),
                platform_version,
            )
            .await
        }

        /// Creates the base contract with `change` made to it and commits it to Drive.
        /// Returns `(contract_id, create_transition)`.
        async fn create_contract(
            platform: &mut TempPlatform<MockCoreRPCLike>,
            identity: &Identity,
            signer: &SimpleSigner,
            key: &IdentityPublicKey,
            change: impl FnOnce(&mut Value),
            platform_version: &PlatformVersion,
        ) -> (Identifier, StateTransition) {
            let base = json_document_to_contract_with_ids(
                "tests/supporting_files/contract/keyword_test/keyword_base_contract.json",
                None,
                None,
                false,
                platform_version,
            )
            .expect("load base contract");

            let mut val = base.to_value(platform_version).expect("to_value");

            change(&mut val);

            let contract =
                DataContract::from_value(val, true, platform_version).expect("from_value");

            let create = DataContractCreateTransition::new_from_data_contract(
                contract,
                2,
                &identity.clone().into_partial_identity_info(),
                key.id(),
                signer,
                platform_version,
                None,
            )
            .await
            .expect("create transition");

            let tx_bytes = create.serialize_to_bytes().expect("serialize");

            let tx = platform.drive.grove.start_transaction();
            let platform_state = platform.state.load();

            let res = platform
                .platform
                .process_raw_state_transitions(
                    &[tx_bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &tx,
                    platform_version,
                    false,
                    None,
                )
                .expect("process create");

            assert_matches!(
                res.execution_results().as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );

            platform
                .drive
                .grove
                .commit_transaction(tx)
                .unwrap()
                .expect("commit create");

            // pull id from unique_identifiers
            let contract_id = Identifier::from_string(
                create
                    .unique_identifiers()
                    .first()
                    .unwrap()
                    .as_str()
                    .split('-')
                    .last()
                    .unwrap(),
                Encoding::Base58,
            )
            .unwrap();

            (contract_id, create)
        }

        /// Convenience for building and applying an **update** transition that
        /// only changes the `keywords` array. Returns the result of its execution.
        async fn apply_keyword_update(
            platform: &mut TempPlatform<MockCoreRPCLike>,
            contract_id: Identifier,
            identity: &Identity,
            signer: &SimpleSigner,
            key: &IdentityPublicKey,
            new_keywords: &[&str],
            platform_version: &PlatformVersion,
        ) -> Result<StateTransitionExecutionResult, Vec<StateTransitionExecutionResult>> {
            apply_contract_change(
                platform,
                contract_id,
                identity,
                signer,
                key,
                |contract| set_keywords(contract, new_keywords),
                platform_version,
            )
            .await
        }

        fn set_keywords(contract: &mut Value, keywords: &[&str]) {
            contract["keywords"] = Value::Array(
                keywords
                    .iter()
                    .map(|k| Value::Text(k.to_string()))
                    .collect(),
            );
        }

        /// Builds and applies an **update** transition with `change` made to the stored
        /// contract. Returns the result of its execution.
        async fn apply_contract_change(
            platform: &mut TempPlatform<MockCoreRPCLike>,
            contract_id: Identifier,
            identity: &Identity,
            signer: &SimpleSigner,
            key: &IdentityPublicKey,
            change: impl FnOnce(&mut Value),
            platform_version: &PlatformVersion,
        ) -> Result<StateTransitionExecutionResult, Vec<StateTransitionExecutionResult>> {
            // fetch existing contract
            let fetched = platform
                .drive
                .fetch_contract(contract_id.into(), None, None, None, platform_version)
                .value
                .unwrap()
                .unwrap();

            let mut val = fetched.contract.to_value(platform_version).unwrap();

            change(&mut val);

            let mut updated_contract =
                DataContract::from_value(val, true, platform_version).unwrap();
            let new_version = fetched.contract.version() + 1;
            updated_contract.set_version(new_version);

            let update = DataContractUpdateTransition::new_from_data_contract(
                updated_contract,
                &identity.clone().into_partial_identity_info(),
                key.id(),
                new_version as IdentityNonce,
                0,
                signer,
                platform_version,
                None,
            )
            .await
            .expect("build update");

            let bytes = update.serialize_to_bytes().unwrap();

            let tx = platform.drive.grove.start_transaction();
            let platform_state = platform.state.load();

            let outcome = platform
                .platform
                .process_raw_state_transitions(
                    &[bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &tx,
                    platform_version,
                    false,
                    None,
                )
                .expect("process update");

            if let [result @ StateTransitionExecutionResult::SuccessfulExecution { .. }] =
                outcome.execution_results().as_slice()
            {
                platform
                    .drive
                    .grove
                    .commit_transaction(tx)
                    .unwrap()
                    .expect("commit update");
                Ok(result.clone())
            } else {
                Err(outcome.execution_results().to_vec())
            }
        }

        /// Helper to read all keyword docs for a contract id.
        fn keyword_docs_for_contract(
            platform: &TempPlatform<MockCoreRPCLike>,
            contract_id: Identifier,
            platform_version: &PlatformVersion,
        ) -> Vec<String> {
            search_docs_for_contract(
                platform,
                contract_id,
                ("contractKeywords", "keyword"),
                platform_version,
            )
        }

        /// The value of `property` in every document of `document_type` the search contract
        /// holds for a contract id.
        fn search_docs_for_contract(
            platform: &TempPlatform<MockCoreRPCLike>,
            contract_id: Identifier,
            (document_type, property): (&str, &str),
            platform_version: &PlatformVersion,
        ) -> Vec<String> {
            let search_contract =
                load_system_data_contract(SystemDataContract::KeywordSearch, platform_version)
                    .unwrap();
            let doc_type = search_contract
                .document_type_for_name(document_type)
                .unwrap();

            let mut query = DriveDocumentQuery {
                contract: &search_contract,
                document_type: doc_type,
                internal_clauses: Default::default(),
                offset: None,
                limit: None,
                order_by: Default::default(),
                start_at: None,
                start_at_included: false,
                block_time_ms: None,
                resolved_time_ranges: vec![],
                sub_queries: vec![],
            };
            query.internal_clauses.equal_clauses.insert(
                "contractId".to_string(),
                WhereClause {
                    field: "contractId".to_string(),
                    operator: WhereOperator::Equal,
                    value: contract_id.into(),
                },
            );

            let res = platform
                .drive
                .query_documents(query, None, false, None, None)
                .unwrap();

            res.documents()
                .iter()
                .map(|d| d.get(property).unwrap().as_str().unwrap().to_owned())
                .collect()
        }

        // ────────────────────────────────────────────────────────────────────────
        // negative cases – same validation as create
        // ────────────────────────────────────────────────────────────────────────

        macro_rules! invalid_update_test {
            ($name:ident, $keywords:expr, $error:pat_param) => {
                #[tokio::test]
                async fn $name() {
                    let platform_version = PlatformVersion::latest();
                    let mut platform = TestPlatformBuilder::new()
                        .build_with_mock_rpc()
                        .set_genesis_state();

                    let (identity, signer, key) =
                        setup_identity(&mut platform, 958, dash_to_credits!(10.0));

                    // create initial contract with one keyword so update is allowed
                    let (cid, _) = create_contract_with_keywords(
                        &mut platform,
                        &identity,
                        &signer,
                        &key,
                        &["orig"],
                        &platform_version,
                    )
                    .await;

                    // try invalid update
                    let err = apply_keyword_update(
                        &mut platform,
                        cid,
                        &identity,
                        &signer,
                        &key,
                        &$keywords,
                        &platform_version,
                    )
                    .await
                    .unwrap_err();

                    assert_matches!(
                        err.as_slice(),
                        [StateTransitionExecutionResult::PaidConsensusError {
                            error: ConsensusError::BasicError($error),
                            ..
                        }]
                    );

                    // original keyword docs must still be there
                    let docs = keyword_docs_for_contract(&platform, cid, &platform_version);
                    assert_eq!(docs, vec!["orig"]);
                }
            };
        }

        invalid_update_test!(
            update_fails_too_many_keywords,
            [
                "kw0", "kw1", "kw2", "kw3", "kw4", "kw5", "kw6", "kw7", "kw8", "kw9", "kw10",
                "kw11", "kw12", "kw13", "kw14", "kw15", "kw16", "kw17", "kw18", "kw19", "kw20",
                "kw21", "kw22", "kw23", "kw24", "kw25", "kw26", "kw27", "kw28", "kw29", "kw30",
                "kw31", "kw32", "kw33", "kw34", "kw35", "kw36", "kw37", "kw38", "kw39", "kw40",
                "kw41", "kw42", "kw43", "kw44", "kw45", "kw46", "kw47", "kw48", "kw49", "kw50",
            ],
            BasicError::TooManyKeywordsError(_)
        );

        invalid_update_test!(
            update_fails_duplicate_keywords,
            ["dup", "dup"],
            BasicError::DuplicateKeywordsError(_)
        );

        invalid_update_test!(
            update_fails_keyword_too_short,
            ["hi"],
            BasicError::InvalidKeywordLengthError(_)
        );

        invalid_update_test!(
            update_fails_keyword_too_long,
            [&"x".repeat(51)],
            BasicError::InvalidKeywordLengthError(_)
        );

        // ────────────────────────────────────────────────────────────────────────
        // positive case – old docs removed, new docs inserted
        // ────────────────────────────────────────────────────────────────────────

        #[tokio::test]
        async fn update_keywords_replaces_search_docs() {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();

            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));

            // initial contract with two keywords
            let (cid, _) = create_contract_with_keywords(
                &mut platform,
                &identity,
                &signer,
                &key,
                &["old1", "old2"],
                platform_version,
            )
            .await;

            // verify initial docs
            let initial_docs = keyword_docs_for_contract(&platform, cid, &platform_version);
            assert_eq!(initial_docs.len(), 2);

            // apply update to ["newA", "newB", "newC"]
            apply_keyword_update(
                &mut platform,
                cid,
                &identity,
                &signer,
                &key,
                &["newA", "newB", "newC"],
                platform_version,
            )
            .await
            .expect("update should succeed");

            // fetch contract – keywords updated?
            let fetched = platform
                .drive
                .fetch_contract(cid.into(), None, None, None, platform_version)
                .value
                .unwrap()
                .unwrap();
            assert_eq!(
                *fetched.contract.keywords(),
                ["newa", "newb", "newc"]
                    .iter()
                    .map(|&s| s.to_string())
                    .collect::<Vec<String>>()
            );

            // search‑contract docs updated?
            let docs_after = keyword_docs_for_contract(&platform, cid, platform_version);
            assert_eq!(docs_after.len(), 3);
            assert!(docs_after.contains(&"newa".to_string()));
            assert!(docs_after.contains(&"newb".to_string()));
            assert!(docs_after.contains(&"newc".to_string()));
            // old docs gone
            assert!(!docs_after.contains(&"old1".to_string()));
            assert!(!docs_after.contains(&"old2".to_string()));
        }

        /// Creates a contract with the single keyword `old`, then applies one update for each
        /// of `replacements`, and asserts after each that it was paid for, within what it was
        /// estimated at, and that keyword search finds the contract by the new keywords alone.
        async fn assert_replaces_keywords(replacements: &[&[&str]]) {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();
            let (identity, signer, key) =
                setup_identity(&mut platform, 958, dash_to_credits!(10.0));
            let (cid, _) = create_contract_with_keywords(
                &mut platform,
                &identity,
                &signer,
                &key,
                &["old"],
                platform_version,
            )
            .await;
            let balance = |platform: &TempPlatform<MockCoreRPCLike>| {
                platform
                    .drive
                    .fetch_identity_balance(identity.id().to_buffer(), None, platform_version)
                    .expect("the balance is read")
                    .expect("the identity has a balance")
            };

            for keywords in replacements {
                let balance_before = balance(&platform);
                let result = apply_keyword_update(
                    &mut platform,
                    cid,
                    &identity,
                    &signer,
                    &key,
                    keywords,
                    platform_version,
                )
                .await
                .expect("the update should succeed");

                let StateTransitionExecutionResult::SuccessfulExecution {
                    estimated_fees: Some(estimated),
                    fee_result: charged,
                    ..
                } = result
                else {
                    panic!("expected a paid execution, got {result:?}");
                };
                assert!(charged.processing_fee > 0 && charged.storage_fee > 0);
                assert!(
                    estimated.total_base_fee() >= charged.total_base_fee(),
                    "estimated {estimated:?} under the charged {charged:?}"
                );
                assert!(balance_before - balance(&platform) >= charged.total_base_fee());

                let mut expected = keywords.to_vec();
                expected.sort();
                let mut found = keyword_docs_for_contract(&platform, cid, platform_version);
                found.sort();
                assert_eq!(found, expected);
            }
        }

        #[tokio::test]
        async fn should_replace_the_only_keyword_by_another() {
            // The third brings back the first keyword, whose document has the id it had
            assert_replaces_keywords(&[&["new"], &["newer"], &["old"]]).await;
        }

        #[tokio::test]
        async fn should_replace_the_only_keyword_by_several() {
            assert_replaces_keywords(&[&["one", "two", "three"], &["last"], &["four", "five"]])
                .await;
        }

        /// Registers a contract with three keywords and updates it to each of `listings`, its
        /// keywords and its description, one after the other. Returns for each update the
        /// keywords and the descriptions the search contract holds after it. From protocol
        /// version 16, whose estimate reports the fixed fee of the update too, it also asserts
        /// that the charge was within the estimate.
        async fn search_docs_after_updates(
            listings: &[(&[&str], Option<&str>)],
            platform_version: &PlatformVersion,
        ) -> Vec<(Vec<String>, Vec<String>)> {
            let mut platform = TestPlatformBuilder::new()
                .with_initial_protocol_version(platform_version.protocol_version)
                .build_with_mock_rpc()
                .set_genesis_state();
            let (identity, signer, key) =
                setup_identity(&mut platform, 958, dash_to_credits!(10.0));
            let (cid, _) = create_contract_with_keywords(
                &mut platform,
                &identity,
                &signer,
                &key,
                &["one", "two", "three"],
                platform_version,
            )
            .await;

            let mut found = vec![];
            for (keywords, description) in listings {
                let result = apply_contract_change(
                    &mut platform,
                    cid,
                    &identity,
                    &signer,
                    &key,
                    |contract| {
                        set_keywords(contract, keywords);
                        contract["description"] = description
                            .map(|text| Value::Text(text.to_string()))
                            .unwrap_or(Value::Null);
                    },
                    platform_version,
                )
                .await
                .expect("the update should succeed");
                let StateTransitionExecutionResult::SuccessfulExecution {
                    estimated_fees: Some(estimated),
                    fee_result: charged,
                    ..
                } = result
                else {
                    panic!("expected a paid execution, got {result:?}");
                };
                assert!(
                    platform_version.protocol_version < 16
                        || estimated.total_base_fee() >= charged.total_base_fee(),
                    "estimated {estimated:?} under the charged {charged:?}"
                );

                let mut found_keywords =
                    keyword_docs_for_contract(&platform, cid, platform_version);
                found_keywords.sort();
                let found_descriptions = search_docs_for_contract(
                    &platform,
                    cid,
                    ("shortDescription", "description"),
                    platform_version,
                );
                found.push((found_keywords, found_descriptions));
            }
            found
        }

        const CLEARED_AND_LISTED_AGAIN: [(&[&str], Option<&str>); 5] = [
            (&["one", "two", "three"], Some("a description")),
            (&[], Some("a description")),
            (&["one", "two"], None),
            (&["one", "two"], Some("another one")),
            (&[], None),
        ];

        #[tokio::test]
        async fn should_remove_from_search_what_an_update_no_longer_lists() {
            let found =
                search_docs_after_updates(&CLEARED_AND_LISTED_AGAIN, PlatformVersion::latest())
                    .await;

            for ((keywords, description), (found_keywords, found_descriptions)) in
                CLEARED_AND_LISTED_AGAIN.into_iter().zip(found)
            {
                let mut keywords = keywords.to_vec();
                keywords.sort();
                assert_eq!(found_keywords, keywords);
                assert_eq!(found_descriptions, Vec::from_iter(description));
            }
        }

        /// The keys of every description document and index entry, short and full.
        fn description_trees(
            platform: &TempPlatform<MockCoreRPCLike>,
            platform_version: &PlatformVersion,
        ) -> Vec<Vec<u8>> {
            ["shortDescription", "fullDescription"]
                .into_iter()
                .flat_map(|name| {
                    [vec![0], b"contractId".to_vec()].map(|tree| {
                        vec![
                            vec![drive::drive::RootTree::DataContractDocuments as u8],
                            SystemDataContract::KeywordSearch.id().to_vec(),
                            vec![1],
                            name.as_bytes().to_vec(),
                            tree,
                        ]
                    })
                })
                .flat_map(|path| {
                    platform
                        .drive
                        .grove
                        .query_raw(
                            &PathQuery::new_unsized(path, Query::new_range_full()),
                            false,
                            true,
                            true,
                            QueryResultType::QueryKeyElementPairResultType,
                            None,
                            &platform_version.drive.grove_version,
                        )
                        .unwrap()
                        .expect("the tree is read")
                        .0
                        .to_keys()
                })
                .collect()
        }

        /// Registers a contract with a description, has its owner replace the text of an entry
        /// as `edit` says, its document type and the text, and removes the description from the
        /// contract. Asserts that the removal was charged within its estimate and left nothing,
        /// and returns the storage refund it gave the owner.
        async fn refund_for_removing_a_description(edit: Option<(&str, String)>) -> Credits {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();
            let (identity, signer, key) =
                setup_identity(&mut platform, 958, dash_to_credits!(10.0));
            let (cid, _) = create_contract(
                &mut platform,
                &identity,
                &signer,
                &key,
                |contract| contract["description"] = Value::Text("a description".to_string()),
                platform_version,
            )
            .await;
            assert_eq!(
                description_trees(&platform, platform_version).len(),
                4,
                "two documents, each with an index entry"
            );

            if let Some((document_type_name, text)) = edit {
                let search =
                    load_system_data_contract(SystemDataContract::KeywordSearch, platform_version)
                        .expect("load the search contract");
                let document_type = search
                    .document_type_for_name(document_type_name)
                    .expect("the document type");
                let mut document = platform
                    .drive
                    .query_documents(
                        DriveDocumentQuery::all_items_query(&search, document_type, None),
                        None,
                        false,
                        None,
                        None,
                    )
                    .expect("the entry is read")
                    .documents_owned()
                    .remove(0);
                document.bump_revision();
                document.set("description", Value::Text(text));
                let replace = BatchTransition::new_document_replacement_transition_from_document(
                    document,
                    document_type,
                    &key,
                    1,
                    0,
                    None,
                    &signer,
                    platform_version,
                    None,
                )
                .await
                .expect("build the replace")
                .serialize_to_bytes()
                .expect("serialize the replace");
                let transaction = platform.drive.grove.start_transaction();
                let outcome = platform
                    .platform
                    .process_raw_state_transitions(
                        &[replace],
                        &platform.state.load(),
                        &BlockInfo::default(),
                        &transaction,
                        platform_version,
                        false,
                        None,
                    )
                    .expect("process the replace");
                assert_matches!(
                    outcome.execution_results().as_slice(),
                    [StateTransitionExecutionResult::SuccessfulExecution { .. }]
                );
                platform
                    .drive
                    .grove
                    .commit_transaction(transaction)
                    .unwrap()
                    .expect("commit the replace");
            }

            let result = apply_contract_change(
                &mut platform,
                cid,
                &identity,
                &signer,
                &key,
                |contract| contract["description"] = Value::Null,
                platform_version,
            )
            .await
            .expect("the update removes the description");
            let StateTransitionExecutionResult::SuccessfulExecution {
                estimated_fees: Some(estimated),
                fee_result: charged,
                ..
            } = result
            else {
                panic!("expected a paid execution, got {result:?}");
            };
            assert!(
                estimated.total_base_fee() >= charged.total_base_fee(),
                "estimated {estimated:?} under the charged {charged:?}"
            );
            assert!(
                description_trees(&platform, platform_version).is_empty(),
                "neither a document nor an index entry is left"
            );
            let issues = platform
                .drive
                .grove
                .verify_grovedb(None, true, false, &platform_version.drive.grove_version)
                .expect("verify_grovedb must run");
            assert!(issues.is_empty(), "grovedb reported issues: {issues:?}");
            assert!(
                charged
                    .fee_refunds
                    .0
                    .keys()
                    .all(|owner| *owner == identity.id().to_buffer()),
                "nobody but the owner is refunded"
            );
            charged
                .fee_refunds
                .calculate_refunds_amount_for_identity(identity.id())
                .unwrap_or_default()
        }

        /// An entry its owner has edited is stored in the owner's name, and removing it refunds
        /// its storage to them, up to the longest text a field may hold. One that Drive wrote is
        /// stored in nobody's name.
        #[tokio::test]
        async fn should_refund_the_owner_for_a_removed_description_they_had_edited() {
            let longest = PlatformVersion::latest().system_limits.max_field_value_size as usize;

            let unedited = refund_for_removing_a_description(None).await;
            let short =
                refund_for_removing_a_description(Some(("shortDescription", "e".repeat(100))))
                    .await;
            let full =
                refund_for_removing_a_description(Some(("fullDescription", "e".repeat(longest))))
                    .await;

            assert_eq!(unedited, 0);
            assert!(short > 0);
            assert!(
                full > short,
                "{full} for the longest text, {short} for a short one"
            );
        }

        #[tokio::test]
        async fn should_keep_in_search_what_an_update_no_longer_lists_before_version_16() {
            for protocol_version in [14, 15] {
                let platform_version =
                    PlatformVersion::get(protocol_version).expect("a known version");

                let found =
                    search_docs_after_updates(&CLEARED_AND_LISTED_AGAIN, platform_version).await;

                let docs = |keywords: &[&str], description: &str| {
                    (
                        keywords.iter().map(|keyword| keyword.to_string()).collect(),
                        vec![description.to_string()],
                    )
                };
                assert_eq!(
                    found,
                    vec![
                        docs(&["one", "three", "two"], "a description"),
                        docs(&["one", "three", "two"], "a description"),
                        docs(&["one", "two"], "a description"),
                        docs(&["one", "two"], "another one"),
                        docs(&["one", "two"], "another one"),
                    ]
                );
            }
        }
    }

    mod description_updates {
        use super::*;
        use dpp::platform_value::btreemap_extensions::BTreeValueMapHelper;
        use dpp::{
            data_contract::conversion::value::v0::DataContractValueConversionMethodsV0,
            data_contracts::SystemDataContract,
            document::DocumentV0Getters,
            platform_value::{string_encoding::Encoding, Value},
            state_transition::{
                data_contract_create_transition::{
                    methods::DataContractCreateTransitionMethodsV0, DataContractCreateTransition,
                },
                StateTransition,
            },
            system_data_contracts::load_system_data_contract,
            tests::json_document::json_document_to_contract_with_ids,
        };
        use drive::{
            drive::document::query::QueryDocumentsOutcomeV0Methods,
            query::{DriveDocumentQuery, WhereClause, WhereOperator},
        };

        // ────────────────────────────────────────────────────────────────────────
        // helpers
        // ────────────────────────────────────────────────────────────────────────

        /// Creates a contract with the supplied description and commits it to Drive.
        /// Returns `(contract_id, create_transition)`.
        async fn create_contract_with_description(
            platform: &mut TempPlatform<MockCoreRPCLike>,
            identity: &Identity,
            signer: &SimpleSigner,
            key: &IdentityPublicKey,
            description: &str,
            platform_version: &PlatformVersion,
        ) -> (Identifier, StateTransition) {
            let base = json_document_to_contract_with_ids(
                "tests/supporting_files/contract/keyword_test/keyword_base_contract.json",
                None,
                None,
                false,
                platform_version,
            )
            .expect("load base contract");

            let mut val = base.to_value(platform_version).expect("to_value");

            val["description"] = Value::Text(description.to_string());

            let contract =
                DataContract::from_value(val, true, platform_version).expect("from_value");

            let create = DataContractCreateTransition::new_from_data_contract(
                contract,
                2,
                &identity.clone().into_partial_identity_info(),
                key.id(),
                signer,
                platform_version,
                None,
            )
            .await
            .expect("create transition");

            let tx_bytes = create.serialize_to_bytes().expect("serialize");

            let tx = platform.drive.grove.start_transaction();
            let platform_state = platform.state.load();

            let res = platform
                .platform
                .process_raw_state_transitions(
                    &[tx_bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &tx,
                    platform_version,
                    false,
                    None,
                )
                .expect("process create");

            assert_matches!(
                res.execution_results().as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );

            platform
                .drive
                .grove
                .commit_transaction(tx)
                .unwrap()
                .expect("commit create");

            // pull id from unique_identifiers
            let contract_id = Identifier::from_string(
                create
                    .unique_identifiers()
                    .first()
                    .unwrap()
                    .as_str()
                    .split('-')
                    .last()
                    .unwrap(),
                Encoding::Base58,
            )
            .unwrap();

            (contract_id, create)
        }

        /// Convenience for building and applying an **update** transition that
        /// only changes the `description` string, or removes it.
        async fn apply_description_update(
            platform: &mut TempPlatform<MockCoreRPCLike>,
            contract_id: Identifier,
            identity: &Identity,
            signer: &SimpleSigner,
            key: &IdentityPublicKey,
            new_description: Option<&str>,
            platform_version: &PlatformVersion,
        ) -> Result<(), Vec<StateTransitionExecutionResult>> {
            // fetch existing contract
            let fetched = platform
                .drive
                .fetch_contract(contract_id.into(), None, None, None, platform_version)
                .value
                .unwrap()
                .unwrap();

            let mut val = fetched.contract.to_value(platform_version).unwrap();

            val["description"] = new_description
                .map(|description| Value::Text(description.to_string()))
                .unwrap_or(Value::Null);

            let mut updated_contract =
                DataContract::from_value(val, true, platform_version).unwrap();
            updated_contract.set_version(2);

            let update = DataContractUpdateTransition::new_from_data_contract(
                updated_contract,
                &identity.clone().into_partial_identity_info(),
                key.id(),
                2,
                0,
                signer,
                platform_version,
                None,
            )
            .await
            .expect("build update");

            let bytes = update.serialize_to_bytes().unwrap();

            let tx = platform.drive.grove.start_transaction();
            let platform_state = platform.state.load();

            let outcome = platform
                .platform
                .process_raw_state_transitions(
                    &[bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &tx,
                    platform_version,
                    false,
                    None,
                )
                .expect("process update");

            if matches!(
                outcome.execution_results().as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            ) {
                platform
                    .drive
                    .grove
                    .commit_transaction(tx)
                    .unwrap()
                    .expect("commit update");
                Ok(())
            } else {
                Err(outcome.execution_results().to_vec())
            }
        }

        /// Helper to read all description docs for a contract id.
        fn description_docs_for_contract(
            platform: &TempPlatform<MockCoreRPCLike>,
            contract_id: Identifier,
            platform_version: &PlatformVersion,
        ) -> String {
            let search_contract =
                load_system_data_contract(SystemDataContract::KeywordSearch, platform_version)
                    .unwrap();
            let doc_type = search_contract
                .document_type_for_name("shortDescription")
                .unwrap();

            let mut query = DriveDocumentQuery {
                contract: &search_contract,
                document_type: doc_type,
                internal_clauses: Default::default(),
                offset: None,
                limit: None,
                order_by: Default::default(),
                start_at: None,
                start_at_included: false,
                block_time_ms: None,
                resolved_time_ranges: vec![],
                sub_queries: vec![],
            };
            query.internal_clauses.equal_clauses.insert(
                "contractId".to_string(),
                WhereClause {
                    field: "contractId".to_string(),
                    operator: WhereOperator::Equal,
                    value: contract_id.into(),
                },
            );

            let mut res = platform
                .drive
                .query_documents(query, None, false, None, None)
                .expect("expected query to succeed")
                .documents_owned();

            if res.is_empty() {
                panic!("expected a document description");
            }

            let first_document = res.remove(0);

            first_document
                .properties()
                .get_string("description")
                .expect("expected description to exist")
        }

        // ────────────────────────────────────────────────────────────────────────
        // negative cases – same validation as create
        // ────────────────────────────────────────────────────────────────────────

        macro_rules! invalid_update_test {
            ($name:ident, $description:expr, $error:pat_param) => {
                #[tokio::test]
                async fn $name() {
                    let platform_version = PlatformVersion::latest();
                    let mut platform = TestPlatformBuilder::new()
                        .build_with_mock_rpc()
                        .set_genesis_state();

                    let (identity, signer, key) =
                        setup_identity(&mut platform, 958, dash_to_credits!(1.0));

                    // create initial contract with description so update is allowed
                    let (cid, _) = create_contract_with_description(
                        &mut platform,
                        &identity,
                        &signer,
                        &key,
                        &"orig",
                        &platform_version,
                    )
                    .await;

                    // try invalid update
                    let err = apply_description_update(
                        &mut platform,
                        cid,
                        &identity,
                        &signer,
                        &key,
                        Some(&$description),
                        &platform_version,
                    )
                    .await
                    .unwrap_err();

                    assert_matches!(
                        err.as_slice(),
                        [StateTransitionExecutionResult::PaidConsensusError {
                            error: ConsensusError::BasicError($error),
                            ..
                        }]
                    );

                    // original description docs must still be there
                    let docs = description_docs_for_contract(&platform, cid, &platform_version);
                    assert_eq!(docs, "orig".to_string());
                }
            };
        }

        invalid_update_test!(
            update_fails_description_too_short,
            "hi",
            BasicError::InvalidDescriptionLengthError(_)
        );

        invalid_update_test!(
            update_fails_description_too_long,
            &"x".repeat(101),
            BasicError::InvalidDescriptionLengthError(_)
        );

        // ────────────────────────────────────────────────────────────────────────
        // positive case – old docs removed, new docs inserted
        // ────────────────────────────────────────────────────────────────────────

        #[tokio::test]
        async fn update_description_replaces_search_docs() {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();

            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));

            // initial contract with description
            let (cid, _) = create_contract_with_description(
                &mut platform,
                &identity,
                &signer,
                &key,
                "old1",
                platform_version,
            )
            .await;

            // verify initial docs
            let initial_docs = description_docs_for_contract(&platform, cid, platform_version);
            assert_eq!(initial_docs, "old1".to_string());

            // apply update to "newA"
            apply_description_update(
                &mut platform,
                cid,
                &identity,
                &signer,
                &key,
                Some("newA"),
                platform_version,
            )
            .await
            .expect("update should succeed");

            // fetch contract – description updated?
            let fetched = platform
                .drive
                .fetch_contract(cid.into(), None, None, None, platform_version)
                .value
                .unwrap()
                .unwrap();
            assert_eq!(
                fetched.contract.description(),
                Some("newA".to_string()).as_ref()
            );

            // search‑contract docs updated?
            let docs_after = description_docs_for_contract(&platform, cid, platform_version);
            assert_eq!(docs_after, "newA".to_string());
            // old docs gone
            assert!(!docs_after.contains(&"old1".to_string()));
        }

        /// A registration writes the description twice. An update without one deletes both from
        /// protocol version 16, and leaves both before it.
        #[tokio::test]
        async fn should_delete_both_descriptions_from_version_16() {
            for (protocol_version, left) in [(14, 1), (15, 1), (16, 0)] {
                let platform_version =
                    PlatformVersion::get(protocol_version).expect("a known version");
                let mut platform = TestPlatformBuilder::new()
                    .with_initial_protocol_version(protocol_version)
                    .build_with_mock_rpc()
                    .set_genesis_state();
                let (identity, signer, key) =
                    setup_identity(&mut platform, 958, dash_to_credits!(1.0));
                let search =
                    load_system_data_contract(SystemDataContract::KeywordSearch, platform_version)
                        .expect("load the search contract");
                let entries = |platform: &TempPlatform<MockCoreRPCLike>| {
                    ["shortDescription", "fullDescription"].map(|name| {
                        let document_type = search
                            .document_type_for_name(name)
                            .expect("the document type");
                        platform
                            .drive
                            .query_documents(
                                DriveDocumentQuery::all_items_query(&search, document_type, None),
                                None,
                                false,
                                None,
                                Some(protocol_version),
                            )
                            .expect("the entries are read")
                            .documents_owned()
                            .len()
                    })
                };
                let (cid, _) = create_contract_with_description(
                    &mut platform,
                    &identity,
                    &signer,
                    &key,
                    "a description",
                    platform_version,
                )
                .await;
                assert_eq!(entries(&platform), [1, 1]);

                apply_description_update(
                    &mut platform,
                    cid,
                    &identity,
                    &signer,
                    &key,
                    None,
                    platform_version,
                )
                .await
                .expect("the update removes the description");

                assert_eq!(
                    entries(&platform),
                    [left, left],
                    "protocol version {protocol_version}"
                );
            }
        }
    }

    mod permanent_document_reference_declarations {
        use super::*;
        use dpp::consensus::state::state_error::StateError;
        use dpp::data_contract::errors::DataContractError;
        use drive::util::test_helpers::setup_contract;

        const V1_PATH: &str =
            "tests/supporting_files/contract/reference-validation/reference-validation-contract-permanent-doc-registration-valid.json";
        const FOREIGN_CONTRACT_PATH: &str =
            "tests/supporting_files/contract/reference-validation/reference-validation-contract-permanent-doc-foreign.json";

        /// Applies the valid permanent-document reference fixture (and its
        /// foreign counterpart) to the state, then processes an update built
        /// from the given fixture at version 2 and returns the execution
        /// result.
        async fn run_contract_update(updated_fixture_path: &str) -> StateTransitionExecutionResult {
            run_contract_update_from(V1_PATH, updated_fixture_path, true).await
        }

        /// [`run_contract_update`] from the contract at `v1_path`. The updated
        /// fixture is only checked by the test itself when
        /// `validate_updated_fixture` is set: one the contract parse refuses
        /// has to reach the node to be refused there.
        async fn run_contract_update_from(
            v1_path: &str,
            updated_fixture_path: &str,
            validate_updated_fixture: bool,
        ) -> StateTransitionExecutionResult {
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();

            let platform_state = platform.state.load();
            let platform_version = platform_state
                .current_platform_version()
                .expect("expected to get current platform version");

            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));

            setup_contract(
                &platform.drive,
                FOREIGN_CONTRACT_PATH,
                None,
                None,
                None::<fn(&mut DataContract)>,
                None,
                None,
            );

            let mut contract = json_document_to_contract(v1_path, true, platform_version)
                .expect("expected to get data contract");

            contract.set_owner_id(identity.id());
            contract.set_config(DataContractConfig::default_for_version(platform_version).unwrap());

            platform
                .drive
                .apply_contract(
                    &contract,
                    BlockInfo::default(),
                    true,
                    StorageFlags::optional_default_as_cow(),
                    None,
                    platform_version,
                )
                .expect("expected to apply contract successfully");

            let mut updated_contract = json_document_to_contract(
                updated_fixture_path,
                validate_updated_fixture,
                platform_version,
            )
            .expect("expected to get updated data contract");

            updated_contract.set_owner_id(identity.id());
            updated_contract
                .set_config(DataContractConfig::default_for_version(platform_version).unwrap());
            updated_contract.set_version(2);

            let data_contract_update_transition =
                DataContractUpdateTransition::new_from_data_contract(
                    updated_contract,
                    &identity.into_partial_identity_info(),
                    key.id(),
                    2,
                    0,
                    &signer,
                    platform_version,
                    None,
                )
                .await
                .expect("expect to create data contract update transition");

            let data_contract_update_serialized_transition = data_contract_update_transition
                .serialize_to_bytes()
                .expect("expected serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[data_contract_update_serialized_transition],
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
        async fn should_update_contract_adding_valid_permanent_document_reference() {
            let result = run_contract_update(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-permanent-doc-registration-update-good.json",
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
        }

        #[tokio::test]
        async fn should_reject_contract_update_adding_invalid_permanent_document_reference() {
            // The updated version adds a property referencing a document type
            // the contract does not define
            let result = run_contract_update(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-permanent-doc-registration-update-bad.json",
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

        /// An update adding a `like` type whose preallocated index is keyed by
        /// the existing `post.hashtag`, up to 280 characters, through an
        /// agreement is refused as a registration is: accepted, it would stop
        /// every post carrying a long hashtag from being created.
        #[tokio::test]
        async fn should_reject_contract_update_keying_a_preallocated_index_by_a_property_wider_than_a_tree_key(
        ) {
            let result = run_contract_update_from(
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-agreement-preallocated-too-wide-update-v1.json",
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-agreement-preallocated-too-wide.json",
                true,
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedDocumentPropertyAgreementInvalidError(error)
                    ),
                    ..
                } if error.reason().contains("preallocated index byHashtagPost")
            );
        }

        /// The contract whose immutable `electedCharter` holds the `members`
        /// list, updated below with an `appeal` type reading it.
        const LIST_ELEMENT_V1_PATH: &str =
            "tests/supporting_files/contract/reference-validation/reference-validation-contract-list-element.json";

        #[tokio::test]
        async fn should_update_contract_adding_a_list_element_into_a_fixed_list() {
            let result = run_contract_update_from(
                LIST_ELEMENT_V1_PATH,
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-list-element-update-good.json",
                true,
            )
            .await;

            assert_matches!(
                result,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
        }

        #[tokio::test]
        async fn should_reject_contract_update_adding_a_list_element_into_a_property_that_is_no_list(
        ) {
            // The updated contract's parse runs the list checks as a
            // registration's does
            let result = run_contract_update_from(
                LIST_ELEMENT_V1_PATH,
                "tests/supporting_files/contract/reference-validation/reference-validation-contract-list-element-update-bad.json",
                false,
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
                    "document type \"appeal\" property \"appellantId\" refersTo inList: \"title\" of \"electedCharter\" is not a typed array of identifiers"
                )
            );
        }
    }
}
