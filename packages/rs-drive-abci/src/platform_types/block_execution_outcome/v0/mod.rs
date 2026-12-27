use crate::abci::AbciError;
use crate::execution::types::block_execution_context::BlockExecutionContext;
use crate::platform_types::state_transitions_processing_result::StateTransitionsProcessingResult;
use dpp::validation::SimpleValidationResult;
use dpp::version::PlatformVersion;
use tenderdash_abci::proto::abci::ValidatorSetUpdate;
use tenderdash_abci::proto::types::ConsensusParams;

/// The outcome of the block execution, either by prepare proposal, or process proposal
#[derive(Clone)]
pub struct BlockExecutionOutcome {
    /// The app hash, also known as the commit hash, this is the root hash of grovedb
    /// after the block has been executed
    pub app_hash: [u8; 32],
    /// The results of the execution of each state transition
    pub state_transitions_result: StateTransitionsProcessingResult,
    /// The changes to the validator set
    // TODO We should use another DTO, only abci module should deal with Tenderdash proto structures
    pub validator_set_update: Option<ValidatorSetUpdate>,
    /// Current block platform version
    pub platform_version: &'static PlatformVersion,
    /// Block execution context
    pub block_execution_context: BlockExecutionContext,
    /// The block's consensus parameter update, when the block proposal generation computed
    /// it: `Some(update)` is what Tenderdash must be sent, and the handler must not compute
    /// it again. `None` means the generation leaves the computation to the handler.
    pub consensus_params_update: Option<Option<ConsensusParams>>,
}

/// The outcome of the finalization of the block
pub struct BlockFinalizationOutcome {
    /// The validation result of the finalization of the block.
    /// Errors here can happen if the block that we receive to be finalized isn't actually
    /// the one we expect, this could be a replay attack or some other kind of attack.
    pub validation_result: SimpleValidationResult<AbciError>,
    /// Whether a checkpoint should be created after the transaction is committed
    pub checkpoint_needed: bool,
    /// Whether the next block has withdrawal work waiting for it, so Tenderdash is asked to
    /// propose that block without waiting for transactions
    /// (`ResponseFinalizeBlock.propose_next_block_immediately`).
    pub propose_next_block_immediately: bool,
}

impl From<SimpleValidationResult<AbciError>> for BlockFinalizationOutcome {
    fn from(validation_result: SimpleValidationResult<AbciError>) -> Self {
        BlockFinalizationOutcome {
            validation_result,
            checkpoint_needed: false,
            propose_next_block_immediately: false,
        }
    }
}
