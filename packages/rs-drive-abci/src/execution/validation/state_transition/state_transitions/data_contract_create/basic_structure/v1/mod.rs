use crate::error::Error;
use dpp::consensus::state::data_contract::data_contract_config_update_error::DataContractConfigUpdateError;
use dpp::dashcore::Network;
use dpp::state_transition::data_contract_create_transition::accessors::DataContractCreateTransitionAccessorsV0;
use dpp::state_transition::data_contract_create_transition::DataContractCreateTransition;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::{FeatureVersion, PlatformVersion};

use super::v0::DataContractCreateStateTransitionBasicStructureValidationV0;

pub(in crate::execution::validation::state_transition::state_transitions::data_contract_create) trait DataContractCreateStateTransitionBasicStructureValidationV1
{
    fn validate_basic_structure_v1(
        &self,
        network_type: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;
}

impl DataContractCreateStateTransitionBasicStructureValidationV1 for DataContractCreateTransition {
    fn validate_basic_structure_v1(
        &self,
        network_type: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        // First run all v0 validations
        let v0_result = self.validate_basic_structure_v0(network_type, platform_version)?;
        if !v0_result.is_valid() {
            return Ok(v0_result);
        }

        // Validate config version meets minimum requirement for the current protocol version.
        // Since protocol version 12, V0 config is no longer accepted because it lacks
        // sized_integer_types support.
        let config_min_version = platform_version.dpp.contract_versions.config.min_version;
        if (self.data_contract().config().version() as FeatureVersion) < config_min_version {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                DataContractConfigUpdateError::new(
                    self.data_contract().id(),
                    format!(
                        "config version {} is not supported, minimum version is {}",
                        self.data_contract().config().version(),
                        config_min_version
                    ),
                )
                .into(),
            ));
        }

        Ok(SimpleConsensusValidationResult::new())
    }
}

#[cfg(test)]
mod tests {
    use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;
    use dpp::consensus::state::state_error::StateError;
    use dpp::consensus::ConsensusError;
    use dpp::dashcore::Network;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::data_contract::config::v1::DataContractConfigGettersV1;
    use dpp::data_contract::errors::DataContractPartNotWhole;
    use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
    use dpp::data_contract::{DataContract, DataContractFactory};
    use dpp::platform_value::{platform_value, Identifier};
    use dpp::state_transition::data_contract_create_transition::{
        DataContractCreateTransition, DataContractCreateTransitionV1,
    };
    use dpp::version::PlatformVersion;
    use dpp::ProtocolError;

    /// A contract built at protocol version 1, as a client that still holds an older draft
    /// holds it: the first contract structure and a generation 0 config.
    fn draft_of_protocol_version_1() -> DataContract {
        DataContractFactory::new(1)
            .expect("expected a factory at protocol version 1")
            .create_with_value_config(
                Identifier::new([7; 32]),
                1,
                platform_value!({
                    "note": {
                        "type": "object",
                        "properties": {
                            "message": { "type": "string", "maxLength": 64, "position": 0 },
                        },
                        "additionalProperties": false,
                    },
                }),
                None,
                None,
            )
            .expect("expected the draft to build")
            .data_contract_owned()
    }

    fn create_carrying(carried: DataContractInSerializationFormat) -> DataContractCreateTransition {
        DataContractCreateTransitionV1 {
            data_contract: carried,
            identity_nonce: 1,
            contract_group: None,
            contract_group_memberships: vec![],
            user_fee_increase: 0,
            signature_public_key_id: 0,
            signature: Default::default(),
        }
        .into()
    }

    /// What a client refuses before signing is what a node refuses after: a create carrying a
    /// generation 0 config fails the node's basic structure at the latest protocol version,
    /// and the client's conversion refuses to carry it, naming the same generations. Rebuilt
    /// for the network, the contract is carried and passes the node's basic structure.
    #[test]
    fn should_refuse_in_the_client_the_config_generation_a_node_refuses() {
        let platform_version = PlatformVersion::latest();
        let draft = draft_of_protocol_version_1();
        assert_eq!(draft.config().version(), 0);

        // The node, given the draft by a client that does not refuse it: the format's own
        // writer carries the config as it is
        let carried_unchecked =
            DataContractInSerializationFormat::try_from_data_contract_with_definitions(
                &draft,
                platform_version,
            )
            .expect("expected the draft written as definitions");
        assert_eq!(carried_unchecked.config().version(), 0);
        let result = create_carrying(carried_unchecked)
            .validate_basic_structure(Network::Testnet, platform_version)
            .expect("expected the basic structure to be judged");
        assert!(
            matches!(
                result.errors.as_slice(),
                [ConsensusError::StateError(StateError::DataContractConfigUpdateError(error))]
                    if error.additional_message()
                        == "config version 0 is not supported, minimum version is 1"
            ),
            "{:?}",
            result.errors
        );

        // The client, before anything is signed
        let refusal = DataContractInSerializationFormat::try_from_data_contract_for_transition(
            &draft,
            platform_version,
        )
        .expect_err("expected the client to refuse the draft");
        let ProtocolError::DataContractNotWholeError(not_whole) = refusal else {
            panic!("expected a registration refusal, got {refusal}");
        };
        assert!(not_whole.is_for_registration());
        assert_eq!(
            not_whole.part(),
            &DataContractPartNotWhole::ConfigGeneration {
                held: 0,
                minimum: 1
            }
        );

        // Rebuilt for the network, as the refusal says
        let mut rebuilt = draft.clone();
        rebuilt
            .rebuild_at(platform_version)
            .expect("expected the draft to rebuild");
        assert_eq!(rebuilt.config().version(), 1);
        assert!(!rebuilt.config().sized_integer_types());
        let carried = DataContractInSerializationFormat::try_from_data_contract_for_transition(
            &rebuilt,
            platform_version,
        )
        .expect("expected the rebuilt contract to be carried");
        let result = create_carrying(carried)
            .validate_basic_structure(Network::Testnet, platform_version)
            .expect("expected the basic structure to be judged");
        assert!(result.is_valid(), "{:?}", result.errors);
    }
}
