use crate::error::execution::ExecutionError::CorruptedCodeExecution;
use crate::error::Error;
use crate::execution::types::execution_operation::signature_verification_operation::SignatureVerificationOperation;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::authorization::StateTransitionAuthorization;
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
        authorization: &dyn StateTransitionAuthorization,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error>;
}

impl IdentityUpdateStateTransitionIdentityAndSignaturesValidationV2 for IdentityUpdateTransition {
    /// Like v1, except that the proofs of possession of the added keys are verified by the
    /// authorization step, over `signable_bytes`, the signable bytes of this transition, and
    /// with the keys this transition adds. Execution reads no proof: it charges the
    /// verification of each added key's proof, by its key type, as v1 does, and then asks for
    /// the verdict. A failure is refused unpaid, as in v1, and the revision is checked first.
    fn validate_identity_update_state_transition_signatures_v2(
        &self,
        signable_bytes: Vec<u8>,
        partial_identity: &PartialIdentity,
        authorization: &dyn StateTransitionAuthorization,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        let Some(revision) = partial_identity.revision else {
            return Err(Error::Execution(CorruptedCodeExecution(
                "revision should exist",
            )));
        };

        if revision.checked_add(1) != Some(self.revision()) {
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

        // The operations of verifying the proof of each added key, in order, as v1 charges
        // them for an update whose proofs verify
        for key in self.public_keys_to_add() {
            execution_context.add_operation(ValidationOperation::SignatureVerification(
                SignatureVerificationOperation::for_proof_of_possession(key.key_type()),
            ));
        }
        let validation_result = authorization.authorize_proofs_of_possession(
            self.public_keys_to_add(),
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
