use crate::error::Error;
use crate::execution::types::execution_operation::signature_verification_operation::SignatureVerificationOperation;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::authorization::{
    ProofOfPossessionMessage, StateTransitionAuthorization, TransitionForm,
};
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
        message: ProofOfPossessionMessage<'_>,
        authorization: &dyn StateTransitionAuthorization,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error>;
}

impl IdentityCreateFromAddressesStateTransitionAdvancedStructureValidationV2
    for IdentityCreateFromAddressesTransition
{
    /// Split proofs must authorize even a paid structure refusal. Legacy proofs
    /// are checked only after structure passes and charged for every added key.
    fn validate_advanced_structure_v2(
        &self,
        action: &IdentityCreateFromAddressesTransitionAction,
        message: ProofOfPossessionMessage<'_>,
        authorization: &dyn StateTransitionAuthorization,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        let split = match message.form {
            TransitionForm::Legacy => false,
            TransitionForm::Split => true,
        };
        let verify_proofs = |context: &mut StateTransitionExecutionContext| {
            for key in self.public_keys() {
                if split && !key.key_type().is_unique_key_type() {
                    continue;
                }
                context.add_operation(ValidationOperation::SignatureVerification(
                    SignatureVerificationOperation::for_proof_of_possession(key.key_type()),
                ));
            }
            authorization.authorize_proofs_of_possession(
                self.public_keys(),
                &message.bytes,
                platform_version,
            )
        };
        if split {
            let proofs = verify_proofs(execution_context)?;
            if !proofs.is_valid() {
                return Ok(ConsensusValidationResult::new_with_errors(proofs.errors));
            }
        }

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

        if !split {
            let proofs = verify_proofs(execution_context)?;
            if !proofs.is_valid() {
                return Ok(ConsensusValidationResult::new_with_errors(proofs.errors));
            }
        }
        Ok(ConsensusValidationResult::new())
    }
}
