use dpp::block::block_info::BlockInfo;
use dpp::identifier::Identifier;
use dpp::validation::SimpleConsensusValidationResult;
use drive::state_transition_action::batch::batched_transition::token_transition::token_config_update_transition_action::TokenConfigUpdateTransitionAction;
use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;
use crate::error::Error;
use crate::error::execution::ExecutionError;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::batch::action_validation::token::token_config_update_transition_action::state_v0::TokenConfigUpdateTransitionActionStateValidationV0;
use crate::execution::validation::state_transition::batch::action_validation::token::token_config_update_transition_action::state_v1::TokenConfigUpdateTransitionActionStateValidationV1;
use crate::execution::validation::state_transition::batch::action_validation::token::token_config_update_transition_action::structure_v0::TokenConfigUpdateTransitionActionStructureValidationV0;
use crate::execution::validation::state_transition::batch::action_validation::token::token_config_update_transition_action::structure_v1::TokenConfigUpdateTransitionActionStructureValidationV1;
use crate::platform_types::platform::PlatformStateRef;

mod state_v0;
mod state_v1;
mod structure_v0;
mod structure_v1;

pub trait TokenConfigUpdateTransitionActionValidation {
    /// Checks of the update that need only the contract the action carries, run with the batch's
    /// advanced structure so that check_tx refuses a failing update too. Only the batch's advanced
    /// structure 2 (protocol version 15) calls it.
    fn validate_structure(
        &self,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;

    fn validate_state(
        &self,
        platform: &PlatformStateRef,
        owner_id: Identifier,
        block_info: &BlockInfo,
        execution_context: &mut StateTransitionExecutionContext,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;
}

impl TokenConfigUpdateTransitionActionValidation for TokenConfigUpdateTransitionAction {
    fn validate_structure(
        &self,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .batch_state_transition
            .token_config_update_transition_structure_validation
        {
            0 => self.validate_structure_v0(execution_context, platform_version),
            1 => self.validate_structure_v1(execution_context, platform_version),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "TokenConfigUpdateTransitionAction::validate_structure".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }

    fn validate_state(
        &self,
        platform: &PlatformStateRef,
        owner_id: Identifier,
        block_info: &BlockInfo,
        execution_context: &mut StateTransitionExecutionContext,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .batch_state_transition
            .token_config_update_transition_state_validation
        {
            0 => self.validate_state_v0(
                platform,
                owner_id,
                block_info,
                execution_context,
                transaction,
                platform_version,
            ),
            1 => self.validate_state_v1(
                platform,
                owner_id,
                block_info,
                execution_context,
                transaction,
                platform_version,
            ),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "TokenConfigUpdateTransitionAction::validate_state".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }
}
