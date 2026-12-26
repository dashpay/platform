use crate::consensus::basic::identity::{
    IdentityKeyLimitsUpdateEmptyError, InvalidIdentityPublicKeyBudgetError,
};
use crate::consensus::ConsensusError;
use crate::state_transition::identity_key_limits_update_transition::accessors::IdentityKeyLimitsUpdateTransitionAccessorsV0;
use crate::state_transition::identity_key_limits_update_transition::IdentityKeyLimitsUpdateTransition;
use crate::validation::SimpleConsensusValidationResult;
use crate::version::PlatformVersion;
use crate::ProtocolError;

impl IdentityKeyLimitsUpdateTransition {
    /// The transition must change something, and a budget it sets must let the key spend
    /// something. Whether the key has these limits, and whether the values raise them, needs
    /// the stored key, so state validation decides that.
    pub(super) fn validate_base_structure_v0(
        &self,
        _platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        if self.total_budget().is_none() && self.expires_at().is_none() {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                ConsensusError::from(IdentityKeyLimitsUpdateEmptyError::new(self.key_id())),
            ));
        }

        if self.total_budget() == Some(0) {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                ConsensusError::from(InvalidIdentityPublicKeyBudgetError::new(self.key_id())),
            ));
        }

        Ok(SimpleConsensusValidationResult::new())
    }
}
