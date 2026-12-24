use crate::state_transition::contract_user_moderation_transition::ContractUserModerationTransition;
use crate::state_transition::StateTransitionBaseStructureValidation;
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use dashcore::Network;
use platform_version::version::PlatformVersion;

impl StateTransitionBaseStructureValidation for ContractUserModerationTransition {
    fn validate_base_structure(
        &self,
        _network: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .contract_user_moderation_state_transition
            .basic_structure
        {
            Some(0) => self.validate_base_structure_v0(platform_version),
            Some(version) => Err(ProtocolError::UnknownVersionMismatch {
                method: "contract user moderation transition: validate_base_structure".to_string(),
                known_versions: vec![0],
                received: version,
            }),
            None => Err(ProtocolError::NotSupported(
                "ContractUserModerationTransition::validate_base_structure".to_string(),
            )),
        }
    }
}
