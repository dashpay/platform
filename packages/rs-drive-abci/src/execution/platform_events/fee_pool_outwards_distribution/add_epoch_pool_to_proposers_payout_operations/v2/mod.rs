use crate::error::execution::ExecutionError;
use crate::error::Error;
use std::collections::BTreeMap;

use crate::execution::types::unpaid_epoch::v0::{UnpaidEpochV0Getters, UnpaidEpochV0Methods};
use crate::execution::types::unpaid_epoch::UnpaidEpoch;
use crate::platform_types::platform::Platform;
use dpp::block::epoch::Epoch;
use dpp::block::pool_credits::StorageAndProcessingPoolCredits;
use dpp::fee::Credits;
use dpp::platform_value::Identifier;
use dpp::version::PlatformVersion;
use drive::query::proposer_block_count_query::ProposerQueryType;
use drive::util::batch::DriveOperation::IdentityOperation;
use drive::util::batch::IdentityOperationType::AddToIdentityBalance;
use drive::util::batch::{DriveOperation, SystemOperationType};

use drive::grovedb::Transaction;

impl<C> Platform<C> {
    /// Pays each epoch allocation into the masternode's owner balance. If the
    /// balance is missing, its allocation goes to the applying epoch's processing
    /// pool. Recipient splits are resolved when the owner withdraws.
    pub(super) fn add_epoch_pool_to_proposers_payout_operations_v2(
        &self,
        unpaid_epoch: &UnpaidEpoch,
        core_block_rewards: Credits,
        transaction: &Transaction,
        batch: &mut Vec<DriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<(StorageAndProcessingPoolCredits, BTreeMap<Identifier, u64>), Error> {
        let mut drive_operations = vec![];
        let unpaid_epoch_tree = Epoch::new(unpaid_epoch.epoch_index())?;

        let storage_and_processing_fees = self
            .drive
            .get_epoch_total_credits_for_distribution(
                &unpaid_epoch_tree,
                Some(transaction),
                platform_version,
            )
            .map_err(Error::Drive)?;

        let total_payouts = storage_and_processing_fees
            .total_credits
            .checked_add(core_block_rewards)
            .ok_or_else(|| {
                Error::Execution(ExecutionError::Overflow("overflow when adding reward fees"))
            })?;

        let mut remaining_payouts = total_payouts;
        let mut unallocated_payouts: Credits = 0;

        // Calculate block count
        let unpaid_epoch_block_count = unpaid_epoch.block_count()?;

        let proposers = self
            .drive
            .fetch_epoch_proposers(
                &unpaid_epoch_tree,
                ProposerQueryType::ByRange(None, None),
                Some(transaction),
                platform_version,
            )
            .map_err(Error::Drive)?;

        let proposers_len = proposers.len();

        tracing::trace!(
            unpaid_block_count = unpaid_epoch_block_count,
            unpaid_epoch_index = unpaid_epoch.epoch_index(),
            core_block_rewards,
            total_payouts,
            "Pay {total_payouts} credits to {proposers_len} proposers for {} proposed blocks in epoch {}, decomposed as {}",
            unpaid_epoch_block_count,
            unpaid_epoch.epoch_index(),
            storage_and_processing_fees
        );

        for (i, (proposer_tx_hash, proposed_block_count)) in proposers.iter().enumerate() {
            let total_masternode_payout = total_payouts
                .checked_mul(*proposed_block_count)
                .and_then(|r| r.checked_div(unpaid_epoch_block_count))
                .ok_or(Error::Execution(ExecutionError::Overflow(
                    "overflow when getting masternode reward division",
                )))?;

            remaining_payouts = remaining_payouts
                .checked_sub(total_masternode_payout)
                .ok_or(Error::Execution(ExecutionError::Overflow(
                    "overflow when subtracting for the remaining fees",
                )))?;

            let proposer_payout = if i + 1 == proposers_len {
                total_masternode_payout
                    .checked_add(remaining_payouts)
                    .ok_or(ExecutionError::Overflow(
                        "overflow when adding the final payout remainder",
                    ))?
            } else {
                total_masternode_payout
            };

            if self
                .drive
                .fetch_identity_balance(
                    proposer_tx_hash.to_buffer(),
                    Some(transaction),
                    platform_version,
                )?
                .is_some()
            {
                drive_operations.push(IdentityOperation(AddToIdentityBalance {
                    identity_id: proposer_tx_hash.to_buffer(),
                    added_balance: proposer_payout,
                }));
            } else {
                unallocated_payouts =
                    unallocated_payouts
                        .checked_add(proposer_payout)
                        .ok_or(Error::Execution(ExecutionError::Overflow(
                            "overflow when accumulating unallocated proposer payouts",
                        )))?;
            }
        }

        if unallocated_payouts > 0 {
            drive_operations.push(DriveOperation::SystemOperation(
                SystemOperationType::AddToCurrentEpochProcessingPool {
                    amount: unallocated_payouts,
                },
            ));
        }
        batch.extend(drive_operations);

        Ok((storage_and_processing_fees, proposers.into_iter().collect()))
    }
}
