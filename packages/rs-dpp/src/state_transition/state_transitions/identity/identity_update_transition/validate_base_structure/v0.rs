use crate::consensus::basic::identity::{
    DisablingKeyIdAlsoBeingAddedInSameTransitionError, DuplicatedIdentityPublicKeyIdBasicError,
    InvalidIdentityUpdateTransitionEmptyError,
};
use crate::consensus::state::identity::max_identity_public_key_limit_reached_error::MaxIdentityPublicKeyLimitReachedError;
use crate::consensus::ConsensusError;
use crate::state_transition::identity_update_transition::accessors::IdentityUpdateTransitionAccessorsV0;
use crate::state_transition::identity_update_transition::IdentityUpdateTransition;
use crate::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Getters;
use crate::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use crate::validation::SimpleConsensusValidationResult;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use std::collections::HashSet;

impl IdentityUpdateTransition {
    pub(super) fn validate_base_structure_v0(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        let mut result = SimpleConsensusValidationResult::default();

        // Ensure that either disablePublicKeys or addPublicKeys is present
        if self.public_key_ids_to_disable().is_empty() && self.public_keys_to_add().is_empty() {
            result.add_error(ConsensusError::from(
                InvalidIdentityUpdateTransitionEmptyError::new(),
            ));
        }

        if !result.is_valid() {
            return Ok(result);
        }

        // Validate public keys to disable
        if !self.public_key_ids_to_disable().is_empty() {
            // Ensure max items. Every table holds the 10 that was written here, so no protocol
            // version changes what it accepts
            let max_keys_to_disable = usize::from(
                platform_version
                    .system_limits
                    .max_keys_disabled_per_identity_update,
            );
            if self.public_key_ids_to_disable().len() > max_keys_to_disable {
                result.add_error(ConsensusError::from(
                    MaxIdentityPublicKeyLimitReachedError::new(max_keys_to_disable),
                ));
            }

            // Check key id duplicates
            let mut ids = HashSet::new();
            for key_id in self.public_key_ids_to_disable() {
                if ids.contains(key_id) {
                    result.add_error(ConsensusError::from(
                        DuplicatedIdentityPublicKeyIdBasicError::new(vec![*key_id]),
                    ));
                    break;
                }

                if self
                    .public_keys_to_add()
                    .iter()
                    .any(|public_key_in_creation| public_key_in_creation.id() == *key_id)
                {
                    result.add_error(ConsensusError::from(
                        DisablingKeyIdAlsoBeingAddedInSameTransitionError::new(*key_id),
                    ));
                    break;
                }

                ids.insert(key_id);
            }
        }

        if !result.is_valid() {
            return Ok(result);
        }

        IdentityPublicKeyInCreation::validate_identity_public_keys_structure(
            self.public_keys_to_add(),
            false,
            platform_version,
        )
    }
}
