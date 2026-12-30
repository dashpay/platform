use crate::state_transition::identity_key_limits_update_transition::IdentityKeyLimitsUpdateTransition;
use crate::state_transition::StateTransitionBaseStructureValidation;
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use dashcore::Network;
use platform_version::version::PlatformVersion;

impl StateTransitionBaseStructureValidation for IdentityKeyLimitsUpdateTransition {
    fn validate_base_structure(
        &self,
        _network: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .identity_key_limits_update_state_transition
            .basic_structure
        {
            Some(0) => self.validate_base_structure_v0(platform_version),
            Some(version) => Err(ProtocolError::UnknownVersionMismatch {
                method: "identity key limits update transition: validate_base_structure"
                    .to_string(),
                known_versions: vec![0],
                received: version,
            }),
            None => Err(ProtocolError::NotSupported(
                "IdentityKeyLimitsUpdateTransition::validate_base_structure".to_string(),
            )),
        }
    }
}
