use crate::state_transition::identity_credit_withdrawal_transition::IdentityCreditWithdrawalTransition;
use crate::state_transition::StateTransitionBaseStructureValidation;
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use dashcore::Network;
use platform_version::version::PlatformVersion;

impl StateTransitionBaseStructureValidation for IdentityCreditWithdrawalTransition {
    fn validate_base_structure(
        &self,
        _network: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .identity_credit_withdrawal_state_transition
            .basic_structure
        {
            Some(0) => {
                // Returns not supported
                self.validate_base_structure_v0(platform_version)
            }
            Some(1) => self.validate_base_structure_v1(platform_version),
            Some(2) => self.validate_base_structure_v2(platform_version),
            Some(version) => Err(ProtocolError::UnknownVersionMismatch {
                method: "identity credit withdrawal transition: validate_base_structure"
                    .to_string(),
                known_versions: vec![0, 1, 2],
                received: version,
            }),
            None => Err(ProtocolError::NotSupported(
                "IdentityCreditWithdrawalTransition::validate_base_structure".to_string(),
            )),
        }
    }
}
