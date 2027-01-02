use crate::error::Error;
use dpp::state_transition::smart_contract_transition::accessors::SmartContractTransitionAccessorsV0;
use dpp::state_transition::smart_contract_transition::SmartContractTransition;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;

pub(in crate::execution::validation::state_transition::state_transitions::smart_contract) trait SmartContractStateTransitionStructureValidationV0
{
    fn validate_basic_structure_v0(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;
}

impl SmartContractStateTransitionStructureValidationV0 for SmartContractTransition {
    /// The sizes, names and amounts of the action. Everything about the contract needs state, and
    /// its code is checked once the signer is known to pay for that.
    fn validate_basic_structure_v0(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        Ok(self.action().validate_structure(platform_version))
    }
}
