use crate::error::Error;
use dpp::consensus::basic::identity::{
    DisablingKeyIdAlsoBeingAddedInSameTransitionError, DuplicatedIdentityPublicKeyIdBasicError,
    InvalidIdentityUpdateTransitionEmptyError,
};
use dpp::consensus::state::identity::max_identity_public_key_limit_reached_error::MaxIdentityPublicKeyLimitReachedError;
use dpp::consensus::ConsensusError;
use dpp::state_transition::identity_update_transition::accessors::IdentityUpdateTransitionAccessorsV0;
use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;
use dpp::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Getters;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use std::collections::HashSet;

pub(in crate::execution::validation::state_transition::state_transitions::identity_update) trait IdentityUpdateStateTransitionStructureValidationV0
{
    fn validate_basic_structure_v0(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;
}

impl IdentityUpdateStateTransitionStructureValidationV0 for IdentityUpdateTransition {
    fn validate_basic_structure_v0(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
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
        .map_err(Error::Protocol)
    }
}

#[cfg(test)]
mod tests {
    use crate::execution::validation::state_transition::processor::basic_structure::StateTransitionBasicStructureValidationV0;
    use dpp::consensus::state::identity::max_identity_public_key_limit_reached_error::MaxIdentityPublicKeyLimitReachedError;
    use dpp::consensus::ConsensusError;
    use dpp::dashcore::Network;
    use dpp::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
    use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;
    use platform_version::version::{PlatformVersion, ALL_VERSIONS};

    #[test]
    fn should_take_an_update_disabling_ten_keys_and_no_more() {
        for protocol_version in ALL_VERSIONS {
            let platform_version =
                PlatformVersion::get(protocol_version).expect("expected a version");
            let errors_of = |disabled_keys: u32| {
                let transition: IdentityUpdateTransition = IdentityUpdateTransitionV0 {
                    disable_public_keys: (1..=disabled_keys).collect(),
                    ..Default::default()
                }
                .into();
                transition
                    .validate_basic_structure(Network::Testnet, platform_version)
                    .expect("expected the basic structure to be judged")
                    .errors
            };

            assert_eq!(errors_of(10), [], "protocol version {protocol_version}");
            assert_eq!(
                errors_of(11),
                [ConsensusError::from(
                    MaxIdentityPublicKeyLimitReachedError::new(10)
                )],
                "protocol version {protocol_version}"
            );
        }
    }
}
