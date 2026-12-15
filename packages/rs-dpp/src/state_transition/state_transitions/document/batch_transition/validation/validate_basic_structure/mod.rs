use crate::state_transition::batch_transition::BatchTransition;
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

use std::collections::BTreeMap;

mod v0;
mod v1;

impl BatchTransition {
    pub fn validate_base_structure(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        self.validate_base_structure_with_group_digests(None, platform_version)
    }

    /// A witnessed batch supplies no digest map. Execution without witnesses supplies the
    /// digests of group mints and burns by member index, including an empty map for all
    /// other batches.
    pub fn validate_base_structure_with_group_digests(
        &self,
        group_actions_digests: Option<&BTreeMap<usize, [u8; 32]>>,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        match platform_version
            .dpp
            .state_transitions
            .documents
            .documents_batch_transition
            .validation
            .validate_base_structure
        {
            0 => self.validate_base_structure_v0(platform_version),
            1 => match group_actions_digests {
                Some(digests) => self.validate_base_structure_v1(digests, platform_version),
                None => self.validate_base_structure_v0(platform_version),
            },
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DocumentsBatchTransition::validate_base_structure".to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }
}
