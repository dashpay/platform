use super::FinalizedEpochInfo;
use crate::block::finalized_epoch_info::v0::setters::FinalizedEpochInfoV0Setters;
use crate::fee::Credits;
use crate::prelude::{BlockHeight, BlockHeightInterval, CoreBlockHeight, TimestampMillis};
use platform_value::Identifier;
use std::collections::BTreeMap;

impl FinalizedEpochInfoV0Setters for FinalizedEpochInfo {
    fn set_first_block_time(&mut self, first_block_time: TimestampMillis) {
        match self {
            Self::V0(info) => info.set_first_block_time(first_block_time),
            Self::V1(info) => info.set_first_block_time(first_block_time),
        }
    }

    fn set_first_block_height(&mut self, first_block_height: BlockHeight) {
        match self {
            Self::V0(info) => info.set_first_block_height(first_block_height),
            Self::V1(info) => info.set_first_block_height(first_block_height),
        }
    }

    fn set_total_blocks_in_epoch(&mut self, total_blocks_in_epoch: BlockHeightInterval) {
        match self {
            Self::V0(info) => info.set_total_blocks_in_epoch(total_blocks_in_epoch),
            Self::V1(info) => info.set_total_blocks_in_epoch(total_blocks_in_epoch),
        }
    }

    fn set_first_core_block_height(&mut self, first_core_block_height: CoreBlockHeight) {
        match self {
            Self::V0(info) => info.set_first_core_block_height(first_core_block_height),
            Self::V1(info) => info.set_first_core_block_height(first_core_block_height),
        }
    }

    fn set_next_epoch_start_core_block_height(
        &mut self,
        next_epoch_start_core_block_height: CoreBlockHeight,
    ) {
        match self {
            Self::V0(info) => {
                info.set_next_epoch_start_core_block_height(next_epoch_start_core_block_height)
            }
            Self::V1(info) => {
                info.set_next_epoch_start_core_block_height(next_epoch_start_core_block_height)
            }
        }
    }

    fn set_total_processing_fees(&mut self, total_processing_fees: Credits) {
        match self {
            Self::V0(info) => info.set_total_processing_fees(total_processing_fees),
            Self::V1(info) => info.set_total_processing_fees(total_processing_fees),
        }
    }

    fn set_total_distributed_storage_fees(&mut self, total_distributed_storage_fees: Credits) {
        match self {
            Self::V0(info) => {
                info.set_total_distributed_storage_fees(total_distributed_storage_fees)
            }
            Self::V1(info) => {
                info.set_total_distributed_storage_fees(total_distributed_storage_fees)
            }
        }
    }

    fn set_total_created_storage_fees(&mut self, total_created_storage_fees: Credits) {
        match self {
            Self::V0(info) => info.set_total_created_storage_fees(total_created_storage_fees),
            Self::V1(info) => info.set_total_created_storage_fees(total_created_storage_fees),
        }
    }

    fn set_core_block_rewards(&mut self, core_block_rewards: Credits) {
        match self {
            Self::V0(info) => info.set_core_block_rewards(core_block_rewards),
            Self::V1(info) => info.set_core_block_rewards(core_block_rewards),
        }
    }

    fn set_block_proposers(&mut self, block_proposers: BTreeMap<Identifier, u64>) {
        match self {
            Self::V0(info) => info.set_block_proposers(block_proposers),
            Self::V1(info) => info.set_block_proposers(block_proposers),
        }
    }

    fn set_fee_multiplier_permille(&mut self, fee_multiplier_permille: u64) {
        match self {
            Self::V0(info) => info.set_fee_multiplier_permille(fee_multiplier_permille),
            Self::V1(info) => info.set_fee_multiplier_permille(fee_multiplier_permille),
        }
    }

    fn set_protocol_version(&mut self, protocol_version: u32) {
        match self {
            Self::V0(info) => info.set_protocol_version(protocol_version),
            Self::V1(info) => info.set_protocol_version(protocol_version),
        }
    }
}
