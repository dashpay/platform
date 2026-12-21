//! Block Fees Processing.
//!
//! This module defines functions related to processing block fees upon block and
//! epoch changes.
//!
/// From the Dash Improvement Proposal:
/// For the purpose of this explanation we can trivialize that the execution of a block comprises
/// the sum of the execution of all state transitions contained within the block. In order to
/// avoid altering participating masternode identity balances every block and distribute fees
/// evenly, the concept of pools is introduced. We will also introduce the concepts of an Epoch
/// and the Epoch Era that are both covered later in this document. As the block executes state
/// transitions, processing and storage fees are accumulated, as well as a list of refunded fees
/// from various Epochs and fee multipliers. When there are no more state transitions to execute
/// we can say the block has ended its state transition execution phase. The system will then add
/// the accumulated fees to their corresponding pools, and in the case of deletion of data, remove
/// storage fees from future Epoch storage pools.
use std::option::Option::None;

use dpp::block::epoch::Epoch;
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use drive::grovedb::Transaction;
use drive::util::batch::DriveOperation;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::block_execution_context::v0::BlockExecutionContextV0Getters;
use crate::execution::types::block_execution_context::BlockExecutionContext;
use crate::execution::types::block_fees::v0::BlockFeesV0Getters;
use crate::execution::types::block_fees::BlockFees;
use crate::execution::types::block_state_info::v0::{
    BlockStateInfoV0Getters, BlockStateInfoV0Methods,
};
use crate::execution::types::processed_block_fees_outcome::v0::ProcessedBlockFeesOutcome;
use crate::platform_types::epoch_info::v0::EpochInfoV0Getters;
use crate::platform_types::platform::Platform;

use drive::drive::credit_pools::epochs::operations_factory::EpochOperations;

impl<CoreRPCLike> Platform<CoreRPCLike> {
    /// Adds operations to GroveDB op batch related to processing
    /// and distributing the block fees from the previous block and applies the batch.
    ///
    /// Returns `ProcessedBlockFeesOutcome`.
    #[inline(always)]
    pub(super) fn process_block_fees_and_validate_sum_trees_v0(
        &self,
        block_execution_context: &BlockExecutionContext,
        block_fees: BlockFees,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<ProcessedBlockFeesOutcome, Error> {
        let epoch_info = block_execution_context.epoch_info();
        let block_info = block_execution_context.block_state_info();

        let (batch, outcome) = self.block_fee_operations_v0(
            block_execution_context,
            block_fees,
            transaction,
            platform_version,
        )?;

        self.drive.apply_drive_operations(
            batch,
            true,
            &block_info.to_block_info(epoch_info.try_into()?),
            Some(transaction),
            platform_version,
        )?;

        if self.config.execution.verify_sum_trees {
            // Verify sum trees
            let credits_verified = self
                .drive
                .calculate_total_credits_balance(Some(transaction), &platform_version.drive)
                .map_err(Error::Drive)?;

            if !credits_verified.ok()? {
                return Err(Error::Execution(
                    ExecutionError::CorruptedCreditsNotBalanced(format!(
                        "credits are not balanced after block execution {:?} off by {}",
                        credits_verified,
                        credits_verified
                            .total_in_trees()?
                            .abs_diff(credits_verified.total_credits_in_platform)
                    )),
                ));
            }
        }

        Ok(outcome)
    }

    // Keep the operation order observable independently of batch application. Legacy
    // dispatchers discard the archive inputs, preserving the historical batch.
    fn block_fee_operations_v0(
        &self,
        block_execution_context: &BlockExecutionContext,
        block_fees: BlockFees,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<(Vec<DriveOperation<'static>>, ProcessedBlockFeesOutcome), Error> {
        let epoch_info = block_execution_context.epoch_info();
        let block_info = block_execution_context.block_state_info();
        let current_epoch = Epoch::new(epoch_info.current_epoch_index())?;

        let mut batch = vec![];

        let distribution = if epoch_info.is_epoch_change() {
            self.add_process_epoch_change_operations(
                block_execution_context,
                &block_fees,
                Some(transaction),
                &mut batch,
                platform_version,
            )?
        } else {
            None
        };

        // Since epoch pool tree batched is not committed yet
        // we pass previous block count explicitly
        let cached_previous_block_count = if epoch_info.is_epoch_change() {
            Some(0)
        } else {
            None
        };

        batch.push(DriveOperation::GroveDBOperation(
            current_epoch.increment_proposer_block_count_operation(
                &self.drive,
                &block_info.proposer_pro_tx_hash(),
                cached_previous_block_count,
                Some(transaction),
                platform_version,
            )?,
        ));

        // Distribute fees from unpaid epoch pool to proposers

        // Since start_block_height for current epoch is batched and not committed yet
        // we pass it explicitly
        let (cached_current_epoch_start_block_height, cached_current_epoch_start_block_core_height) =
            if epoch_info.is_epoch_change() {
                (
                    Some(block_info.height()),
                    Some(block_info.core_chain_locked_height()),
                )
            } else {
                (None, None)
            };

        let payouts = if epoch_info.is_epoch_change() {
            self.add_distribute_fees_from_oldest_unpaid_epoch_pool_to_proposers_operations(
                epoch_info.current_epoch_index(),
                cached_current_epoch_start_block_height,
                cached_current_epoch_start_block_core_height,
                distribution
                    .as_ref()
                    .map(|s| s.storage.total_distributed_storage_fees)
                    .unwrap_or_default(),
                distribution
                    .as_ref()
                    .map(|o| o.archive.total_distributed_archive_fees)
                    .unwrap_or_default(),
                transaction,
                &mut batch,
                platform_version,
            )?
        } else {
            None
        };

        let fees_in_pools = self.add_distribute_block_fees_into_pools_operations(
            &current_epoch,
            &block_fees,
            // Add leftovers after storage fee pool distribution to the current block storage fees
            distribution
                .as_ref()
                .map(|outcome| outcome.storage.leftovers),
            distribution.as_ref().map(|o| o.archive.leftovers),
            Some(transaction),
            &mut batch,
            platform_version,
        )?;

        let pending_epoch_refunds = if !epoch_info.is_epoch_change() {
            self.drive
                .fetch_and_add_pending_epoch_refunds_to_collection(
                    block_fees.refunds_per_epoch_owned(),
                    Some(transaction),
                    &platform_version.drive,
                )?
        } else {
            block_fees.refunds_per_epoch_owned()
        };

        Drive::add_update_pending_epoch_refunds_operations(
            &mut batch,
            pending_epoch_refunds,
            &platform_version.drive,
        )?;

        let credit_mints = DriveOperation::credit_mints(&batch);

        let outcome = ProcessedBlockFeesOutcome {
            fees_in_pools,
            payouts,
            refunded_epochs_count: distribution
                .map(|outcome| outcome.storage.refunded_epochs_count),
            credit_mints,
        };

        Ok((batch, outcome))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use chrono::Utc;
    use dpp::fee::epoch::GENESIS_EPOCH_INDEX;
    use rust_decimal::prelude::ToPrimitive;

    use crate::config::ExecutionConfig;
    use crate::execution::types::block_fees::v0::BlockFeesV0;
    use crate::{config::PlatformConfig, test::helpers::setup::TestPlatformBuilder};
    use dpp::fee::fee_result::LifetimeStorageFees;
    use drive::drive::credit_pools::operations::update_lifetime_storage_fee_pool_operation;
    use drive::util::batch::grovedb_op_batch::GroveDbOpBatchV0Methods;
    use drive::util::batch::GroveDbOpBatch;
    use drive::util::test_helpers::test_utils::identities::create_test_masternode_identities;
    use std::collections::BTreeMap;

    mod archive_fee_pool;

    mod helpers {
        use super::*;
        use crate::execution::types::block_execution_context::v0::BlockExecutionContextV0;
        use crate::execution::types::block_fees::v0::BlockFeesV0;
        use crate::execution::types::block_state_info::v0::BlockStateInfoV0;
        use crate::platform_types::epoch_info::v0::EpochInfoV0;
        use crate::platform_types::epoch_info::EpochInfo;
        use crate::platform_types::platform_state::PlatformState;
        use dpp::fee::epoch::{perpetual_storage_epochs, CreditsPerEpoch, GENESIS_EPOCH_INDEX};
        use platform_version::version::INITIAL_PROTOCOL_VERSION;

        /// The block at `block_height` in epoch `epoch_index`: its state info, its epoch info and
        /// its execution context
        pub fn block_execution_context<C>(
            platform: &Platform<C>,
            genesis_time_ms: u64,
            epoch_index: u16,
            block_height: u64,
            previous_block_time_ms: Option<u64>,
            proposer_pro_tx_hash: [u8; 32],
        ) -> (BlockStateInfoV0, EpochInfo, BlockExecutionContext) {
            let block_time_ms = genesis_time_ms
                + epoch_index as u64 * platform.config.execution.epoch_time_length_s * 1000
                + block_height;

            let block_info = BlockStateInfoV0 {
                height: block_height,
                round: 0,
                block_time_ms,
                previous_block_time_ms,
                proposer_pro_tx_hash,
                // Advance Core with the chain so an epoch spans Core blocks and its payout
                // carries non-zero Core rewards for the credit-mint assertion below.
                core_chain_locked_height: block_height as u32,
                block_hash: None,
                app_hash: None,
            };

            let epoch_info: EpochInfo = EpochInfoV0::from_genesis_time_and_block_info(
                genesis_time_ms,
                &block_info,
                platform.config.execution.epoch_time_length_s,
            )
            .expect("should calculate epoch info")
            .into();

            let block_platform_state = PlatformState::default_with_protocol_versions(
                INITIAL_PROTOCOL_VERSION,
                INITIAL_PROTOCOL_VERSION,
                &platform.config,
            )
            .expect("failed to create default platform state");

            let block_execution_context = BlockExecutionContextV0 {
                block_state_info: block_info.clone().into(),
                epoch_info,
                unsigned_withdrawal_transactions: Default::default(),
                block_platform_state,
                proposer_results: None,
                consensus_params_record: None,
                paid_failures: Default::default(),
                block_address_balance_changes: Default::default(),
            };

            (block_info, epoch_info, block_execution_context.into())
        }

        /// Process and validate block fees
        pub fn process_and_validate_block_fees<C>(
            platform: &Platform<C>,
            genesis_time_ms: u64,
            epoch_index: u16,
            block_height: u64,
            previous_block_time_ms: Option<u64>,
            proposer_pro_tx_hash: [u8; 32],
            transaction: &Transaction,
        ) -> BlockStateInfoV0 {
            let current_epoch = Epoch::new(epoch_index).unwrap();
            let platform_version = PlatformVersion::latest();

            let (block_info, epoch_info, block_execution_context) = block_execution_context(
                platform,
                genesis_time_ms,
                epoch_index,
                block_height,
                previous_block_time_ms,
                proposer_pro_tx_hash,
            );

            let block_fees: BlockFees = BlockFeesV0 {
                storage_fee: 100000,
                processing_fee: 10000,
                refunds_per_epoch: CreditsPerEpoch::from_iter([(epoch_index, 100)]),
                ..Default::default()
            }
            .into();

            let storage_fee_distribution_outcome = platform
                .process_block_fees_and_validate_sum_trees_v0(
                    &block_execution_context,
                    block_fees.clone(),
                    transaction,
                    platform_version,
                )
                .expect("should process block fees");

            // Should process epoch change
            // and distribute aggregated storage fees into pools on epoch > 0

            let aggregated_storage_fees = platform
                .drive
                .get_storage_fees_from_distribution_pool(Some(transaction), platform_version)
                .expect("should get storage fees from distribution pool");

            if epoch_info.is_epoch_change() {
                if epoch_info.current_epoch_index() == GENESIS_EPOCH_INDEX {
                    assert_eq!(aggregated_storage_fees, block_fees.storage_fee());
                } else {
                    // Assuming leftovers
                    // we have perpetual_storage_epochs(platform.drive.config.epochs_per_era) as
                    // there could be 1 per epoch left over
                    assert!(
                        block_fees.storage_fee() <= aggregated_storage_fees
                            && aggregated_storage_fees
                                < block_fees.storage_fee()
                                    + perpetual_storage_epochs(platform.drive.config.epochs_per_era)
                                        as u64
                    );
                };
            } else {
                assert!(aggregated_storage_fees > block_fees.storage_fee());
            }

            // Should increment proposer block count

            let proposers_block_count = platform
                .drive
                .get_epochs_proposer_block_count(
                    &current_epoch,
                    &proposer_pro_tx_hash,
                    Some(transaction),
                    platform_version,
                )
                .expect("should get proposers");

            assert_ne!(proposers_block_count, 0);

            // Should pay for previous epoch

            // The epoch Core rewards minted by the payout batch must be reported in the
            // outcome's credit mints, which `run_block_proposal` records as a
            // withdrawal-limit inflow; a block without a payout mints nothing.
            if epoch_info.is_epoch_change() && epoch_index > GENESIS_EPOCH_INDEX {
                assert!(storage_fee_distribution_outcome.payouts.is_some());
                assert_ne!(storage_fee_distribution_outcome.credit_mints, 0);
            } else {
                assert!(storage_fee_distribution_outcome.payouts.is_none());
                assert_eq!(storage_fee_distribution_outcome.credit_mints, 0);
            }

            // Should distribute block fees into pools

            let processing_fees = platform
                .drive
                .get_epoch_processing_credits_for_distribution(
                    &current_epoch,
                    Some(transaction),
                    platform_version,
                )
                .expect("should get processing credits");

            assert_ne!(processing_fees, 0);

            block_info
        }
    }

    #[test]
    fn test_process_3_block_fees_from_different_epochs() {
        let platform_version = PlatformVersion::latest();
        // We are not adding to the overall platform credits so we can't verify
        // the sum trees
        let platform = TestPlatformBuilder::new()
            .with_config(PlatformConfig {
                execution: ExecutionConfig {
                    verify_sum_trees: false,
                    ..Default::default()
                },
                ..Default::default()
            })
            .build_with_mock_rpc()
            .set_genesis_state_with_activation_info(0, 1);

        let transaction = platform.drive.grove.start_transaction();

        platform.create_mn_shares_contract(Some(&transaction), platform_version);

        let proposers = create_test_masternode_identities(
            &platform.drive,
            6,
            Some(56),
            Some(&transaction),
            platform_version,
        );

        let genesis_time_ms = Utc::now()
            .timestamp_millis()
            .to_u64()
            .expect("block time can not be before 1970");

        /*
        Process first block of epoch 0 (genesis epoch)

        Should change epoch to 0
        Should not pay to proposers
         */

        let epoch_index = GENESIS_EPOCH_INDEX;
        let mut block_height = 1;

        let block_info = helpers::process_and_validate_block_fees(
            &platform,
            genesis_time_ms,
            epoch_index,
            block_height,
            None,
            proposers[0],
            &transaction,
        );

        /*
        Process second block of epoch 0

        Should not change epoch
        Should not pay to proposers
         */

        let epoch_index = GENESIS_EPOCH_INDEX;
        block_height += 1;

        let block_info = helpers::process_and_validate_block_fees(
            &platform,
            genesis_time_ms,
            epoch_index,
            block_height,
            Some(block_info.block_time_ms),
            proposers[1],
            &transaction,
        );

        /*
        Process first block of epoch 1

        Should change epoch to 1
        Should pay to proposers from epoch 0
         */

        let epoch_index = GENESIS_EPOCH_INDEX + 1;
        block_height += 1;

        let block_info = helpers::process_and_validate_block_fees(
            &platform,
            genesis_time_ms,
            epoch_index,
            block_height,
            Some(block_info.block_time_ms),
            proposers[2],
            &transaction,
        );

        /*
        Process second block of epoch 1

        Should not change epoch
        Should not pay to proposers 0
         */

        let epoch_index = GENESIS_EPOCH_INDEX + 1;
        block_height += 1;

        let block_info = helpers::process_and_validate_block_fees(
            &platform,
            genesis_time_ms,
            epoch_index,
            block_height,
            Some(block_info.block_time_ms),
            proposers[3],
            &transaction,
        );

        /*
        Process first block of epoch 3, skipping epoch 2 (i.e. chain halt)

        Should change epoch to 3
        Should pay to proposers for epoch 1
         */

        let epoch_index = GENESIS_EPOCH_INDEX + 3;
        block_height += 1;

        let block_info = helpers::process_and_validate_block_fees(
            &platform,
            genesis_time_ms,
            epoch_index,
            block_height,
            Some(block_info.block_time_ms),
            proposers[3],
            &transaction,
        );

        /*
        Process second block of epoch 3

        Should not change epoch
        Should not pay to proposers
         */

        let epoch_index = GENESIS_EPOCH_INDEX + 3;
        block_height += 1;

        helpers::process_and_validate_block_fees(
            &platform,
            genesis_time_ms,
            epoch_index,
            block_height,
            Some(block_info.block_time_ms),
            proposers[4],
            &transaction,
        );
    }

    #[test]
    fn should_spread_the_last_epochs_lifetime_pools_and_fill_the_new_epochs_in_one_batch() {
        // The first block of an epoch spreads and removes the lifetime storage fee pools of the
        // epoch before and adds its own ttl storage fees to pools of the new epoch, a lifetime
        // they share included, in the one batch the credits are checked after. The fixture's
        // first block adds fees from nobody, so the test checks the credits of the epoch
        // change itself instead of the platform checking every block.
        let platform_version = PlatformVersion::latest();
        let platform = TestPlatformBuilder::new()
            .with_config(PlatformConfig {
                execution: ExecutionConfig {
                    verify_sum_trees: false,
                    ..Default::default()
                },
                ..Default::default()
            })
            .build_with_mock_rpc()
            .set_genesis_state_with_activation_info(0, 1);
        let transaction = platform.drive.grove.start_transaction();
        platform.create_mn_shares_contract(Some(&transaction), platform_version);
        let proposers = create_test_masternode_identities(
            &platform.drive,
            2,
            Some(56),
            Some(&transaction),
            platform_version,
        );
        let genesis_time_ms = Utc::now()
            .timestamp_millis()
            .to_u64()
            .expect("block time can not be before 1970");

        // Epoch 0: its first block, and ttl storage fees it collected.
        let block_info = helpers::process_and_validate_block_fees(
            &platform,
            genesis_time_ms,
            GENESIS_EPOCH_INDEX,
            1,
            None,
            proposers[0],
            &transaction,
        );
        let mut batch = GroveDbOpBatch::new();
        for (lifetime_epochs, credits) in [(2, 1_001), (40, 400)] {
            batch.push(
                update_lifetime_storage_fee_pool_operation(
                    GENESIS_EPOCH_INDEX,
                    lifetime_epochs,
                    credits,
                )
                .expect("expected the pool operation"),
            );
        }
        platform
            .drive
            .grove_apply_batch(batch, false, Some(&transaction), &platform_version.drive)
            .expect("expected to fill the pools");

        // The first block of epoch 1 and its own ttl storage fees. The fixture put credits in
        // place outside a block and the block's fees come from nobody: count them all, so the
        // credits are balanced before the block.
        let block_fees: BlockFees = BlockFeesV0 {
            storage_fee: 1_000,
            processing_fee: 10_000,
            lifetime_storage_fees: LifetimeStorageFees::from([(1, 300), (40, 500)]),
            ..Default::default()
        }
        .into();
        let credits = platform
            .drive
            .calculate_total_credits_balance(Some(&transaction), &platform_version.drive)
            .expect("expected to total the credits");
        platform
            .drive
            .add_to_system_credits(
                credits
                    .total_in_trees()
                    .expect("expected the credits in trees")
                    - credits.total_credits_in_platform
                    + block_fees.storage_fee()
                    + block_fees.processing_fee(),
                Some(&transaction),
                platform_version,
            )
            .expect("expected to count the fixture's credits");
        let (_, epoch_info, block_execution_context) = helpers::block_execution_context(
            &platform,
            genesis_time_ms,
            GENESIS_EPOCH_INDEX + 1,
            2,
            Some(block_info.block_time_ms),
            proposers[1],
        );
        assert!(epoch_info.is_epoch_change());

        platform
            .process_block_fees_and_validate_sum_trees_v0(
                &block_execution_context,
                block_fees,
                &transaction,
                platform_version,
            )
            .expect("should process the block fees");

        assert_eq!(
            platform
                .drive
                .fetch_lifetime_storage_fee_pools(Some(&transaction), platform_version)
                .expect("expected to read the lifetime pools"),
            BTreeMap::from([(
                GENESIS_EPOCH_INDEX + 1,
                LifetimeStorageFees::from([(1, 300), (40, 500)])
            )]),
            "epoch 0's pools are spread and removed, the block's wait in pools of epoch 1"
        );
        let credits = platform
            .drive
            .calculate_total_credits_balance(Some(&transaction), &platform_version.drive)
            .expect("expected to total the credits");
        assert!(
            credits.ok().expect("expected to compare the credits"),
            "{credits:?}"
        );
    }
}
