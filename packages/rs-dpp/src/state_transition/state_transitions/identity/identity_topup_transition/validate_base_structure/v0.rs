use crate::identity::state_transition::AssetLockProved;
use crate::ProtocolError;

use crate::state_transition::identity_topup_transition::IdentityTopUpTransition;
use crate::validation::SimpleConsensusValidationResult;
use crate::version::PlatformVersion;

impl IdentityTopUpTransition {
    pub(super) fn validate_base_structure_v0(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        self.asset_lock_proof().validate_structure(platform_version)
    }
}
