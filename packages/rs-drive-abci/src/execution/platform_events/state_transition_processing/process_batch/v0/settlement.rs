//! Estimate each prefix against opening balances. Write items in wire order,
//! but publish no gas debit until the batch has a single outcome.
use super::scopes::Trial;
use crate::error::{execution::ExecutionError, Error};
use crate::execution::platform_events::state_transition_processing::execute_event::BatchSettlement;
#[cfg(test)]
use crate::execution::platform_events::state_transition_processing::test_fault_injection::take_batch_item_processing_overrun;
use crate::execution::types::execution_event::ExecutionEvent;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::signing_key_limits::SigningKeyLimits;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::authorization::TransitionForm;
use crate::platform_types::platform::Platform;
use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult as Outcome;
use crate::rpc::core::CoreRPCLike;
use dpp::block::{block_info::BlockInfo, epoch::Epoch};
use dpp::consensus::state::identity::identity_public_key_budget_exceeded_error::IdentityPublicKeyBudgetExceededError;
use dpp::consensus::state::identity::IdentityInsufficientBalanceError;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::fee::{fee_result::FeeResult, Credits};
use dpp::identifier::Identifier;
use dpp::identity::PartialIdentity;
use dpp::prelude::UserFeeIncrease;
use dpp::state_transition::batch_transition::{
    accessors::DocumentsBatchTransitionAccessorsV0, BatchTransition,
};
use dpp::state_transition::{StateTransitionHasUserFeeIncrease, StateTransitionOwned};
use dpp::version::PlatformVersion;
use drive::state_transition_action::batch::{
    action_fee_operations, action_fees_total, record_gas_sponsor_as_storage_owner,
};
use drive::state_transition_action::system::bump_identity_data_contract_nonce_action::BumpIdentityDataContractNonceAction;
use drive::state_transition_action::StateTransitionAction;
use drive::util::batch::DriveOperation;
use std::collections::BTreeMap;

#[derive(Default)]
struct Payer {
    // Both amounts include fixed fees, neither includes a bid.
    estimate: FeeResult,
    gross: FeeResult,
    actions: Credits,
    fixed: Credits,
}

pub(super) struct Settlement {
    /// Opening balance less the estimates and transfers already assigned to this sponsor.
    pub sponsors: BTreeMap<Identifier, Credits>,
    sponsor_order: Vec<Identifier>,
    payers: BTreeMap<Identifier, Payer>,
    signer: Identifier,
    balance: Credits,
    key: Option<SigningKeyLimits>,
    increase: UserFeeIncrease,
    overhead: FeeResult,
    bump: ExecutionEvent<'static>,
    bump_estimate: FeeResult,
    principal: Credits,
    // Raw validation and operation processing, excluding fixed fees.
    measured: Credits,
    estimated: Credits,
    pending_compute: Credits,
}

fn sum(a: Credits, b: Credits) -> Result<Credits, Error> {
    a.checked_add(b)
        .ok_or_else(|| ExecutionError::Overflow("batch fee sum").into())
}

impl Settlement {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        sponsors: BTreeMap<Identifier, Credits>,
        batch: &BatchTransition,
        form: TransitionForm,
        identity: &PartialIdentity,
        epoch: &Epoch,
        context: StateTransitionExecutionContext,
        trial: &Trial,
        block_info: &BlockInfo,
        platform_version: &PlatformVersion,
    ) -> Result<Self, Error> {
        let first = batch
            .first_transition()
            .ok_or(ExecutionError::CorruptedCodeExecution(
                "empty batch at settlement",
            ))?;
        let action = BumpIdentityDataContractNonceAction::from_batched_transition_ref(
            first,
            batch.owner_id(),
            batch.user_fee_increase(),
        );
        let mut overhead = context.fee_cost(platform_version)?;
        overhead.archive_fee = context.archive_fee(platform_version)?;
        let key = context.signing_key_limits();
        let bump = ExecutionEvent::create_from_state_transition_action(
            StateTransitionAction::BumpIdentityDataContractNonceAction(action),
            Some(identity.clone()),
            epoch,
            context,
            platform_version,
        )?;
        let ExecutionEvent::Paid { operations, .. } = &bump else {
            return Err(ExecutionError::CorruptedCodeExecution("missing batch nonce bump").into());
        };
        // Estimate against the state to which a refusal will rewind, before any write.
        let bump_estimate = trial.drive.apply_drive_operations(
            operations.clone(),
            false,
            block_info,
            Some(trial.tx),
            platform_version,
        )?;
        Ok(Self {
            sponsors,
            sponsor_order: vec![],
            payers: BTreeMap::new(),
            signer: identity.id,
            balance: identity
                .balance
                .ok_or(ExecutionError::CorruptedCodeExecution(
                    "missing signer balance",
                ))?,
            key,
            increase: batch.user_fee_increase(),
            overhead,
            bump,
            bump_estimate,
            principal: 0,
            measured: 0,
            estimated: 0,
            pending_compute: if form == TransitionForm::Split {
                batch.shielded_bundle_compute_fee(platform_version)?
            } else {
                0
            },
        })
    }

    fn bid(&self, processing: Credits) -> Credits {
        let mut fee = FeeResult::new_from_processing_fee(processing);
        fee.apply_user_fee_increase(self.increase);
        fee.processing_fee.saturating_sub(processing)
    }

    fn shortfall(&self, balance: Credits, budget: Credits) -> Option<ConsensusError> {
        if self.balance < balance {
            return Some(
                IdentityInsufficientBalanceError::new(self.signer, self.balance, balance).into(),
            );
        }
        let key = self.key?;
        let remaining = key.remaining_budget?;
        (remaining == 0 || remaining < budget).then(|| {
            StateError::IdentityPublicKeyBudgetExceededError(
                IdentityPublicKeyBudgetExceededError::new(
                    self.signer,
                    key.key_id,
                    remaining,
                    budget,
                ),
            )
            .into()
        })
    }

    /// The key must cover known charges and the bid. Only metered processing
    /// itself may overrun a budget. The nonce estimate belongs to refusal alone.
    fn refusal_condition(&self, next: Credits, rewind: Credits) -> Option<ConsensusError> {
        let processing = self
            .overhead
            .processing_fee
            .saturating_add(self.measured)
            .saturating_add(next)
            .saturating_add(self.pending_compute)
            .saturating_add(rewind)
            .saturating_add(self.bump_estimate.processing_fee);
        let required = self
            .bump_estimate
            .storage_fee
            .saturating_add(self.overhead.archive_fee)
            .saturating_add(self.bid(processing));
        self.shortfall(
            required.saturating_add(processing),
            required.saturating_add(rewind),
        )
    }

    /// Reserve legacy compute before verification. A split proof covers the
    /// whole batch, so its one provisional charge survives any earlier refusal,
    /// including a failure of the condition just before the bundle starts.
    pub fn before_item(
        &mut self,
        index: usize,
        item: &BatchTransition,
        form: TransitionForm,
        platform_version: &PlatformVersion,
    ) -> Result<Option<ConsensusError>, Error> {
        let compute = item.shielded_bundle_compute_fee(platform_version)?;
        let legacy = if form == TransitionForm::Legacy {
            compute
        } else {
            0
        };
        let rewind = if index == 0 {
            0
        } else {
            platform_version.fee_version.batch_rewind_fee
        };
        let error = self.refusal_condition(legacy, rewind);
        if error.is_none() && compute != 0 {
            // From this point only the transform's own metering decides the charge.
            self.pending_compute = 0;
        }
        Ok(error)
    }

    fn success_condition(&self) -> Option<ConsensusError> {
        let signer = self.payers.get(&self.signer);
        let bid = self.bid(
            self.estimated
                .saturating_add(self.overhead.processing_fee)
                .saturating_add(self.pending_compute),
        );
        let common = self
            .principal
            .saturating_add(signer.map_or(0, |s| s.actions))
            .saturating_add(self.overhead.archive_fee)
            .saturating_add(bid);
        let balance = common
            .saturating_add(self.overhead.processing_fee)
            .saturating_add(signer.map_or(0, |s| s.estimate.total_base_fee()));
        let budget = common
            .saturating_add(signer.map_or(0, |s| s.estimate.storage_fee))
            .saturating_add(signer.map_or(0, |s| s.fixed));
        self.shortfall(balance, budget)
    }

    pub fn apply<C: CoreRPCLike>(
        &mut self,
        platform: &Platform<C>,
        mut event: ExecutionEvent,
        trial: &mut Trial,
        block_info: &BlockInfo,
        platform_version: &PlatformVersion,
    ) -> Result<Option<ConsensusError>, Error> {
        if let ExecutionEvent::Paid {
            user_fee_increase, ..
        } = &mut event
        {
            *user_fee_increase = 0;
        }
        let validation =
            platform.estimate_batch_item(&event, block_info, Some(trial.tx), platform_version)?;
        if let Some(error) = validation.errors.first() {
            return Ok(Some(error.clone()));
        }
        let fees = validation.into_data()?;
        let ExecutionEvent::Paid {
            mut operations,
            execution_operations,
            action_fees,
            removed_balance,
            additional_fixed_fee_cost,
            added_to_balance_outputs: None,
            ..
        } = event
        else {
            return Err(
                ExecutionError::CorruptedCodeExecution("batch requires an identity payer").into(),
            );
        };
        let payer = fees.paying_sponsor.map_or(self.signer, |s| s.identity_id);
        operations.extend(action_fee_operations(payer, &action_fees)?);
        if DriveOperation::credit_mints(&operations) != 0 {
            return Err(
                ExecutionError::CorruptedCodeExecution("unexpected batch credit mint").into(),
            );
        }
        let actions = action_fees_total(&payer, &action_fees)?;
        let fixed = additional_fixed_fee_cost.unwrap_or_default();
        // The estimator includes the fixed cost once. Neither a bid nor a
        // refusal may include it in the metered processing base.
        let raw = fees
            .estimated_fee_result
            .processing_fee
            .checked_sub(fixed)
            .ok_or(ExecutionError::Overflow(
                "batch estimate without fixed fees",
            ))?;
        if fees.paying_sponsor.is_some() {
            record_gas_sponsor_as_storage_owner(&mut operations, payer);
            let balance =
                self.sponsors
                    .get_mut(&payer)
                    .ok_or(ExecutionError::CorruptedCodeExecution(
                        "missing sponsor reservation",
                    ))?;
            *balance = balance
                .checked_sub(sum(
                    fees.estimated_fee_result.checked_total_fee()?,
                    actions,
                )?)
                .ok_or(ExecutionError::Overflow("batch sponsor reservation"))?;
            if !self.payers.contains_key(&payer) {
                self.sponsor_order.push(payer);
            }
        }
        self.principal = sum(self.principal, removed_balance.unwrap_or_default())?;
        self.estimated = sum(self.estimated, raw)?;
        let totals = self.payers.entry(payer).or_default();
        totals.actions = sum(totals.actions, actions)?;
        totals.fixed = sum(totals.fixed, fixed)?;
        totals
            .estimate
            .checked_add_assign(fees.estimated_fee_result)?;
        if let Some(error) = self
            .success_condition()
            .or_else(|| self.refusal_condition(raw, platform_version.fee_version.batch_rewind_fee))
        {
            return Ok(Some(error));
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
        #[cfg(test)]
        {
            gross.processing_fee = sum(gross.processing_fee, take_batch_item_processing_overrun())?;
        }
        self.measured = sum(self.measured, gross.processing_fee)?;
        gross.processing_fee = sum(gross.processing_fee, fixed)?;
        self.payers
            .entry(payer)
            .or_default()
            .gross
            .checked_add_assign(gross)?;
        Ok(None)
    }

    pub fn success<C: CoreRPCLike>(
        mut self,
        platform: &Platform<C>,
        trial: &Trial,
        block_info: &BlockInfo,
        platform_version: &PlatformVersion,
    ) -> Result<Outcome, Error> {
        let mut estimate = self.overhead.clone();
        let all_sponsored = !self.payers.contains_key(&self.signer);
        let estimated_bid = self.bid(sum(self.estimated, self.overhead.processing_fee)?);
        let measured_bid = self.bid(sum(self.measured, self.overhead.processing_fee)?);
        estimate.processing_fee = sum(estimate.processing_fee, estimated_bid)?;
        let mut signer = self.payers.remove(&self.signer).unwrap_or_default();
        estimate.checked_add_assign(signer.estimate)?;
        // The signer always reserves the envelope. Only a sole sponsor can
        // absorb the shared processing, never the archive fee or the bid.
        let signer_processing = match self.sponsor_order.as_slice() {
            [only]
                if all_sponsored
                    && self
                        .sponsors
                        .get(only)
                        .is_some_and(|left| *left >= self.overhead.processing_fee) =>
            {
                let payer =
                    self.payers
                        .get_mut(only)
                        .ok_or(ExecutionError::CorruptedCodeExecution(
                            "missing batch sponsor",
                        ))?;
                payer.gross.processing_fee =
                    sum(payer.gross.processing_fee, self.overhead.processing_fee)?;
                0
            }
            _ => self.overhead.processing_fee,
        };
        let charged_overhead = FeeResult {
            processing_fee: signer_processing,
            ..self.overhead
        };
        let mut sponsors = Vec::with_capacity(self.sponsor_order.len());
        for id in self.sponsor_order {
            let payer = self
                .payers
                .remove(&id)
                .ok_or(ExecutionError::CorruptedCodeExecution(
                    "missing batch sponsor",
                ))?;
            estimate.checked_add_assign(payer.estimate)?;
            sponsors.push((id, payer.gross));
        }
        signer.gross.checked_add_assign(charged_overhead)?;
        signer.gross.processing_fee = sum(signer.gross.processing_fee, measured_bid)?;
        let actual = platform.execute_batch_settlement(
            BatchSettlement::Applied {
                sponsors,
                signer: self.signer,
                fee: signer.gross,
                principal_and_actions: sum(self.principal, signer.actions)?,
                key: self.key,
            },
            block_info,
            trial.tx,
            platform_version,
        )?;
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
        item: StateTransitionExecutionContext,
        index: usize,
        error: ConsensusError,
        trial: &Trial,
        block_info: &BlockInfo,
        platform_version: &PlatformVersion,
    ) -> Result<Outcome, Error> {
        let mut event = self.bump;
        let ExecutionEvent::Paid {
            execution_operations,
            ..
        } = &mut event
        else {
            return Err(ExecutionError::CorruptedCodeExecution("missing batch nonce bump").into());
        };
        execution_operations.extend(item.operations_consume());
        let rewind = if index == 0 {
            0
        } else {
            platform_version.fee_version.batch_rewind_fee
        };
        let prefix = sum(sum(self.measured, rewind)?, self.pending_compute)?;
        execution_operations.push(ValidationOperation::PrecalculatedOperation(
            FeeResult::new_from_processing_fee(prefix),
        ));
        #[cfg(test)]
        let direct = super::tests::CHECK_UNMARKED
            .replace(false)
            .then(|| event.clone());
        let actual_fees = platform.execute_batch_settlement(
            BatchSettlement::Refused(event),
            block_info,
            trial.tx,
            platform_version,
        )?;
        #[cfg(test)]
        if super::tests::FAIL_REFUSAL.replace(false) {
            return Err(ExecutionError::CorruptedCodeExecution(
                "injected refusal settlement error",
            )
            .into());
        }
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
            address_balance_changes: BTreeMap::new(),
        })
    }
}
