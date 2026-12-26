use crate::state_transition::contract_fee_claim_transition::ContractFeeClaimTransition;
use crate::validation::SimpleConsensusValidationResult;
use crate::version::PlatformVersion;
use crate::ProtocolError;

impl ContractFeeClaimTransition {
    /// A claim names a contract and one of two pots, and a transition naming anything else does
    /// not decode, so there is nothing about its structure left to refuse. Who may claim the
    /// pot, whether it was already claimed this epoch and whether it holds anything all need
    /// state, so state validation decides those.
    pub(super) fn validate_base_structure_v0(
        &self,
        _platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        Ok(SimpleConsensusValidationResult::new())
    }
}
