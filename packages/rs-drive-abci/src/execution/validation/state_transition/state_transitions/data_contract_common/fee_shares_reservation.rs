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
/// Every other action, and a contract declaring no fee shares, reserves nothing.
///
/// # Parameters
/// * `epoch`: The epoch whose fee schedule prices the fetch.
/// * `platform_version`: Selects the estimate of the fetch.
pub(in crate::execution::validation::state_transition) fn fee_shares_reservation(
    action: &StateTransitionAction,
    drive: &Drive,
    epoch: &Epoch,
    platform_version: &PlatformVersion,
) -> Result<CheckTxReservation, Error> {
    let mut reserved = CheckTxReservation::default();
    match action {
        StateTransitionAction::DataContractCreateAction(create) => {
            reserved.billed = identity_lookups(create.data_contract_ref()).unwrap_or_default();
        }
        StateTransitionAction::DataContractUpdateAction(update) => {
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
