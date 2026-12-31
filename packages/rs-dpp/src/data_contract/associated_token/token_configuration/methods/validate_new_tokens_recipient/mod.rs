use crate::consensus::basic::data_contract::NewTokensDestinationIdentityOptionRequiredError;
use crate::data_contract::associated_token::token_configuration::accessors::v0::TokenConfigurationV0Getters;
use crate::data_contract::associated_token::token_configuration::TokenConfiguration;
use crate::data_contract::associated_token::token_distribution_rules::accessors::v0::TokenDistributionRulesV0Getters;
use crate::data_contract::change_control_rules::authorized_action_takers::AuthorizedActionTakers;
use crate::data_contract::TokenContractPosition;
use crate::validation::SimpleConsensusValidationResult;
use platform_value::Identifier;

impl TokenConfiguration {
    /// New tokens need a possible recipient: a fixed one, or a minter who may choose one. A
    /// token with neither is valid only when nobody may ever let the minter choose
    /// (`NewTokensDestinationIdentityOptionRequiredError`, 10265).
    pub fn validate_new_tokens_recipient(
        &self,
        contract_id: Identifier,
        token_contract_position: TokenContractPosition,
    ) -> SimpleConsensusValidationResult {
        let distribution_rules = self.distribution_rules();
        let choosing_rules = distribution_rules.minting_allow_choosing_destination_rules();
        let choosing_is_ruled_out = *choosing_rules.authorized_to_make_change_action_takers()
            == AuthorizedActionTakers::NoOne
            && *choosing_rules.admin_action_takers() == AuthorizedActionTakers::NoOne;

        if distribution_rules
            .new_tokens_destination_identity()
            .is_some()
            || distribution_rules.minting_allow_choosing_destination()
            || choosing_is_ruled_out
        {
            return SimpleConsensusValidationResult::new();
        }

        SimpleConsensusValidationResult::new_with_error(
            NewTokensDestinationIdentityOptionRequiredError::new(
                contract_id,
                token_contract_position,
            )
            .into(),
        )
    }
}
