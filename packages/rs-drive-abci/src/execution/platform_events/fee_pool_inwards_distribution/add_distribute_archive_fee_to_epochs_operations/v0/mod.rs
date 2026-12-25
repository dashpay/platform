use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::platform_events::fee_pool_inwards_distribution::epoch_horizon::{
    checked_epoch_span, HORIZON_ERROR,
};
use crate::execution::types::epoch_change_fee_distribution_outcome::ArchiveFeeDistributionOutcome;
use crate::platform_types::platform::Platform;
use dpp::block::epoch::{Epoch, EpochIndex, MAX_EPOCH};
use dpp::fee::epoch::distribution::distribute_storage_fee_to_epochs_collection;
use dpp::fee::epoch::SignedCreditsPerEpoch;
use dpp::version::PlatformVersion;
use drive::drive::credit_pools::epochs::operations_factory::EpochOperations;
use drive::grovedb::TransactionArg;
use drive::util::batch::grovedb_op_batch::GroveDbOpBatchV0Methods;
use drive::util::batch::GroveDbOpBatch;

impl<C> Platform<C> {
    pub(super) fn add_distribute_archive_fee_to_epochs_operations_v0(
        &self,
        current_epoch_index: EpochIndex,
        previous_epoch_index: Option<EpochIndex>,
        transaction: TransactionArg,
        batch: &mut GroveDbOpBatch,
        platform_version: &PlatformVersion,
    ) -> Result<ArchiveFeeDistributionOutcome, Error> {
        // Epochs without blocks never reach payout. Recover their shares even when
        // the aggregate is empty. These deletes precede the spread's first epoch.
        let mut recycled = 0u64;
        if let Some(first) = previous_epoch_index
            .and_then(|index| index.checked_add(1))
            .filter(|first| *first < current_epoch_index)
        {
            let skipped = self.drive.fetch_epoch_archive_fee_items(
                first,
                current_epoch_index - 1,
                transaction,
                platform_version,
            )?;
            for (index, credits) in skipped {
                recycled = recycled
                    .checked_add(credits)
                    .ok_or(ExecutionError::Overflow(
                        "overflow recycling skipped archive fees",
                    ))?;
                batch.push(Epoch::new(index)?.delete_archive_credits_for_distribution_operation());
            }
        }

        let epochs_per_era = self.config.drive.epochs_per_era;
        let span = checked_epoch_span(epochs_per_era)?;
        current_epoch_index
            .checked_add(span - 1)
            .filter(|last| *last <= MAX_EPOCH)
            .ok_or(ExecutionError::Overflow(HORIZON_ERROR))?;

        let total_distributed_archive_fees = self
            .drive
            .get_archive_fees_from_distribution_pool(transaction, platform_version)?
            .checked_add(recycled)
            .ok_or(ExecutionError::Overflow(
                "overflow adding recycled archive fees to the pool",
            ))?;
        if total_distributed_archive_fees == 0 {
            return Ok(ArchiveFeeDistributionOutcome::default());
        }

        let mut shares = SignedCreditsPerEpoch::default();
        let leftovers = distribute_storage_fee_to_epochs_collection(
            &mut shares,
            total_distributed_archive_fees,
            current_epoch_index,
            epochs_per_era,
        )?;
        self.drive.add_update_epoch_archive_fee_pools_operations(
            batch,
            shares,
            transaction,
            platform_version,
        )?;
        Ok(ArchiveFeeDistributionOutcome {
            total_distributed_archive_fees,
            leftovers,
            recycled_from_skipped_epochs: recycled,
        })
    }
}
