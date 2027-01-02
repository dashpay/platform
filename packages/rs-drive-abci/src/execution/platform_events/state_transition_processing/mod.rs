mod cleanup_recent_block_storage_address_balances;
mod decode_raw_state_transitions;
mod execute_event;
pub(in crate::execution) mod pair_decode_error;
pub(crate) mod process_batch;
mod process_raw_state_transitions;
mod process_validation_result;

#[cfg(test)]
pub(crate) use process_raw_state_transitions::test_fault_injection;
mod record_added_balance_outputs;
mod store_address_balances_to_recent_block_storage;
mod validate_fees_of_event;

pub(super) use execute_event::filter_storage_refunds;

use crate::error::Error;

/// Pairs an [`Error`] with the raw state transition (and its name) that produced it, so failures can
/// be logged with context and mapped to an `InternalError` execution result.
///
/// Shared by the `process_raw_state_transitions` outer loop and the `process_validation_result`
/// versioned helper it dispatches to (both are descendants of this module, so the private fields are
/// visible to them).
#[derive(Debug)]
pub(in crate::execution) struct StateTransitionAwareError<'t> {
    error: Error,
    raw_state_transition: &'t [u8],
    state_transition_name: Option<String>,
}
