use crate::state_transition::batch_transition::token_claim_to_pool_transition::validate_structure::v0::TokenClaimToPoolTransitionActionStructureValidationV0;
use crate::state_transition::batch_transition::TokenClaimToPoolTransition;
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

mod v0;
mod v1;

use crate::consensus::basic::state_transition::StateTransitionNotActiveError;
use platform_version::version::feature_initial_protocol_versions::TOKEN_CLAIM_TO_POOL_V1_INITIAL_PROTOCOL_VERSION;
use v1::TokenClaimToPoolTransitionActionStructureValidationV1;

pub trait TokenClaimToPoolTransitionStructureValidation {
    fn validate_structure(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError>;
}

impl TokenClaimToPoolTransitionStructureValidation for TokenClaimToPoolTransition {
    fn validate_structure(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .batch_state_transition
            .token_claim_to_pool_transition_structure_validation
        {
            // Only direct callers can reach this arm. The decoder refuses V1 unpaid below protocol version 16.
            0 if matches!(self, Self::V1(_)) => {
                Ok(SimpleConsensusValidationResult::new_with_error(
                    StateTransitionNotActiveError::new(
                        "TokenClaimToPool",
                        platform_version.protocol_version,
                        TOKEN_CLAIM_TO_POOL_V1_INITIAL_PROTOCOL_VERSION,
                    )
                    .into(),
                ))
            }
            0 => self.validate_structure_v0(platform_version),
            1 => self.validate_structure_v1(platform_version),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "TokenClaimToPoolTransition::validate_structure".to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }
}
