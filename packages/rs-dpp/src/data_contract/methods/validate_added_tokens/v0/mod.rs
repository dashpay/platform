use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contract::accessors::v1::DataContractV1Getters;
use crate::data_contract::associated_token::token_configuration::accessors::v0::TokenConfigurationV0Getters;
use crate::data_contract::associated_token::token_distribution_rules::accessors::v0::TokenDistributionRulesV0Getters;
use crate::data_contract::associated_token::token_perpetual_distribution::methods::v0::TokenPerpetualDistributionV0Accessors;
use crate::prelude::DataContract;
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use dashcore::Network;
use platform_version::version::PlatformVersion;

impl DataContract {
    #[inline(always)]
    pub(super) fn validate_added_tokens_v0(
        &self,
        new_data_contract: &DataContract,
        network: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        for (token_contract_position, token_configuration) in new_data_contract.tokens() {
            if self.tokens().contains_key(token_contract_position) {
                continue;
            }

            let result = token_configuration
                .conventions()
                .validate_localizations(platform_version)?;
            if !result.is_valid() {
                return Ok(result);
            }

            let result = token_configuration
                .validate_token_config_groups_exist(new_data_contract.groups(), platform_version)?;
            if !result.is_valid() {
                return Ok(result);
            }

            if let Some(perpetual_distribution) = token_configuration
                .distribution_rules()
                .perpetual_distribution()
            {
                let distribution_type = perpetual_distribution.distribution_type();

                let result =
                    distribution_type.validate_structure_interval(network, platform_version)?;
                if !result.is_valid() {
                    return Ok(result);
                }

                // The distribution starts with the update, so with no offset
                let result = distribution_type.function().validate(0, platform_version)?;
                if !result.is_valid() {
                    return Ok(result);
                }
            }

            let result = token_configuration
                .validate_new_tokens_recipient(new_data_contract.id(), *token_contract_position);
            if !result.is_valid() {
                return Ok(result);
            }
        }

        Ok(SimpleConsensusValidationResult::new())
    }
}
