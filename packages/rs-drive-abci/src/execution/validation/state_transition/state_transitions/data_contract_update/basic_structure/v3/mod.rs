use crate::error::Error;
use dpp::consensus::basic::contract_moderation::DocumentActionFeesWithoutModerationError;
use dpp::consensus::basic::data_contract::{
    InvalidTokenBaseSupplyError, NonContiguousContractTokenPositionsError,
};
use dpp::consensus::state::data_contract::data_contract_config_update_error::DataContractConfigUpdateError;
use dpp::dashcore::Network;
use dpp::data_contract::associated_token::token_configuration::accessors::v0::TokenConfigurationV0Getters;
use dpp::data_contract::associated_token::token_configuration::validate_token_configurations;
use dpp::data_contract::config::v2::DataContractConfigGettersV2;
use dpp::data_contract::TokenContractPosition;
use dpp::prelude::DataContract;
use dpp::state_transition::data_contract_update_transition::accessors::DataContractUpdateTransitionAccessorsV0;
use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransition;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::{FeatureVersion, PlatformVersion};

pub(in crate::execution::validation::state_transition::state_transitions::data_contract_update) trait DataContractUpdateStateTransitionBasicStructureValidationV3
{
    fn validate_basic_structure_v3(
        &self,
        network_type: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;
}

impl DataContractUpdateStateTransitionBasicStructureValidationV3 for DataContractUpdateTransition {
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
    ///
    /// It also holds the contract's fee shares declaration (`config.feeShares`) to its
    /// pure-data rules (`ContractFeeShares::validate`), without a fee.
    fn validate_basic_structure_v3(
        &self,
        network_type: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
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

        // The fee shares declaration (`config.feeShares`) must keep its pure-data rules, whether
        // the update adds it or carries the one the contract has, which was held to the same
        // rules when it was added. That the declaration is new or unchanged, and that the
        // identities it names exist, is checked against the state. No protocol version admits
        // a contract that declares fee shares yet: decoding refuses it as not active before
        // this runs.
        let result = contract.validate_fee_shares_declaration(platform_version)?;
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
