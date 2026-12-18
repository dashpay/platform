mod transform_into_action;

#[cfg(test)]
mod tests;

use dpp::block::block_info::BlockInfo;
use dpp::state_transition::shield_from_asset_lock_transition::ShieldFromAssetLockTransition;
use dpp::state_transition::StateTransition;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::authorization::{
    ExecutionInput, StateTransitionAuthorization,
};
use crate::execution::validation::state_transition::shield_from_asset_lock::transform_into_action::v0::ShieldFromAssetLockStateTransitionTransformIntoActionValidationV0;
use crate::execution::validation::state_transition::shield_from_asset_lock::transform_into_action::v1::ShieldFromAssetLockStateTransitionTransformIntoActionValidationV1;
use crate::execution::validation::state_transition::shield_from_asset_lock::transform_into_action::v3::ShieldFromAssetLockStateTransitionTransformIntoActionValidationV3;
use crate::execution::validation::state_transition::shield_from_asset_lock::transform_into_action::v2::transform_into_action_v2;
use crate::execution::validation::state_transition::ValidationMode;
use crate::platform_types::platform::PlatformRef;
use crate::platform_types::check_tx_proof_verifier::CheckTxProofVerifier;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::rpc::core::CoreRPCLike;
use dpp::validation::ConsensusValidationResult;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::StateTransitionAction;

/// A trait to transform into an action for shield from asset lock transition
pub(in crate::execution) trait StateTransitionShieldFromAssetLockTransitionActionTransformer {
    /// Transform into an action for shield from asset lock transition
    #[allow(clippy::too_many_arguments)]
    fn transform_into_action_for_shield_from_asset_lock_transition<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        signable_bytes: Vec<u8>,
        validation_mode: ValidationMode,
        block_info: &BlockInfo,
        execution_context: &mut StateTransitionExecutionContext,
        check_tx_proof_verifier: Option<&CheckTxProofVerifier>,
        tx: TransactionArg,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error>;
}

/// A transition in the legacy form carries its witness and authorizes itself.
impl StateTransitionShieldFromAssetLockTransitionActionTransformer
    for ShieldFromAssetLockTransition
{
    #[allow(clippy::too_many_arguments)]
    fn transform_into_action_for_shield_from_asset_lock_transition<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        signable_bytes: Vec<u8>,
        validation_mode: ValidationMode,
        _block_info: &BlockInfo,
        execution_context: &mut StateTransitionExecutionContext,
        check_tx_proof_verifier: Option<&CheckTxProofVerifier>,
        tx: TransactionArg,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        transform_shield_from_asset_lock_into_action(
            ShieldFromAssetLockToTransform::LegacyForm {
                transition: self,
                signable_bytes,
            },
            platform,
            validation_mode,
            execution_context,
            check_tx_proof_verifier,
            tx,
        )
    }
}

/// The shield from asset lock to transform, as the caller holds it.
pub(in crate::execution) enum ShieldFromAssetLockToTransform<'a> {
    /// A transition in the legacy form and its signable bytes: it carries its asset lock
    /// signature and the witness of its bundle and authorizes itself. What check tx admits and
    /// generation 0 of the processing executes
    LegacyForm {
        transition: &'a ShieldFromAssetLockTransition,
        signable_bytes: Vec<u8>,
    },
    /// The execution input of a shield from asset lock, whose asset lock signature and bundle
    /// `authorization` verifies
    ExecutionInput {
        execution_input: &'a ExecutionInput,
        authorization: &'a dyn StateTransitionAuthorization,
    },
}

/// Transforms the shield from asset lock `to_transform` into its action by the generation the
/// current protocol version selects.
pub(in crate::execution) fn transform_shield_from_asset_lock_into_action<C: CoreRPCLike>(
    to_transform: ShieldFromAssetLockToTransform,
    platform: &PlatformRef<C>,
    validation_mode: ValidationMode,
    execution_context: &mut StateTransitionExecutionContext,
    check_tx_proof_verifier: Option<&CheckTxProofVerifier>,
    tx: TransactionArg,
) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
    let platform_version = platform.state.current_platform_version()?;

    match (
        platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .shield_from_asset_lock_state_transition
            .transform_into_action,
        to_transform,
    ) {
        (
            0,
            ShieldFromAssetLockToTransform::LegacyForm {
                transition,
                signable_bytes,
            },
        ) => transition.transform_into_action_v0(
            platform,
            signable_bytes,
            validation_mode,
            execution_context,
            check_tx_proof_verifier,
            tx,
        ),
        (
            1,
            ShieldFromAssetLockToTransform::LegacyForm {
                transition,
                signable_bytes,
            },
        ) => transition.transform_into_action_v1(
            platform,
            signable_bytes,
            validation_mode,
            execution_context,
            check_tx_proof_verifier,
            tx,
        ),
        (
            3,
            ShieldFromAssetLockToTransform::LegacyForm {
                transition,
                signable_bytes,
            },
        ) => transition.transform_into_action_v3(
            platform,
            signable_bytes,
            validation_mode,
            execution_context,
            check_tx_proof_verifier,
            tx,
        ),
        (0 | 1 | 3, ShieldFromAssetLockToTransform::ExecutionInput { .. }) => {
            Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                "generations 0, 1 and 3 of the shield from asset lock transform verify the witness a transition carries, and an execution input carries none",
            )))
        }
        // The legacy form is its own authorization, and execution reads it without its witness,
        // as generation 1 of the processing does
        (2, ShieldFromAssetLockToTransform::LegacyForm { transition, .. }) => {
            let state_transition = StateTransition::ShieldFromAssetLock(transition.clone());
            transform_into_action_v2(
                &ExecutionInput::from_legacy_form(&state_transition, 0, platform_version)?,
                &state_transition,
                platform,
                validation_mode,
                execution_context,
                check_tx_proof_verifier,
                tx,
            )
        }
        (
            2,
            ShieldFromAssetLockToTransform::ExecutionInput {
                execution_input,
                authorization,
            },
        ) => transform_into_action_v2(
            execution_input,
            authorization,
            platform,
            validation_mode,
            execution_context,
            check_tx_proof_verifier,
            tx,
        ),
        (version, _) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
            method: "shield from asset lock transition: transform_into_action".to_string(),
            known_versions: vec![0, 1, 2, 3],
            received: version,
        })),
    }
}
