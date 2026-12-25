use crate::error::execution::ExecutionError;
use crate::error::Error;
use std::collections::BTreeMap;

use crate::execution::types::unpaid_epoch::v0::{UnpaidEpochV0Getters, UnpaidEpochV0Methods};
use crate::execution::types::unpaid_epoch::UnpaidEpoch;
use crate::platform_types::platform::Platform;
use dpp::block::epoch::Epoch;
use dpp::block::pool_credits::StorageAndProcessingPoolCredits;
use dpp::document::DocumentV0Getters;
use dpp::fee::Credits;
use dpp::platform_value::btreemap_extensions::BTreeValueMapHelper;
use dpp::platform_value::Identifier;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use drive::query::proposer_block_count_query::ProposerQueryType;
use drive::util::batch::DriveOperation::IdentityOperation;
use drive::util::batch::IdentityOperationType::AddToIdentityBalance;
use drive::util::batch::{DriveOperation, SystemOperationType};

use drive::grovedb::Transaction;

impl<C> Platform<C> {
    /// Adds operations to the op batch which distribute the fees from an unpaid epoch pool
    /// to the total fees to be paid out to proposers and divides amongst masternode reward shares.
    ///
    /// Both reward products fit in u128 for any pair of u64 inputs. Divide before
    /// narrowing so that a representable payout cannot fail on the intermediate product.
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
        if unpaid_epoch_block_count == 0 {
            return Err(
                ExecutionError::CorruptedCodeExecution("an unpaid epoch must have blocks").into(),
            );
        }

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
            let total_masternode_payout = u64::try_from(
                u128::from(total_payouts) * u128::from(*proposed_block_count)
                    / u128::from(unpaid_epoch_block_count),
            )
            .map_err(|_| {
                ExecutionError::Overflow("overflow when getting masternode reward division")
            })?;

            let mut masternode_payout_leftover = total_masternode_payout;

            let documents = self.fetch_reward_shares_list_for_masternode(
                proposer_tx_hash.as_bytes(),
                Some(transaction),
                platform_version,
            )?;

            for document in documents {
                let pay_to_id = document
                    .properties()
                    .get_identifier("payToId")
                    .map_err(|e| Error::Protocol(ProtocolError::ValueError(e)))?;

                // A share naming an identity that has no balance stays with its masternode:
                // crediting it would fail the batch that ends the block
                if self
                    .drive
                    .fetch_identity_balance(
                        pay_to_id.to_buffer(),
                        Some(transaction),
                        platform_version,
                    )?
                    .is_none()
                {
                    continue;
                }

                let share_percentage: u64 = document
                    .properties()
                    .get("percentage")
                    .ok_or(Error::Execution(ExecutionError::DriveMissingData(
                        "percentage property is missing".to_string(),
                    )))?
                    .to_integer()
                    .map_err(|_| {
                        Error::Execution(ExecutionError::DriveIncoherence(
                            "percentage property type is not integer",
                        ))
                    })?;

                // Shares above 100% in total get what is left, not a failed payout
                let share_payout =
                    (u128::from(total_masternode_payout) * u128::from(share_percentage) / 10_000)
                        .min(u128::from(masternode_payout_leftover)) as u64;

                // update masternode reward that would be paid later
                masternode_payout_leftover = masternode_payout_leftover
                    .checked_sub(share_payout)
                    .ok_or(Error::Execution(ExecutionError::Overflow(
                    "overflow when subtracting for the masternode share leftover",
                )))?;

                drive_operations.push(IdentityOperation(AddToIdentityBalance {
                    identity_id: pay_to_id.to_buffer(),
                    added_balance: share_payout,
                }));
            }

            remaining_payouts = remaining_payouts
                .checked_sub(total_masternode_payout)
                .ok_or(Error::Execution(ExecutionError::Overflow(
                    "overflow when subtracting for the remaining fees",
                )))?;

            let proposer_payout = if i == proposers_len - 1 {
                remaining_payouts
                    .checked_add(masternode_payout_leftover)
                    .ok_or(ExecutionError::Overflow(
                        "overflow adding the final proposer remainder",
                    ))?
            } else {
                masternode_payout_leftover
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
