use crate::execution::types::check_tx_reservation::CheckTxReservation;
use crate::execution::types::execution_operation::ValidationOperation;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::permissions::{
    DocumentAction, DocumentTypePermissionsGetters,
};
use dpp::data_contract::document_type::property_constraints::AggregateRead;
use dpp::fee::fee_result::FeeResult;
use dpp::platform_value::Identifier;
use dpp::version::PlatformVersion;
use drive::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentBaseTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::DocumentTransitionAction;
use drive::state_transition_action::batch::batched_transition::BatchedTransitionAction;
use drive::state_transition_action::StateTransitionAction;
use std::collections::BTreeSet;

/// Generation 0: for every document action on a type with permissions, one
/// `lookup_query_credits_reserved` for each leaf of each role a rule that may decide it names,
/// for each other contract those leaves find their documents in, and for each total a `when`
/// of such a rule reads, twice for a replace, whose decision may read a total both before and
/// after it (see [`super::permission_reservation`]). The rules that may decide an action are
/// those granting it, and for a replace also those granting a price update, which decide
/// whether the replace keeps the document's listing. Each is a bound: a block reads a leaf
/// once for a decision, and stops at the first rule that permits.
#[inline(always)]
pub(super) fn permission_reservation_v0(
    action: &StateTransitionAction,
    platform_version: &PlatformVersion,
) -> CheckTxReservation {
    let StateTransitionAction::BatchAction(batch) = action else {
        return CheckTxReservation::default();
    };
    let allowance = platform_version
        .fee_version
        .document_reference
        .lookup_query_credits_reserved;
    let mut reservation = CheckTxReservation::default();
    for transition in batch.transitions() {
        let BatchedTransitionAction::DocumentAction(document_action) = transition else {
            continue;
        };
        let (actions, moments): (&[DocumentAction], usize) = match document_action {
            DocumentTransitionAction::CreateAction(_) => (&[DocumentAction::Create], 1),
            DocumentTransitionAction::ReplaceAction(_) => {
                (&[DocumentAction::Replace, DocumentAction::UpdatePrice], 2)
            }
            DocumentTransitionAction::DeleteAction(_) => (&[DocumentAction::Delete], 1),
            DocumentTransitionAction::EraseAction(_) => (&[DocumentAction::Erase], 1),
            DocumentTransitionAction::TransferAction(_) => (&[DocumentAction::Transfer], 1),
            DocumentTransitionAction::UpdatePriceAction(_) => (&[DocumentAction::UpdatePrice], 1),
            DocumentTransitionAction::PurchaseAction(_) => (&[DocumentAction::Purchase], 1),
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
        let mut roles: BTreeSet<&str> = BTreeSet::new();
        let mut totals: BTreeSet<&AggregateRead> = BTreeSet::new();
        for action in actions {
            for (_, rule) in permissions.rules_granting(*action) {
                roles.extend(rule.roles());
                if let Some(when) = &rule.when {
                    totals.extend(when.aggregate_reads());
                }
            }
        }
        let mut reads = totals.len() * moments;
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
        reads += other_contracts.len();
        for _ in 0..reads {
            reservation
                .bounds
                .push(ValidationOperation::PrecalculatedOperation(
                    FeeResult::new_from_processing_fee(allowance),
                ));
        }
    }
    reservation
}
