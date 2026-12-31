use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV2Getters;
use dpp::data_contract::document_type::methods::DocumentTypeV0Methods;
use dpp::data_contract::document_type::property_constraints::{
    most_condition_list_reads, DocumentSystemValues, PropertyConstraint, StoredVersion,
    SystemChange,
};
use dpp::document::property_names::CREATED_AT;
use dpp::document::DocumentV0Getters;
use dpp::fee::fee_result::FeeResult;
use dpp::fee::Credits;
use dpp::version::PlatformVersion;
use drive::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentBaseTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_create_transition_action::DocumentCreateTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_index_only_delete_transition_action::v0::DocumentIndexOnlyDeleteTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_purchase_transition_action::DocumentPurchaseTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_replace_transition_action::DocumentReplaceTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_transfer_transition_action::DocumentTransferTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_update_price_transition_action::DocumentUpdatePriceTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::DocumentTransitionAction;
use drive::state_transition_action::batch::batched_transition::BatchedTransitionAction;
use drive::state_transition_action::batch::BatchTransitionAction;
use drive::state_transition_action::StateTransitionAction;

use crate::error::Error;
use crate::execution::types::check_tx_reservation::CheckTxReservation;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::batch::action_validation::document::document_replace_transition_action::state_v1::ReplaceConditionInputs;

/// What `elements` list elements a rule may look through cost, as processing
/// (`rule_list_credits_per_element` of the fee schedule's `document_validation` group).
fn list_reads_fee(elements: u64, platform_version: &PlatformVersion) -> Credits {
    elements.saturating_mul(
        platform_version
            .fee_version
            .document_validation
            .rule_list_credits_per_element,
    )
}

/// Charges a write for `elements`, the list elements the `contains` conditions of the rules
/// about to judge it may look through, as dpp counts them
/// (`DocumentTypeV0Methods::property_constraint_list_reads` and the counts beside it). Charged
/// before the rules are judged, so a write they refuse has paid as one they accept.
///
/// Nothing before protocol version 16, where every count is 0.
pub(in crate::execution) fn charge_list_reads(
    elements: u64,
    execution_context: &mut StateTransitionExecutionContext,
    platform_version: &PlatformVersion,
) {
    if elements > 0 {
        execution_context.add_operation(ValidationOperation::PrecalculatedOperation(
            FeeResult::new_from_processing_fee(list_reads_fee(elements, platform_version)),
        ));
    }
}

/// Charges a batch for the list elements the rules judging the structure of its document
/// actions may look through, before any is judged ([`charge_list_reads`]): the rules of
/// `propertyConstraints` a create, a replace and an indexOnly delete are judged against,
/// and those a transfer, a purchase and a price update can break.
///
/// Each action is counted with what selects the rules its structure validation judges it
/// against and with the stored version they read, which is all the count reads of the system
/// values (`DocumentTypeV0Methods::property_constraint_list_reads`): consensus judges the
/// write, no referenced document is read yet, moderation decides nothing, and a replace
/// reads the version it replaces as much as those rules read it through `$old.`. No
/// identity, time or total moves the count.
///
/// The charge is known from the action alone, so a batch that is then refused for anything
/// else has paid it, as one whose documents hold. The rules judged once the state is read
/// (those reading a referenced document, `deleteConstraints`, and the conditions of
/// `immutable` entries and of permissions) are charged where they are judged.
///
/// Advanced structure validation runs it. A recheck in the mempool, which skips that
/// validation, runs it too, so that it holds the payer to the fee a block will charge.
///
/// Inert before protocol version 16: dpp counts nothing there.
pub(in crate::execution) fn charge_rule_list_reads(
    action: &BatchTransitionAction,
    execution_context: &mut StateTransitionExecutionContext,
    platform_version: &PlatformVersion,
) -> Result<(), Error> {
    let judged_by_consensus = || DocumentSystemValues {
        consensus: true,
        ..Default::default()
    };
    let mut elements = 0u64;
    for transition in action.transitions() {
        let BatchedTransitionAction::DocumentAction(document_action) = transition else {
            continue;
        };
        let base = document_action.base();
        let contract = &base.data_contract_fetch_info_ref().contract;
        // The structure validation refuses a type the contract does not have
        let Some(document_type) =
            contract.document_type_optional_for_name(base.document_type_name())
        else {
            continue;
        };
        // Nothing is counted, and nothing built to count it, for a type none of whose rules
        // looks through a list
        if !document_type
            .property_constraints()
            .values()
            .any(PropertyConstraint::looks_through_a_list)
        {
            continue;
        }
        let read = match document_action {
            DocumentTransitionAction::CreateAction(create) => document_type
                .property_constraint_list_reads(
                    create.data(),
                    &DocumentSystemValues {
                        stored: Some(StoredVersion::Absent),
                        ..judged_by_consensus()
                    },
                    platform_version,
                )?,
            DocumentTransitionAction::ReplaceAction(replace) => document_type
                .property_constraint_list_reads(
                    replace.data(),
                    &DocumentSystemValues {
                        // As replace structure validation 0 reads it
                        stored: replace.stored_version_read_by(
                            document_type
                                .property_constraints()
                                .values()
                                .filter(|rule| !rule.reads_referenced()),
                        ),
                        ..judged_by_consensus()
                    },
                    platform_version,
                )?,
            DocumentTransitionAction::IndexOnlyDeleteAction(delete) => {
                // The values the delete carries but for the creation time, judged as a
                // client's document is, with no system value: as its structure validation
                // judges them
                let mut user_data = delete.data().clone();
                user_data.remove(CREATED_AT);
                document_type.property_constraint_list_reads(
                    &user_data,
                    &DocumentSystemValues::default(),
                    platform_version,
                )?
            }
            DocumentTransitionAction::TransferAction(transfer) => document_type
                .property_constraint_list_reads_for_system_change(
                    transfer.document().properties(),
                    &judged_by_consensus(),
                    SystemChange::Transfer,
                    platform_version,
                )?,
            // A purchase changes the owner, as a transfer does
            DocumentTransitionAction::PurchaseAction(purchase) => document_type
                .property_constraint_list_reads_for_system_change(
                    purchase.document().properties(),
                    &judged_by_consensus(),
                    SystemChange::Transfer,
                    platform_version,
                )?,
            DocumentTransitionAction::UpdatePriceAction(update_price) => document_type
                .property_constraint_list_reads_for_system_change(
                    update_price.document().properties(),
                    &judged_by_consensus(),
                    SystemChange::PriceUpdate,
                    platform_version,
                )?,
            // Their structure validation judges no rule
            DocumentTransitionAction::DeleteAction(_)
            | DocumentTransitionAction::EraseAction(_) => 0,
        };
        elements = elements.saturating_add(read);
    }
    charge_list_reads(elements, execution_context, platform_version);
    Ok(())
}

/// The bound check tx reserves for a write that may be charged for `elements` list elements
/// once its state is read, none for a write that may be charged for none.
pub(in crate::execution::validation::state_transition::state_transitions::batch) fn list_reads_bound(
    elements: u64,
    platform_version: &PlatformVersion,
) -> Option<ValidationOperation> {
    (elements > 0).then(|| {
        ValidationOperation::PrecalculatedOperation(FeeResult::new_from_processing_fee(
            list_reads_fee(elements, platform_version),
        ))
    })
}

/// What check tx reserves, as bounds, for the list elements the rules judged once the state
/// is read may look through, where it does not validate the state of `action`: for each
/// `contains` of such a rule, the most elements an array may hold
/// (`most_condition_list_reads`). A block charges each for the elements its list holds, known
/// only once the state is read for a list of a referenced document or of the stored document.
///
/// Counted for a create and a replace, the rules of `propertyConstraints` reading a
/// referenced document; for a replace also the conditions of the `immutable` entries over the
/// properties it changes; and for a delete, the rules of `deleteConstraints`. The conditions
/// of a permission rule are reserved with the other reads of the decision
/// (`permission_reservation`). Fee validation holds the payer to the bounds; none is billed.
///
/// Mempool admission only. Reserves nothing before protocol version 16, where nothing is
/// charged for a list.
pub(in crate::execution) fn rule_list_read_reservation(
    action: &StateTransitionAction,
    platform_version: &PlatformVersion,
) -> Result<CheckTxReservation, Error> {
    let mut reservation = CheckTxReservation::default();
    let StateTransitionAction::BatchAction(batch) = action else {
        return Ok(reservation);
    };
    for transition in batch.transitions() {
        let BatchedTransitionAction::DocumentAction(document_action) = transition else {
            continue;
        };
        let base = document_action.base();
        let contract = &base.data_contract_fetch_info_ref().contract;
        let Some(document_type) =
            contract.document_type_optional_for_name(base.document_type_name())
        else {
            continue;
        };
        let judged: Vec<&PropertyConstraint> = match document_action {
            DocumentTransitionAction::CreateAction(_) => document_type
                .property_constraints()
                .values()
                .filter(|rule| rule.reads_referenced())
                .collect(),
            DocumentTransitionAction::ReplaceAction(replace) => {
                let conditions = document_type.immutable_field_conditions();
                document_type
                    .property_constraints()
                    .values()
                    .filter(|rule| rule.reads_referenced())
                    .chain(
                        replace
                            .changed_data_fields()
                            .iter()
                            .filter_map(|property| conditions.get(property)),
                    )
                    .collect()
            }
            DocumentTransitionAction::DeleteAction(_) => {
                document_type.delete_constraints().values().collect()
            }
            DocumentTransitionAction::EraseAction(_)
            | DocumentTransitionAction::TransferAction(_)
            | DocumentTransitionAction::UpdatePriceAction(_)
            | DocumentTransitionAction::PurchaseAction(_)
            | DocumentTransitionAction::IndexOnlyDeleteAction(_) => continue,
        };
        let mut elements = 0u64;
        for rule in judged {
            elements = elements.saturating_add(most_condition_list_reads(rule, platform_version)?);
        }
        reservation
            .bounds
            .extend(list_reads_bound(elements, platform_version));
    }
    Ok(reservation)
}
