use crate::error::execution::ExecutionError::CorruptedCodeExecution;
use crate::error::Error;
use crate::execution::types::execution_operation::signature_verification_operation::SignatureVerificationOperation;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::authorization::{
    StateTransitionAuthorization, TransitionForm,
};
use dpp::consensus::state::identity::invalid_identity_revision_error::InvalidIdentityRevisionError;
use dpp::consensus::state::state_error::StateError;
use dpp::identity::PartialIdentity;
use dpp::state_transition::identity_update_transition::accessors::IdentityUpdateTransitionAccessorsV0;
use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;
use dpp::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Getters;
use dpp::validation::ConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::state_transition_action::system::bump_identity_nonce_action::BumpIdentityNonceAction;
use drive::state_transition_action::StateTransitionAction;

pub(in crate::execution::validation::state_transition) trait IdentityUpdateStateTransitionIdentityAndSignaturesValidationV2
{
    fn validate_identity_update_state_transition_signatures_v2(
        &self,
        signable_bytes: Vec<u8>,
        partial_identity: &PartialIdentity,
        form: TransitionForm,
        authorization: &dyn StateTransitionAuthorization,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error>;
}

impl IdentityUpdateStateTransitionIdentityAndSignaturesValidationV2 for IdentityUpdateTransition {
    /// Split proofs must authorize even a paid refusal. Legacy execution checks
    /// proofs only after the revision matches.
    fn validate_identity_update_state_transition_signatures_v2(
        &self,
        signable_bytes: Vec<u8>,
        partial_identity: &PartialIdentity,
        form: TransitionForm,
        authorization: &dyn StateTransitionAuthorization,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        let Some(revision) = partial_identity.revision else {
            return Err(Error::Execution(CorruptedCodeExecution(
                "revision should exist",
            )));
        };

        let revision_matches = revision.checked_add(1) == Some(self.revision());
        if form == TransitionForm::Split || revision_matches {
            for key in self.public_keys_to_add() {
                // Split fees follow declared proof slots. Legacy charges every added key.
                if form == TransitionForm::Split && !key.key_type().is_unique_key_type() {
                    continue;
                }
                execution_context.add_operation(ValidationOperation::SignatureVerification(
                    SignatureVerificationOperation::for_proof_of_possession(key.key_type()),
                ));
            }
            let proofs = authorization.authorize_proofs_of_possession(
                self.public_keys_to_add(),
                &signable_bytes,
                platform_version,
            )?;

            if !proofs.is_valid() {
                return Ok(ConsensusValidationResult::new_with_errors(proofs.errors));
            }
        }

        if !revision_matches {
            let bump_action = StateTransitionAction::BumpIdentityNonceAction(
                BumpIdentityNonceAction::from_borrowed_identity_update_transition(self),
            );

            return Ok(ConsensusValidationResult::new_with_data_and_errors(
                bump_action,
                vec![
                    StateError::InvalidIdentityRevisionError(InvalidIdentityRevisionError::new(
                        self.identity_id(),
                        revision,
                    ))
                    .into(),
                ],
            ));
        }

        Ok(ConsensusValidationResult::new())
    }
}
