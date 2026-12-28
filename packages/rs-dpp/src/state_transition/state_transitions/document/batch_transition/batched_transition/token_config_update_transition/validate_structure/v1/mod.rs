use crate::data_contract::associated_token::token_configuration_item::TokenConfigurationChangeItem;
use crate::state_transition::batch_transition::token_config_update_transition::v0::v0_methods::TokenConfigUpdateTransitionV0Methods;
use crate::state_transition::batch_transition::token_config_update_transition::validate_structure::v0::TokenConfigUpdateTransitionStructureValidationV0;
use crate::state_transition::batch_transition::TokenConfigUpdateTransition;
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

pub(super) trait TokenConfigUpdateTransitionStructureValidationV1 {
    fn validate_structure_v1(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError>;
}

impl TokenConfigUpdateTransitionStructureValidationV1 for TokenConfigUpdateTransition {
    /// Generation 1 (protocol version 16): generation 0, and the names and decimals a change
    /// sets follow the rules of a new token's. The transition carries them whole, also when it
    /// proposes a group action or votes on one, so no contract is read.
    fn validate_structure_v1(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        let result = self.validate_structure_v0(platform_version)?;
        if !result.is_valid() {
            return Ok(result);
        }

        match self.update_token_configuration_item() {
            TokenConfigurationChangeItem::Conventions(conventions) => {
                conventions.validate_localizations(platform_version)
            }
            _ => Ok(result),
        }
    }
}
