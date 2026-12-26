use crate::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;
use crate::state_transition::StateTransitionBaseStructureValidation;
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use dashcore::Network;
use platform_version::version::PlatformVersion;

impl StateTransitionBaseStructureValidation for IdentityCreditTransferTransition {
    fn validate_base_structure(
        &self,
        _network: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .identity_credit_transfer_state_transition
            .basic_structure
        {
            Some(0) => {
                // There is nothing expensive here
                self.validate_base_structure_v0(platform_version)
            }
            Some(version) => Err(ProtocolError::UnknownVersionMismatch {
                method: "identity credit transfer transition: validate_base_structure".to_string(),
                known_versions: vec![0],
                received: version,
            }),
            None => Err(ProtocolError::NotSupported(
                "IdentityCreditTransferTransition::validate_base_structure".to_string(),
            )),
        }
    }
}
