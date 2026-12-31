use crate::consensus::state::identity::IdentityInsufficientBalanceError;
use crate::fee::min_fee_with_user_fee_increase::min_fee_with_user_fee_increase;
use crate::fee::Credits;
use crate::state_transition::data_contract_create_transition::accessors::DataContractCreateTransitionAccessorsV0;
use crate::state_transition::data_contract_create_transition::DataContractCreateTransition;
use crate::state_transition::{
    validate_identity_balance_covers, StateTransitionEstimatedFeeValidation,
    StateTransitionHasUserFeeIncrease, StateTransitionIdentityEstimatedFeeValidation,
    StateTransitionOwned,
};
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

impl StateTransitionEstimatedFeeValidation for DataContractCreateTransition {
    fn calculate_min_required_fee(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, ProtocolError> {
        let base_fee = platform_version
            .fee_version
            .state_transition_min_fees
            .contract_create;

        let registration_cost = self.data_contract().registration_cost(platform_version)?;

        Ok(base_fee.saturating_add(registration_cost))
    }

    /// The registration cost is a fixed charge: settlement adds it after raising the metered
    /// fee, so a fee increase raises the base fee alone.
    fn calculate_min_required_fee_with_user_fee_increase(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, ProtocolError> {
        let base_fee = min_fee_with_user_fee_increase(
            platform_version
                .fee_version
                .state_transition_min_fees
                .contract_create,
            self.user_fee_increase(),
            platform_version,
        )?;

        let registration_cost = self.data_contract().registration_cost(platform_version)?;

        Ok(base_fee.saturating_add(registration_cost))
    }
}

impl StateTransitionIdentityEstimatedFeeValidation for DataContractCreateTransition {
    fn validate_estimated_fee_v0(
        &self,
        identity_known_balance: Credits,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        let required_fee = self.calculate_min_required_fee(platform_version)?;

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
        let required_fee =
            self.calculate_min_required_fee_with_user_fee_increase(platform_version)?;

        Ok(validate_identity_balance_covers(
            self.owner_id(),
            identity_known_balance,
            required_fee,
        ))
    }
}
