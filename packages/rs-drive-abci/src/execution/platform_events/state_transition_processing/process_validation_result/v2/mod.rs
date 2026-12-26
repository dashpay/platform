use super::super::StateTransitionAwareError;
use crate::execution::types::execution_event::ExecutionEvent;
use crate::platform_types::platform::{Platform, PlatformRef};
use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::fee::Credits;
use dpp::validation::ConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::grovedb::Transaction;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// Protocol version 17: generation 1, and a valid invocation of a contract runs.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn process_validation_result_v2<'a>(
        &self,
        platform: &PlatformRef<C>,
        raw_state_transition: &'a [u8],
        state_transition_name: &str,
        validation_result: ConsensusValidationResult<ExecutionEvent>,
        block_info: &BlockInfo,
        transaction: &Transaction,
        block_credit_mints: &mut Credits,
        platform_version: &PlatformVersion,
    ) -> Result<StateTransitionExecutionResult, StateTransitionAwareError<'a>> {
        match validation_result {
            ConsensusValidationResult {
                errors,
                data: Some(ExecutionEvent::ContractInvocation(event)),
            } if errors.is_empty() => self
                .execute_contract_invocation(
                    platform,
                    *event,
                    block_info,
                    transaction,
                    platform_version,
                )
                .map_err(|error| StateTransitionAwareError {
                    error,
                    raw_state_transition,
                    state_transition_name: Some(state_transition_name.to_string()),
                }),
            validation_result => self.process_validation_result_v1(
                raw_state_transition,
                state_transition_name,
                validation_result,
                block_info,
                transaction,
                block_credit_mints,
                platform_version,
            ),
        }
    }
}
