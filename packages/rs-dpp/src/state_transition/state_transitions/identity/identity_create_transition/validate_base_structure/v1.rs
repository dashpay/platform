use crate::consensus::basic::invalid_identifier_error::InvalidIdentifierError;
use crate::consensus::basic::BasicError;
use crate::identity::state_transition::AssetLockProved;
use crate::state_transition::identity_create_transition::accessors::IdentityCreateTransitionAccessorsV0;
use crate::state_transition::identity_create_transition::IdentityCreateTransition;
use crate::validation::SimpleConsensusValidationResult;
use crate::version::PlatformVersion;
use crate::ProtocolError;

impl IdentityCreateTransition {
    /// v0, then the identity id must be the one the asset lock's outpoint derives.
    ///
    /// The identity id is outside the bytes the asset lock key signs, and checking it reads
    /// only the transition, so it is checked here, before the asset lock proof is verified: a
    /// transition with a wrong identity id is refused without a fee and without that
    /// verification, in a block and in check_tx alike.
    pub(super) fn validate_base_structure_v1(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        let result = self.validate_base_structure_v0(platform_version)?;

        if !result.is_valid() {
            return Ok(result);
        }

        // v0 checked the asset lock proof's structure, so the outpoint exists and deriving the
        // identifier from it cannot fail
        if self.asset_lock_proof().create_identifier()? != self.identity_id() {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                BasicError::InvalidIdentifierError(InvalidIdentifierError::new(
                    "identity_id".to_string(),
                    "does not match created identifier from asset lock".to_string(),
                ))
                .into(),
            ));
        }

        Ok(result)
    }
}
