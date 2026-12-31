mod nonce;
#[cfg(test)]
mod tests;
mod transform_into_action;

use dpp::address_funds::PlatformAddress;
use dpp::block::block_info::BlockInfo;
use dpp::fee::Credits;
use dpp::prelude::AddressNonce;
use dpp::state_transition::shield_from_identity_transition::ShieldFromIdentityTransition;
use dpp::state_transition::StateTransition;
use dpp::validation::ConsensusValidationResult;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::StateTransitionAction;
use std::collections::BTreeMap;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::authorization::{
    ExecutionInput, StateTransitionAuthorization,
};
use crate::execution::validation::state_transition::shield_from_identity::transform_into_action::v0::ShieldFromIdentityStateTransitionTransformIntoActionValidationV0;
use crate::execution::validation::state_transition::shield_from_identity::transform_into_action::v1::transform_into_action_v1;
use crate::execution::validation::state_transition::transformer::StateTransitionActionTransformer;
use crate::execution::validation::state_transition::ValidationMode;
use crate::platform_types::check_tx_proof_verifier::CheckTxProofVerifier;
use crate::platform_types::platform::PlatformRef;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::rpc::core::CoreRPCLike;

/// Transform a legacy `ShieldFromIdentity` into its action. Block processing charges the
/// identity a penalty and bumps its nonce if the bundle fails in this transform. Split
/// execution checks the bundle before the transform and refuses failures without a fee.
///
/// `check_tx_proof_verifier` is the node-local CheckTx admission budget: CheckTx passes
/// `Some` so the expensive verification runs only after the cheap current-state checks
/// passed and only under a permit; proposal and block processing pass `None`.
pub(in crate::execution) trait StateTransitionShieldFromIdentityTransitionActionTransformer {
    /// Transform into an action for the shield from identity transition
    fn transform_into_action_for_shield_from_identity_transition<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        block_info: &BlockInfo,
        execution_context: &mut StateTransitionExecutionContext,
        check_tx_proof_verifier: Option<&CheckTxProofVerifier>,
        tx: TransactionArg,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error>;
}

/// A transition in the legacy form carries its witness and authorizes itself.
impl StateTransitionShieldFromIdentityTransitionActionTransformer for ShieldFromIdentityTransition {
    fn transform_into_action_for_shield_from_identity_transition<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        block_info: &BlockInfo,
        execution_context: &mut StateTransitionExecutionContext,
        check_tx_proof_verifier: Option<&CheckTxProofVerifier>,
        tx: TransactionArg,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        transform_shield_from_identity_into_action(
            ShieldFromIdentityToTransform::LegacyForm(self),
            platform,
            block_info,
            execution_context,
            check_tx_proof_verifier,
            tx,
        )
    }
}

/// The shield from identity to transform, as the caller holds it.
#[derive(Clone, Copy)]
pub(in crate::execution) enum ShieldFromIdentityToTransform<'a> {
    /// A transition in the legacy form, which carries the witness of its bundle and authorizes
    /// itself: what check tx admits and generation 0 of the processing executes
    LegacyForm(&'a ShieldFromIdentityTransition),
    /// Legacy inputs use `authorization` in the transform. For split inputs the caller must
    /// first authorize the bundle and refuse failures without a fee. The transform can
    /// charge the identity and bump its nonce as soon as it checks the nullifiers.
    ExecutionInput {
        execution_input: &'a ExecutionInput,
        authorization: &'a dyn StateTransitionAuthorization,
    },
}

/// Transforms the shield from identity `to_transform` into its action by the generation the
/// current protocol version selects.
pub(in crate::execution) fn transform_shield_from_identity_into_action<C: CoreRPCLike>(
    to_transform: ShieldFromIdentityToTransform,
    platform: &PlatformRef<C>,
    block_info: &BlockInfo,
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
            .shield_from_identity_state_transition
            .transform_into_action,
        to_transform,
    ) {
        (0, ShieldFromIdentityToTransform::LegacyForm(transition)) => transition
            .transform_into_action_v0(
                platform.drive,
                tx,
                block_info,
                execution_context,
                check_tx_proof_verifier,
                platform_version,
            ),
        (0, ShieldFromIdentityToTransform::ExecutionInput { .. }) => {
            Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                "generation 0 of the shield from identity transform verifies the bundle a transition carries, and an execution input carries no bundle witness",
            )))
        }
        // The legacy form is its own authorization, and execution reads it without its witness,
        // as generation 1 of the processing does
        (1, ShieldFromIdentityToTransform::LegacyForm(transition)) => {
            let state_transition = StateTransition::ShieldFromIdentity(transition.clone());
            transform_into_action_v1(
                &ExecutionInput::from_legacy_form(&state_transition, 0, platform_version)?,
                &state_transition,
                platform.drive,
                tx,
                block_info,
                execution_context,
                check_tx_proof_verifier,
                platform_version,
            )
        }
        (
            1,
            ShieldFromIdentityToTransform::ExecutionInput {
                execution_input,
                authorization,
            },
        ) => transform_into_action_v1(
            execution_input,
            authorization,
            platform.drive,
            tx,
            block_info,
            execution_context,
            check_tx_proof_verifier,
            platform_version,
        ),
        (version, _) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
            method: "shield from identity transition: transform_into_action".to_string(),
            known_versions: vec![0, 1],
            received: version,
        })),
    }
}

impl StateTransitionActionTransformer for ShieldFromIdentityTransition {
    /// Proposal and block processing entry point: no CheckTx proof budget applies.
    fn transform_into_action<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        block_info: &BlockInfo,
        _remaining_address_input_balances: &Option<
            BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        >,
        _validation_mode: ValidationMode,
        execution_context: &mut StateTransitionExecutionContext,
        tx: TransactionArg,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        self.transform_into_action_for_shield_from_identity_transition(
            platform,
            block_info,
            execution_context,
            None,
            tx,
        )
    }
}
