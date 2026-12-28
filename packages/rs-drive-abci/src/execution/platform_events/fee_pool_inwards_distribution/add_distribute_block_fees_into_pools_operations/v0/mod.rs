use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::block_fees::v0::BlockFeesV0Getters;
use crate::execution::types::block_fees::BlockFees;
use crate::execution::types::fees_in_pools::v0::FeesInPoolsV0;
use crate::platform_types::platform::Platform;
use dpp::block::epoch::Epoch;
use dpp::fee::Credits;
use dpp::version::PlatformVersion;
use drive::util::batch::DriveOperation;

use drive::drive::credit_pools::epochs::operations_factory::EpochOperations;
use drive::drive::credit_pools::operations::update_storage_fee_distribution_pool_operation;
use drive::grovedb::TransactionArg;
use drive::{error, grovedb};

impl<C> Platform<C> {
    /// Adds operations to an op batch which update total storage fees
    /// for the epoch considering fees from a new block.
    ///
    /// Returns `FeesInPools`
    pub(super) fn add_distribute_block_fees_into_pools_operations_v0(
        &self,
        current_epoch: &Epoch,
        block_fees: &BlockFees,
        cached_aggregated_storage_fees: Option<Credits>,
        transaction: TransactionArg,
        batch: &mut Vec<DriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<FeesInPoolsV0, Error> {
        self.add_distribute_block_fees_into_pools_operations_v0_with_storage(
            current_epoch,
            block_fees.processing_fee(),
            block_fees.storage_fee(),
            cached_aggregated_storage_fees,
            transaction,
            batch,
            platform_version,
        )
    }

    /// The body of v0 with the block's processing fees and the storage fees it adds to the
    /// storage fee distribution pool given apart, which v1 passes without the lifetime storage
    /// fees. Split out, operations unchanged, in place in this shipped generation.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn add_distribute_block_fees_into_pools_operations_v0_with_storage(
        &self,
        current_epoch: &Epoch,
        block_processing_fee: Credits,
        block_storage_fee: Credits,
        cached_aggregated_storage_fees: Option<Credits>,
        transaction: TransactionArg,
        batch: &mut Vec<DriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<FeesInPoolsV0, Error> {
        // update epochs pool processing fees
        let epoch_processing_fees = self
            .drive
            .get_epoch_processing_credits_for_distribution(
                current_epoch,
                transaction,
                platform_version,
            )
            .or_else(|e| match e {
                // Handle epoch change when storage fees are not set yet
                error::Error::GroveDB(inner)
                    if matches!(inner.as_ref(), grovedb::Error::PathKeyNotFound(_)) =>
                {
                    Ok(0u64)
                }
                _ => Err(e),
            })?;

        // Both sums are checked in place in this shipped generation, which changes no outcome: a
        // pool holds at most `i64::MAX` credits (a signed sum item), so passing the u64 maximum
        // would take more than `i64::MAX` credits of fees in one block, over four times all the
        // Dash that can exist. A sum between the two maximums was and is refused by the pool
        // update operation.
        let total_processing_fees = epoch_processing_fees
            .checked_add(block_processing_fee)
            .ok_or(ExecutionError::Overflow(
                "overflow adding to the epoch processing fee pool",
            ))?;

        batch.push(DriveOperation::GroveDBOperation(
            current_epoch.update_processing_fee_pool_operation(total_processing_fees)?,
        ));

        // update storage fee pool
        let storage_distribution_credits_in_fee_pool = match cached_aggregated_storage_fees {
            None => self
                .drive
                .get_storage_fees_from_distribution_pool(transaction, platform_version)?,
            Some(storage_fees) => storage_fees,
        };

        let total_storage_fees = storage_distribution_credits_in_fee_pool
            .checked_add(block_storage_fee)
            .ok_or(ExecutionError::Overflow(
                "overflow adding to the storage fee distribution pool",
            ))?;

        batch.push(DriveOperation::GroveDBOperation(
            update_storage_fee_distribution_pool_operation(total_storage_fees)?,
        ));

        Ok(FeesInPoolsV0 {
            processing_fees: total_processing_fees,
            storage_fees: total_storage_fees,
            // In-memory result only. The legacy generations never touch the archive pool.
            archive_fees: 0,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::block::block_info::BlockInfo;
    use drive::util::batch::grovedb_op_batch::GroveDbOpBatchV0Methods;

    use crate::test::helpers::setup::TestPlatformBuilder;

    use crate::execution::types::block_fees;
    use crate::execution::types::block_fees::v0::BlockFeesV0Methods;
    use drive::util::batch::GroveDbOpBatch;

    #[test]
    fn test_distribute_block_fees_into_uncommitted_epoch_on_epoch_change() {
        let platform_version = PlatformVersion::latest();
        let platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_initial_state_structure();
        let transaction = platform.drive.grove.start_transaction();

        let current_epoch_tree = Epoch::new(1).unwrap();

        let mut batch = vec![];

        let mut inner_batch = GroveDbOpBatch::new();

        current_epoch_tree.add_init_current_operations(
            platform_version
                .fee_version
                .uses_version_fee_multiplier_permille
                .expect("expected a fee multiplier"),
            1,
            1,
            1,
            platform_version.protocol_version,
            &mut inner_batch,
        );

        batch.push(DriveOperation::GroveDBOpBatch(inner_batch));

        let processing_fees = 1000000;
        let storage_fees = 2000000;

        let block_fees =
            block_fees::v0::BlockFeesV0::from_fees(storage_fees, processing_fees).into();

        platform
            .add_distribute_block_fees_into_pools_operations_v0(
                &current_epoch_tree,
                &block_fees,
                None,
                Some(&transaction),
                &mut batch,
                platform_version,
            )
            .expect("should distribute fees into pools");

        platform
            .drive
            .apply_drive_operations(
                batch,
                true,
                &BlockInfo::default(),
                Some(&transaction),
                platform_version,
            )
            .expect("should apply batch");

        let stored_processing_fee_credits = platform
            .drive
            .get_epoch_processing_credits_for_distribution(
                &current_epoch_tree,
                Some(&transaction),
                platform_version,
            )
            .expect("should get processing fees");

        let stored_storage_fee_credits = platform
            .drive
            .get_storage_fees_from_distribution_pool(Some(&transaction), platform_version)
            .expect("should get storage fee pool");

        assert_eq!(stored_processing_fee_credits, processing_fees);
        assert_eq!(stored_storage_fee_credits, storage_fees);
    }

    #[test]
    fn test_distribute_block_fees_into_pools() {
        let platform_version = PlatformVersion::latest();
        let platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_initial_state_structure();
        let transaction = platform.drive.grove.start_transaction();

        let current_epoch_tree = Epoch::new(1).unwrap();

        let mut batch = GroveDbOpBatch::new();

        current_epoch_tree.add_init_current_operations(
            platform_version
                .fee_version
                .uses_version_fee_multiplier_permille
                .expect("expected a fee multiplier"),
            1,
            1,
            1,
            platform_version.protocol_version,
            &mut batch,
        );

        // Apply new pool structure
        platform
            .drive
            .grove_apply_batch(batch, false, Some(&transaction), &platform_version.drive)
            .expect("should apply batch");

        let mut batch = vec![];

        let processing_fees = 1000000;
        let storage_fees = 2000000;

        let block_fees =
            block_fees::v0::BlockFeesV0::from_fees(storage_fees, processing_fees).into();

        platform
            .add_distribute_block_fees_into_pools_operations_v0(
                &current_epoch_tree,
                &block_fees,
                None,
                Some(&transaction),
                &mut batch,
                platform_version,
            )
            .expect("should distribute fees into pools");

        platform
            .drive
            .apply_drive_operations(
                batch,
                true,
                &BlockInfo::default(),
                Some(&transaction),
                platform_version,
            )
            .expect("should apply batch");

        let stored_processing_fee_credits = platform
            .drive
            .get_epoch_processing_credits_for_distribution(
                &current_epoch_tree,
                Some(&transaction),
                platform_version,
            )
            .expect("should get processing fees");

        let stored_storage_fee_credits = platform
            .drive
            .get_storage_fees_from_distribution_pool(Some(&transaction), platform_version)
            .expect("should get storage fee pool");

        assert_eq!(stored_processing_fee_credits, processing_fees);
        assert_eq!(stored_storage_fee_credits, storage_fees);
    }

    /// Seeds the pools of epoch 1, then adds the block fees through the dispatcher. Returns its
    /// result and the operations it added.
    fn add_to_seeded_pools(
        (pool_processing_fees, pool_storage_fees): (Credits, Credits),
        (block_processing_fee, block_storage_fee): (Credits, Credits),
        platform_version: &PlatformVersion,
    ) -> (Result<FeesInPoolsV0, Error>, Vec<DriveOperation<'static>>) {
        let platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(platform_version.protocol_version)
            .build_with_mock_rpc()
            .set_initial_state_structure();
        let transaction = platform.drive.grove.start_transaction();
        let epoch = Epoch::new(1).expect("epoch");

        let mut pools = GroveDbOpBatch::new();
        epoch.add_init_current_operations(
            1000,
            1,
            1,
            1,
            platform_version.protocol_version,
            &mut pools,
        );
        pools.push(
            epoch
                .update_processing_fee_pool_operation(pool_processing_fees)
                .expect("should fit the processing fee pool"),
        );
        pools.push(
            update_storage_fee_distribution_pool_operation(pool_storage_fees)
                .expect("should fit the storage fee pool"),
        );
        platform
            .drive
            .grove_apply_batch(pools, false, Some(&transaction), &platform_version.drive)
            .expect("should apply batch");

        let block_fees =
            block_fees::v0::BlockFeesV0::from_fees(block_storage_fee, block_processing_fee).into();
        let mut batch = vec![];
        let result = platform.add_distribute_block_fees_into_pools_operations(
            &epoch,
            &block_fees,
            None,
            None,
            Some(&transaction),
            &mut batch,
            platform_version,
        );
        (result, batch)
    }

    /// Generation 0 (protocol version 13), 1 (15) and 2 (latest) all run the body of v0 in a
    /// block that does not change the epoch.
    fn versions_running_v0() -> [&'static PlatformVersion; 3] {
        [
            PlatformVersion::get(13).expect("protocol version 13"),
            PlatformVersion::get(15).expect("protocol version 15"),
            PlatformVersion::latest(),
        ]
    }

    #[test]
    fn should_set_each_pool_to_its_credits_plus_the_block_fees() {
        let expected = [
            DriveOperation::GroveDBOperation(
                Epoch::new(1)
                    .expect("epoch")
                    .update_processing_fee_pool_operation(1_030)
                    .expect("should fit the processing fee pool"),
            ),
            DriveOperation::GroveDBOperation(
                update_storage_fee_distribution_pool_operation(2_004)
                    .expect("should fit the storage fee pool"),
            ),
        ];
        for platform_version in versions_running_v0() {
            let (result, batch) = add_to_seeded_pools((1_000, 2_000), (30, 4), platform_version);

            let fees_in_pools = result.expect("should add the block fees");
            assert_eq!(fees_in_pools.processing_fees, 1_030);
            assert_eq!(fees_in_pools.storage_fees, 2_004);
            // Generation 2 adds the archive pool's operation after these two.
            assert_eq!(
                format!("{:?}", &batch[..expected.len()]),
                format!("{expected:?}")
            );
        }
    }

    #[test]
    fn should_return_an_overflow_error_when_a_pool_sum_passes_the_u64_maximum() {
        for platform_version in versions_running_v0() {
            let (processing, _) = add_to_seeded_pools((1, 0), (u64::MAX, 0), platform_version);
            assert!(matches!(
                processing,
                Err(Error::Execution(ExecutionError::Overflow(
                    "overflow adding to the epoch processing fee pool"
                )))
            ));

            let (storage, _) = add_to_seeded_pools((0, 1), (0, u64::MAX), platform_version);
            assert!(matches!(
                storage,
                Err(Error::Execution(ExecutionError::Overflow(
                    "overflow adding to the storage fee distribution pool"
                )))
            ));
        }
    }
}
