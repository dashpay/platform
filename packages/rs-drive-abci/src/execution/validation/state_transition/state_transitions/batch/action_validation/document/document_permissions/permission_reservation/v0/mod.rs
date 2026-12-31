use crate::error::Error;
use crate::execution::types::check_tx_reservation::CheckTxReservation;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::validation::state_transition::state_transitions::batch::list_reads_bound;
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV2Getters;
use dpp::data_contract::document_type::permissions::{
    AuthorizationRequest, DocumentAction, DocumentTypePermissionsGetters,
};
use dpp::data_contract::document_type::property_constraints::{
    most_condition_list_reads, AggregateRead, DocumentSystemValues,
};
use dpp::document::property_names::PRICE;
use dpp::document::DocumentV0Getters;
use dpp::fee::fee_result::FeeResult;
use dpp::fee::Credits;
use dpp::platform_value::{Identifier, Value};
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use drive::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentBaseTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_create_transition_action::DocumentCreateTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_replace_transition_action::DocumentReplaceTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::DocumentTransitionAction;
use drive::state_transition_action::batch::batched_transition::BatchedTransitionAction;
use drive::state_transition_action::StateTransitionAction;
use std::collections::{BTreeMap, BTreeSet};
use std::iter;

/// Generation 0: for every document action on a type with permissions, one
/// `lookup_query_credits_reserved` for each leaf of each role a rule that may decide it names,
/// for each total a `when` of the rules that may decide each request the decision judges reads,
/// once for each such request, and for each other contract those leaves find their documents in,
/// the fetch of a stored contract of the most it can take, as Drive estimates it without state
/// at the epoch of the block check tx estimates in (`Drive::estimated_contract_fetch_cost`, see
/// [`super::permission_reservation`]): no other contract is read to price it. A total whose
/// filter matches the elements of an array reads one tree for each, which registration bounds
/// and one allowance covers. For the `when` of each of those rules it also reserves the charge
/// for the longest list each `contains` may look through (`most_condition_list_reads`).
///
/// The rules that may decide are those the decision itself selects without reads
/// (`DocumentPermissions::rules_that_may_decide`): granting the action, covering the fields it
/// writes, and naming a role or a subject that may be the signer. A replace of a listed
/// document is judged a second time, by the rules granting a price update, which decide whether
/// it keeps the listing: the first request reads its totals after the replace, the second
/// before it, so a total is reserved once for each of the two that reads it. Each is
/// a bound: a block reads a leaf and fetches a contract once for a decision, and stops at the
/// first rule that permits.
///
/// A replace is reserved for against the document as it is stored now, as the transformer's
/// read-free refusal judges it. One waiting behind another write of the same document may be
/// judged by other rules in its block, which bills what it reads: check tx does not hold a
/// replace to the revision it follows. A recheck reserves again against what is stored then.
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
    let signer_id = batch.owner_id();
    let no_properties = BTreeMap::new();
    let mut reservation = CheckTxReservation::default();
    // The estimate is the same for every other contract, so it is made once, when one is named
    let mut contract_fetch: Option<Credits> = None;
    for transition in batch.transitions() {
        let BatchedTransitionAction::DocumentAction(document_action) = transition else {
            continue;
        };
        let base = document_action.base();
        let contract = &base.data_contract_fetch_info_ref().contract;
        let Some((document_type, permissions)) = contract
            .document_types()
            .get(base.document_type_name())
            .and_then(|document_type| Some((document_type, document_type.permissions()?)))
        else {
            continue;
        };
        // What the decision judges, as far as it is known here: a delete, an erase, a
        // transfer, a price update and a purchase are reserved for whoever owns the document
        let (action, owner_known, change_set, stored) = match document_action {
            DocumentTransitionAction::CreateAction(create) => {
                (DocumentAction::Create, true, create.change_set(), None)
            }
            DocumentTransitionAction::ReplaceAction(replace) => {
                let judged = replace.judged();
                (
                    DocumentAction::Replace,
                    judged.is_some(),
                    judged.map(|judged| &judged.change_set),
                    judged.map(|judged| &judged.stored),
                )
            }
            DocumentTransitionAction::DeleteAction(_) => {
                (DocumentAction::Delete, false, None, None)
            }
            DocumentTransitionAction::EraseAction(_) => (DocumentAction::Erase, false, None, None),
            DocumentTransitionAction::TransferAction(_) => {
                (DocumentAction::Transfer, false, None, None)
            }
            DocumentTransitionAction::UpdatePriceAction(_) => {
                (DocumentAction::UpdatePrice, false, None, None)
            }
            DocumentTransitionAction::PurchaseAction(_) => {
                (DocumentAction::Purchase, false, None, None)
            }
            // Registration refuses permissions on an indexOnly type
            DocumentTransitionAction::IndexOnlyDeleteAction(_) => continue,
        };
        let system = DocumentSystemValues::default();
        let request = AuthorizationRequest {
            action,
            actor_id: signer_id,
            owner_id: stored.map_or(signer_id, |stored| stored.owner_id()),
            creator_id: stored.and_then(|stored| stored.creator_id()),
            contract_owner_id: contract.owner_id(),
            change_set,
            moderator_fields: document_type.moderator_changeable_fields(),
            acted_on: &no_properties,
            data: &Value::Null,
            system: &system,
            stored: None,
            barred: false,
        };
        // The second decision, on the listing, which a replace of a listed document asks for
        let listing = stored
            .filter(|stored| stored.properties().contains_key(PRICE))
            .map(|_| AuthorizationRequest {
                action: DocumentAction::UpdatePrice,
                change_set: None,
                ..request
            });
        // A role is resolved once across all passes of the decision; a total is read once by
        // each pass whose rules name it
        let mut roles: BTreeSet<&str> = BTreeSet::new();
        let mut reads = 0;
        // The list elements the `when` conditions may look through: a rule's is judged at most
        // once for each request
        let mut elements = 0u64;
        for request in iter::once(&request).chain(&listing) {
            let mut totals: BTreeSet<&AggregateRead> = BTreeSet::new();
            for (_, rule) in
                permissions.rules_that_may_decide(request, owner_known, platform_version)?
            {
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
