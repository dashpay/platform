use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::proposer_payouts::v0::ProposersPayouts;
use crate::platform_types::platform::Platform;
use dpp::block::epoch::Epoch;
use dpp::block::finalized_epoch_info::v1::FinalizedEpochInfoV1;
use dpp::block::finalized_epoch_info::FinalizedEpochInfo;
use dpp::core_subsidy::epoch_core_reward_credits_for_distribution::epoch_core_reward_credits_for_distribution;
use dpp::core_subsidy::NetworkCoreSubsidy;
use dpp::fee::Credits;
use dpp::version::PlatformVersion;
use drive::drive::credit_pools::epochs::operations_factory::EpochOperations;
use drive::drive::credit_pools::operations::update_unpaid_epoch_index_operation;
use drive::util::batch::grovedb_op_batch::GroveDbOpBatchV0Methods;
use drive::util::batch::{DriveOperation, GroveDbOpBatch, SystemOperationType};

use crate::execution::types::unpaid_epoch::v0::{UnpaidEpochV0Getters, UnpaidEpochV0Methods};

use drive::grovedb::Transaction;

impl<C> Platform<C> {
    /// Adds operations to the op batch which distribute fees
    /// from the oldest unpaid epoch pool to proposers.
    ///
    /// Returns `ProposersPayouts` if there are any.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn add_distribute_fees_from_oldest_unpaid_epoch_pool_to_proposers_operations_v2(
        &self,
        current_epoch_index: u16,
        cached_current_epoch_start_block_height: Option<u64>,
        cached_current_epoch_start_block_core_height: Option<u32>,
        total_distributed_storage_fees: Credits,
        total_distributed_archive_fees: Credits,
        transaction: &Transaction,
        batch: &mut Vec<DriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Option<ProposersPayouts>, Error> {
        let unpaid_epoch = self.find_oldest_epoch_needing_payment(
            current_epoch_index,
            cached_current_epoch_start_block_height,
            cached_current_epoch_start_block_core_height,
            Some(transaction),
            platform_version,
        )?;

        let Some(unpaid_epoch) = unpaid_epoch else {
            return Ok(None);
        };

        let start_block_core_height =
            if unpaid_epoch.epoch_index == 0 {
                // The genesis payout starts at the activation height.
                self.drive
                    .fetch_genesis_core_height(Some(transaction), platform_version)?
            } else {
                // The preceding payout already included this epoch's first Core block.
                unpaid_epoch.start_block_core_height.checked_add(1).ok_or(
                    ExecutionError::Overflow("overflow advancing the epoch start Core height"),
                )?
            };

        // Calculate core block reward for the unpaid epoch
        let core_block_rewards = epoch_core_reward_credits_for_distribution(
            start_block_core_height,
            unpaid_epoch.next_epoch_start_block_core_height,
            self.config.network.core_subsidy_halving_interval(),
            platform_version,
        )?;

        // We must add to the system credits the epoch core block rewards
        // On the Core side we move block rewards every block to asset lock pool
        batch.push(DriveOperation::SystemOperation(
            SystemOperationType::AddToSystemCredits {
                amount: core_block_rewards,
            },
        ));

        tracing::info!(
            "Core block rewards for epoch {} from height {} to height {} are {}",
            unpaid_epoch.epoch_index,
            unpaid_epoch.start_block_core_height,
            unpaid_epoch.next_epoch_start_block_core_height,
            core_block_rewards
        );

        let unpaid_epoch = unpaid_epoch.into();

        let (storage_and_processing_credits, block_proposers) = self
            .add_epoch_pool_to_proposers_payout_operations(
                &unpaid_epoch,
                core_block_rewards,
                transaction,
                batch,
                platform_version,
            )?;

        let mut inner_batch = GroveDbOpBatch::new();

        let unpaid_epoch_tree = Epoch::new(unpaid_epoch.epoch_index())?;

        unpaid_epoch_tree.add_mark_as_paid_operations(&mut inner_batch);
        // A zero share never creates an item, and deleting a missing item fails the batch.
        if storage_and_processing_credits.archive_pool_credits > 0 {
            inner_batch.push(unpaid_epoch_tree.delete_archive_credits_for_distribution_operation());
        }

        inner_batch.push(update_unpaid_epoch_index_operation(
            unpaid_epoch.next_unpaid_epoch_index(),
        ));

        let proposers_paid_count = block_proposers.len() as u16;

        let finalized_epoch_info: FinalizedEpochInfo = FinalizedEpochInfoV1 {
            first_block_time: unpaid_epoch.epoch_start_time(),
            first_block_height: unpaid_epoch.start_block_height(),
            total_blocks_in_epoch: unpaid_epoch.block_count()?,
            first_core_block_height: start_block_core_height,
            next_epoch_start_core_block_height: unpaid_epoch.next_epoch_start_block_core_height(),
            total_processing_fees: storage_and_processing_credits.processing_pool_credits,
            total_distributed_storage_fees: storage_and_processing_credits.storage_pool_credits,
            total_created_storage_fees: total_distributed_storage_fees,
            core_block_rewards,
            block_proposers,
            fee_multiplier_permille: unpaid_epoch.fee_multiplier(),
            protocol_version: unpaid_epoch.protocol_version(),
            total_distributed_archive_fees: storage_and_processing_credits.archive_pool_credits,
            total_created_archive_fees: total_distributed_archive_fees,
        }
        .into();

        let add_epoch_final_info_operation = self.drive.add_epoch_final_info_operation(
            &unpaid_epoch_tree,
            finalized_epoch_info,
            platform_version,
        )?;

        inner_batch.push(add_epoch_final_info_operation);

        batch.push(DriveOperation::GroveDBOpBatch(inner_batch));

        // We paid to all epoch proposers last block. Since proposers paid count
        // was equal to proposers limit, we paid to 0 proposers this block
        if proposers_paid_count == 0 {
            return Ok(None);
        }

        Ok(Some(ProposersPayouts {
            proposers_paid_count,
            paid_epoch_index: unpaid_epoch.epoch_index(),
        }))
    }
}
