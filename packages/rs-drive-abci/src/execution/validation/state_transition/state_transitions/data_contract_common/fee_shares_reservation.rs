use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::check_tx_reservation::CheckTxReservation;
use crate::execution::types::execution_operation::{RetrieveIdentityInfo, ValidationOperation};
use dpp::block::epoch::Epoch;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::config::fee_shares::accessors::v0::ContractFeeSharesV0Getters;
use dpp::data_contract::config::v3::DataContractConfigGettersV3;
use dpp::data_contract::DataContract;
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use drive::state_transition_action::StateTransitionAction;

/// What check tx reserves, on top of the estimated fee of a contract create or update whose
/// state it does not validate, for the fee shares the contract declares: the reads a block
/// bills to judge the declaration.
///
/// * A create looks up every identity it allocates shares to, its owner left out, whenever it
///   is accepted.
/// * An update fetches the stored contract, and looks the identities up only where that one
///   declares no fee shares. Both are bounds: check tx does not know which update it is, and
///   the fetch is estimated for a contract of the largest size.
///
/// Every other action, and a contract declaring no fee shares, reserves nothing. It follows the
/// generation of the state validation that makes the reads: one before fee shares reserves
/// nothing, and one this does not know is an error rather than a reservation of other reads.
///
/// # Parameters
/// * `epoch`: The epoch whose fee schedule prices the fetch.
/// * `platform_version`: Selects the generations of the state validations and the estimate of the
///   fetch.
pub(in crate::execution::validation::state_transition) fn fee_shares_reservation(
    action: &StateTransitionAction,
    drive: &Drive,
    epoch: &Epoch,
    platform_version: &PlatformVersion,
) -> Result<CheckTxReservation, Error> {
    let mut reserved = CheckTxReservation::default();
    let state_transitions = &platform_version
        .drive_abci
        .validation_and_processing
        .state_transitions;
    match action {
        StateTransitionAction::DataContractCreateAction(create) => {
            match state_transitions.contract_create_state_transition.state {
                0..=2 => return Ok(reserved),
                3 => {}
                version => {
                    return Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                        method: "fee_shares_reservation (contract create state)".to_string(),
                        known_versions: vec![0, 1, 2, 3],
                        received: version,
                    }))
                }
            }
            reserved.billed = identity_lookups(create.data_contract_ref()).unwrap_or_default();
        }
        StateTransitionAction::DataContractUpdateAction(update) => {
            match state_transitions.contract_update_state_transition.state {
                0..=1 => return Ok(reserved),
                2 => {}
                version => {
                    return Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                        method: "fee_shares_reservation (contract update state)".to_string(),
                        known_versions: vec![0, 1, 2],
                        received: version,
                    }))
                }
            }
            if let Some(lookups) = identity_lookups(update.data_contract_ref()) {
                reserved.bounds = lookups;
                reserved
                    .bounds
                    .push(ValidationOperation::PrecalculatedOperation(
                        drive
                            .estimated_contract_fetch_cost_for_check_tx(epoch, platform_version)?,
                    ));
            }
        }
        _ => {}
    }
    Ok(reserved)
}

/// The lookup of each identity `contract` allocates fee shares to, its owner left out, as
/// `validate_identity_exists` bills it. `None` when it declares no fee shares.
fn identity_lookups(contract: &DataContract) -> Option<Vec<ValidationOperation>> {
    let owner_id = contract.owner_id();
    contract.config().fee_shares().map(|fee_shares| {
        fee_shares
            .allocations()
            .iter()
            .filter(|allocation| allocation.identity != owner_id)
            .map(|_| ValidationOperation::RetrieveIdentity(RetrieveIdentityInfo::only_revision()))
            .collect()
    })
}
