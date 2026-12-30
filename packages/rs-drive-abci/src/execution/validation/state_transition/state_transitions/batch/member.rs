use crate::error::{execution::ExecutionError, Error};
use crate::execution::validation::state_transition::authorization::ExecutionInput;
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::batched_transition::{
    document_transition::DocumentTransitionV0Methods, share_transition::ShareTransitionV0Methods,
    token_transition::TokenTransitionV0Methods, BatchedTransitionRef,
};
use dpp::state_transition::batch_transition::BatchTransition;
use drive::state_transition_action::batch::batched_transition::{
    token_transition::TokenTransitionAction, BatchedTransitionAction,
};
use drive::state_transition_action::StateTransitionAction;

/// Restore group digests on the stripped action and map its members to signed positions
/// for both split admission and block validation.
pub(in crate::execution) fn prepare_batch_action(
    batch: &BatchTransition,
    input: &ExecutionInput,
    action: Option<&mut StateTransitionAction>,
) -> Result<Vec<usize>, Error> {
    // The transformer groups documents by contract and type, then tokens by contract, then
    // fee share items by contract, preserving order within each group. Witnesses stay in the
    // original signed order.
    let mut indices: Vec<_> = batch
        .transitions_iter()
        .enumerate()
        .map(|(index, member)| {
            let key = match member {
                BatchedTransitionRef::Document(doc) => (
                    0u8,
                    doc.data_contract_id(),
                    doc.document_type_name().as_str(),
                ),
                BatchedTransitionRef::Token(token) => (1, token.data_contract_id(), ""),
                BatchedTransitionRef::Share(share) => (2, share.data_contract_id(), ""),
            };
            (key, index)
        })
        .collect();
    indices.sort_by_key(|(key, _)| *key);

    let positions: Vec<_> = indices.into_iter().map(|(_, index)| index).collect();
    if let Some(StateTransitionAction::BatchAction(batch_action)) = action {
        for (position, member) in positions.iter().zip(batch_action.transitions_mut()) {
            if let Some(digest) = input.group_actions_digests().get(position) {
                *member = attach_group_digest(member.clone(), *digest)?;
            }
        }
    }
    Ok(positions)
}

pub(in crate::execution) fn attach_group_digest(
    transition: BatchedTransitionAction,
    digest: [u8; 32],
) -> Result<BatchedTransitionAction, Error> {
    let transition = match transition {
        BatchedTransitionAction::TokenAction(TokenTransitionAction::MintToPoolAction(action)) => {
            BatchedTransitionAction::TokenAction(TokenTransitionAction::MintToPoolAction(
                action.with_group_actions_digest(digest),
            ))
        }
        BatchedTransitionAction::TokenAction(TokenTransitionAction::BurnFromPoolAction(action)) => {
            BatchedTransitionAction::TokenAction(TokenTransitionAction::BurnFromPoolAction(
                action.with_group_actions_digest(digest),
            ))
        }
        transition @ BatchedTransitionAction::BumpIdentityDataContractNonce(_) => transition,
        _ => {
            return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                "group actions digest belongs to a different batch member",
            )))
        }
    };

    Ok(transition)
}
