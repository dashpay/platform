use crate::consensus::state::identity::IdentityInsufficientBalanceError;
use crate::fee::Credits;
use crate::smart_contract::action::SmartContractAction;
use crate::state_transition::smart_contract_transition::accessors::SmartContractTransitionAccessorsV0;
use crate::state_transition::smart_contract_transition::SmartContractTransition;
use crate::state_transition::{
    StateTransitionEstimatedFeeValidation, StateTransitionIdentityEstimatedFeeValidation,
    StateTransitionOwned,
};
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

impl StateTransitionEstimatedFeeValidation for SmartContractTransition {
    /// What the action costs at least, before the storage it takes. The fee a call agrees to
    /// includes everything.
    fn calculate_min_required_fee(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, ProtocolError> {
        let action_fee = self.action().minimum_fee(platform_version)?;
        let transition_fee = platform_version
            .fee_version
            .state_transition_min_fees
            .credit_transfer;
        if matches!(self.action(), SmartContractAction::Call(_)) {
            return Ok(action_fee.max(transition_fee));
        }
        transition_fee
            .checked_add(action_fee)
            .ok_or(ProtocolError::Overflow(
                "the least fee of a smart contract transition overflows",
            ))
    }
}

impl StateTransitionIdentityEstimatedFeeValidation for SmartContractTransition {
    fn validate_estimated_fee(
        &self,
        identity_known_balance: Credits,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        let required_fee = self
            .calculate_min_required_fee(platform_version)?
            .saturating_add(self.action().deposited_credits());

        if identity_known_balance < required_fee {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                IdentityInsufficientBalanceError::new(
                    self.owner_id(),
                    identity_known_balance,
                    required_fee,
                )
                .into(),
            ));
        }

        Ok(SimpleConsensusValidationResult::new())
    }
}
