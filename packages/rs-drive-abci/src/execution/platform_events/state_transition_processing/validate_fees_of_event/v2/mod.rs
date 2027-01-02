mod refunds;

pub(in crate::execution::platform_events::state_transition_processing) use self::refunds::refund_read_reservation;
use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::execution_event::ExecutionEvent;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::validation::state_transition::spendable_after_top_up;
use crate::platform_types::platform::Platform;
use crate::rpc::core::CoreRPCLike;
use dpp::address_funds::fee_strategy::deduct_fee_from_inputs_and_outputs::deduct_fee_from_outputs_or_remaining_balance_of_inputs;
use dpp::balances::credits::MAX_CREDITS;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::basic::identity::IdentityAssetLockTransactionOutPointNotEnoughBalanceError;
use dpp::consensus::signature::PublicKeyExpiredError;
use dpp::consensus::state::address_funds::AddressesNotEnoughFundsError;
use dpp::consensus::state::identity::gas_sponsor_insufficient_balance_error::GasSponsorInsufficientBalanceError;
use dpp::consensus::state::identity::identity_public_key_budget_exceeded_error::IdentityPublicKeyBudgetExceededError;
use dpp::consensus::state::identity::IdentityInsufficientBalanceError;
use dpp::consensus::state::shielded::invalid_shielded_proof_error::InvalidShieldedProofError;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::fee::fee_result::FeeResult;
use dpp::fee::Credits;
use dpp::platform_value::Identifier;
use dpp::prelude::ConsensusValidationResult;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::batch::{
    action_fee_operations, action_fees_total, ResolvedDocumentActionFee, ResolvedGasSponsor,
};
use drive::util::batch::drive_op_batch::ContractFeePotOperationType;
use drive::util::batch::DriveOperation;

/// Reserve the byte charge first. Storage comes out of the remaining flat fee.
pub(in crate::execution::platform_events::state_transition_processing) fn pool_fees(
    total: Credits,
    archive_fee: Credits,
    storage: Credits,
) -> Result<FeeResult, Error> {
    let rest = total.checked_sub(archive_fee).ok_or(Error::Execution(
        ExecutionError::CorruptedCodeExecution("pool fee does not cover the archive fee"),
    ))?;
    let storage_fee = storage.min(rest);
    Ok(FeeResult {
        archive_fee,
        storage_fee,
        processing_fee: rest - storage_fee,
        ..Default::default()
    })
}

/// What a state transition needs to find in the budget of the key that signed it.
///
/// A budget caps what a key can take from its identity, with one allowance: the metered
/// processing fee may take it over, because that fee is only known once the transition has run
/// and is bounded by what one transition can do. Everything else must fit in what is left:
///
/// * `removed_balance`: credits the transition moves out of the identity (a document purchase,
///   a prefunded voting balance);
/// * the storage and archive fees;
/// * `additional_fixed_fee_cost`: fees priced up front, such as a contract registration;
/// * `user_fee_increase_amount`: the part of the processing fee the signer chose to add.
fn required_from_key_budget(
    removed_balance: Option<Credits>,
    storage_fee: Credits,
    archive_fee: Credits,
    additional_fixed_fee_cost: Option<Credits>,
    user_fee_increase_amount: Credits,
) -> Credits {
    removed_balance
        .unwrap_or_default()
        .saturating_add(storage_fee)
        .saturating_add(archive_fee)
        .saturating_add(additional_fixed_fee_cost.unwrap_or_default())
        .saturating_add(user_fee_increase_amount)
}

/// Whether the gas sponsor pays: their balance covers the gas estimated with them paying, less
/// the user fee increase the signer pays, and the document action fees they owe. Whoever pays
/// the gas pays the action fees, so this is the one question; execution charges whoever fee
/// validation settled on by it ([`SettledFees`]).
fn gas_sponsor_pays(
    gas_sponsor: &ResolvedGasSponsor,
    required_gas: Credits,
    action_fees: &[ResolvedDocumentActionFee],
) -> Result<bool, ProtocolError> {
    Ok(gas_sponsor.covers(required_from_gas_sponsor(
        gas_sponsor,
        required_gas,
        action_fees,
    )?))
}

/// What the gas sponsor's balance has to cover: the estimated gas less the user fee increase,
/// and the document action fees they would owe.
fn required_from_gas_sponsor(
    gas_sponsor: &ResolvedGasSponsor,
    required_gas: Credits,
    action_fees: &[ResolvedDocumentActionFee],
) -> Result<Credits, ProtocolError> {
    Ok(required_gas.saturating_add(action_fees_total(&gas_sponsor.identity_id, action_fees)?))
}

/// What fee validation settled on for an event: the gas estimated for the payer, and the gas
/// sponsor who pays it and the document action fees, if one does. Execution charges this payer
/// rather than asking again, so fee validation and execution never name different payers. A
/// sponsor pays the gas less the user fee increase, which the identity pays.
#[derive(Debug, Clone)]
pub(in crate::execution::platform_events::state_transition_processing) struct SettledFees {
    /// The gas estimated for the payer, the user fee increase included
    pub estimated_fee_result: FeeResult,
    /// The gas sponsor who pays; `None` when the identity pays
    pub paying_sponsor: Option<ResolvedGasSponsor>,
}

impl SettledFees {
    fn paid_by_the_identity(estimated_fee_result: FeeResult) -> Self {
        SettledFees {
            estimated_fee_result,
            paying_sponsor: None,
        }
    }
}

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// Fee validation v2, as [`Platform::settle_fees_of_event_v2`] settles it, with the payer
    /// left out.
    pub(super) fn validate_fees_of_event_v2(
        &self,
        event: &ExecutionEvent,
        block_info: &BlockInfo,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<FeeResult>, Error> {
        Ok(self
            .settle_fees_of_event_v2(event, block_info, transaction, platform_version)?
            .map(|settled_fees| settled_fees.estimated_fee_result))
    }

    /// Resolve the payer once. The sponsor covers the archive fee with the gas,
    /// while the signer always funds the principal and any processing bid.
    pub(in crate::execution::platform_events::state_transition_processing) fn settle_fees_of_event_v2(
        &self,
        event: &ExecutionEvent,
        block_info: &BlockInfo,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<SettledFees>, Error> {
        let ExecutionEvent::Paid {
            archive_fee,
            identity,
            removed_balance,
            operations,
            execution_operations,
            additional_fixed_fee_cost,
            user_fee_increase,
            signing_key_limits,
            gas_sponsor,
            action_fees,
            ..
        } = event
        else {
            return Ok(self
                .validate_other_fees_v2(event, block_info, transaction, platform_version)?
                .map(SettledFees::paid_by_the_identity));
        };

        // A refusal: nobody is charged, so it names no sponsor.
        let refused = |estimated_fee_result: FeeResult, error: ConsensusError| {
            ConsensusValidationResult::new_with_data_and_errors(
                SettledFees::paid_by_the_identity(estimated_fee_result),
                vec![error],
            )
        };

        if let Some(signing_key_limits) = signing_key_limits {
            if let Some(expires_at) = signing_key_limits.expires_at {
                if block_info.time_ms >= expires_at {
                    return Ok(refused(
                        FeeResult::default(),
                        PublicKeyExpiredError::new(
                            signing_key_limits.key_id,
                            expires_at,
                            block_info.time_ms,
                        )
                        .into(),
                    ));
                }
            }
        }

        let balance =
            identity
                .balance
                .ok_or(Error::Execution(ExecutionError::CorruptedCodeExecution(
                    "partial identity info with no balance in paid execution event",
                )))?;
        let principal = removed_balance.unwrap_or_default();
        let identity_action_fees = action_fees_total(&identity.id, action_fees)?;

        // What the batch is estimated to cost with `action_fee_operations` charging its action
        // fees, merged with the batch's own operations as execution applies them; and the part
        // of the processing fee the user fee increase adds.
        let estimate_charging = |action_fee_operations: Vec<DriveOperation<'static>>|
         -> Result<(FeeResult, Credits), Error> {
            let mut operations = operations.clone();
            operations.extend(action_fee_operations);
            let mut estimated_fee_result = self.estimate_drive_writes_v2(
                operations,
                block_info,
                transaction,
                platform_version,
            )?;
            ValidationOperation::add_many_to_fee_result(
                execution_operations,
                &mut estimated_fee_result,
                platform_version,
            )?;
            estimated_fee_result.archive_fee = *archive_fee;
            let base_processing_fee = estimated_fee_result.processing_fee;
            estimated_fee_result.apply_user_fee_increase(*user_fee_increase);
            let user_fee_increase_amount = estimated_fee_result
                .processing_fee
                .saturating_sub(base_processing_fee);
            // The fixed charge is part of gas, but the signer's bid only scales metered work.
            estimated_fee_result.processing_fee = estimated_fee_result
                .processing_fee
                .saturating_add(additional_fixed_fee_cost.unwrap_or_default());
            Ok((estimated_fee_result, user_fee_increase_amount))
        };
        // What the batch is estimated to cost when `payer_id` pays its gas, and so its action
        // fees, charged by the operations execution appends.
        let estimate_paid_by = |payer_id: Identifier| -> Result<(FeeResult, Credits), Error> {
            estimate_charging(action_fee_operations(payer_id, action_fees)?)
        };
        let insufficient_balance = |estimated_fee_result: FeeResult, required: Credits| {
            refused(
                estimated_fee_result,
                StateError::IdentityInsufficientBalanceError(
                    IdentityInsufficientBalanceError::new(identity.id, balance, required),
                )
                .into(),
            )
        };
        // The refusal of a budgeted signing key with less than `required_budget` left.
        // Signature validation already refuses a spent budget; the zero check keeps a
        // transition that requires nothing from slipping through on an empty one.
        let key_budget_exceeded = |required_budget: Credits| -> Option<ConsensusError> {
            let signing_key_limits = signing_key_limits.as_ref()?;
            let remaining_budget = signing_key_limits.remaining_budget?;
            (remaining_budget == 0 || required_budget > remaining_budget).then(|| {
                StateError::IdentityPublicKeyBudgetExceededError(
                    IdentityPublicKeyBudgetExceededError::new(
                        identity.id,
                        signing_key_limits.key_id,
                        remaining_budget,
                        required_budget,
                    ),
                )
                .into()
            })
        };

        // The identity funds the principal itself, whoever pays the gas.
        if balance < principal {
            return Ok(insufficient_balance(FeeResult::default(), principal));
        }

        // The sponsor is judged on the batch as it runs when they pay: estimated with the
        // action fees they owe: a sponsor is the contract owner, so never an owner part, except
        // on a contract that declares fee shares, whose owner pot belongs to the holders of the
        // shares (`ResolvedDocumentActionFee::owed_by` decides, here and at execution).
        // The user fee increase is the signer's choice, so the signer pays it and the sponsor
        // pays the gas as if none was chosen.
        //
        // The action fees are known without an estimate, so whether the sponsor holds them is
        // settled first, as it is for the identity below: a sponsor that does not hold them
        // does not pay, and the writes that would charge them are never estimated as they are.
        // A fee nobody holds may be one a pot cannot take (a moderators part or, on a contract
        // with fee shares, an owner part declared at the most credits there are), and Drive
        // refuses that write, estimated or applied, with an internal error.
        if let Some(gas_sponsor) = gas_sponsor {
            let sponsor_action_fees = action_fees_total(&gas_sponsor.identity_id, action_fees)?;
            let holds_the_action_fees = gas_sponsor.covers(sponsor_action_fees);
            // A sponsor that does not hold the fees and is not insisted on is passed over
            // without an estimate: the identity pays.
            if holds_the_action_fees || gas_sponsor.strict {
                let (estimated_fee_result, user_fee_increase_amount) = if holds_the_action_fees {
                    estimate_paid_by(gas_sponsor.identity_id)?
                } else {
                    // Only to name what the sponsor's balance would have to cover: the gas of
                    // the same writes, each pot taking no more than it has room for.
                    estimate_charging(self.action_fee_operations_the_pots_can_take_v2(
                        gas_sponsor.identity_id,
                        action_fees,
                        transaction,
                        platform_version,
                    )?)?
                };
                let required_balance = estimated_fee_result
                    .processing_fee
                    .saturating_sub(user_fee_increase_amount)
                    .saturating_add(estimated_fee_result.storage_fee)
                    .saturating_add(estimated_fee_result.archive_fee);
                if holds_the_action_fees
                    && gas_sponsor_pays(gas_sponsor, required_balance, action_fees)?
                {
                    // The identity funds the principal and the fee increase, and its key's
                    // budget has to cover both.
                    let required_from_identity = principal.saturating_add(user_fee_increase_amount);
                    if balance < required_from_identity {
                        return Ok(insufficient_balance(
                            estimated_fee_result,
                            required_from_identity,
                        ));
                    }
                    return Ok(
                        match key_budget_exceeded(required_from_key_budget(
                            Some(principal),
                            0,
                            0,
                            None,
                            user_fee_increase_amount,
                        )) {
                            Some(error) => refused(estimated_fee_result, error),
                            None => ConsensusValidationResult::new_with_data(SettledFees {
                                estimated_fee_result,
                                paying_sponsor: Some(*gas_sponsor),
                            }),
                        },
                    );
                }
                if gas_sponsor.strict {
                    return Ok(refused(
                        estimated_fee_result,
                        StateError::GasSponsorInsufficientBalanceError(
                            GasSponsorInsufficientBalanceError::new(
                                gas_sponsor.identity_id,
                                gas_sponsor.balance,
                                required_from_gas_sponsor(
                                    gas_sponsor,
                                    required_balance,
                                    action_fees,
                                )?,
                            ),
                        )
                        .into(),
                    ));
                }
            }
        }

        // The identity pays the gas, and with it the action fees it owes. Those are known
        // without an estimate and refused first, so the removal the estimate merges for the
        // identity never takes more than its balance, the most an estimate lets it take.
        let balance_after_principal_operation = balance - principal;
        if balance_after_principal_operation < identity_action_fees {
            return Ok(insufficient_balance(
                FeeResult::default(),
                principal.saturating_add(identity_action_fees),
            ));
        }
        let (estimated_fee_result, user_fee_increase_amount) = estimate_paid_by(identity.id)?;
        let required_balance = estimated_fee_result
            .total_base_fee()
            .saturating_add(identity_action_fees);
        if balance_after_principal_operation < required_balance {
            return Ok(insufficient_balance(
                estimated_fee_result,
                required_balance.saturating_add(principal),
            ));
        }
        // The action fees leave the identity like a principal does.
        if let Some(error) = key_budget_exceeded(required_from_key_budget(
            Some(principal.saturating_add(identity_action_fees)),
            estimated_fee_result.storage_fee,
            *archive_fee,
            *additional_fixed_fee_cost,
            user_fee_increase_amount,
        )) {
            return Ok(refused(estimated_fee_result, error));
        }

        Ok(ConsensusValidationResult::new_with_data(
            SettledFees::paid_by_the_identity(estimated_fee_result),
        ))
    }

    /// The operations that charge `action_fees` to `payer_id`, for an estimate of what they
    /// cost when the payer does not hold them: [`action_fee_operations`], with what each pot
    /// receives held to what the pot has room for.
    ///
    /// A pot takes a fee only while it stays below the most credits a balance holds, and Drive
    /// refuses a write that would take it there, also when the write is only estimated, since
    /// the estimate reads the pot. A fee its payer holds always fits: the pot and the payer's
    /// balance are both counted in the total of all credits, which stays below that maximum.
    /// A fee nobody holds may not fit, so the estimate that only names what a sponsor's
    /// balance would have to cover is made of writes the pots can take. The pot is read here
    /// as the estimate reads it, and like every read of an estimate it is not billed: a refusal
    /// is free, or in a batch charged for the nonce, the items before it and the rewind, never
    /// from an estimate. A fee that fits is estimated exactly as it would be charged,
    /// so the amount named for it is the one an estimate of the fee itself gives.
    fn action_fee_operations_the_pots_can_take_v2(
        &self,
        payer_id: Identifier,
        action_fees: &[ResolvedDocumentActionFee],
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<DriveOperation<'static>>, Error> {
        let mut operations = action_fee_operations(payer_id, action_fees)?;
        for operation in &mut operations {
            if let DriveOperation::ContractFeePotOperation(
                ContractFeePotOperationType::AddToPot {
                    contract_id,
                    pot,
                    amount,
                },
            ) = operation
            {
                let held = self.drive.fetch_contract_fee_pot_credits(
                    *contract_id,
                    *pot,
                    transaction,
                    platform_version,
                )?;
                // As for every balance, the maximum itself is not reached.
                let room = MAX_CREDITS.saturating_sub(held).saturating_sub(1);
                *amount = (*amount).min(room);
            }
        }
        Ok(operations)
    }

    fn estimate_drive_writes_v2(
        &self,
        operations: Vec<DriveOperation>,
        block_info: &BlockInfo,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<FeeResult, Error> {
        let reservation = refund_read_reservation(
            &self.drive,
            &operations,
            block_info,
            transaction,
            platform_version,
        )?;
        let mut fee = self.drive.apply_drive_operations(
            operations,
            false,
            block_info,
            transaction,
            platform_version,
        )?;
        fee.processing_fee =
            fee.processing_fee
                .checked_add(reservation)
                .ok_or(ProtocolError::Overflow(
                    "processing fee with storage refund reads",
                ))?;
        Ok(fee)
    }

    fn validate_other_fees_v2(
        &self,
        event: &ExecutionEvent,
        block_info: &BlockInfo,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<FeeResult>, Error> {
        let estimate = |operations: &[DriveOperation],
                        validation: &[ValidationOperation],
                        increase,
                        fixed,
                        archive_fee|
         -> Result<FeeResult, Error> {
            let mut fee = self.estimate_drive_writes_v2(
                operations.to_vec(),
                block_info,
                transaction,
                platform_version,
            )?;
            ValidationOperation::add_many_to_fee_result(validation, &mut fee, platform_version)?;
            fee.apply_user_fee_increase(increase);
            fee.processing_fee = fee
                .processing_fee
                .checked_add(fixed)
                .ok_or(ProtocolError::Overflow("processing fee with fixed cost"))?;
            fee.archive_fee = archive_fee;
            Ok(fee)
        };
        let funded_identity = |id, balance, fee: FeeResult| {
            let required = fee.total_base_fee();
            if balance >= required {
                ConsensusValidationResult::new_with_data(fee)
            } else {
                ConsensusValidationResult::new_with_data_and_errors(
                    fee,
                    vec![IdentityInsufficientBalanceError::new(id, balance, required).into()],
                )
            }
        };
        match event {
            ExecutionEvent::PaidFromAssetLock {
                identity,
                added_balance,
                operations,
                execution_operations,
                user_fee_increase,
                archive_fee,
            } => {
                let spendable = if *added_balance == 0 {
                    identity.balance.ok_or(Error::Execution(
                        ExecutionError::CorruptedCodeExecution(
                            "missing balance on identity creation",
                        ),
                    ))?
                } else {
                    spendable_after_top_up(
                        &self.drive,
                        identity.id,
                        *added_balance,
                        transaction,
                        platform_version,
                    )?
                };
                let fee = estimate(
                    operations,
                    execution_operations,
                    *user_fee_increase,
                    0,
                    *archive_fee,
                )?;
                Ok(funded_identity(identity.id, spendable, fee))
            }
            ExecutionEvent::PaidFromShieldedPoolToNewIdentity {
                identity,
                denomination,
                operations,
                execution_operations,
                additional_fixed_fee_cost,
                archive_fee,
            } => {
                let fee = estimate(
                    operations,
                    execution_operations,
                    0,
                    additional_fixed_fee_cost.unwrap_or_default(),
                    *archive_fee,
                )?;
                Ok(funded_identity(identity.id, *denomination, fee))
            }
            ExecutionEvent::PaidFromAddressInputs {
                input_current_balances,
                added_to_balance_outputs,
                fee_strategy,
                operations,
                execution_operations,
                additional_fixed_fee_cost,
                user_fee_increase,
                archive_fee,
            } => {
                let fee = estimate(
                    operations,
                    execution_operations,
                    *user_fee_increase,
                    additional_fixed_fee_cost.unwrap_or_default(),
                    *archive_fee,
                )?;
                let required = fee.checked_total_fee()?;
                let deduction = deduct_fee_from_outputs_or_remaining_balance_of_inputs(
                    input_current_balances.clone(),
                    added_to_balance_outputs.clone(),
                    fee_strategy,
                    required,
                    platform_version,
                )?;
                if deduction.fee_fully_covered {
                    Ok(ConsensusValidationResult::new_with_data(fee))
                } else {
                    Ok(ConsensusValidationResult::new_with_data_and_errors(
                        fee,
                        vec![AddressesNotEnoughFundsError::new(
                            input_current_balances.clone(),
                            required,
                        )
                        .into()],
                    ))
                }
            }
            ExecutionEvent::PaidFromAssetLockWithoutIdentity {
                archive_fee,
                archive_fee_taken,
                processing_fees,
                outpoint,
                initial_credit_value,
                ..
            } => {
                let fee = FeeResult {
                    processing_fee: *processing_fees,
                    archive_fee: *archive_fee,
                    ..Default::default()
                };
                if archive_fee_taken == archive_fee {
                    fee.checked_total_fee()?;
                    return Ok(ConsensusValidationResult::new_with_data(fee));
                }
                Ok(ConsensusValidationResult::new_with_data_and_errors(
                    fee,
                    vec![
                        IdentityAssetLockTransactionOutPointNotEnoughBalanceError::new(
                            outpoint.txid,
                            outpoint.vout as usize,
                            *initial_credit_value,
                            *archive_fee_taken,
                            *archive_fee,
                        )
                        .into(),
                    ],
                ))
            }
            ExecutionEvent::PaidFromAssetLockToPool {
                fees_to_add_to_pool,
                archive_fee,
                operations,
                execution_operations,
                ..
            } => {
                let mut estimated_fee_result = self
                    .drive
                    .apply_drive_operations(
                        operations.clone(),
                        false,
                        block_info,
                        transaction,
                        platform_version,
                    )
                    .map_err(Error::Drive)?;

                ValidationOperation::add_many_to_fee_result(
                    execution_operations,
                    &mut estimated_fee_result,
                    platform_version,
                )?;

                let required_fee = estimated_fee_result
                    .total_base_fee()
                    .saturating_add(*archive_fee);
                if *fees_to_add_to_pool >= required_fee {
                    Ok(ConsensusValidationResult::new_with_data(pool_fees(
                        *fees_to_add_to_pool,
                        *archive_fee,
                        0,
                    )?))
                } else {
                    // CheckTx still needs the offered total for gas, even on an unpaid refusal.
                    Ok(ConsensusValidationResult::new_with_data_and_errors(
                        FeeResult {
                            processing_fee: *fees_to_add_to_pool,
                            ..Default::default()
                        },
                        vec![StateError::InvalidShieldedProofError(
                            InvalidShieldedProofError::new(format!(
                                "shield_from_asset_lock fee insufficient: provided {} but minimum required {}",
                                fees_to_add_to_pool, required_fee
                            )),
                        )
                        .into()],
                    ))
                }
            }
            ExecutionEvent::PaidFromShieldedPool {
                fees_to_add_to_pool,
                archive_fee,
                ..
            } => {
                // The disabled schedule dispatches to generation one, which advertises zero.
                Ok(ConsensusValidationResult::new_with_data(pool_fees(
                    *fees_to_add_to_pool,
                    *archive_fee,
                    0,
                )?))
            }
            ExecutionEvent::PaidFixedCost { .. } | ExecutionEvent::Free { .. } => Ok(
                ConsensusValidationResult::new_with_data(FeeResult::default()),
            ),
            // Validated from generation 3 on (protocol version 17).
            ExecutionEvent::ContractInvocation(_) => Err(Error::Execution(
                ExecutionError::CorruptedCodeExecution("unexpected contract invocation"),
            )),
            ExecutionEvent::Paid { .. } => Err(Error::Execution(
                ExecutionError::CorruptedCodeExecution("identity fees require payer selection"),
            )),
        }
    }
}
