use crate::consensus::state::data_contract::data_contract_config_update_error::DataContractConfigUpdateError;
use crate::state_transition::data_contract_update_transition::accessors::DataContractUpdateTransitionAccessorsV0;
use crate::state_transition::data_contract_update_transition::DataContractUpdateTransition;
use crate::validation::SimpleConsensusValidationResult;
use crate::version::{FeatureVersion, PlatformVersion};
use crate::ProtocolError;
use dashcore::Network;

impl DataContractUpdateTransition {
    pub(super) fn validate_base_structure_v1(
        &self,
        network_type: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        // First run all v0 validations
        let v0_result = self.validate_base_structure_v0(network_type, platform_version)?;
        if !v0_result.is_valid() {
            return Ok(v0_result);
        }

        // Validate config version meets minimum requirement for the current protocol version.
        // Since protocol version 12, V0 config is no longer accepted because it lacks
        // sized_integer_types support.
        let config_min_version = platform_version.dpp.contract_versions.config.min_version;
        if (self.data_contract().config().version() as FeatureVersion) < config_min_version {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                DataContractConfigUpdateError::new(
                    self.data_contract().id(),
                    format!(
                        "config version {} is not supported, minimum version is {}",
                        self.data_contract().config().version(),
                        config_min_version
                    ),
                )
                .into(),
            ));
        }

        Ok(SimpleConsensusValidationResult::new())
    }
}
