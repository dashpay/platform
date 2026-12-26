use super::invocation_spending::method_of;
use super::native_transaction_rules::NativeTransactionRules;
use super::receipt::{ReceiptContent, ReceiptSubject};
use super::{settle_refunds, undo_unless};
use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::contract_work::WorkDone;
use crate::execution::types::execution_event::ContractInvocationEvent;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::platform_types::platform::{Platform, PlatformRef};
use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::state::smart_contract::ContractCallFailedError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::fee::fee_result::{BalanceChange, FeeResult};
use dpp::smart_contract::abi::context::Caller;
use dpp::smart_contract::message::messages_root;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use drive::drive::identity::update::apply_balance_change_outcome::ApplyBalanceChangeOutcomeV0Methods;
use drive::grovedb::Transaction;
use drive::state_transition_action::contract::smart_contract::SmartContractInvocationRequest;
use drive_contracts::code::ContractRuntime;
use drive_contracts::invocation::{
    call, give, Allowance, Call, Environment, Executable, Gift, Signer,
};
use std::collections::BTreeMap;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// Runs a contract for the identity that signed, or hands the contract what it gives, and
    /// charges the identity.
    ///
    /// The nonce is used, the receipt stored and the fee paid however that ends. Everything else
    /// is undone when the contract fails. An error is a fault of this node, and never charged.
    pub(in crate::execution) fn execute_contract_invocation(
        &self,
        platform: &PlatformRef<C>,
        event: ContractInvocationEvent,
        block_info: &BlockInfo,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<StateTransitionExecutionResult, Error> {
        let mut settled = self.settle_spending_of_contract_invocation(
            &event,
            block_info,
            Some(transaction),
            platform_version,
        )?;
        if let Some(error) = settled.errors.pop() {
            return Ok(StateTransitionExecutionResult::UnpaidConsensusError(error));
        }
        let spending = settled.into_data()?;
        let method = method_of(&event.invocation).to_string();
        let ContractInvocationEvent {
            archive_fee,
            identity,
            source,
            invocation,
            operations,
            execution_operations,
            user_fee_increase,
            signing_key_limits,
            contract_work,
        } = event;
        let contract_id = invocation.contract.contract.id();
        let payer_id = identity.id;

        // Before anything is written, so that the block can still do without the transition.
        let max_units = match &invocation.request {
            SmartContractInvocationRequest::Call { call, .. } => {
                let price = platform_version.fee_version.smart_contract.unit_price;
                let affordable = spending.limit.checked_div(price).unwrap_or(u64::MAX);
                call.max_units.min(affordable)
            }
            SmartContractInvocationRequest::Deposit(_) => 0,
        };
        let reserved = contract_work.reserve(max_units, platform_version)?;

        let mut fee = self.drive.apply_drive_operations(
            operations,
            true,
            block_info,
            Some(transaction),
            platform_version,
        )?;
        ValidationOperation::add_many_to_fee_result(
            &execution_operations,
            &mut fee,
            platform_version,
        )?;
        fee.apply_user_fee_increase(user_fee_increase);
        fee.archive_fee = archive_fee;

        let native = NativeTransactionRules {
            platform,
            block_info,
            transaction,
            payer_id,
            platform_version,
        };
        let env = Environment {
            drive: &self.drive,
            transaction,
            block_info: *block_info,
            runtime: ContractRuntime::shared()?,
            native: &native,
            platform_version,
        };
        let signer = Signer {
            identity_id: payer_id,
            reserved: spending.limit,
        };
        let allowance = Allowance {
            max_units,
            max_cost: spending
                .limit
                .saturating_sub(fee.checked_total_fee()?)
                .saturating_sub(spending.receipt_reserve),
            user_fee_increase,
        };
        let invocation_id = source.receipt_id(contract_id);
        let receipt = match &invocation.request {
            SmartContractInvocationRequest::Call {
                version, manifest, ..
            } => Some((*version, manifest.clone())),
            SmartContractInvocationRequest::Deposit(_) => None,
        };
        let report = undo_unless(
            &self.drive,
            transaction,
            || {
                Ok(match invocation.request {
                    SmartContractInvocationRequest::Call {
                        version,
                        manifest,
                        call: request,
                    } => {
                        let method = manifest.method(&request.method).ok_or(
                            ExecutionError::CorruptedCodeExecution(
                                "validation found the method of the call",
                            ),
                        )?;
                        call(
                            &env,
                            Call {
                                executable: Executable {
                                    contract: invocation.contract,
                                    state: invocation.state,
                                    version,
                                    manifest: manifest.clone(),
                                },
                                method,
                                caller: Caller::Identity(payer_id.to_buffer()),
                                signer: Some(signer),
                                payer_id,
                                invocation_id,
                                arguments: request.arguments.to_vec(),
                                deposits: request.deposits,
                                rights: request.rights,
                                allowance,
                            },
                        )?
                    }
                    SmartContractInvocationRequest::Deposit(deposit) => give(
                        &env,
                        Gift {
                            contract_id,
                            bucket: &deposit.bucket,
                            amounts: deposit.amounts,
                            signer,
                            invocation_id,
                            allowance,
                        },
                    )?,
                })
            },
            |report| report.outcome.is_ok(),
        )?;
        // All of it, however little of it could be paid for.
        let done = WorkDone {
            units: report.units,
            processing_fee: report.work,
        };
        contract_work.settle(reserved, done);
        let mut contract_fee = report.fee;
        settle_refunds(
            &self.drive,
            &mut contract_fee,
            transaction,
            platform_version,
        )?;
        contract_fee.apply_user_fee_increase(user_fee_increase);
        fee.checked_add_assign(contract_fee)?;
        let failure = report.outcome.as_ref().err().cloned();
        if let Some((version, manifest)) = receipt {
            let mut receipt_fee = ReceiptSubject {
                contract_id,
                source,
                version,
                manifest: &manifest,
                method: &method,
                payer_id,
            }
            .store(
                &self.drive,
                ReceiptContent {
                    outcome: report.outcome,
                    units: report.units,
                    fee: fee.checked_total_fee()?,
                },
                block_info,
                Some(transaction),
                platform_version,
            )?;
            receipt_fee.apply_user_fee_increase(user_fee_increase);
            fee.checked_add_assign(receipt_fee)?;
        }
        // The signer never pays more than it agreed to, should the nonce or the receipt take
        // more than was estimated for them.
        fee.processing_fee = fee.processing_fee.min(
            spending
                .limit
                .saturating_sub(fee.storage_fee)
                .saturating_sub(fee.archive_fee),
        );

        let balance_change = fee.into_balance_change(payer_id)?;
        let paid = match balance_change.change() {
            BalanceChange::RemoveFromBalance {
                desired_removed_balance,
                ..
            } => *desired_removed_balance,
            BalanceChange::AddToBalance(_) | BalanceChange::NoBalanceChange => 0,
        };
        let mut actual_fees = self
            .drive
            .apply_balance_change_from_fee_to_identity(
                balance_change,
                block_info,
                Some(transaction),
                platform_version,
            )?
            .actual_fee_paid_owned();
        actual_fees.checked_add_assign(report.storage_paid_by_contracts)?;
        if let Some(limits) = signing_key_limits.filter(|limits| limits.remaining_budget.is_some())
        {
            self.drive.deduct_from_identity_key_budget(
                payer_id.to_buffer(),
                limits.key_id,
                paid.checked_add(report.taken)
                    .ok_or(ProtocolError::Overflow("signing key budget debit"))?,
                Some(transaction),
                platform_version,
            )?;
        }

        Ok(match failure {
            None => StateTransitionExecutionResult::SuccessfulExecution {
                estimated_fees: Some(FeeResult::new_from_processing_fee(spending.limit)),
                fee_result: actual_fees,
                address_balance_changes: BTreeMap::new(),
                messages_root: messages_root(&report.messages),
            },
            Some(failure) => StateTransitionExecutionResult::PaidConsensusError {
                error: ContractCallFailedError::new(contract_id, method, failure).into(),
                item_index: None,
                actual_fees,
                address_balance_changes: BTreeMap::new(),
            },
        })
    }
}
