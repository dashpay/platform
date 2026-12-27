use crate::execution::validation::state_transition::batch::BatchMemberValidation;
use state_v1::TokenShieldedTransferTransitionActionStateValidationV1;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::batch::action_validation::token::token_shielded_transfer_transition_action::state_v0::TokenShieldedTransferTransitionActionStateValidationV0;
use crate::platform_types::platform::PlatformStateRef;
use dpp::block::block_info::BlockInfo;
use dpp::identifier::Identifier;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::batch::batched_transition::token_transition::token_shielded_transfer_transition_action::TokenShieldedTransferTransitionAction;

mod state_v0;
mod state_v1;

pub trait TokenShieldedTransferTransitionActionValidation {
    /// State validation with the witness source selected by the batch processor.
    #[allow(clippy::too_many_arguments)]
    fn validate_state<'a>(
        &self,
        platform: &PlatformStateRef,
        owner_id: Identifier,
        block_info: &BlockInfo,
        execution_context: &mut StateTransitionExecutionContext,
        validation: impl Into<BatchMemberValidation<'a>>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;
}

impl TokenShieldedTransferTransitionActionValidation for TokenShieldedTransferTransitionAction {
    fn validate_state<'a>(
        &self,
        platform: &PlatformStateRef,
        owner_id: Identifier,
        block_info: &BlockInfo,
        execution_context: &mut StateTransitionExecutionContext,
        validation: impl Into<BatchMemberValidation<'a>>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        let version = platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .batch_state_transition
            .token_shielded_transfer_transition_state_validation;
        match (version, validation.into()) {
            (0 | 1, BatchMemberValidation::LegacyForm(validation_mode)) => self.validate_state_v0(
                platform,
                owner_id,
                block_info,
                execution_context,
                validation_mode,
                transaction,
                platform_version,
            ),
            (1, BatchMemberValidation::ExecutionInput(member)) => self.validate_state_v1(
                platform,
                owner_id,
                block_info,
                execution_context,
                member,
                transaction,
                platform_version,
            ),
            (0, BatchMemberValidation::ExecutionInput(_)) => {
                Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                    "generation zero requires a witnessed token pool action",
                )))
            }
            (version, _) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "TokenShieldedTransferTransitionAction::validate_state".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }
}
