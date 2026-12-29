//! Final debits for a batch admitted by the running conditions.
use crate::error::{execution::ExecutionError, Error};
#[cfg(test)]
use crate::execution::platform_events::state_transition_processing::test_fault_injection::inject_metered_overrun;
use crate::execution::types::execution_event::ExecutionEvent;
use crate::execution::types::signing_key_limits::SigningKeyLimits;
#[cfg(feature = "gate13-bench")]
use crate::gate13_bench as bench;
use crate::platform_types::platform::Platform;
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::fee::{
    fee_result::{BalanceChange, FeeResult},
    Credits,
};
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;
use drive::drive::identity::update::apply_balance_change_outcome::ApplyBalanceChangeOutcomeV0Methods;
use drive::grovedb::Transaction;

/// Applied writes have already moved principal and action fees. A refusal has
/// only the first nonce bump left to write, even if several sponsors were involved.
pub(in crate::execution::platform_events::state_transition_processing) enum BatchSettlement<'a> {
    Applied {
        sponsors: Vec<(Identifier, FeeResult)>,
        signer: Identifier,
        fee: FeeResult,
        principal_and_actions: Credits,
        key: Option<SigningKeyLimits>,
    },
    Refused(ExecutionEvent<'a>),
}

impl<C: CoreRPCLike> Platform<C> {
    pub(in crate::execution::platform_events::state_transition_processing::execute_event) fn execute_batch_settlement_v3(
        &self,
        settlement: BatchSettlement,
        block_info: &BlockInfo,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<FeeResult, Error> {
        let mut paid = FeeResult::default();
        let (signer, fee, principal_and_actions, key) = match settlement {
            BatchSettlement::Applied {
                sponsors,
                signer,
                fee,
                principal_and_actions,
                key,
            } => {
                // A refund can reach the next payer. Settle in first-sponsorship order,
                // followed by the signer even when the first item was unsponsored.
                for (payer, gross) in sponsors {
                    // Guard into_balance_change against cross-field overflow when archive is zero.
                    gross.checked_total_fee()?;
                    paid.checked_add_assign(
                        self.drive
                            .apply_balance_change_from_fee_to_identity(
                                gross.into_balance_change(payer)?,
                                block_info,
                                Some(transaction),
                                platform_version,
                            )?
                            .actual_fee_paid_owned(),
                    )?;
                }
                #[cfg(test)]
                let fee = {
                    let mut gross = fee;
                    inject_metered_overrun(&mut gross)?;
                    gross
                };
                (signer, fee, principal_and_actions, key)
            }
            BatchSettlement::Refused(ExecutionEvent::Paid {
                identity,
                operations,
                execution_operations,
                user_fee_increase,
                archive_fee,
                signing_key_limits,
                added_to_balance_outputs: None,
                ..
            }) => {
                // Eligibility was decided before validation. Another balance check here
                // could discard an already paid rewind when metering exceeds the reserve.
                let mut mints = 0;
                let (gross, _) = self.apply_and_meter_v3(
                    operations,
                    &execution_operations,
                    user_fee_increase,
                    false,
                    None,
                    archive_fee,
                    block_info,
                    transaction,
                    &mut mints,
                    platform_version,
                )?;
                if mints != 0 {
                    return Err(ExecutionError::CorruptedCodeExecution(
                        "unexpected batch credit mint",
                    )
                    .into());
                }
                #[cfg(feature = "gate13-bench")]
                if bench::fail_nonce() {
                    return Err(ExecutionError::CorruptedCodeExecution(
                        "benchmark post-nonce fault",
                    )
                    .into());
                }
                (identity.id, gross, 0, signing_key_limits)
            }
            BatchSettlement::Refused(_) => {
                return Err(ExecutionError::CorruptedCodeExecution(
                    "batch refusal requires a nonce bump paid by the signer",
                )
                .into())
            }
        };
        // The desired net charge debits the key independently of how much processing
        // the balance actually covers. Drive requires storage and archive in full.
        // Guard into_balance_change against cross-field overflow when archive is zero.
        fee.checked_total_fee()?;
        let change = fee.into_balance_change(signer)?;
        let debit = match change.change() {
            BalanceChange::RemoveFromBalance {
                desired_removed_balance,
                ..
            } => *desired_removed_balance,
            BalanceChange::AddToBalance(_) | BalanceChange::NoBalanceChange => 0,
        };
        paid.checked_add_assign(
            self.drive
                .apply_balance_change_from_fee_to_identity(
                    change,
                    block_info,
                    Some(transaction),
                    platform_version,
                )?
                .actual_fee_paid_owned(),
        )?;
        if let Some(key) = key.filter(|key| key.remaining_budget.is_some()) {
            self.drive.deduct_from_identity_key_budget(
                signer.to_buffer(),
                key.key_id,
                principal_and_actions
                    .checked_add(debit)
                    .ok_or(ExecutionError::Overflow("batch key debit"))?,
                Some(transaction),
                platform_version,
            )?;
        }
        Ok(paid)
    }
}
