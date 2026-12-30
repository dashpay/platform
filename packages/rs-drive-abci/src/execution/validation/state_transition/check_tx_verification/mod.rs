mod contract_reads;
mod split;
mod sponsored_refusal;
pub(crate) mod v0;
mod v1;
#[cfg(test)]
pub(in crate::execution) use contract_reads::cost_of_a_contract;
pub(in crate::execution) use contract_reads::{
    named_by_deletion, named_by_document_type, named_by_role, role_leaves,
};
pub(in crate::execution) use split::split_check_tx_event;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::execution_event::ExecutionEvent;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::platform_types::check_tx_proof_verifier::CheckTxProofVerifier;
use crate::platform_types::platform::PlatformRef;
use crate::rpc::core::CoreRPCLike;
use dpp::fee::archive_fee::ArchiveBytes;
use dpp::fee::Credits;
use dpp::prelude::ConsensusValidationResult;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;

use crate::execution::check_tx::CheckTxLevel;

/// What check tx builds for a transition it admits: the execution event fee validation judges,
/// and the bounds among what it reserved on top of the transition's estimate for work a block
/// bills where check tx validated no state (`CheckTxReservation`: a `chooseFirst` scan's budget
/// and its competitors' hashes, a `refersTo` lookup query's allowance). The event's execution
/// operations hold every reserved operation, so fee validation holds the payer to them all;
/// `reserved_bounds` holds the bounds again, so check tx can leave them out of the `gas_wanted`
/// it reports, which Tenderdash fills a block's gas with: a bound is what a block may bill, not
/// what it is expected to.
#[derive(Clone)]
pub(in crate::execution) struct CheckTxExecutionEvent<'a> {
    /// The execution event, the reserved operations among its execution operations.
    pub(in crate::execution) event: ExecutionEvent<'a>,
    /// The bounds reserved on top of the transition's estimate.
    pub(in crate::execution) reserved_bounds: Vec<ValidationOperation>,
    /// Set for a batch a gas sponsor is asked to pay whose state was not validated: a bound on
    /// the reads a block may bill that no reservation covers. The signer has to cover it with
    /// the estimate for the state to be left to the block, see
    /// `validate_state_unless_signer_covers_a_refusal`.
    pub(in crate::execution) unreserved_reads: Option<Credits>,
    /// The same bound for any batch whose state was not validated, whoever pays for it, or zero.
    pub(in crate::execution) state_reads: Credits,
}

/// === CHECK TX: NEW ====
/// Full validation for identity create and identity top up
/// Otherwise only validate:
/// * identity has enough balance for fee
/// * identity signature on tx is valid
/// * ST structure is valid
/// * the state, for a transition a block refuses without a fee
///   (`validates_full_state_on_check_tx`)
///
/// === CHECK TX: RECHECK ===
/// For identity create and identity top up, make sure asset lock has not been used up
/// For other state transitions verify that the user still has enough balance, and validate
/// again the state the first check validated
///
pub(in crate::execution) fn state_transition_to_execution_event_for_check_tx<'a, C: CoreRPCLike>(
    platform: &'a PlatformRef<C>,
    state_transition: &StateTransition,
    archive_bytes: ArchiveBytes,
    check_tx_level: CheckTxLevel,
    proof_verifier: &CheckTxProofVerifier,
    platform_version: &PlatformVersion,
) -> Result<ConsensusValidationResult<Option<CheckTxExecutionEvent<'a>>>, Error> {
    match platform_version
        .drive_abci
        .validation_and_processing
        .state_transition_to_execution_event_for_check_tx
    {
        0 => v0::state_transition_to_execution_event_for_check_tx_v0(
            platform,
            state_transition,
            archive_bytes,
            check_tx_level,
            proof_verifier,
            platform_version,
        ),
        1 => v1::state_transition_to_execution_event_for_check_tx_v1(
            platform,
            state_transition,
            archive_bytes,
            check_tx_level,
            proof_verifier,
            platform_version,
        ),
        version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
            method: "state_transition_to_execution_event_for_check_tx".to_string(),
            known_versions: vec![0, 1],
            received: version,
        })),
    }
}
