mod v0;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::check_tx_reservation::CheckTxReservation;
use dpp::block::block_info::BlockInfo;
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use drive::state_transition_action::StateTransitionAction;

/// What check tx reserves, on top of the estimated fee of `action`, for the permission decisions
/// a block makes on its document actions when check tx does not validate their state. A block
/// bills each decision the role leaves it reads for the actor and the totals a rule's `when`
/// reads, which only state tells, so neither is in the estimate: the reservation holds the payer
/// to them as bounds.
///
/// # Parameters
/// * `action`: The transformed state transition whose document actions are reserved for.
/// * `drive`: Estimates, without reading state, the fetch of each other contract a role leaf
///   reads.
/// * `block_info`: The block check tx estimates in.
/// * `platform_version`: Selects the method version and prices the reservation.
///
/// # Returns
/// * `Ok(CheckTxReservation)`: the bounds reserving the decisions, none before protocol version
///   16, where no document type declares permissions, and none for an action on a type that
///   declares none.
/// * `Err(Error)` when the method version is unknown, or Drive cannot estimate a contract
///   fetch.
pub(in crate::execution::validation::state_transition) fn permission_reservation(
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
        .permission_reservation
    {
        None => Ok(CheckTxReservation::default()),
        Some(0) => v0::permission_reservation_v0(action, drive, block_info, platform_version),
        Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
            method: "permission_reservation".to_string(),
            known_versions: vec![0],
            received: version,
        })),
    }
}
