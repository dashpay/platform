use super::FinalizedEpochInfoV0;
use crate::fee::Credits;
use crate::prelude::{BlockHeight, BlockHeightInterval, CoreBlockHeight, TimestampMillis};
use platform_value::Identifier;
use std::collections::BTreeMap;

/// Setters for the fields shared by all finalized epoch formats.
pub trait FinalizedEpochInfoV0Setters {
    /// Sets the first block time.
    fn set_first_block_time(&mut self, first_block_time: TimestampMillis);

    /// Sets the first block height.
    fn set_first_block_height(&mut self, first_block_height: BlockHeight);

    /// Sets the total number of blocks in the epoch.
    fn set_total_blocks_in_epoch(&mut self, total_blocks_in_epoch: BlockHeightInterval);

    /// Sets the first core block height.
    fn set_first_core_block_height(&mut self, first_core_block_height: CoreBlockHeight);

    /// Sets the core block height at the start of the next epoch.
    fn set_next_epoch_start_core_block_height(
        &mut self,
        next_epoch_start_core_block_height: CoreBlockHeight,
    );

    /// Sets the total processing fees.
    fn set_total_processing_fees(&mut self, total_processing_fees: Credits);

    /// Sets the total distributed storage fees.
    fn set_total_distributed_storage_fees(&mut self, total_distributed_storage_fees: Credits);

    /// Sets the total created storage fees.
    fn set_total_created_storage_fees(&mut self, total_created_storage_fees: Credits);

    /// Sets the core block rewards.
    fn set_core_block_rewards(&mut self, core_block_rewards: Credits);

    /// Sets the block counts by proposer.
    fn set_block_proposers(&mut self, block_proposers: BTreeMap<Identifier, u64>);

    /// Sets the fee multiplier in permille.
    fn set_fee_multiplier_permille(&mut self, fee_multiplier_permille: u64);

    /// Sets the protocol version.
    fn set_protocol_version(&mut self, protocol_version: u32);
}

impl FinalizedEpochInfoV0Setters for FinalizedEpochInfoV0 {
    fn set_first_block_time(&mut self, first_block_time: TimestampMillis) {
        self.first_block_time = first_block_time;
    }

    fn set_first_block_height(&mut self, first_block_height: BlockHeight) {
        self.first_block_height = first_block_height;
    }

    fn set_total_blocks_in_epoch(&mut self, total_blocks_in_epoch: BlockHeightInterval) {
        self.total_blocks_in_epoch = total_blocks_in_epoch;
    }

    fn set_first_core_block_height(&mut self, first_core_block_height: CoreBlockHeight) {
        self.first_core_block_height = first_core_block_height;
    }

    fn set_next_epoch_start_core_block_height(
        &mut self,
        next_epoch_start_core_block_height: CoreBlockHeight,
    ) {
        self.next_epoch_start_core_block_height = next_epoch_start_core_block_height;
    }

    fn set_total_processing_fees(&mut self, total_processing_fees: Credits) {
        self.total_processing_fees = total_processing_fees;
    }

    fn set_total_distributed_storage_fees(&mut self, total_distributed_storage_fees: Credits) {
        self.total_distributed_storage_fees = total_distributed_storage_fees;
    }

    fn set_total_created_storage_fees(&mut self, total_created_storage_fees: Credits) {
        self.total_created_storage_fees = total_created_storage_fees;
    }

    fn set_core_block_rewards(&mut self, core_block_rewards: Credits) {
        self.core_block_rewards = core_block_rewards;
    }

    fn set_block_proposers(&mut self, block_proposers: BTreeMap<Identifier, u64>) {
        self.block_proposers = block_proposers;
    }

    fn set_fee_multiplier_permille(&mut self, fee_multiplier_permille: u64) {
        self.fee_multiplier_permille = fee_multiplier_permille;
    }

    fn set_protocol_version(&mut self, protocol_version: u32) {
        self.protocol_version = protocol_version;
    }
}
