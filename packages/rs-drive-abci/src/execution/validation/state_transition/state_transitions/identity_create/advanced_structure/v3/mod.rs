use crate::error::Error;
use crate::execution::types::execution_operation::signature_verification_operation::SignatureVerificationOperation;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::authorization::{
    StateTransitionAuthorization, TransitionForm,
};
use dpp::state_transition::identity_create_transition::accessors::IdentityCreateTransitionAccessorsV0;
use dpp::state_transition::identity_create_transition::IdentityCreateTransition;
use dpp::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Getters;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::validation::ConsensusValidationResult;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use drive::state_transition_action::identity::identity_create::IdentityCreateTransitionAction;
use drive::state_transition_action::system::partially_use_asset_lock_action::PartiallyUseAssetLockAction;
use drive::state_transition_action::StateTransitionAction;

pub(in crate::execution::validation::state_transition::state_transitions::identity_create) trait IdentityCreateStateTransitionAdvancedStructureValidationV3
{
    fn validate_advanced_structure_from_state_v3(
        &self,
        action: &IdentityCreateTransitionAction,
        signable_bytes: Vec<u8>,
        form: TransitionForm,
        authorization: &dyn StateTransitionAuthorization,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error>;
}

impl IdentityCreateStateTransitionAdvancedStructureValidationV3 for IdentityCreateTransition {
    /// Split proofs must authorize even a paid refusal. Legacy execution checks
    /// proofs only after key structure passes.
    fn validate_advanced_structure_from_state_v3(
        &self,
        action: &IdentityCreateTransitionAction,
        signable_bytes: Vec<u8>,
        form: TransitionForm,
        authorization: &dyn StateTransitionAuthorization,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        // Basic structure, which has no execution context, derived the identifier from the
        // asset lock's outpoint. Its double SHA-256 is charged here, where v1 derived it, so an
        // identity create costs what it did under v1.
        execution_context.add_operation(ValidationOperation::DoubleSha256(1));

        let validation_result =
            IdentityPublicKeyInCreation::validate_identity_public_keys_structure(
                self.public_keys(),
                true,
                platform_version,
            )
            .map_err(Error::Protocol)?;

        if form == TransitionForm::Split || validation_result.is_valid() {
            for key in self.public_keys() {
                // Split fees follow declared proof slots. Legacy charges every added key.
                if form == TransitionForm::Split && !key.key_type().is_unique_key_type() {
                    continue;
                }
                execution_context.add_operation(ValidationOperation::SignatureVerification(
                    SignatureVerificationOperation::for_proof_of_possession(key.key_type()),
                ));
            }
            let proofs = authorization.authorize_proofs_of_possession(
                self.public_keys(),
                &signable_bytes,
                platform_version,
            )?;

            if !proofs.is_valid() {
                return Ok(ConsensusValidationResult::new_with_errors(proofs.errors));
            }
        }

        if !validation_result.is_valid() {
            let penalty = platform_version
                .drive_abci
                .validation_and_processing
                .penalties
                .validation_of_added_keys_structure_failure;

            let used_credits = penalty
                .checked_add(execution_context.fee_cost(platform_version)?.processing_fee)
                .ok_or(ProtocolError::Overflow("processing fee overflow error"))?;

            let bump_action = StateTransitionAction::PartiallyUseAssetLockAction(
                PartiallyUseAssetLockAction::from_borrowed_identity_create_transition_action(
                    action,
                    used_credits,
                ),
            );

            return Ok(ConsensusValidationResult::new_with_data_and_errors(
                bump_action,
                validation_result.errors,
            ));
        }

        Ok(ConsensusValidationResult::new())
    }
}
