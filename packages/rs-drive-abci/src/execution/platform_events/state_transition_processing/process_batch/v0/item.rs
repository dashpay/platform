use crate::error::{execution::ExecutionError, Error};
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::authorization::{
    ExecutionInput, TransitionForm,
};
use crate::execution::validation::state_transition::batch::{
    attach_group_digest, charge_pattern_matching, charge_rule_list_reads, transform_batch,
};
use crate::execution::validation::state_transition::processor::advanced_structure_with_state::StateTransitionStructureKnownInStateValidationV0;
use crate::execution::validation::state_transition::ValidationMode;
use crate::platform_types::platform::PlatformRef;
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::fee::Credits;
use dpp::identifier::Identifier;
use dpp::identity::PartialIdentity;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::state_transition::StateTransition;
use dpp::validation::ConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::batch::BatchTransitionAction;
use drive::state_transition_action::StateTransitionAction;
use std::collections::BTreeMap;

pub(crate) struct BatchItemView {
    transition: StateTransition,
    pub member_index: usize,
    pub form: TransitionForm,
    group_digest: Option<[u8; 32]>,
}

impl BatchItemView {
    pub fn new(input: &ExecutionInput, member_index: usize) -> Result<Self, Error> {
        Ok(Self {
            transition: input.batch_item(member_index)?,
            member_index,
            form: input.form(),
            group_digest: input.group_actions_digests().get(&member_index).copied(),
        })
    }

    pub fn batch(&self) -> Result<&BatchTransition, Error> {
        match &self.transition {
            StateTransition::Batch(batch) => Ok(batch),
            _ => Err(ExecutionError::CorruptedCodeExecution("expected a batch item").into()),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn prepare<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        identity: &PartialIdentity,
        sponsors: &BTreeMap<Identifier, Credits>,
        mode: ValidationMode,
        block_info: &BlockInfo,
        context: &mut StateTransitionExecutionContext,
        tx: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        let batch = self.batch()?;
        #[cfg(test)]
        if matches!(mode, ValidationMode::CheckTx | ValidationMode::RecheckTx) {
            super::tests::check_tx::ITEM_HEIGHTS
                .with_borrow_mut(|heights| heights.push(block_info.height));
        }
        let mut result = transform_batch(
            batch,
            self.form,
            platform,
            block_info,
            Some(identity),
            Some(sponsors),
            mode,
            context,
            tx,
        )?;
        if let (Some(digest), Some(StateTransitionAction::BatchAction(action))) =
            (self.group_digest, &mut result.data)
        {
            match action.transitions_mut().as_mut_slice() {
                [member] => *member = attach_group_digest(member.clone(), digest)?,
                // An empty refusal has no nonce bump and cannot be paid at item zero.
                [] if !result.errors.is_empty() => result.data = None,
                _ => {
                    return Err(
                        ExecutionError::CorruptedCodeExecution("expected one group action").into(),
                    )
                }
            }
        }
        if result.is_valid() {
            let action = result
                .data
                .as_ref()
                .ok_or(ExecutionError::CorruptedCodeExecution(
                    "missing transformed batch item",
                ))?;
            if mode == ValidationMode::RecheckTx {
                if let StateTransitionAction::BatchAction(batch) = action {
                    // The transformer resolves one read per contract only for a group-bound
                    // authentication key. Recheck skips the bounds check that normally bills it.
                    let BatchTransitionAction::V0(action) = batch;
                    for resolved in action.contract_group_memberships.values() {
                        context.add_operation(ValidationOperation::PrecalculatedOperation(
                            resolved.fee.clone(),
                        ));
                    }
                    // Nor does it charge for matching the documents' texts against patterns,
                    // which a block will.
                    if let Some(error) = charge_pattern_matching(batch, context, platform_version)?
                    {
                        return Ok(ConsensusValidationResult::new_with_error(error));
                    }
                    // Nor for the list elements the rules judging its documents look
                    // through, which a block will too.
                    charge_rule_list_reads(batch, context, platform_version)?;
                    if let Err(error) = batch.validate_action_fee_agreements()? {
                        return Ok(ConsensusValidationResult::new_with_error(error));
                    }
                }
                return Ok(result);
            }
            let advanced = batch.validate_advanced_structure_from_state(
                block_info,
                platform.config.network,
                action,
                Some(identity),
                context,
                platform_version,
            )?;
            if !advanced.is_valid() {
                return Ok(advanced);
            }
        }
        Ok(result)
    }
}
