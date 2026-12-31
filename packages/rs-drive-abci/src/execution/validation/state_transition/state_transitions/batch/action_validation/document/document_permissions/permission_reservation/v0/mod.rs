use crate::error::Error;
use crate::execution::types::check_tx_reservation::CheckTxReservation;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::validation::state_transition::state_transitions::batch::list_reads_bound;
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::permissions::{
    DocumentAction, DocumentTypePermissionsGetters,
};
use dpp::data_contract::document_type::property_constraints::{
    most_condition_list_reads, AggregateRead,
};
use dpp::fee::fee_result::FeeResult;
use dpp::fee::Credits;
use dpp::platform_value::Identifier;
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use drive::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentBaseTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::DocumentTransitionAction;
use drive::state_transition_action::batch::batched_transition::BatchedTransitionAction;
use drive::state_transition_action::StateTransitionAction;
use std::collections::BTreeSet;

/// Generation 0: for every document action on a type with permissions, one
/// `lookup_query_credits_reserved` for each leaf of each role a rule that may decide it names,
/// for each total a `when` of the rules granting each action the decision judges reads, once
/// for each such action, and for each other contract those leaves find their documents in, the
/// fetch of a stored contract of the most it can take, as Drive estimates it without state at
/// the epoch of the block check tx estimates in (`Drive::estimated_contract_fetch_cost`, see
/// [`super::permission_reservation`]): no other contract is read to price it. A total whose
/// filter matches the elements of an array reads one tree for each, which registration bounds
/// and one allowance covers. The rules
/// that may decide an action are those granting it, and for a replace also those granting a
/// price update, which decide whether the replace keeps the document's listing: the rules
/// granting the replace read their totals after it, those granting a price update before it,
/// so a total is reserved once for each of the two that reads it. Each is a bound: a block
/// reads a leaf and fetches a contract once for a decision, and stops at the first rule that
/// permits. For the `when` of each rule granting each of those actions it also reserves the
/// charge for the longest list each `contains` may look through (`most_condition_list_reads`).
/// The price update's rules are reserved whether or not the stored document is
/// listed, as every reservation is made from the contract and the transition alone.
#[inline(always)]
pub(super) fn permission_reservation_v0(
    action: &StateTransitionAction,
    drive: &Drive,
    block_info: &BlockInfo,
    platform_version: &PlatformVersion,
) -> Result<CheckTxReservation, Error> {
    let StateTransitionAction::BatchAction(batch) = action else {
        return Ok(CheckTxReservation::default());
    };
    let allowance = platform_version
        .fee_version
        .document_reference
        .lookup_query_credits_reserved;
    let mut reservation = CheckTxReservation::default();
    // The estimate is the same for every other contract, so it is made once, when one is named
    let mut contract_fetch: Option<Credits> = None;
    for transition in batch.transitions() {
        let BatchedTransitionAction::DocumentAction(document_action) = transition else {
            continue;
        };
        let actions: &[DocumentAction] = match document_action {
            DocumentTransitionAction::CreateAction(_) => &[DocumentAction::Create],
            DocumentTransitionAction::ReplaceAction(_) => {
                &[DocumentAction::Replace, DocumentAction::UpdatePrice]
            }
            DocumentTransitionAction::DeleteAction(_) => &[DocumentAction::Delete],
            DocumentTransitionAction::EraseAction(_) => &[DocumentAction::Erase],
            DocumentTransitionAction::TransferAction(_) => &[DocumentAction::Transfer],
            DocumentTransitionAction::UpdatePriceAction(_) => &[DocumentAction::UpdatePrice],
            DocumentTransitionAction::PurchaseAction(_) => &[DocumentAction::Purchase],
            // Registration refuses permissions on an indexOnly type
            DocumentTransitionAction::IndexOnlyDeleteAction(_) => continue,
        };
        let base = document_action.base();
        let contract = &base.data_contract_fetch_info_ref().contract;
        let Some(permissions) = contract
            .document_types()
            .get(base.document_type_name())
            .and_then(|document_type| document_type.permissions())
        else {
            continue;
        };
        // A role is resolved once across all passes of the decision; a total is read once by
        // each pass whose rules name it
        let mut roles: BTreeSet<&str> = BTreeSet::new();
        let mut reads = 0;
        // The list elements the `when` conditions may look through: a rule's is judged at most
        // once by each pass whose action it grants
        let mut elements = 0u64;
        for action in actions {
            let mut totals: BTreeSet<&AggregateRead> = BTreeSet::new();
            for (_, rule) in permissions.rules_granting(*action) {
                roles.extend(rule.roles());
                if let Some(when) = &rule.when {
                    totals.extend(when.aggregate_reads());
                    elements =
                        elements.saturating_add(most_condition_list_reads(when, platform_version)?);
                }
            }
            reads += totals.len();
        }
        reservation
            .bounds
            .extend(list_reads_bound(elements, platform_version));
        let mut other_contracts: BTreeSet<Identifier> = BTreeSet::new();
        for role in roles {
            let Some(target) = permissions.roles.get(role) else {
                continue;
            };
            for (_, leaf) in target.leaves_with_paths() {
                reads += 1;
                if let Some(contract_id) = leaf.contract_id() {
                    if contract_id != contract.id() {
                        other_contracts.insert(contract_id);
                    }
                }
            }
        }
        for _ in 0..reads {
            reservation
                .bounds
                .push(ValidationOperation::PrecalculatedOperation(
                    FeeResult::new_from_processing_fee(allowance),
                ));
        }
        for _ in other_contracts {
            let fetch_fee = match contract_fetch {
                Some(fee) => fee,
                None => {
                    let fee = drive
                        .estimated_contract_fetch_cost(&block_info.epoch, platform_version)?
                        .processing_fee;
                    contract_fetch = Some(fee);
                    fee
                }
            };
            reservation
                .bounds
                .push(ValidationOperation::PrecalculatedOperation(
                    FeeResult::new_from_processing_fee(fetch_fee),
                ));
        }
    }
    Ok(reservation)
}
