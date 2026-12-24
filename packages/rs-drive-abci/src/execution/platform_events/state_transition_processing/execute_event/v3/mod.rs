pub(in crate::execution::platform_events::state_transition_processing) mod batch;
mod refunds;

use self::refunds::filter_storage_refunds;
use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::platform_events::state_transition_processing::record_added_balance_outputs::AddedBalanceOutputsOrigin;
use crate::execution::platform_events::state_transition_processing::validate_fees_of_event::v2::{
    pool_fees, SettledFees,
};
use crate::execution::types::execution_event::ExecutionEvent;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::platform_types::event_execution_result::EventExecutionResult;
use crate::platform_types::event_execution_result::EventExecutionResult::{
    SuccessfulPaidExecution, UnpaidConsensusExecutionError, UnsuccessfulPaidExecution,
};
use crate::platform_types::platform::Platform;
use crate::rpc::core::CoreRPCLike;
use dpp::address_funds::fee_strategy::deduct_fee_from_inputs_and_outputs::deduct_fee_from_outputs_or_remaining_balance_of_inputs;
use dpp::address_funds::{AddressFundsFeeStrategy, PlatformAddress};
use dpp::balances::credits::CreditOperation;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::ConsensusError;
use dpp::fee::fee_result::{BalanceChange, FeeResult};
use dpp::fee::Credits;
use dpp::identity::PartialIdentity;
use dpp::prelude::{AddressNonce, ConsensusValidationResult, UserFeeIncrease};
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use drive::drive::identity::update::apply_balance_change_outcome::ApplyBalanceChangeOutcomeV0Methods;
use drive::grovedb::Transaction;
use drive::state_transition_action::batch::{
    action_fee_operations, action_fees_total, record_gas_sponsor_as_storage_owner,
};
use drive::util::batch::drive_op_batch::AddressFundsOperationType;
use drive::util::batch::DriveOperation;

#[cfg(test)]
use crate::execution::platform_events::state_transition_processing::test_fault_injection::inject_metered_overrun;
#[cfg(test)]
use crate::execution::platform_events::state_transition_processing::validate_fees_of_event::v2::refund_read_reservation;
use std::collections::BTreeMap;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// Meter and filter each write set before its refunds enter payer totals.
    pub(in crate::execution::platform_events::state_transition_processing) fn apply_writes_with_refunds_v3(
        &self,
        operations: Vec<DriveOperation>,
        block_info: &BlockInfo,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<FeeResult, Error> {
        #[cfg(test)]
        let reserved = refund_read_reservation(
            &self.drive,
            &operations,
            block_info,
            Some(transaction),
            platform_version,
        )?;
        let mut fee = self
            .drive
            .apply_drive_operations(
                operations,
                true,
                block_info,
                Some(transaction),
                platform_version,
            )
            .map_err(Error::Drive)?;

        #[cfg(test)]
        let before_refund_reads = fee.processing_fee;
        filter_storage_refunds(
            &mut fee,
            |id| {
                Ok(self
                    .drive
                    .fetch_identity_balance(id, Some(transaction), platform_version)?
                    .is_some())
            },
            platform_version,
        )?;

        #[cfg(test)]
        {
            let charged = fee.processing_fee - before_refund_reads;
            assert!(
                charged <= reserved,
                "storage refund reads cost {charged} credits but admission reserved {reserved}"
            );
        }

        Ok(fee)
    }

    /// Apply the writes and meter them once. A sponsored batch bills the signer's
    /// bid separately, before any fixed or archive charge enters the fee.
    #[allow(clippy::too_many_arguments)]
    fn apply_and_meter_v3(
        &self,
        operations: Vec<DriveOperation>,
        execution_operations: &[ValidationOperation],
        user_fee_increase: UserFeeIncrease,
        sponsored: bool,
        additional_fixed_fee_cost: Option<Credits>,
        archive_fee: Credits,
        block_info: &BlockInfo,
        transaction: &Transaction,
        block_credit_mints: &mut Credits,
        platform_version: &PlatformVersion,
    ) -> Result<(FeeResult, Credits), Error> {
        let credit_mints = DriveOperation::credit_mints(&operations);
        let mut fee = self.apply_writes_with_refunds_v3(
            operations,
            block_info,
            transaction,
            platform_version,
        )?;
        *block_credit_mints = block_credit_mints
            .checked_add(credit_mints)
            .ok_or(ProtocolError::Overflow("block credit mints"))?;

        ValidationOperation::add_many_to_fee_result(
            execution_operations,
            &mut fee,
            platform_version,
        )?;

        let processing_fee_before_increase = fee.processing_fee;
        fee.apply_user_fee_increase(user_fee_increase);
        // The signer chose the user fee increase, so the signer pays it. A sponsor pays the
        // gas as if none was chosen, and the increase leaves their fee for one of the
        // identity's own.
        let fee_increase_owed_by_identity = if sponsored {
            let user_fee_increase_amount = fee
                .processing_fee
                .saturating_sub(processing_fee_before_increase);
            fee.processing_fee = processing_fee_before_increase;
            user_fee_increase_amount
        } else {
            0
        };

        if let Some(additional_fixed_fee_cost) = additional_fixed_fee_cost {
            fee.processing_fee = fee
                .processing_fee
                .checked_add(additional_fixed_fee_cost)
                .ok_or(ProtocolError::Overflow("processing fee with fixed cost"))?;
        }

        fee.archive_fee = archive_fee;
        #[cfg(test)]
        inject_metered_overrun(&mut fee)?;
        Ok((fee, fee_increase_owed_by_identity))
    }

    #[allow(clippy::too_many_arguments)]
    fn pay_from_created_or_funded_identity_v3(
        &self,
        mut fee_validation_result: ConsensusValidationResult<FeeResult>,
        identity: PartialIdentity,
        operations: Vec<DriveOperation>,
        execution_operations: Vec<ValidationOperation>,
        user_fee_increase: UserFeeIncrease,
        additional_fixed_fee_cost: Option<Credits>,
        archive_fee: Credits,
        block_info: &BlockInfo,
        mut consensus_errors: Vec<ConsensusError>,
        transaction: &Transaction,
        block_credit_mints: &mut Credits,
        platform_version: &PlatformVersion,
    ) -> Result<EventExecutionResult, Error> {
        if fee_validation_result.is_valid_with_data() {
            let (individual_fee_result, _) = self.apply_and_meter_v3(
                operations,
                &execution_operations,
                user_fee_increase,
                false,
                additional_fixed_fee_cost,
                archive_fee,
                block_info,
                transaction,
                block_credit_mints,
                platform_version,
            )?;
            let balance_change = individual_fee_result.into_balance_change(identity.id)?;

            let outcome = self.drive.apply_balance_change_from_fee_to_identity(
                balance_change,
                block_info,
                Some(transaction),
                platform_version,
            )?;

            if consensus_errors.is_empty() {
                Ok(SuccessfulPaidExecution(
                    Some(fee_validation_result.into_data()?),
                    outcome.actual_fee_paid_owned(),
                ))
            } else {
                Ok(UnsuccessfulPaidExecution(
                    Some(fee_validation_result.into_data()?),
                    outcome.actual_fee_paid_owned(),
                    consensus_errors,
                ))
            }
        } else {
            consensus_errors.append(&mut fee_validation_result.errors);
            Ok(UnpaidConsensusExecutionError(consensus_errors))
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn pay_from_addresses_v3(
        &self,
        mut fee_validation_result: ConsensusValidationResult<FeeResult>,
        input_current_balances: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        added_to_balance_outputs: BTreeMap<PlatformAddress, Credits>,
        fee_strategy: AddressFundsFeeStrategy,
        operations: Vec<DriveOperation>,
        execution_operations: Vec<ValidationOperation>,
        user_fee_increase: UserFeeIncrease,
        additional_fixed_fee_cost: Option<Credits>,
        archive_fee: Credits,
        block_info: &BlockInfo,
        mut consensus_errors: Vec<ConsensusError>,
        transaction: &Transaction,
        mut address_balances_in_update: Option<&mut BTreeMap<PlatformAddress, CreditOperation>>,
        block_credit_mints: &mut Credits,
        platform_version: &PlatformVersion,
    ) -> Result<EventExecutionResult, Error> {
        if fee_validation_result.is_valid_with_data() {
            let (individual_fee_result, _) = self.apply_and_meter_v3(
                operations,
                &execution_operations,
                user_fee_increase,
                false,
                additional_fixed_fee_cost,
                archive_fee,
                block_info,
                transaction,
                block_credit_mints,
                platform_version,
            )?;
            // Address-input events have no identity to attribute storage refunds to, so their
            // metered ops must not free identity-attributed storage (`Shield` /
            // `IdentityCreateFromAddresses` only insert or overwrite). A non-empty `fee_refunds`
            // here would have no owner to refund at block fee distribution; assert it in debug/test
            // builds so any future op that frees such storage is caught before it can misbook.
            debug_assert!(
                individual_fee_result.fee_refunds.0.is_empty(),
                "PaidFromAddressInputs ops must not free identity-attributed storage (fee_refunds must be empty)"
            );

            // Walk the strategy once, charging exactly what all three pools receive.
            let total_fee = individual_fee_result.checked_total_fee()?;

            // Deduct fee from outputs or remaining balance of inputs according to strategy
            let fee_deduction_result = deduct_fee_from_outputs_or_remaining_balance_of_inputs(
                input_current_balances.clone(),
                added_to_balance_outputs.clone(),
                &fee_strategy,
                total_fee,
                platform_version,
            )?;

            // Defense in depth: the deduction min-caps each step, so an under-funded input set would
            // remove < `total_fee` from the inputs while the full `total_fee` is still booked to the
            // fee pools — minting the difference (`CorruptedCreditsNotBalanced` -> chain halt).
            // `validate_fees_of_event` runs on the same state immediately before execution, but it
            // prices the batch with the ESTIMATED cost model (`apply_drive_operations` with
            // `apply = false`) while `total_fee` here is the ACTUAL metered cost — so this guard
            // triggers whenever `estimated < actual` for a transition funded in between (the
            // mainnet evo1 stalls of 2026-08-14/15; the keyless commitment-tree append is skipped
            // in estimation, dashpay/grovedb#812). The invariant this guard actually enforces is
            // `estimated >= actual`. Note the ops were already applied above: an Err here leaves
            // this transition's writes in the block transaction. That is safe because the
            // processing loop rolls dropped transitions back while proposing (the 4.1.1 fix),
            // and a block that carries such a transition anyway is rejected wholesale by
            // process_proposal's unexpected_execution_results gate, discarding the round's
            // transaction along with the writes.
            if !fee_deduction_result.fee_fully_covered {
                return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                    "address-input fee not fully covered at execution; validate_fees_of_event should have rejected the under-funded transition",
                )));
            }

            let adjusted_inputs = fee_deduction_result.remaining_input_balances;
            let adjusted_outputs = fee_deduction_result.adjusted_outputs;

            // Now apply the fee adjustments to the state
            // For outputs: compare original with adjusted and remove the difference
            let mut fee_drive_operations = vec![];

            for (address, original_amount) in added_to_balance_outputs.iter() {
                let adjusted_amount = adjusted_outputs.get(address).copied().unwrap_or(0);
                if original_amount > &adjusted_amount {
                    let amount_to_remove = original_amount - adjusted_amount;
                    self.drive.remove_balance_from_address(
                        *address,
                        amount_to_remove,
                        &mut None,
                        &mut fee_drive_operations,
                        Some(transaction),
                        platform_version,
                    )?;

                    // Track the adjusted amount being added (after fee deduction)
                    if let Some(balance_updates) = address_balances_in_update.as_mut() {
                        let new_op = CreditOperation::AddToCredits(adjusted_amount);
                        balance_updates
                            .entry(*address)
                            .and_modify(|existing| {
                                *existing = match existing {
                                    // Set + Add = Set to combined value
                                    CreditOperation::SetCredits(set_val) => {
                                        CreditOperation::SetCredits(
                                            set_val.saturating_add(adjusted_amount),
                                        )
                                    }
                                    // Add + Add = saturating add
                                    CreditOperation::AddToCredits(add_val) => {
                                        CreditOperation::AddToCredits(
                                            add_val.saturating_add(adjusted_amount),
                                        )
                                    }
                                };
                            })
                            .or_insert(new_op);
                    }
                } else {
                    // No fee taken from this output, track the full amount being added
                    if let Some(balance_updates) = address_balances_in_update.as_mut() {
                        let new_op = CreditOperation::AddToCredits(adjusted_amount);
                        balance_updates
                            .entry(*address)
                            .and_modify(|existing| {
                                *existing = match existing {
                                    // Set + Add = Set to combined value
                                    CreditOperation::SetCredits(set_val) => {
                                        CreditOperation::SetCredits(
                                            set_val.saturating_add(adjusted_amount),
                                        )
                                    }
                                    // Add + Add = saturating add
                                    CreditOperation::AddToCredits(add_val) => {
                                        CreditOperation::AddToCredits(
                                            add_val.saturating_add(adjusted_amount),
                                        )
                                    }
                                };
                            })
                            .or_insert(new_op);
                    }
                }
            }

            // For inputs: compare original remaining balance with adjusted and remove the difference
            for (address, (nonce, original_remaining)) in input_current_balances.iter() {
                let adjusted_remaining = adjusted_inputs
                    .get(address)
                    .map(|(_, bal)| *bal)
                    .unwrap_or(0);
                if original_remaining > &adjusted_remaining {
                    // Fees were taken from this input, need to adjust the balance
                    self.drive.set_balance_to_address(
                        *address,
                        *nonce,
                        adjusted_remaining,
                        &mut None,
                        &mut fee_drive_operations,
                        platform_version,
                    )?;
                }

                // Always track the Set operation for input addresses, regardless of fee deduction
                // The input's balance was already set by the drive operations
                if let Some(balance_updates) = address_balances_in_update.as_mut() {
                    let new_op = CreditOperation::SetCredits(adjusted_remaining);
                    balance_updates
                        .entry(*address)
                        .and_modify(|existing| {
                            *existing = match existing {
                                // Set + Set = second Set wins
                                CreditOperation::SetCredits(_) => {
                                    CreditOperation::SetCredits(adjusted_remaining)
                                }
                                // Add + Set = Set (discard the Add)
                                CreditOperation::AddToCredits(_) => {
                                    CreditOperation::SetCredits(adjusted_remaining)
                                }
                            };
                        })
                        .or_insert(new_op);
                }
            }

            // Apply the fee adjustment operations
            if !fee_drive_operations.is_empty() {
                self.drive
                    .apply_batch_low_level_drive_operations(
                        None,
                        Some(transaction),
                        fee_drive_operations,
                        &mut vec![],
                        &platform_version.drive,
                    )
                    .map_err(Error::Drive)?;
            }

            if consensus_errors.is_empty() {
                Ok(SuccessfulPaidExecution(
                    Some(fee_validation_result.into_data()?),
                    individual_fee_result,
                ))
            } else {
                Ok(UnsuccessfulPaidExecution(
                    Some(fee_validation_result.into_data()?),
                    individual_fee_result,
                    consensus_errors,
                ))
            }
        } else {
            consensus_errors.append(&mut fee_validation_result.errors);
            Ok(UnpaidConsensusExecutionError(consensus_errors))
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn execute_event_v3(
        &self,
        mut event: ExecutionEvent,
        mut consensus_errors: Vec<ConsensusError>,
        block_info: &BlockInfo,
        transaction: &Transaction,
        address_balances_in_update: Option<&mut BTreeMap<PlatformAddress, CreditOperation>>,
        block_credit_mints: &mut Credits,
        platform_version: &PlatformVersion,
    ) -> Result<EventExecutionResult, Error> {
        if matches!(
            &event,
            ExecutionEvent::PaidFixedCost { .. } | ExecutionEvent::Free { .. }
        ) {
            return self.execute_event_v2(
                event,
                consensus_errors,
                block_info,
                transaction,
                address_balances_in_update,
                block_credit_mints,
                platform_version,
            );
        }
        // The sponsor pays for a valid batch only; fee validation below must judge the same
        // event execution charges, so the sponsor leaves the event before either sees it.
        if let ExecutionEvent::Paid { gas_sponsor, .. } = &mut event {
            if !consensus_errors.is_empty() {
                *gas_sponsor = None;
            }
            return self.execute_paid_v3(
                event,
                consensus_errors,
                block_info,
                transaction,
                address_balances_in_update,
                block_credit_mints,
                platform_version,
            );
        }

        let mut fee_validation_result =
            self.validate_fees_of_event(&event, block_info, Some(transaction), platform_version)?;
        match &event {
            ExecutionEvent::PaidFromAssetLockToPool { .. } => {
                fee_validation_result.errors.append(&mut consensus_errors);
                if !fee_validation_result.errors.is_empty() {
                    return Ok(UnpaidConsensusExecutionError(fee_validation_result.errors));
                }
            }
            // Only the duplicate-key fallback commits the spend on a failed create.
            ExecutionEvent::PaidFromShieldedPool {
                chargeable_failure: false,
                ..
            } if !consensus_errors.is_empty() => {
                tracing::error!(
                    "a non-fallback PaidFromShieldedPool carried consensus errors, rejecting \
                     unpaid (no spend committed, proposer not paid)"
                );
                return Ok(UnpaidConsensusExecutionError(consensus_errors));
            }
            _ => {}
        }
        match event {
            ExecutionEvent::PaidFromAssetLock {
                archive_fee,
                identity,
                operations,
                execution_operations,
                user_fee_increase,
                ..
            } => self.pay_from_created_or_funded_identity_v3(
                fee_validation_result,
                identity,
                operations,
                execution_operations,
                user_fee_increase,
                None,
                archive_fee,
                block_info,
                consensus_errors,
                transaction,
                block_credit_mints,
                platform_version,
            ),
            ExecutionEvent::PaidFromAddressInputs {
                archive_fee,
                input_current_balances,
                added_to_balance_outputs,
                fee_strategy,
                operations,
                execution_operations,
                additional_fixed_fee_cost,
                user_fee_increase,
                ..
            } => self.pay_from_addresses_v3(
                fee_validation_result,
                input_current_balances,
                added_to_balance_outputs,
                fee_strategy,
                operations,
                execution_operations,
                user_fee_increase,
                additional_fixed_fee_cost,
                archive_fee,
                block_info,
                consensus_errors,
                transaction,
                address_balances_in_update,
                block_credit_mints,
                platform_version,
            ),
            ExecutionEvent::PaidFromAssetLockWithoutIdentity { operations, .. } => {
                if !fee_validation_result.is_valid() {
                    consensus_errors.append(&mut fee_validation_result.errors);
                    return Ok(UnpaidConsensusExecutionError(consensus_errors));
                }
                // The charge was fixed when the action reserved the archive fee.
                let fee = fee_validation_result.into_data()?;
                let credit_mints = DriveOperation::credit_mints(&operations);
                // Drive consumes the batch. Keep the converter's final debits, including
                // exhausted inputs, and publish them only once the writes succeed.
                let debits: Vec<_> = operations
                    .iter()
                    .filter_map(|op| match op {
                        DriveOperation::AddressFundsOperation(
                            AddressFundsOperationType::SetBalanceToAddress {
                                address, balance, ..
                            },
                        ) => Some((*address, CreditOperation::SetCredits(*balance))),
                        _ => None,
                    })
                    .collect();
                self.drive
                    .apply_drive_operations(
                        operations,
                        true,
                        block_info,
                        Some(transaction),
                        platform_version,
                    )
                    .map_err(Error::Drive)?;

                *block_credit_mints = block_credit_mints
                    .checked_add(credit_mints)
                    .ok_or(ProtocolError::Overflow("block credit mints"))?;

                if let Some(updates) = address_balances_in_update {
                    updates.extend(debits);
                }

                if consensus_errors.is_empty() {
                    Ok(SuccessfulPaidExecution(None, fee))
                } else {
                    Ok(UnsuccessfulPaidExecution(None, fee, consensus_errors))
                }
            }
            ExecutionEvent::PaidFromShieldedPoolToNewIdentity {
                archive_fee,
                identity,
                operations,
                execution_operations,
                additional_fixed_fee_cost,
                ..
            } => self.pay_from_created_or_funded_identity_v3(
                fee_validation_result,
                identity,
                operations,
                execution_operations,
                0,
                additional_fixed_fee_cost,
                archive_fee,
                block_info,
                consensus_errors,
                transaction,
                block_credit_mints,
                platform_version,
            ),
            ExecutionEvent::PaidFromShieldedPool {
                operations,
                fees_to_add_to_pool,
                archive_fee,
                added_to_balance_outputs,
                ..
            }
            | ExecutionEvent::PaidFromAssetLockToPool {
                operations,
                fees_to_add_to_pool,
                archive_fee,
                added_to_balance_outputs,
                ..
            } => {
                let credit_mints = DriveOperation::credit_mints(&operations);
                let applied = self.drive.apply_drive_operations(
                    operations,
                    true,
                    block_info,
                    Some(transaction),
                    platform_version,
                )?;
                *block_credit_mints = block_credit_mints.saturating_add(credit_mints);
                self.record_added_balance_outputs(
                    address_balances_in_update,
                    added_to_balance_outputs,
                    AddedBalanceOutputsOrigin::ShieldedSpend,
                    platform_version,
                )?;
                let fees = pool_fees(fees_to_add_to_pool, archive_fee, applied.storage_fee)?;
                if consensus_errors.is_empty() {
                    Ok(SuccessfulPaidExecution(None, fees))
                } else {
                    Ok(UnsuccessfulPaidExecution(None, fees, consensus_errors))
                }
            }
            _ => Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                "unexpected event after fee settlement",
            ))),
        }
    }

    /// Settle the signer and sponsor together so the archive fee follows the chosen payer.
    #[allow(clippy::too_many_arguments)]
    fn execute_paid_v3(
        &self,
        event: ExecutionEvent,
        mut consensus_errors: Vec<ConsensusError>,
        block_info: &BlockInfo,
        transaction: &Transaction,
        address_balances_in_update: Option<&mut BTreeMap<PlatformAddress, CreditOperation>>,
        block_credit_mints: &mut Credits,
        platform_version: &PlatformVersion,
    ) -> Result<EventExecutionResult, Error> {
        let mut fee_validation_result =
            self.settle_fees_of_event_v2(&event, block_info, Some(transaction), platform_version)?;

        let ExecutionEvent::Paid {
            identity,
            removed_balance,
            added_to_balance_outputs,
            operations,
            execution_operations,
            additional_fixed_fee_cost,
            user_fee_increase,
            signing_key_limits,
            gas_sponsor: _,
            action_fees,
            archive_fee,
        } = event
        else {
            return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                "the event was matched above as paid by an identity",
            )));
        };

        let result = if fee_validation_result.is_valid_with_data() {
            // Charge the payer fee validation settled on, so validation and execution never
            // name different payers.
            let SettledFees {
                estimated_fee_result,
                paying_sponsor,
            } = fee_validation_result.into_data()?;
            let payer_id = paying_sponsor
                .map(|gas_sponsor| gas_sponsor.identity_id)
                .unwrap_or(identity.id);

            // Whoever pays the gas pays the document action fees: they leave the payer's
            // balance for the contract's fee pots in the same batch as the documents, which
            // merges them with any other write of that balance (a purchase price, a voting
            // fund, a sale to a sponsoring contract owner). They are no part of the fee below,
            // which goes to the fee pools.
            //
            // They are a price the contract set, like the price of a purchase, and move as that
            // principal does: with the operations, before the gas is metered and debited. Fee
            // validation admitted the batch only with a balance covering them and the estimated
            // gas, so should the metered gas ever exceed its estimate, what falls short is the
            // gas, by the rule that already governs a principal, and never the pots against
            // credits that were not there.
            let mut operations = operations;
            operations.extend(action_fee_operations(payer_id, &action_fees)?);
            if let Some(gas_sponsor) = paying_sponsor {
                record_gas_sponsor_as_storage_owner(&mut operations, gas_sponsor.identity_id);
            }
            let action_fees_owed_by_identity = if paying_sponsor.is_some() {
                0
            } else {
                action_fees_total(&identity.id, &action_fees)?
            };

            let (individual_fee_result, fee_increase_owed_by_identity) = self.apply_and_meter_v3(
                operations,
                &execution_operations,
                user_fee_increase,
                paying_sponsor.is_some(),
                additional_fixed_fee_cost,
                archive_fee,
                block_info,
                transaction,
                block_credit_mints,
                platform_version,
            )?;
            let balance_change = individual_fee_result.into_balance_change(payer_id)?;

            let fee_owed_by_identity = if paying_sponsor.is_some() {
                fee_increase_owed_by_identity
            } else {
                match balance_change.change() {
                    BalanceChange::RemoveFromBalance {
                        desired_removed_balance,
                        ..
                    } => *desired_removed_balance,
                    BalanceChange::AddToBalance(_) | BalanceChange::NoBalanceChange => 0,
                }
            };
            let spent_from_key_budget = removed_balance
                .unwrap_or_default()
                .checked_add(action_fees_owed_by_identity)
                .and_then(|amount| amount.checked_add(fee_owed_by_identity))
                .ok_or(ProtocolError::Overflow("signing key budget debit"))?;

            let mut actual_fee_paid = self
                .drive
                .apply_balance_change_from_fee_to_identity(
                    balance_change,
                    block_info,
                    Some(transaction),
                    platform_version,
                )?
                .actual_fee_paid_owned();

            if fee_increase_owed_by_identity > 0 {
                let fee_increase_paid = self
                    .drive
                    .apply_balance_change_from_fee_to_identity(
                        // Processing alone sets archive_fee to zero, so conversion cannot return Err.
                        FeeResult::new_from_processing_fee(fee_increase_owed_by_identity)
                            .into_balance_change(identity.id)?,
                        block_info,
                        Some(transaction),
                        platform_version,
                    )?
                    .actual_fee_paid_owned();
                actual_fee_paid.checked_add_assign(fee_increase_paid)?;
            }

            if let Some(signing_key_limits) =
                signing_key_limits.filter(|limits| limits.remaining_budget.is_some())
            {
                self.drive.deduct_from_identity_key_budget(
                    identity.id.to_buffer(),
                    signing_key_limits.key_id,
                    spent_from_key_budget,
                    Some(transaction),
                    platform_version,
                )?;
            }

            // Only an executed event moved anything. No transition a limited key may sign has
            // address outputs today, so this records nothing; it must not start to for an event
            // that was refused.
            self.record_added_balance_outputs(
                address_balances_in_update,
                added_to_balance_outputs,
                AddedBalanceOutputsOrigin::Transparent,
                platform_version,
            )?;

            if consensus_errors.is_empty() {
                SuccessfulPaidExecution(Some(estimated_fee_result), actual_fee_paid)
            } else {
                UnsuccessfulPaidExecution(
                    Some(estimated_fee_result),
                    actual_fee_paid,
                    consensus_errors,
                )
            }
        } else {
            consensus_errors.append(&mut fee_validation_result.errors);
            UnpaidConsensusExecutionError(consensus_errors)
        };

        Ok(result)
    }
}
