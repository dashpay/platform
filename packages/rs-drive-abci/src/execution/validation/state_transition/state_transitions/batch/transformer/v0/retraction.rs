use crate::error::Error;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::batch::action_validation::document::document_replace_transition_action::state_v1::ReplaceConditionInputs;
use crate::execution::validation::state_transition::batch::charge_list_reads;
use dpp::consensus::ConsensusError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV2Getters;
use dpp::data_contract::document_type::property_constraints::{
    condition_list_reads, StoredSystemValues,
};
use dpp::data_contract::DataContract;
use dpp::document::Document;
use dpp::platform_value::Identifier;
use dpp::prelude::ConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentBaseTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_replace_transition_action::DocumentReplaceTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::DocumentTransitionAction;
use drive::state_transition_action::batch::batched_transition::BatchedTransitionAction;

/// Judges the replace in `result` of an owner under `bar`, a ban or a live suspension the
/// moderation gate found, which let the replace through only as a retraction: the document it
/// writes must meet its type's `retractedWhen`. Returns the bar to refuse the replace with when
/// it does not, or when the condition cannot be evaluated (an overflow, a division by zero), so
/// that a fault keeps the bar rather than lifting it. `None` when it does, and for a replace
/// already refused, whose own refusal stands.
///
/// The condition is judged as an `immutable` entry's is, on the document the replace writes (its
/// `$updatedAt` this block's time), with `stored`, the stored document, read through `$old.`: its
/// properties as the action rebuilds them, its owner, times, heights and revision as stored, since
/// the transformer attaches those to the action only afterwards. Every other rule of the
/// type still judges the replace afterwards. Judged in the transformer, after the stored
/// document is fetched, so the mempool refuses a barred owner's replace as a block does. Added in
/// place to the shipped transformer at protocol version 14 and inert before it: the gate, and so
/// a bar, exist only from protocol version 14.
///
/// The replace is charged for the list elements the condition may look through, before it is
/// judged (`charge_list_reads`), from protocol version 16: the count is 0 before it. The schema
/// of the document it writes is not checked yet, so every element of a list counts, also past
/// what its type allows.
pub(in crate::execution::validation::state_transition::state_transitions::batch::transformer) fn judge_barred_replace(
    contract: &DataContract,
    result: &ConsensusValidationResult<BatchedTransitionAction>,
    stored: &Document,
    owner_id: Identifier,
    bar: &ConsensusError,
    execution_context: &mut StateTransitionExecutionContext,
    platform_version: &PlatformVersion,
) -> Result<Option<ConsensusError>, Error> {
    if !result.is_valid() {
        return Ok(None);
    }
    let Some(BatchedTransitionAction::DocumentAction(DocumentTransitionAction::ReplaceAction(
        action,
    ))) = result.data.as_ref()
    else {
        return Ok(None);
    };
    let document_type =
        contract.document_type_optional_for_name(action.base().document_type_name());
    let condition = document_type
        .as_ref()
        .and_then(|document_type| document_type.retracted_when());
    let retracts = match condition {
        Some(condition) => {
            // The barred owner signs its own replace. `retractedWhen` never reads the
            // actor (registration refuses it there)
            let (data, system) = action.condition_inputs(
                owner_id,
                owner_id,
                Some(&StoredSystemValues::of_document(stored)),
            );
            charge_list_reads(
                condition_list_reads(condition, &data, platform_version)
                    .map_err(Error::Protocol)?,
                execution_context,
                platform_version,
            );
            condition.holds(&data, &system).unwrap_or(false)
        }
        None => false,
    };
    Ok((!retracts).then(|| bar.clone()))
}
