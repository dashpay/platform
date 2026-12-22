mod v0;

use dpp::block::block_info::BlockInfo;
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use drive::state_transition_action::StateTransitionAction;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::check_tx_reservation::CheckTxReservation;

/// Reserves work a block may bill for the document references of a create or replace
/// when check tx skips state validation. The reservation covers by-id and `findBy` reads
/// from the submitted values and the other contracts they name, plus computed keys and deletes of
/// consumed documents on creates. A query's cost depends on state, so check tx uses the configured query allowance
/// (`FeeDocumentReferenceVersion::lookup_query_credits_reserved`).
///
/// # Parameters
/// * `action` is the transformed state transition.
/// * `drive` estimates deletes of consumed documents.
/// * `block_info` supplies the epoch check tx estimates in.
/// * `platform_version` selects the method version and prices the reservation.
///
/// # Returns
/// * `Ok(CheckTxReservation)` with the billed operations and bounds.
/// * `Err(Error)` when the method version is unknown or an estimate fails.
pub(in crate::execution::validation::state_transition) fn reference_lookup_reservation(
    action: &StateTransitionAction,
    drive: &Drive,
    block_info: &BlockInfo,
    platform_version: &PlatformVersion,
) -> Result<CheckTxReservation, Error> {
    match platform_version
        .drive_abci
        .validation_and_processing
        .state_transitions
        .batch_state_transition
        .reference_lookup_reservation
    {
        0 => v0::reference_lookup_reservation_v0(action, drive, block_info, platform_version),
        version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
            method: "reference_lookup_reservation".to_string(),
            known_versions: vec![0],
            received: version,
        })),
    }
}
