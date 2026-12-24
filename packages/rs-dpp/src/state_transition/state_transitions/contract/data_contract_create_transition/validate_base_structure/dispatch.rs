use crate::state_transition::data_contract_create_transition::DataContractCreateTransition;
use crate::state_transition::StateTransitionBaseStructureValidation;
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use dashcore::Network;
use platform_version::version::PlatformVersion;

impl StateTransitionBaseStructureValidation for DataContractCreateTransition {
    fn validate_base_structure(
        &self,
        network_type: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .contract_create_state_transition
            .basic_structure
        {
            Some(0) => self.validate_base_structure_v0(network_type, platform_version),
            Some(1) => self.validate_base_structure_v1(network_type, platform_version),
            Some(2) => self.validate_base_structure_v2(network_type, platform_version),
            Some(3) => self.validate_base_structure_v3(network_type, platform_version),
            Some(version) => Err(ProtocolError::UnknownVersionMismatch {
                method: "data contract create transition: validate_base_structure".to_string(),
                known_versions: vec![0, 1, 2, 3],
                received: version,
            }),
            None => Err(ProtocolError::NotSupported(
                "DataContractCreateTransition::validate_base_structure".to_string(),
            )),
        }
    }
}
