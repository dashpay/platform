use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::block_fees::v0::BlockFeesV0Getters;
use crate::execution::types::block_fees::BlockFees;
use crate::execution::types::fees_in_pools::v0::FeesInPoolsV0;
use crate::platform_types::platform::Platform;
use dpp::block::epoch::Epoch;
use dpp::fee::Credits;
use dpp::version::PlatformVersion;
use drive::drive::credit_pools::epochs::operations_factory::EpochOperations;
use drive::drive::credit_pools::operations::{
    add_update_archive_fee_distribution_pool_operation, update_lifetime_storage_fee_pool_operation,
    update_storage_fee_distribution_pool_operation,
};
use drive::error;
use drive::grovedb::{self, TransactionArg};
use drive::util::batch::DriveOperation;

impl<C> Platform<C> {
    /// Collect archive fees after the processing, perpetual and lifetime storage pools.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn add_distribute_block_fees_into_pools_operations_v2(
        &self,
        current_epoch: &Epoch,
        block_fees: &BlockFees,
        cached_aggregated_storage_fees: Option<Credits>,
        cached_aggregated_archive_fees: Option<Credits>,
        transaction: TransactionArg,
        batch: &mut Vec<DriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<FeesInPoolsV0, Error> {
        let mut fees_in_pools = if cached_aggregated_archive_fees.is_some() {
            // Earlier block events (such as vote-poll settlement or debt repayment) may have
            // already deposited processing credits into the current epoch's tree inside this
            // transaction. After a long gap the tree itself may exist only in the pending
            // epoch-change batch, so treat both missing-key and missing-tree errors as zero.
            let processing_before = self
                .drive
                .get_epoch_processing_credits_for_distribution(
                    current_epoch,
                    transaction,
                    platform_version,
                )
                .or_else(|e| match e {
                    error::Error::GroveDB(inner)
                        if matches!(
                            inner.as_ref(),
                            grovedb::Error::PathKeyNotFound(_)
                                | grovedb::Error::PathParentLayerNotFound(_)
                        ) =>
                    {
                        Ok(0u64)
                    }
                    _ => Err(e),
                })?;
            let processing_fees = processing_before
                .checked_add(block_fees.processing_fee())
                .ok_or(ExecutionError::Overflow(
                    "overflow adding to the epoch processing fee pool",
                ))?;
            let lifetime_fees = block_fees.lifetime_storage_fees();
            let lifetime_total = lifetime_fees
                .values()
                .try_fold(0u64, |total, credits| total.checked_add(*credits))
                .ok_or(ExecutionError::Overflow(
                    "overflow adding the lifetime storage fees of a block",
                ))?;
            let perpetual = block_fees.storage_fee().checked_sub(lifetime_total).ok_or(
                ExecutionError::CorruptedCodeExecution(
                    "the lifetime storage fees of a block exceed its storage fees",
                ),
            )?;
            let storage_before = match cached_aggregated_storage_fees {
                Some(leftovers) => leftovers,
                None => self
                    .drive
                    .get_storage_fees_from_distribution_pool(transaction, platform_version)?,
            };
            let storage_fees =
                storage_before
                    .checked_add(perpetual)
                    .ok_or(ExecutionError::Overflow(
                        "overflow adding to the storage fee distribution pool",
                    ))?;
            batch.push(DriveOperation::GroveDBOperation(
                current_epoch.update_processing_fee_pool_operation(processing_fees)?,
            ));
            batch.push(DriveOperation::GroveDBOperation(
                update_storage_fee_distribution_pool_operation(storage_fees)?,
            ));

            // The spread has already checked that every existing lifetime pool
            // belongs to an earlier epoch. This block starts each new pool at zero.
            for (lifetime_epochs, credits) in lifetime_fees {
                batch.push(DriveOperation::GroveDBOperation(
                    update_lifetime_storage_fee_pool_operation(
                        current_epoch.index,
                        *lifetime_epochs,
                        *credits,
                    )?,
                ));
            }
            FeesInPoolsV0 {
                processing_fees,
                storage_fees,
                archive_fees: 0,
            }
        } else {
            self.add_distribute_block_fees_into_pools_operations_v1(
                current_epoch,
                block_fees,
                cached_aggregated_storage_fees,
                transaction,
                batch,
                platform_version,
            )?
        };
        // The spread is in this batch, so reading Drive on an epoch change would count
        // the credits already spread to epochs a second time.
        let pool_before = match cached_aggregated_archive_fees {
            Some(leftovers) => leftovers,
            None => self
                .drive
                .get_archive_fees_from_distribution_pool(transaction, platform_version)?,
        };
        let pool_after =
            pool_before
                .checked_add(block_fees.archive_fee())
                .ok_or(ExecutionError::Overflow(
                    "overflow adding to the archive fee pool",
                ))?;
        batch.push(DriveOperation::GroveDBOperation(
            add_update_archive_fee_distribution_pool_operation(pool_after)?,
        ));
        fees_in_pools.archive_fees = pool_after;
        Ok(fees_in_pools)
    }
}
