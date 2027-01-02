use super::receipt::ReceiptSubject;
use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::execution_event::ContractInvocationEvent;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::platform_types::platform::Platform;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::signature::PublicKeyExpiredError;
use dpp::consensus::state::identity::identity_public_key_budget_exceeded_error::IdentityPublicKeyBudgetExceededError;
use dpp::consensus::state::identity::IdentityInsufficientBalanceError;
use dpp::consensus::state::smart_contract::ContractCallFailedError;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::fee::fee_result::FeeResult;
use dpp::fee::Credits;
use dpp::prelude::{ConsensusValidationResult, UserFeeIncrease};
use dpp::smart_contract::asset::{ContractAmount, ContractAsset, ContractRight};
use dpp::smart_contract::receipt::ContractCallFailure;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::contract::smart_contract::{
    SmartContractInvocation, SmartContractInvocationRequest,
};

/// What a contract is handed without a call goes by this name in errors.
const DEPOSIT: &str = "deposit";

/// What the signer of an invocation spends on it.
#[derive(Debug, Clone, PartialEq)]
pub(in crate::execution) struct InvocationSpending {
    /// The most it costs, everything included.
    pub limit: Credits,
    /// The part of it that is kept to store the receipt.
    pub receipt_reserve: Credits,
}

/// What a contract is asked, as errors name it.
pub(super) fn method_of(invocation: &SmartContractInvocation) -> &str {
    match &invocation.request {
        SmartContractInvocationRequest::Call { call, .. } => &call.method,
        SmartContractInvocationRequest::Deposit(_) => DEPOSIT,
    }
}

impl<C> Platform<C> {
    /// Whether the signer can pay for an invocation: it must hold what it hands over and the
    /// most the invocation may cost, before anything runs. A key with a budget must have as much
    /// left, and what the contract may still take.
    ///
    /// Check tx asks this too, and runs nothing.
    pub(in crate::execution) fn settle_spending_of_contract_invocation(
        &self,
        event: &ContractInvocationEvent,
        block_info: &BlockInfo,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<InvocationSpending>, Error> {
        let refused = |error: ConsensusError| ConsensusValidationResult::new_with_error(error);
        if let Some(limits) = &event.signing_key_limits {
            if let Some(expires_at) = limits.expires_at.filter(|at| block_info.time_ms >= *at) {
                return Ok(refused(
                    PublicKeyExpiredError::new(limits.key_id, expires_at, block_info.time_ms)
                        .into(),
                ));
            }
        }
        let balance = event.identity.balance.ok_or(Error::Execution(
            ExecutionError::CorruptedCodeExecution("the signer of an invocation has no balance"),
        ))?;

        // What is paid whatever the contract does.
        let mut fixed = self.drive.apply_drive_operations(
            event.operations.clone(),
            false,
            block_info,
            transaction,
            platform_version,
        )?;
        ValidationOperation::add_many_to_fee_result(
            &event.execution_operations,
            &mut fixed,
            platform_version,
        )?;
        let mut receipt = FeeResult::default();
        let (deposits, rights, max_fee) = match &event.invocation.request {
            SmartContractInvocationRequest::Call {
                version,
                manifest,
                call,
            } => {
                receipt = ReceiptSubject {
                    contract_id: event.invocation.contract.contract.id(),
                    source: event.source,
                    version: *version,
                    manifest,
                    method: &call.method,
                    payer_id: event.identity.id,
                }
                .reserve(&self.drive, block_info, transaction, platform_version)?;
                (
                    credits_in(&call.deposits),
                    credits_in(
                        call.rights
                            .iter()
                            .map(|ContractRight::Pull { amount }| amount),
                    ),
                    Some(call.max_fee),
                )
            }
            SmartContractInvocationRequest::Deposit(deposit) => {
                (credits_in(&deposit.amounts), 0, None)
            }
        };
        let receipt_reserve = total(receipt, event.user_fee_increase, 0)?;
        let least = total(fixed, event.user_fee_increase, event.archive_fee)?
            .checked_add(receipt_reserve)
            .ok_or(ProtocolError::Overflow("the least an invocation costs"))?;

        let key_budget = event
            .signing_key_limits
            .as_ref()
            .and_then(|limits| limits.remaining_budget);
        // A call says what it may cost at most. Something handed over may cost what the signer
        // has left, and what the key may still spend.
        let limit = max_fee.unwrap_or_else(|| {
            balance
                .min(key_budget.unwrap_or(Credits::MAX))
                .saturating_sub(deposits)
                .max(least)
        });
        if limit < least {
            return Ok(refused(
                ContractCallFailedError::new(
                    event.invocation.contract.contract.id(),
                    method_of(&event.invocation).to_string(),
                    ContractCallFailure::OutOfFee,
                )
                .into(),
            ));
        }
        let required = limit.saturating_add(deposits);
        if balance < required {
            return Ok(refused(
                StateError::IdentityInsufficientBalanceError(
                    IdentityInsufficientBalanceError::new(event.identity.id, balance, required),
                )
                .into(),
            ));
        }
        if let Some((limits, left)) = event
            .signing_key_limits
            .as_ref()
            .and_then(|limits| Some((limits, limits.remaining_budget?)))
        {
            let required = max_fee
                .unwrap_or(least)
                .saturating_add(deposits)
                .saturating_add(rights);
            if left < required {
                return Ok(refused(
                    StateError::IdentityPublicKeyBudgetExceededError(
                        IdentityPublicKeyBudgetExceededError::new(
                            event.identity.id,
                            limits.key_id,
                            left,
                            required,
                        ),
                    )
                    .into(),
                ));
            }
        }
        Ok(ConsensusValidationResult::new_with_data(
            InvocationSpending {
                limit,
                receipt_reserve,
            },
        ))
    }
}

/// What a fee comes to with the increase the signer chose.
pub(super) fn total(
    mut fee: FeeResult,
    user_fee_increase: UserFeeIncrease,
    archive_fee: Credits,
) -> Result<Credits, Error> {
    fee.apply_user_fee_increase(user_fee_increase);
    fee.archive_fee = archive_fee;
    Ok(fee.checked_total_fee()?)
}

fn credits_in<'a>(amounts: impl IntoIterator<Item = &'a ContractAmount>) -> Credits {
    amounts
        .into_iter()
        .filter(|amount| amount.asset == ContractAsset::Credits)
        .fold(0, |sum: Credits, amount| sum.saturating_add(amount.amount))
}
