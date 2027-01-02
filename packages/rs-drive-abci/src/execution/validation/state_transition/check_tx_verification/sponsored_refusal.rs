//! A gas sponsor pays for a batch that executes, never for one a block refuses: the signer owes
//! that. Check tx leaves the state of a sponsored batch to the block only when its signer could
//! pay for a refusal, and validates it here, on the first check and on every recheck, when they
//! could not.
//!
//! Mempool admission only: `Platform::check_tx` is the only caller, and no block runs it.

use super::v0::next_block_info;
use super::CheckTxExecutionEvent;
use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::check_tx::CheckTxLevel;
use crate::execution::types::execution_event::ExecutionEvent;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::authorization::{
    ExecutionInput, StateTransitionAuthorization, TransitionForm,
};
use crate::execution::validation::state_transition::batch::{
    contract_code_gate, prepare_batch_action, validate_batch_state,
    BatchTransitionCheckTxStateValidatingTransformer, GuardedWrites,
};
use crate::execution::validation::state_transition::processor::advanced_structure_with_state::StateTransitionStructureKnownInStateValidationV0;
use crate::execution::validation::state_transition::processor::state::StateTransitionStateValidation;
use crate::execution::validation::state_transition::ValidationMode;
use crate::platform_types::platform::PlatformRef;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::state::identity::IdentityInsufficientBalanceError;
use dpp::fee::fee_result::FeeResult;
use dpp::fee::Credits;
use dpp::identity::PartialIdentity;
use dpp::state_transition::StateTransition;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::{DefaultForPlatformVersion, PlatformVersion};
use drive::drive::identity::key::fetch::IdentityKeysRequest;
use drive::drive::Drive;
use drive::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentBaseTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::DocumentTransitionAction;
use drive::state_transition_action::batch::batched_transition::BatchedTransitionAction;
use drive::state_transition_action::StateTransitionAction;

/// For a batch a gas sponsor is asked to pay, a bound on what the reads no reservation covers
/// (`reserve_unvalidated_state_work`) may bill the state validation check tx left to the block,
/// before the signer's fee increase. `None` for every other action: whoever signs it is held to
/// its whole fee already.
///
/// It is `lookup_query_credits_reserved`, set well above what reading any one entity but a contract
/// costs, for each document action, whose own reads (its token's status, a document already stored
/// under its id or its index entries) cost less together, and again for each reference
/// (`refersTo`) a create or a replace may check. The contract of the action's token, when it is
/// another one, is one more read, of the most a contract takes. The contracts references name are
/// reserved with them (`reference_lookup_reservation`). This bound uses the document type's maximum
/// reference count even when the admission estimate already reserves a document query.
pub(super) fn unreserved_reads(
    action: &StateTransitionAction,
    drive: &Drive,
    block_info: &BlockInfo,
    platform_version: &PlatformVersion,
) -> Result<Option<Credits>, Error> {
    let StateTransitionAction::BatchAction(batch) = action else {
        return Ok(None);
    };
    if batch.gas_sponsor().is_none() {
        return Ok(None);
    }
    let read = platform_version
        .fee_version
        .document_reference
        .lookup_query_credits_reserved;
    let contract_read = drive
        .estimated_contract_fetch_cost_for_check_tx(&block_info.epoch, platform_version)?
        .processing_fee;
    let mut bound: Credits = 0;
    for transition in batch.transitions() {
        let BatchedTransitionAction::DocumentAction(document_action) = transition else {
            continue;
        };
        bound = bound.saturating_add(read);
        let own_contract_id = document_action.base().data_contract_id();
        if document_action
            .paying_token_issuer()?
            .is_some_and(|issuer_id| issuer_id != own_contract_id)
        {
            bound = bound.saturating_add(contract_read);
        }
        if !matches!(
            document_action,
            DocumentTransitionAction::CreateAction(_) | DocumentTransitionAction::ReplaceAction(_)
        ) {
            continue;
        }
        let document_type = document_action.base().document_type()?;
        for (_, reference) in document_type.reference_declarations() {
            let references = u64::from(reference.max_references());
            bound = bound.saturating_add(read.saturating_mul(references));
        }
    }
    Ok(Some(bound))
}

/// The signer of a batch with the key that signed it, which advanced structure validation reads.
/// A recheck holds only the balance.
pub(super) fn signer_for_recheck<C>(
    platform: &PlatformRef<C>,
    state_transition: &StateTransition,
    platform_version: &PlatformVersion,
) -> Result<PartialIdentity, Error> {
    let (Some(owner_id), Some(key_id)) = (
        state_transition.owner_id(),
        state_transition.signature_public_key_id(),
    ) else {
        return Err(ExecutionError::CorruptedCodeExecution(
            "a batch names its signer and the key that signed it",
        )
        .into());
    };
    platform
        .drive
        .fetch_identity_balance_with_keys(
            IdentityKeysRequest::new_specific_key_query(owner_id.as_bytes(), key_id),
            None,
            platform_version,
        )?
        .ok_or_else(|| {
            ExecutionError::CorruptedCodeExecution(
                "the signer of a rechecked batch was fetched with its balance",
            )
            .into()
        })
}

impl CheckTxExecutionEvent<'_> {
    /// Validates the state of a batch a gas sponsor pays, as the next block would, when its
    /// signer could not pay for a refusal. Valid without reading anything for every other
    /// transition, and for a batch whose state was validated as its event was built.
    ///
    /// What a refusal may cost is bounded by what fee validation estimated for the batch, which
    /// is what an unsponsored signer has to hold to be admitted, plus the reads no reservation
    /// covers ([`unreserved_reads`]), raised by the fee increase as the refusal is. A refusal
    /// bills the bytes, the checks that ran and a nonce bump. The estimate has the same bytes,
    /// the checks check tx ran, a reservation for others a block may run (the code of a contract
    /// among them), and every write of the batch, its nonce among them. So the bound follows the
    /// fee schedule without a number of its own.
    ///
    /// A budgeted signing key has to cover the same: a refusal is charged to its budget too. A
    /// budget owes less than a balance does (never the metered processing fee), so holding it
    /// to the whole bound only validates some batches a block could have charged.
    ///
    /// # Parameters
    /// * `estimated_fee`: What fee validation estimated for this event.
    /// * `state_transition`: The transition, the split form without its witnesses.
    /// * `split`: The execution input and authorization of a transition in the split form.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::execution) fn validate_state_unless_signer_covers_a_refusal<C: CoreRPCLike>(
        &self,
        estimated_fee: &FeeResult,
        platform: &PlatformRef<C>,
        state_transition: &StateTransition,
        split: Option<(&ExecutionInput, &dyn StateTransitionAuthorization)>,
        check_tx_level: CheckTxLevel,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        let (
            Some(unreserved_reads),
            StateTransition::Batch(batch),
            ExecutionEvent::Paid { identity, .. },
        ) = (self.unreserved_reads, state_transition, &self.event)
        else {
            return Ok(SimpleConsensusValidationResult::new());
        };
        let mut unreserved_reads = FeeResult::new_from_processing_fee(unreserved_reads);
        unreserved_reads.apply_user_fee_increase(state_transition.user_fee_increase());
        // Read here rather than off the event, whose limits a recheck does not always load
        let remaining_budget = match state_transition.signature_public_key_id() {
            Some(key_id) => platform.drive.fetch_identity_key_remaining_budget(
                identity.id.to_buffer(),
                key_id,
                None,
                platform_version,
            )?,
            None => None,
        };
        let balance = identity
            .balance
            .ok_or(ExecutionError::CorruptedCodeExecution(
                "expected a balance on the signer of a sponsored batch",
            ))?;
        let chargeable = remaining_budget.unwrap_or(Credits::MAX).min(balance);
        let required = estimated_fee
            .total_base_fee()
            .saturating_add(unreserved_reads.total_base_fee());
        if chargeable >= required {
            return Ok(SimpleConsensusValidationResult::new());
        }

        let validation_mode = match check_tx_level {
            CheckTxLevel::FirstTimeCheck => ValidationMode::CheckTx,
            CheckTxLevel::Recheck => ValidationMode::RecheckTx,
        };
        let next_block_info = next_block_info(platform.state.last_block_info());
        // The estimate stands as fee validation made it: what this meters is dropped
        let mut execution_context =
            StateTransitionExecutionContext::default_for_platform_version(platform_version)?;
        // A block judges the totals `propertyConstraints` read in its advanced structure
        // validation, and other writes move them while a batch waits. The first check, and the
        // split form on both levels, just ran it against this state. The legacy recheck did not
        let signer = match (check_tx_level, split) {
            (CheckTxLevel::Recheck, None) => Some(signer_for_recheck(
                platform,
                state_transition,
                platform_version,
            )?),
            _ => None,
        };
        let result = batch.transform_into_action_validating_against_state_for_check_tx(
            split.map_or(TransitionForm::Legacy, |(input, _)| input.form()),
            platform,
            &next_block_info,
            signer.as_ref(),
            validation_mode,
            &mut execution_context,
            None,
        )?;
        if !result.is_valid_with_data() {
            return Ok(SimpleConsensusValidationResult::new_with_errors(
                result.errors,
            ));
        }
        let mut action = result.into_data()?;
        if signer.is_some() {
            let result = state_transition.validate_advanced_structure_from_state(
                &next_block_info,
                platform.config.network,
                &action,
                signer.as_ref(),
                &mut execution_context,
                platform_version,
            )?;
            if !result.is_valid() {
                return Ok(SimpleConsensusValidationResult::new_with_errors(
                    result.errors,
                ));
            }
        }
        let result = match split {
            None => state_transition.validate_state(
                Some(action),
                platform,
                validation_mode,
                &next_block_info,
                &mut execution_context,
                None,
            )?,
            Some((execution_input, authorization)) => {
                let positions = prepare_batch_action(batch, execution_input, Some(&mut action))?;
                validate_batch_state(
                    batch,
                    execution_input.form(),
                    &positions,
                    authorization,
                    Some(action),
                    &platform.into(),
                    validation_mode,
                    &next_block_info,
                    &mut execution_context,
                    None,
                    platform_version,
                )?
            }
        };
        if !result.is_valid_with_data() {
            return Ok(SimpleConsensusValidationResult::new_with_errors(
                result.errors,
            ));
        }
        // Whether the code of a contract refuses a write is only known in a block, where nobody
        // would pay for the refusal
        let cannot_pay = IdentityInsufficientBalanceError::new(identity.id, chargeable, required);
        let result = contract_code_gate(
            result,
            GuardedWrites::Refuse(Box::new(cannot_pay.into())),
            &platform.into(),
            &next_block_info,
            &mut execution_context,
            None,
            platform_version,
        )?;
        Ok(SimpleConsensusValidationResult::new_with_errors(
            result.errors,
        ))
    }
}
