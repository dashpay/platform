use crate::error::execution::ExecutionError;
use crate::execution::platform_events::fee_pool_inwards_distribution::epoch_horizon::{
    checked_epoch_span, HORIZON_ERROR,
};

use dpp::block::epoch::{Epoch, MAX_EPOCH};
use dpp::fee::epoch::GENESIS_EPOCH_INDEX;
use dpp::version::PlatformVersion;
use drive::drive::credit_pools::epochs::epoch_key_constants::KEY_POOL_STORAGE_FEES;
use drive::drive::credit_pools::epochs::paths::EpochProposers;
use drive::error::drive::DriveError;
use drive::grovedb::TransactionArg;
use drive::util::batch::grovedb_op_batch::GroveDbOpBatchV0Methods;
use drive::util::batch::{DriveOperation, GroveDbOpBatch};
use drive::{error, grovedb};

use crate::error::Error;
use crate::execution::types::block_fees::v0::BlockFeesV0Getters;
use crate::execution::types::block_fees::BlockFees;
use crate::execution::types::block_state_info::v0::BlockStateInfoV0Getters;
use crate::execution::types::epoch_change_fee_distribution_outcome::EpochChangeFeeDistributionOutcome;

use crate::execution::types::block_execution_context::v0::BlockExecutionContextV0Getters;
use crate::execution::types::block_execution_context::BlockExecutionContext;
use crate::platform_types::epoch_info::v0::EpochInfoV0Getters;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use drive::drive::credit_pools::epochs::operations_factory::EpochOperations;

impl<CoreRPCLike> Platform<CoreRPCLike> {
    /// Check the full tree horizon before initializing any tree or spreading either pool.
    #[inline(always)]
    pub(super) fn add_process_epoch_change_operations_v1(
        &self,
        block_execution_context: &BlockExecutionContext,
        block_fees: &BlockFees,
        transaction: TransactionArg,
        batch: &mut Vec<DriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Option<EpochChangeFeeDistributionOutcome>, Error> {
        let epoch_info = block_execution_context.epoch_info();
        let current = epoch_info.current_epoch_index();
        let span = checked_epoch_span(self.config.drive.epochs_per_era)?;
        current
            .checked_add(span)
            .filter(|end| *end <= MAX_EPOCH)
            .ok_or(ExecutionError::Overflow(HORIZON_ERROR))?;

        let block_info = block_execution_context.block_state_info();
        let mut inner_batch = GroveDbOpBatch::new();
        let first = match epoch_info.previous_epoch_index() {
            Some(previous) => previous
                .checked_add(1)
                .ok_or(ExecutionError::Overflow(HORIZON_ERROR))?,
            None => GENESIS_EPOCH_INDEX,
        };
        // The horizon includes one more tree than the spreads, which end at current + span - 1.
        for index in first..=current {
            Epoch::new(index + span)?.add_init_empty_without_storage_operations(&mut inner_batch);
        }

        let current_epoch = Epoch::new(current)?;
        let Some(fee_multiplier) = platform_version
            .fee_version
            .uses_version_fee_multiplier_permille
        else {
            return Err(Error::Drive(
                DriveError::NotSupported("epoch initialization requires a fee multiplier").into(),
            ));
        };

        // A gap in block production can span a protocol change.
        current_epoch.add_init_current_operations(
            fee_multiplier,
            block_info.height(),
            block_info.core_chain_locked_height(),
            block_info.block_time_ms(),
            block_execution_context
                .block_platform_state()
                .current_protocol_version_in_consensus(),
            &mut inner_batch,
        );

        // Update next epoch protocol version so it can be queryable
        let next_epoch = Epoch::new(current + 1)?;
        inner_batch.push(
            next_epoch.update_protocol_version_operation(
                block_execution_context
                    .block_platform_state()
                    .next_epoch_protocol_version(),
            ),
        );

        // Nothing to distribute on genesis epoch start
        if current_epoch.index == GENESIS_EPOCH_INDEX {
            batch.push(DriveOperation::GroveDBOpBatch(inner_batch));
            return Ok(None);
        }

        let storage = self.add_distribute_storage_fee_to_epochs_operations(
            current,
            epoch_info.previous_epoch_index(),
            transaction,
            &mut inner_batch,
            platform_version,
        )?;
        // Beyond the genesis window an empty spread can leave the active epoch
        // without the storage item that payout requires. Preserve any prior share.
        if inner_batch
            .contains(current_epoch.get_path(), KEY_POOL_STORAGE_FEES)
            .is_none()
        {
            match self.drive.get_epoch_storage_credits_for_distribution(
                &current_epoch,
                transaction,
                platform_version,
            ) {
                Ok(_) => {}
                Err(error::Error::GroveDB(inner))
                    if matches!(
                        inner.as_ref(),
                        grovedb::Error::PathKeyNotFound(_)
                            | grovedb::Error::PathParentLayerNotFound(_)
                    ) =>
                {
                    inner_batch.push(current_epoch.update_storage_fee_pool_operation(0)?);
                }
                Err(err) => return Err(err.into()),
            }
        }

        let archive = self.add_distribute_archive_fee_to_epochs_operations(
            current,
            epoch_info.previous_epoch_index(),
            transaction,
            &mut inner_batch,
            platform_version,
        )?;

        self.drive
            .add_delete_pending_epoch_refunds_except_specified_operations(
                &mut inner_batch,
                block_fees.refunds_per_epoch(),
                transaction,
                &platform_version.drive,
            )?;

        batch.push(DriveOperation::GroveDBOpBatch(inner_batch));

        Ok(Some(EpochChangeFeeDistributionOutcome { storage, archive }))
    }
}
