/// Processor traits.
pub mod traits;
pub(crate) mod v0;
pub(crate) mod v1;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::contract_work::ContractWork;
use crate::execution::types::execution_event::ExecutionEvent;
use crate::platform_types::platform::PlatformRef;
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::fee::archive_fee::ArchiveBytes;
use dpp::prelude::ConsensusValidationResult;
use dpp::state_transition::StateTransition;

use crate::platform_types::platform_state::PlatformStateV0Methods;
use drive::grovedb::TransactionArg;
pub(crate) use traits::*;

/// There are multiple stages in a state transition processing:
///     Basic Structure
///     Signature
///     Balance
///     Advanced Structure
///     State
///
/// The structure validation verifies that the form of the state transition is good, for example
/// that a contract is well formed, or that a document is valid against the contract.
///
/// Signature validation verifies signatures of a state transition, it will also verify
/// signatures of keys for identity create and identity update. At this stage we will get back
/// a partial identity.
///
/// Validate state verifies that there are no state based conflicts, for example that a document
/// with a unique index isn't already taken.
///
/// `contract_work` counts what the block has contracts do.
pub(in crate::execution) fn process_state_transition<'a, C: CoreRPCLike>(
    platform: &'a PlatformRef<C>,
    block_info: &BlockInfo,
    state_transition: StateTransition,
    archive_bytes: ArchiveBytes,
    contract_work: &ContractWork,
    transaction: TransactionArg,
) -> Result<ConsensusValidationResult<ExecutionEvent<'a>>, Error> {
    let platform_version = platform.state.current_platform_version()?;
    match platform_version
        .drive_abci
        .validation_and_processing
        .process_state_transition
    {
        0 => v0::process_state_transition_v0(
            platform,
            block_info,
            state_transition,
            archive_bytes,
            contract_work,
            transaction,
            platform_version,
        ),
        1 => v1::process_state_transition_v1(
            platform,
            block_info,
            state_transition,
            archive_bytes,
            contract_work,
            transaction,
            platform_version,
        ),
        version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
            method: "process_state_transition".to_string(),
            known_versions: vec![0, 1],
            received: version,
        })),
    }
}
