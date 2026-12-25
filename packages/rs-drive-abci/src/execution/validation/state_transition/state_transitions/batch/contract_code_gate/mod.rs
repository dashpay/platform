mod reservation;
mod v0;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::platform_types::platform::PlatformStateRef;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::ConsensusError;
use dpp::prelude::ConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::StateTransitionAction;

pub(in crate::execution) use reservation::predicate_reservation;

/// What becomes of a write that a predicate guards.
pub(in crate::execution::validation::state_transition) enum GuardedWrites {
    /// The predicate is asked, in the transaction of a block.
    AskTheContract,
    /// It is refused with this error, and no code runs: check tx.
    Refuse(Box<ConsensusError>),
}

/// Holds the document writes of a batch that every native rule let through against the code of
/// their contracts: whether it is stopped, and what it says to a write it guards. A refused item
/// becomes the use of its nonce, as one a native rule refuses does.
///
/// Before protocol version 17 no contract has code, and `validated` comes back as it is.
pub(in crate::execution::validation::state_transition) fn contract_code_gate(
    validated: ConsensusValidationResult<StateTransitionAction>,
    guarded_writes: GuardedWrites,
    platform: &PlatformStateRef,
    block_info: &BlockInfo,
    execution_context: &mut StateTransitionExecutionContext,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
    match platform_version
        .drive_abci
        .validation_and_processing
        .state_transitions
        .batch_state_transition
        .contract_code_gate
    {
        None => Ok(validated),
        Some(0) => v0::contract_code_gate_v0(
            validated,
            guarded_writes,
            platform,
            block_info,
            execution_context,
            transaction,
            platform_version,
        ),
        Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
            method: "contract_code_gate".to_string(),
            known_versions: vec![0],
            received: version,
        })),
    }
}
