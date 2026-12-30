use crate::consensus::basic::contract_moderation::DocumentActionFeesWithoutModerationError;
use crate::consensus::basic::data_contract::{
    InvalidTokenBaseSupplyError, NonContiguousContractTokenPositionsError,
};
use crate::consensus::state::data_contract::data_contract_config_update_error::DataContractConfigUpdateError;
use crate::data_contract::associated_token::token_configuration::accessors::v0::TokenConfigurationV0Getters;
use crate::data_contract::associated_token::token_configuration::validate_token_configurations;
use crate::data_contract::config::v2::DataContractConfigGettersV2;
use crate::data_contract::TokenContractPosition;
use crate::prelude::DataContract;
use crate::state_transition::data_contract_update_transition::accessors::DataContractUpdateTransitionAccessorsV0;
use crate::state_transition::data_contract_update_transition::DataContractUpdateTransition;
use crate::validation::SimpleConsensusValidationResult;
use crate::version::{FeatureVersion, PlatformVersion};
use crate::ProtocolError;
use dashcore::Network;

impl DataContractUpdateTransition {
    /// Generation 3 (protocol version 16): generation 2, with the token rules a stored token
    /// may not meet left to the state validation, which knows the tokens the update adds and
    /// holds only those to them (`DataContract::validate_added_tokens`): names and decimals,
    /// the groups the token's rules name, its perpetual distribution and a possible recipient
    /// for new tokens.
    ///
    /// The transition carries every token of the contract and does not say which are new. The
    /// rules that stay here hold for every stored token: each protocol version checked them
    /// when a token was added, and no token configuration update can break them. So a token
    /// that breaks one is a token the update adds, and it is refused without a fee, as before.
    /// A later version that makes one of them stricter has to move it to the state validation.
    pub(super) fn validate_base_structure_v3(
        &self,
        network_type: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        let contract = self.data_contract();

        let groups = contract.groups();
        if !groups.is_empty() {
            let result = DataContract::validate_groups(groups, platform_version)?;
            if !result.is_valid() {
                return Ok(result);
            }
        }

        for (expected_position, (token_contract_position, token_configuration)) in
            contract.tokens().iter().enumerate()
        {
            let expected_position = expected_position as TokenContractPosition;
            if expected_position != *token_contract_position {
                return Ok(SimpleConsensusValidationResult::new_with_error(
                    NonContiguousContractTokenPositionsError::new(
                        expected_position,
                        *token_contract_position,
                    )
                    .into(),
                ));
            }

            if token_configuration.base_supply() > i64::MAX as u64 {
                return Ok(SimpleConsensusValidationResult::new_with_error(
                    InvalidTokenBaseSupplyError::new(token_configuration.base_supply()).into(),
                ));
            }

            let result = token_configuration
                .distribution_rules()
                .validate_once_per_identity_distribution(platform_version)?;
            if !result.is_valid() {
                return Ok(result);
            }
        }

        // A config of version 0 lacks sized integer types, so it is not accepted
        let config_version = contract.config().version();
        let config_min_version = platform_version.dpp.contract_versions.config.min_version;
        if (config_version as FeatureVersion) < config_min_version {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                DataContractConfigUpdateError::new(
                    contract.id(),
                    format!(
                        "config version {config_version} is not supported, minimum version is \
                         {config_min_version}"
                    ),
                )
                .into(),
            ));
        }

        let result = contract.validate_moderation_declaration(network_type, platform_version)?;
        if !result.is_valid() {
            return Ok(result);
        }

        // A document type may only charge for the moderators when the contract declares
        // moderation, since the moderation team is who that pot is for
        if contract.config().moderation().is_none() {
            if let Some(document_type_name) = contract.first_document_type_charging_moderators() {
                return Ok(SimpleConsensusValidationResult::new_with_error(
                    DocumentActionFeesWithoutModerationError::new(document_type_name.clone())
                        .into(),
                ));
            }
        }

        // The format version, shielded pool and trade mode of each token
        Ok(validate_token_configurations(
            contract.tokens(),
            platform_version,
        ))
    }
}
