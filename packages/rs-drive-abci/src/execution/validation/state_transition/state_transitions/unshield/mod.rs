use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
mod transform_into_action;

#[cfg(test)]
mod tests;

use dpp::state_transition::unshield_transition::UnshieldTransition;
use dpp::validation::ConsensusValidationResult;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::StateTransitionAction;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::validation::state_transition::unshield::transform_into_action::v0::UnshieldStateTransitionTransformIntoActionValidationV0;
use crate::execution::validation::state_transition::unshield::transform_into_action::v1::UnshieldStateTransitionTransformIntoActionValidationV1;
use crate::platform_types::platform::PlatformRef;
use crate::rpc::core::CoreRPCLike;

use crate::platform_types::platform_state::PlatformStateV0Methods;

/// A trait to transform into an action for unshield transition
pub trait StateTransitionUnshieldTransitionActionTransformer {
    /// Transform into an action for unshield transition
    fn transform_into_action_for_unshield_transition<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        execution_context: &StateTransitionExecutionContext,
        tx: TransactionArg,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error>;
}

impl StateTransitionUnshieldTransitionActionTransformer for UnshieldTransition {
    fn transform_into_action_for_unshield_transition<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        execution_context: &StateTransitionExecutionContext,
        tx: TransactionArg,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        let platform_version = platform.state.current_platform_version()?;

        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .unshield_state_transition
            .transform_into_action
        {
            0 => self.transform_into_action_v0(platform.drive, tx, platform_version),
            1 => self.transform_into_action_v1(
                platform.drive,
                execution_context.archive_fee(platform_version)?,
                tx,
                platform_version,
            ),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "unshield transition: transform_into_action".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }
}
