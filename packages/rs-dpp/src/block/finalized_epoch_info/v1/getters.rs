use super::FinalizedEpochInfoV1;
use crate::block::finalized_epoch_info::v0::getters::FinalizedEpochInfoGettersV0;
use crate::block::finalized_epoch_info::v0::FinalizedEpochInfoV0;
use crate::fee::Credits;
use crate::prelude::{BlockHeight, BlockHeightInterval, CoreBlockHeight, TimestampMillis};
use platform_value::Identifier;
use std::collections::BTreeMap;

/// Access to archive totals, which are zero for epochs finalized without archive accounting.
pub trait FinalizedEpochInfoGettersV1: FinalizedEpochInfoGettersV0 {
    /// Gross archive share removed from the finalized epoch's pool, before redirecting any
    /// payout for a proposer without a balance to the current epoch's processing pool.
    fn total_distributed_archive_fees(&self) -> Credits;

    /// Archive credits available for distribution when this epoch was paid.
    fn total_created_archive_fees(&self) -> Credits;
}

impl FinalizedEpochInfoGettersV1 for FinalizedEpochInfoV0 {
    fn total_distributed_archive_fees(&self) -> Credits {
        0
    }

    fn total_created_archive_fees(&self) -> Credits {
        0
    }
}

impl FinalizedEpochInfoGettersV1 for FinalizedEpochInfoV1 {
    fn total_distributed_archive_fees(&self) -> Credits {
        self.total_distributed_archive_fees
    }

    fn total_created_archive_fees(&self) -> Credits {
        self.total_created_archive_fees
    }
}

impl FinalizedEpochInfoGettersV0 for FinalizedEpochInfoV1 {
    fn first_block_time(&self) -> TimestampMillis {
        self.first_block_time
    }

    fn first_block_height(&self) -> BlockHeight {
        self.first_block_height
    }

    fn total_blocks_in_epoch(&self) -> BlockHeightInterval {
        self.total_blocks_in_epoch
    }

    fn first_core_block_height(&self) -> CoreBlockHeight {
        self.first_core_block_height
    }

    fn next_epoch_start_core_block_height(&self) -> CoreBlockHeight {
        self.next_epoch_start_core_block_height
    }

    fn total_processing_fees(&self) -> Credits {
        self.total_processing_fees
    }

    fn total_distributed_storage_fees(&self) -> Credits {
        self.total_distributed_storage_fees
    }

    fn total_created_storage_fees(&self) -> Credits {
        self.total_created_storage_fees
    }

    fn core_block_rewards(&self) -> Credits {
        self.core_block_rewards
    }

    fn block_proposers(&self) -> &BTreeMap<Identifier, u64> {
        &self.block_proposers
    }

    fn fee_multiplier_permille(&self) -> u64 {
        self.fee_multiplier_permille
    }

    fn protocol_version(&self) -> u32 {
        self.protocol_version
    }
}
