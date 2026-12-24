mod v0;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::state_transitions::identity_create_from_addresses::public_key_signatures::v0::IdentityCreateFromAddressesStateTransitionSignaturesValidationV0;
use dpp::state_transition::identity_create_from_addresses_transition::IdentityCreateFromAddressesTransition;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;

/// The verification of the proofs of possession of the keys an identity is created with from
/// address funds.
pub(in crate::execution::validation::state_transition::state_transitions::identity_create_from_addresses) trait IdentityCreateFromAddressesStateTransitionSignaturesValidation
{
    /// Verifies, in order, that each new key's signature over `signable_bytes` verifies for its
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
    fn validate_identity_create_from_addresses_state_transition_signatures(
        &self,
        signable_bytes: Vec<u8>,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;
}

impl IdentityCreateFromAddressesStateTransitionSignaturesValidation
    for IdentityCreateFromAddressesTransition
{
    fn validate_identity_create_from_addresses_state_transition_signatures(
        &self,
        signable_bytes: Vec<u8>,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .identity_create_from_addresses_state_transition
            .identity_signatures
        {
            Some(0) => Ok(self.validate_identity_create_from_addresses_state_transition_signatures_v0(signable_bytes, execution_context)),
            Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "identity create from addresses transition: validate_identity_create_from_addresses_state_transition_signatures".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Execution(ExecutionError::VersionNotActive {
                method: "identity create from addresses transition: validate_identity_create_from_addresses_state_transition_signatures".to_string(),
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
        let transition = IdentityCreateFromAddressesTransition::V0(Default::default());
        let mut platform_version = PlatformVersion::latest().clone();
        let mut validate = |identity_signatures| {
            platform_version
                .drive_abci
                .validation_and_processing
                .state_transitions
                .identity_create_from_addresses_state_transition
                .identity_signatures = identity_signatures;
            let mut execution_context =
                StateTransitionExecutionContext::default_for_platform_version(&platform_version)
                    .expect("expected an execution context");
            transition.validate_identity_create_from_addresses_state_transition_signatures(
                vec![],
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
