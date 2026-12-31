use crate::consensus::state::identity::IdentityInsufficientBalanceError;
use crate::fee::min_fee_with_user_fee_increase::min_fee_with_user_fee_increase;
use crate::fee::Credits;
use crate::smart_contract::action::SmartContractAction;
use crate::state_transition::smart_contract_transition::accessors::SmartContractTransitionAccessorsV0;
use crate::state_transition::smart_contract_transition::SmartContractTransition;
use crate::state_transition::{
    validate_identity_balance_covers, StateTransitionEstimatedFeeValidation,
    StateTransitionHasUserFeeIncrease, StateTransitionIdentityEstimatedFeeValidation,
    StateTransitionOwned,
};
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

const OVERFLOW: ProtocolError =
    ProtocolError::Overflow("the least fee of a smart contract transition overflows");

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
        transition_fee.checked_add(action_fee).ok_or(OVERFLOW)
    }

    /// A fee increase raises what settlement raises: the metered part, the check of code
    /// included. The poll about a version is a fixed charge that settlement adds afterwards, and
    /// the fee a call agrees to is the most it may cost with its increase, so neither is raised.
    fn calculate_min_required_fee_with_user_fee_increase(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, ProtocolError> {
        let raised =
            |fee| min_fee_with_user_fee_increase(fee, self.user_fee_increase(), platform_version);
        if let SmartContractAction::Call(call) = self.action() {
            let transition_fee = platform_version
                .fee_version
                .state_transition_min_fees
                .credit_transfer;
            return Ok(call.max_fee.max(raised(transition_fee)?));
        }
        let fixed_fee = self.action().fixed_fee(platform_version);
        let metered_fee = self
            .calculate_min_required_fee(platform_version)?
            .checked_sub(fixed_fee)
            .ok_or(OVERFLOW)?;
        raised(metered_fee)?.checked_add(fixed_fee).ok_or(OVERFLOW)
    }
}

impl StateTransitionIdentityEstimatedFeeValidation for SmartContractTransition {
    fn validate_estimated_fee_v0(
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

    fn validate_estimated_fee_v1(
        &self,
        identity_known_balance: Credits,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        let required = self
            .calculate_min_required_fee_with_user_fee_increase(platform_version)?
            .saturating_add(self.action().deposited_credits());

        Ok(validate_identity_balance_covers(
            self.owner_id(),
            identity_known_balance,
            required,
        ))
    }
}
