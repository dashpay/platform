use crate::error::Error;
use crate::execution::types::execution_operation::signature_verification_operation::SignatureVerificationOperation;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::authorization::StateTransitionAuthorization;
use crate::execution::validation::state_transition::identity_create_from_addresses::bump_input_nonces_with_penalty;
use dpp::state_transition::identity_create_from_addresses_transition::accessors::IdentityCreateFromAddressesTransitionAccessorsV0;
use dpp::state_transition::identity_create_from_addresses_transition::IdentityCreateFromAddressesTransition;
use dpp::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Getters;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::validation::ConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::state_transition_action::identity::identity_create_from_addresses::IdentityCreateFromAddressesTransitionAction;
use drive::state_transition_action::StateTransitionAction;

pub(in crate::execution::validation::state_transition::state_transitions::identity_create_from_addresses) trait IdentityCreateFromAddressesStateTransitionAdvancedStructureValidationV2
{
    fn validate_advanced_structure_v2(
        &self,
        action: &IdentityCreateFromAddressesTransitionAction,
        signable_bytes: Vec<u8>,
        authorization: &dyn StateTransitionAuthorization,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error>;
}

impl IdentityCreateFromAddressesStateTransitionAdvancedStructureValidationV2
    for IdentityCreateFromAddressesTransition
{
    /// Like v1, except that the proofs of possession of the keys are verified by the
    /// authorization step, over `signable_bytes`, the signable bytes of this transition, and
    /// with this transition's keys. Execution reads no proof: it charges the verification of
    /// each key's proof, by its key type, as v1 does, and then asks for the verdict. A failure
    /// is refused unpaid, as in v1.
    fn validate_advanced_structure_v2(
        &self,
        action: &IdentityCreateFromAddressesTransitionAction,
        signable_bytes: Vec<u8>,
        authorization: &dyn StateTransitionAuthorization,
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

        // The operations of verifying the proof of each key, in order, as v1 charges them for
        // a transition whose proofs verify
        for key in self.public_keys() {
            execution_context.add_operation(ValidationOperation::SignatureVerification(
                SignatureVerificationOperation::for_proof_of_possession(key.key_type()),
            ));
        }
        let validation_result = authorization.authorize_proofs_of_possession(
            self.public_keys(),
            &signable_bytes,
            platform_version,
        )?;

        if validation_result.is_valid() {
            Ok(ConsensusValidationResult::new())
        } else {
            // No action: the failure is refused unpaid
            Ok(ConsensusValidationResult::new_with_errors(
                validation_result.errors,
            ))
        }
    }
}
