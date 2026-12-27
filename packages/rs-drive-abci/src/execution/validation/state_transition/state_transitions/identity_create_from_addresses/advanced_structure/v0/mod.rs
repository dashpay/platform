use crate::error::Error;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::identity_create_from_addresses::bump_input_nonces_with_penalty;
use crate::execution::validation::state_transition::identity_create_from_addresses::public_key_signatures::IdentityCreateFromAddressesStateTransitionSignaturesValidation;
use dpp::state_transition::identity_create_from_addresses_transition::accessors::IdentityCreateFromAddressesTransitionAccessorsV0;
use dpp::state_transition::identity_create_from_addresses_transition::IdentityCreateFromAddressesTransition;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::validation::ConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::state_transition_action::identity::identity_create_from_addresses::IdentityCreateFromAddressesTransitionAction;
use drive::state_transition_action::StateTransitionAction;

pub(in crate::execution::validation::state_transition::state_transitions::identity_create_from_addresses) trait IdentityCreateFromAddressesStateTransitionAdvancedStructureValidationV0
{
    fn validate_advanced_structure_v0(
        &self,
        action: &IdentityCreateFromAddressesTransitionAction,
        signable_bytes: Vec<u8>,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error>;
}

impl IdentityCreateFromAddressesStateTransitionAdvancedStructureValidationV0
    for IdentityCreateFromAddressesTransition
{
    fn validate_advanced_structure_v0(
        &self,
        action: &IdentityCreateFromAddressesTransitionAction,
        signable_bytes: Vec<u8>,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        let validation_result =
            IdentityPublicKeyInCreation::validate_identity_public_keys_structure(
                self.public_keys(),
                true,
                platform_version,
            )
            .map_err(Error::Protocol)?;

        if !validation_result.is_valid() {
            let penalty = platform_version
                .drive_abci
                .validation_and_processing
                .penalties
                .validation_of_added_keys_structure_failure;

            return Ok(ConsensusValidationResult::new_with_data_and_errors(
                bump_input_nonces_with_penalty(self, action, penalty)?,
                validation_result.errors,
            ));
        }

        // Now we should validate proof of possession
        // In place: the version table selects the check that was called here by name, generation 0
        // for every protocol version that selects this generation, so nothing changes.
        let validation_result = self
            .validate_identity_create_from_addresses_state_transition_signatures(
                signable_bytes,
                execution_context,
                platform_version,
            )?;

        if !validation_result.is_valid() {
            let penalty = platform_version
                .drive_abci
                .validation_and_processing
                .penalties
                .validation_of_added_keys_proof_of_possession_failure;

            Ok(ConsensusValidationResult::new_with_data_and_errors(
                bump_input_nonces_with_penalty(self, action, penalty)?,
                validation_result.errors,
            ))
        } else {
            Ok(ConsensusValidationResult::new())
        }
    }
}
