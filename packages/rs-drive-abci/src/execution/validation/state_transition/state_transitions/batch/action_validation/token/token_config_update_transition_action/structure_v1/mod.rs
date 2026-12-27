use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::associated_token::token_configuration_item::TokenConfigurationChangeItem;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::state_transition_action::batch::batched_transition::token_transition::token_base_transition_action::TokenBaseTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::token_transition::token_config_update_transition_action::{
    TokenConfigUpdateTransitionAction, TokenConfigUpdateTransitionActionAccessorsV0,
};

use crate::error::Error;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::batch::action_validation::token::token_config_update_transition_action::structure_v0::TokenConfigUpdateTransitionActionStructureValidationV0;

pub(in crate::execution::validation::state_transition::state_transitions::batch) trait TokenConfigUpdateTransitionActionStructureValidationV1
{
    fn validate_structure_v1(
        &self,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;
}

impl TokenConfigUpdateTransitionActionStructureValidationV1 for TokenConfigUpdateTransitionAction {
    /// Generation 1 (protocol version 16): a change of the recipient of new tokens, or of
    /// whether a minter may choose one, must leave the token a possible recipient, as a new
    /// token has one (`NewTokensDestinationIdentityOptionRequiredError`, 10265). Then
    /// generation 0.
    ///
    /// The rule is judged on the token as the change would leave it, for a group action at the
    /// proposal and again at every vote, against the token as it is then. Every other item is
    /// not held to it, so a token stored without a possible recipient takes any other change,
    /// one that repairs something else included. None of them can take the recipient away: the
    /// rule also reads who may let the minter choose, and nobody can change that once it is no
    /// one.
    fn validate_structure_v1(
        &self,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        let item = self.update_token_configuration_item();
        if matches!(
            item,
            TokenConfigurationChangeItem::NewTokensDestinationIdentity(_)
                | TokenConfigurationChangeItem::MintingAllowChoosingDestination(_)
        ) {
            let mut proposed = self.base().token_configuration()?.clone();
            proposed.apply_token_configuration_item(item.clone());
            let result = proposed.validate_new_tokens_recipient(
                self.data_contract_fetch_info_ref().contract.id(),
                self.token_position(),
            );
            if !result.is_valid() {
                return Ok(result);
            }
        }

        self.validate_structure_v0(execution_context, platform_version)
    }
}
