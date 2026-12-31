use dpp::consensus::basic::document::DocumentPatternMatchFeeLimitExceededError;
use dpp::consensus::ConsensusError;
use dpp::fee::fee_result::FeeResult;
use dpp::version::PlatformVersion;
use drive::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentBaseTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_create_transition_action::DocumentCreateTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_index_only_delete_transition_action::v0::DocumentIndexOnlyDeleteTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_replace_transition_action::DocumentReplaceTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::DocumentTransitionAction;
use drive::state_transition_action::batch::batched_transition::BatchedTransitionAction;
use drive::state_transition_action::batch::BatchTransitionAction;

use crate::error::Error;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};

/// Charges a batch for matching the texts of the documents of `action` against the patterns
/// of their document types, before any is matched: a create, a replace and an indexOnly
/// delete each have their properties checked against their type's schema, and a create is
/// also matched against the contested indexes of its type to find the contest it joins.
///
/// Returns the refusal of a transition that would be charged more than
/// `max_state_transition_pattern_match_fee`, with nothing charged for the documents of
/// `action`, since none of them is matched. The limit is the transition's: a batch of several
/// items is judged one item at a time, and `execution_context` holds what the items before
/// this one were charged ([`StateTransitionExecutionContextMethodsV0::pattern_match_fee`]).
/// Counting stops where the total passes the limit.
///
/// Advanced structure validation runs it. A recheck in the mempool, which skips that
/// validation, runs it too, so that it holds the payer to the fee a block will charge.
///
/// Inert before protocol version 16: `document_pattern_match_fee` counts nothing there.
pub(in crate::execution) fn charge_pattern_matching(
    action: &BatchTransitionAction,
    execution_context: &mut StateTransitionExecutionContext,
    platform_version: &PlatformVersion,
) -> Result<Option<ConsensusError>, Error> {
    let limit = platform_version
        .system_limits
        .max_state_transition_pattern_match_fee
        .unwrap_or(u64::MAX);
    let charged_before = execution_context.pattern_match_fee();
    let mut charged = charged_before;
    for transition in action.transitions() {
        let BatchedTransitionAction::DocumentAction(document_action) = transition else {
            continue;
        };
        let (properties, joins_contests) = match document_action {
            DocumentTransitionAction::CreateAction(create) => (create.data(), true),
            DocumentTransitionAction::ReplaceAction(replace) => (replace.data(), false),
            DocumentTransitionAction::IndexOnlyDeleteAction(delete) => (delete.data(), false),
            // No other action has properties checked against a schema
            _ => continue,
        };
        let base = document_action.base();
        let contract_fetch_info = base.data_contract_fetch_info();
        let fee = contract_fetch_info.contract.document_pattern_match_fee(
            base.document_type_name(),
            properties,
            joins_contests,
            limit.saturating_sub(charged),
            platform_version,
        )?;
        charged = charged.saturating_add(fee);
        if charged > limit {
            return Ok(Some(
                DocumentPatternMatchFeeLimitExceededError::new(
                    base.document_type_name().clone(),
                    limit,
                )
                .into(),
            ));
        }
    }
    let fee = charged.saturating_sub(charged_before);
    if fee > 0 {
        execution_context.add_operation(ValidationOperation::PrecalculatedOperation(
            FeeResult::new_from_processing_fee(fee),
        ));
        execution_context.set_pattern_match_fee(charged);
    }
    Ok(None)
}
