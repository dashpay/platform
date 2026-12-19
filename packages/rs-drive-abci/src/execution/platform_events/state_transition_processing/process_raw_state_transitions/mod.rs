mod v0;
mod v1;

#[cfg(test)]
pub(crate) use v0::test_fault_injection;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::batch_phase::BatchPhase;
use crate::metrics::HistogramTiming;
use crate::platform_types::block_proposal::BlockTransactions;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::platform_types::state_transitions_processing_result::StateTransitionsProcessingResult;
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::version::PlatformVersion;
use drive::grovedb::Transaction;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// Processes the given raw state transitions based on the `block_info` and `transaction`.
    ///
    /// # Arguments
    ///
    /// * `raw_state_transitions` - A reference to a vector of raw state transitions.
    /// * `block_platform_state` - A `PlatformState` reference containing the current platform state.
    /// * `block_info` - Information about the current block being processed.
    /// * `transaction` - The transaction associated with the raw state transitions.
    /// * `platform_version` - A `PlatformVersion` reference that dictates which version of
    ///   the method to call.
    ///
    /// # Returns
    ///
    /// * `Result<(FeeResult, Vec<ExecTxResult>), Error>` - If the processing is successful, it returns
    ///   a tuple consisting of a `FeeResult` and a vector of `ExecTxResult`. If the processing fails,
    ///   it returns an `Error`.
    ///
    /// # Errors
    ///
    /// This function may return an `Error` variant if there is a problem with deserializing the raw
    /// state transitions, processing state transitions, or executing events.
    #[allow(clippy::too_many_arguments)]
    pub fn process_raw_state_transitions<'a>(
        &self,
        raw_state_transitions: impl Into<BlockTransactions<'a>>,
        block_platform_state: &PlatformState,
        block_info: &BlockInfo,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
        proposing_state_transitions: bool,
        timer: Option<&HistogramTiming>,
    ) -> Result<StateTransitionsProcessingResult, Error> {
        let raw_state_transitions = raw_state_transitions.into();
        match platform_version
            .drive_abci
            .methods
            .state_transition_processing
            .process_raw_state_transitions
        {
            0 => self.process_raw_state_transitions_v0(
                raw_state_transitions.txs,
                block_platform_state,
                block_info,
                transaction,
                BatchPhase::from_block(raw_state_transitions, proposing_state_transitions),
                timer,
                platform_version,
            ),
            1 => self.process_raw_state_transitions_v1(
                raw_state_transitions,
                block_platform_state,
                block_info,
                proposing_state_transitions,
                timer,
                transaction,
                platform_version,
            ),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "process_raw_state_transitions".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }
}
