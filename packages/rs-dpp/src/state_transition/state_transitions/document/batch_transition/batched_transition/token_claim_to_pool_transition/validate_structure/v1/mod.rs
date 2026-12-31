use super::v0::TokenClaimToPoolTransitionActionStructureValidationV0;
use crate::state_transition::batch_transition::token_claim_to_pool_transition::v1::claim_value_balance;
use crate::state_transition::batch_transition::TokenClaimToPoolTransition;
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

pub(super) trait TokenClaimToPoolTransitionActionStructureValidationV1 {
    fn validate_structure_v1(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError>;
}

impl TokenClaimToPoolTransitionActionStructureValidationV1 for TokenClaimToPoolTransition {
    fn validate_structure_v1(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        if let Some(amount) = self.amount() {
            if let Err(error) = claim_value_balance(amount) {
                return Ok(SimpleConsensusValidationResult::new_with_error(
                    error.into(),
                ));
            }
        }
        self.validate_structure_v0(platform_version)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::consensus::basic::BasicError;
    use crate::consensus::ConsensusError;
    use crate::state_transition::batch_transition::token_claim_to_pool_transition::validate_structure::TokenClaimToPoolTransitionStructureValidation;
    use crate::state_transition::batch_transition::token_claim_to_pool_transition::TokenClaimToPoolTransitionV1;

    #[test]
    fn should_bound_claim_to_pool_amount_before_checking_the_bundle() {
        for amount in [0, 1, i64::MAX as u64, i64::MAX as u64 + 1] {
            let claim = TokenClaimToPoolTransition::V1(TokenClaimToPoolTransitionV1 {
                amount,
                ..Default::default()
            });
            let previous = claim
                .validate_structure(PlatformVersion::get(15).unwrap())
                .unwrap();
            assert!(matches!(
                previous.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::StateTransitionNotActiveError(_)
                )]
            ));
            let result = claim.validate_structure(PlatformVersion::latest()).unwrap();
            if amount == 0 || amount > i64::MAX as u64 {
                assert!(
                    matches!(result.errors.as_slice(), [ConsensusError::BasicError(BasicError::InvalidTokenAmountError(e))] if e.token_amount() == amount)
                );
            } else {
                assert!(matches!(
                    result.errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::ShieldedNoActionsError(_)
                    )]
                ));
            }
        }
    }
}
