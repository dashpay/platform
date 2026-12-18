//! Item operations are applied once. Only the final settlement may publish their fees.
use super::scopes::Trial;
use crate::error::{execution::ExecutionError, Error};
use crate::execution::types::execution_event::ExecutionEvent;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::platform_types::event_execution_result::EventExecutionResult;
use crate::platform_types::platform::Platform;
use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult as Outcome;
use crate::rpc::core::CoreRPCLike;
use dpp::block::{block_info::BlockInfo, epoch::Epoch};
use dpp::consensus::ConsensusError;
use dpp::fee::{
    fee_result::{BalanceChange, FeeResult},
    Credits,
};
use dpp::identifier::Identifier;
use dpp::identity::PartialIdentity;
use dpp::state_transition::batch_transition::{
    accessors::DocumentsBatchTransitionAccessorsV0, BatchTransition,
};
use dpp::state_transition::{StateTransitionHasUserFeeIncrease, StateTransitionOwned};
use dpp::version::PlatformVersion;
use drive::drive::identity::update::apply_balance_change_outcome::ApplyBalanceChangeOutcomeV0Methods;
use drive::state_transition_action::batch::{
    action_fee_operations, action_fees_total, record_gas_sponsor_as_storage_owner,
};
use drive::state_transition_action::system::bump_identity_data_contract_nonce_action::BumpIdentityDataContractNonceAction;
use drive::state_transition_action::StateTransitionAction;
use std::collections::BTreeMap;

#[derive(Default)]
struct Payer {
    estimate: FeeResult,
    gross: FeeResult,
    actions: Credits,
}

#[derive(Default)]
pub(super) struct Settlement {
    pub sponsors: BTreeMap<Identifier, Credits>,
    payers: BTreeMap<Identifier, Payer>,
    order: Vec<Identifier>,
    principal: Credits,
    processing: Credits,
    fixed: Credits,
}

fn sum(a: Credits, b: Credits) -> Result<Credits, Error> {
    a.checked_add(b)
        .ok_or_else(|| ExecutionError::Overflow("batch fee sum").into())
}

impl Settlement {
    pub fn new(sponsors: BTreeMap<Identifier, Credits>) -> Self {
        Self {
            sponsors,
            ..Self::default()
        }
    }

    pub fn apply<C: CoreRPCLike>(
        &mut self,
        platform: &Platform<C>,
        mut event: ExecutionEvent,
        trial: &mut Trial,
        block_info: &BlockInfo,
        platform_version: &PlatformVersion,
    ) -> Result<Option<ConsensusError>, Error> {
        // The signer bids on the sum, including shared work. A sponsor reserves
        // only the unraised gas of the item it pays for.
        if let ExecutionEvent::Paid {
            user_fee_increase, ..
        } = &mut event
        {
            *user_fee_increase = 0;
        }
        let validation = platform.settle_fees_of_event_v2(
            &event,
            block_info,
            Some(trial.tx),
            platform_version,
        )?;
        if let Some(error) = validation.errors.first() {
            return Ok(Some(error.clone()));
        }
        let fees = validation.into_data()?;
        let ExecutionEvent::Paid {
            identity,
            mut operations,
            execution_operations,
            action_fees,
            removed_balance,
            additional_fixed_fee_cost,
            ..
        } = event
        else {
            return Err(
                ExecutionError::CorruptedCodeExecution("batch requires an identity payer").into(),
            );
        };
        let payer = fees.paying_sponsor.map_or(identity.id, |s| s.identity_id);
        operations.extend(action_fee_operations(payer, &action_fees)?);
        let actions = action_fees_total(&payer, &action_fees)?;
        let fixed = additional_fixed_fee_cost.unwrap_or_default();
        if fees.paying_sponsor.is_some() {
            record_gas_sponsor_as_storage_owner(&mut operations, payer);
            let balance =
                self.sponsors
                    .get_mut(&payer)
                    .ok_or(ExecutionError::CorruptedCodeExecution(
                        "missing sponsor reservation",
                    ))?;
            // The gas estimate already includes the flat proposal fee.
            *balance = balance.saturating_sub(sum(
                fees.estimated_fee_result.checked_total_fee()?,
                actions,
            )?);
        }
        trial.begin_writes()?;
        let mut gross = platform.drive.apply_drive_operations(
            operations,
            true,
            block_info,
            Some(trial.tx),
            platform_version,
        )?;
        #[cfg(test)]
        if super::tests::FAIL_APPLY.replace(false) {
            return Err(ExecutionError::CorruptedCodeExecution("injected post-apply error").into());
        }
        ValidationOperation::add_many_to_fee_result(
            &execution_operations,
            &mut gross,
            platform_version,
        )?;
        self.processing = sum(self.processing, gross.processing_fee)?;
        self.fixed = sum(self.fixed, fixed)?;
        self.principal = sum(self.principal, removed_balance.unwrap_or_default())?;
        gross.processing_fee = sum(gross.processing_fee, fixed)?;
        let totals = self.payers.entry(payer).or_insert_with(|| {
            self.order.push(payer);
            Payer::default()
        });
        totals.actions = sum(totals.actions, actions)?;
        totals
            .estimate
            .checked_add_assign(fees.estimated_fee_result)?;
        totals.gross.checked_add_assign(gross)?;
        Ok(None)
    }

    pub fn success<C: CoreRPCLike>(
        mut self,
        platform: &Platform<C>,
        batch: &BatchTransition,
        overhead: &StateTransitionExecutionContext,
        trial: &Trial,
        block_info: &BlockInfo,
        platform_version: &PlatformVersion,
    ) -> Result<Outcome, Error> {
        let signer = batch.owner_id();
        let mut extra = overhead.fee_cost(platform_version)?;
        extra.archive_fee = overhead.archive_fee(platform_version)?;
        let mut estimate = extra.clone();
        let mut base =
            FeeResult::new_from_processing_fee(sum(self.processing, extra.processing_fee)?);
        base.apply_user_fee_increase(batch.user_fee_increase());
        extra.processing_fee = base
            .processing_fee
            .checked_sub(self.processing)
            .ok_or(ExecutionError::Overflow("batch fee increase"))?;
        let signer_totals = self.payers.entry(signer).or_insert_with(|| {
            self.order.push(signer);
            Payer::default()
        });
        signer_totals.gross.checked_add_assign(extra)?;
        let mut actual = FeeResult::default();
        for payer in self.order {
            let totals =
                self.payers
                    .remove(&payer)
                    .ok_or(ExecutionError::CorruptedCodeExecution(
                        "missing batch payer",
                    ))?;
            estimate.checked_add_assign(totals.estimate)?;
            let change = totals.gross.into_balance_change(payer)?;
            if payer == signer {
                if let Some(limits) = overhead
                    .signing_key_limits()
                    .filter(|key| key.remaining_budget.is_some())
                {
                    let gas = match change.change() {
                        BalanceChange::RemoveFromBalance {
                            desired_removed_balance,
                            ..
                        } => *desired_removed_balance,
                        _ => 0,
                    };
                    platform.drive.deduct_from_identity_key_budget(
                        signer.to_buffer(),
                        limits.key_id,
                        sum(sum(self.principal, totals.actions)?, gas)?,
                        Some(trial.tx),
                        platform_version,
                    )?;
                }
            }
            actual.checked_add_assign(
                platform
                    .drive
                    .apply_balance_change_from_fee_to_identity(
                        change,
                        block_info,
                        Some(trial.tx),
                        platform_version,
                    )?
                    .actual_fee_paid_owned(),
            )?;
        }
        estimate.apply_user_fee_increase(batch.user_fee_increase());
        Ok(Outcome::SuccessfulExecution {
            estimated_fees: Some(estimate),
            fee_result: actual,
            address_balance_changes: BTreeMap::new(),
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn refuse<C: CoreRPCLike>(
        self,
        platform: &Platform<C>,
        batch: &BatchTransition,
        identity: PartialIdentity,
        epoch: &Epoch,
        mut overhead: StateTransitionExecutionContext,
        item: StateTransitionExecutionContext,
        index: usize,
        error: ConsensusError,
        trial: &mut Trial,
        block_info: &BlockInfo,
        platform_version: &PlatformVersion,
    ) -> Result<Outcome, Error> {
        let first = batch
            .first_transition()
            .ok_or(ExecutionError::CorruptedCodeExecution(
                "empty batch at refusal",
            ))?;
        let bump = BumpIdentityDataContractNonceAction::from_batched_transition_ref(
            first,
            batch.owner_id(),
            batch.user_fee_increase(),
        );
        overhead.add_operations(item.operations_consume());
        // No storage or refunds survive the rollback. Keep the prefix's metered processing.
        overhead.add_operation(ValidationOperation::PrecalculatedOperation(
            FeeResult::new_from_processing_fee(self.processing),
        ));
        let mut event = ExecutionEvent::create_from_state_transition_action(
            StateTransitionAction::BumpIdentityDataContractNonceAction(bump),
            Some(identity),
            epoch,
            overhead,
            platform_version,
        )?;
        if let ExecutionEvent::Paid {
            additional_fixed_fee_cost,
            ..
        } = &mut event
        {
            *additional_fixed_fee_cost = Some(self.fixed);
        }
        let mut changes = BTreeMap::new();
        let mut mints = 0;
        #[cfg(test)]
        let direct = super::tests::CHECK_UNMARKED
            .replace(false)
            .then(|| event.clone());
        let paid = platform.execute_event(
            event,
            vec![error.clone()],
            block_info,
            trial.tx,
            Some(&mut changes),
            &mut mints,
            platform_version,
        )?;
        #[cfg(test)]
        if super::tests::FAIL_REFUSAL.replace(false) {
            return Err(ExecutionError::CorruptedCodeExecution(
                "injected refusal settlement error",
            )
            .into());
        }
        let actual_fees = match paid {
            EventExecutionResult::UnsuccessfulPaidExecution(_, fees, _)
            | EventExecutionResult::SuccessfulPaidExecution(_, fees) => fees,
            _ => {
                return Err(ExecutionError::CorruptedCodeExecution(
                    "batch refusal settlement failed",
                )
                .into())
            }
        };
        #[cfg(test)]
        if let Some(event) = direct {
            super::tests::compare_direct_refusal(
                platform,
                event,
                &error,
                &actual_fees,
                block_info,
                trial.tx,
                platform_version,
            );
        }
        let item_index =
            Some(u32::try_from(index).map_err(|_| ExecutionError::Overflow("batch member index"))?);
        Ok(Outcome::PaidConsensusError {
            error,
            actual_fees,
            item_index,
            address_balance_changes: changes,
        })
    }
}
