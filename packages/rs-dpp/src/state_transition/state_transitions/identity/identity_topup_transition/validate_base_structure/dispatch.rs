use crate::state_transition::identity_topup_transition::IdentityTopUpTransition;
use crate::state_transition::StateTransitionBaseStructureValidation;
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use dashcore::Network;
use platform_version::version::PlatformVersion;

impl StateTransitionBaseStructureValidation for IdentityTopUpTransition {
    fn validate_base_structure(
        &self,
        _network: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .identity_top_up_state_transition
            .basic_structure
        {
            Some(0) => {
                // There is nothing expensive here, so need to ask users to pay for anything
                self.validate_base_structure_v0(platform_version)
            }
            Some(version) => Err(ProtocolError::UnknownVersionMismatch {
                method: "identity top up transition: validate_base_structure".to_string(),
                known_versions: vec![0],
                received: version,
            }),
            None => Err(ProtocolError::NotSupported(
                "IdentityTopUpTransition::validate_base_structure".to_string(),
            )),
        }
    }
}
