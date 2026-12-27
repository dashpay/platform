mod v0;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::state_transitions::identity_update::added_key_proofs_of_possession::v0::IdentityUpdateAddedKeyProofsOfPossessionValidationV0;
use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;

/// The verification of the proofs of possession of the keys an identity update adds. Advanced
/// structure validation 1 refuses unpaid what it refuses and charges a valid update the operations
/// it records; check tx refuses what it refuses at every protocol version and counts those
/// operations in its fee estimate.
pub(in crate::execution::validation::state_transition) trait IdentityUpdateAddedKeyProofsOfPossessionValidation
{
    /// Verifies, in order, that each added key's signature over `signable_bytes` verifies for its
    /// public key data, and stops at the first that does not. A key type that carries no proof of
    /// possession (a hash key) must have no signature.
    ///
    /// # Parameters
    ///
    /// * `signable_bytes` - The signable bytes of the transition, which every new key signs.
    /// * `execution_context` - Receives one signature verification operation per key verified, the
    ///   failing one included.
    /// * `platform_version` - Selects the generation, through the transition's
    ///   `identity_signatures`.
    ///
    /// # Returns
    ///
    /// * `Ok(SimpleConsensusValidationResult)` - Valid, or with the error of the first key that
    ///   fails.
    /// * `Err(Error)` - When `platform_version` selects no generation known here.
    fn validate_added_key_proofs_of_possession(
        &self,
        signable_bytes: &[u8],
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;
}

impl IdentityUpdateAddedKeyProofsOfPossessionValidation for IdentityUpdateTransition {
    fn validate_added_key_proofs_of_possession(
        &self,
        signable_bytes: &[u8],
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .identity_update_state_transition
            .identity_signatures
        {
            Some(0) => {
                Ok(self
                    .validate_added_key_proofs_of_possession_v0(signable_bytes, execution_context))
            }
            Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "identity update transition: validate_added_key_proofs_of_possession"
                    .to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Execution(ExecutionError::VersionNotActive {
                method: "identity update transition: validate_added_key_proofs_of_possession"
                    .to_string(),
                known_versions: vec![0],
            })),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use assert_matches::assert_matches;
    use dpp::version::DefaultForPlatformVersion;
    use platform_version::version::FeatureVersion;

    #[test]
    fn should_refuse_a_generation_it_does_not_know() {
        let transition = IdentityUpdateTransition::V0(Default::default());
        let mut platform_version = PlatformVersion::latest().clone();
        let mut validate = |identity_signatures| {
            platform_version
                .drive_abci
                .validation_and_processing
                .state_transitions
                .identity_update_state_transition
                .identity_signatures = identity_signatures;
            let mut execution_context =
                StateTransitionExecutionContext::default_for_platform_version(&platform_version)
                    .expect("expected an execution context");
            transition.validate_added_key_proofs_of_possession(
                &[],
                &mut execution_context,
                &platform_version,
            )
        };

        assert_matches!(validate(Some(0)), Ok(result) if result.is_valid());
        assert_matches!(
            validate(Some(FeatureVersion::MAX)),
            Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                received: FeatureVersion::MAX,
                ..
            }))
        );
        assert_matches!(
            validate(None),
            Err(Error::Execution(ExecutionError::VersionNotActive { .. }))
        );
    }
}
