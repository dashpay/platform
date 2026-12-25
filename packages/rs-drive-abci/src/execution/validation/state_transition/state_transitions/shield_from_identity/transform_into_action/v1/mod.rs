use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::authorization::{
    ExecutionInput, StateTransitionAuthorization, TransitionForm,
};
use crate::execution::validation::state_transition::state_transitions::shielded_common::{
    read_pool_total_balance, validate_nullifiers,
};
use crate::platform_types::check_tx_proof_verifier::CheckTxProofVerifier;
use dpp::block::block_info::BlockInfo;
use dpp::fee::fee_result::FeeResult;
use dpp::prelude::ConsensusValidationResult;
use dpp::shielded::compute_shielded_verification_fee;
use dpp::state_transition::shield_from_identity_transition::ShieldFromIdentityTransition;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::shielded::shield_from_identity::ShieldFromIdentityTransitionAction;
use drive::state_transition_action::system::bump_identity_nonce_action::BumpIdentityNonceAction;
use drive::state_transition_action::StateTransitionAction;

/// Both forms meter the pool and nullifier reads and bump the nonce on a repeated
/// nullifier. Only split inputs have already authorized the bundle at that point,
/// so their paid refusal also charges for verification. On success the shield action
/// carries that fee instead. Legacy inputs verify after the nullifier checks and
/// charge a penalty if the bundle fails under a valid identity signature.
#[allow(clippy::too_many_arguments)]
pub(in crate::execution::validation::state_transition::state_transitions::shield_from_identity) fn transform_into_action_v1(
    execution_input: &ExecutionInput,
    authorization: &dyn StateTransitionAuthorization,
    drive: &Drive,
    transaction: TransactionArg,
    block_info: &BlockInfo,
    execution_context: &mut StateTransitionExecutionContext,
    check_tx_proof_verifier: Option<&CheckTxProofVerifier>,
    platform_version: &PlatformVersion,
) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
    let StateTransition::ShieldFromIdentity(transition) = execution_input.state_transition() else {
        return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
            "only a shield from identity is transformed by its transform",
        )));
    };
    let ShieldFromIdentityTransition::V0(v0) = transition;

    let mut drive_operations = vec![];
    let current_total_balance =
        read_pool_total_balance(drive, transaction, &mut drive_operations, platform_version)?;

    // Validate nullifiers: intra-bundle duplicates + already recorded in state.
    let nullifiers: Vec<[u8; 32]> = v0.actions.iter().map(|action| action.nullifier).collect();
    let nullifier_refusal = validate_nullifiers(
        drive,
        &nullifiers,
        transaction,
        &mut drive_operations,
        platform_version,
    )?;

    let state_read_fee = drive.calculate_fee(
        None,
        Some(drive_operations),
        &block_info.epoch,
        platform_version,
    )?;
    execution_context.add_operation(ValidationOperation::PrecalculatedOperation(state_read_fee));

    if let Some(refusal) = nullifier_refusal {
        match execution_input.form() {
            TransitionForm::Legacy => {}
            TransitionForm::Split => {
                // A nonce bump carries no fixed shield fee. Meter the authorized
                // bundle here from its action count, including on pruned replay.
                let verification_fee =
                    compute_shielded_verification_fee(v0.actions.len(), platform_version)?;
                execution_context.add_operation(ValidationOperation::PrecalculatedOperation(
                    FeeResult {
                        processing_fee: verification_fee,
                        ..Default::default()
                    },
                ));
            }
        }
        let bump_action = StateTransitionAction::BumpIdentityNonceAction(
            BumpIdentityNonceAction::from_borrowed_shield_from_identity_transition(transition),
        );
        return Ok(ConsensusValidationResult::new_with_data_and_errors(
            bump_action,
            refusal.errors,
        ));
    }

    // CheckTx builds and meters the successful action so its fee gate runs before the bundle is
    // verified; its caller then has the bundle verified under the nonce-aware local limiter.
    if check_tx_proof_verifier.is_some() {
        return Ok(ShieldFromIdentityTransitionAction::try_from_transition(
            transition,
            current_total_balance,
        )
        .map(|action| action.into()));
    }

    let failure = match execution_input.form() {
        TransitionForm::Legacy => {
            let result = authorization
                .authorize_shielded_bundles(execution_input.state_transition(), platform_version)?;
            (!result.is_valid()).then_some(result.errors)
        }
        // The processor authorized the split bundle before the paid nullifier check.
        TransitionForm::Split => None,
    };
    if let Some(errors) = failure {
        // Paid penalty: the same versioned amount a shield from asset lock burns from its asset
        // lock, charged as a processing operation of the identity-paid failure
        let penalty = platform_version
            .drive_abci
            .validation_and_processing
            .penalties
            .shielded_proof_verification_failure;
        execution_context.add_operation(ValidationOperation::PrecalculatedOperation(FeeResult {
            processing_fee: penalty,
            ..Default::default()
        }));

        let bump_action = StateTransitionAction::BumpIdentityNonceAction(
            BumpIdentityNonceAction::from_borrowed_shield_from_identity_transition(transition),
        );

        return Ok(ConsensusValidationResult::new_with_data_and_errors(
            bump_action,
            errors,
        ));
    }

    let result =
        ShieldFromIdentityTransitionAction::try_from_transition(transition, current_total_balance);

    Ok(result.map(|action| action.into()))
}
