pub mod getters;
mod setters;

use crate::fee::Credits;
use crate::prelude::{BlockHeight, BlockHeightInterval, CoreBlockHeight, TimestampMillis};
#[cfg(feature = "json-conversion")]
use crate::serialization::json_safe_fields;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_value::Identifier;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Finalized Epoch information
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Clone, Debug, PartialEq, Encode, Decode, Serialize, Deserialize, DecodeUntrusted)]
#[serde(rename_all = "camelCase")]
pub struct FinalizedEpochInfoV1 {
    /// First block time
    pub first_block_time: TimestampMillis,
    /// First block height
    pub first_block_height: BlockHeight,
    /// Total blocks in epoch
    pub total_blocks_in_epoch: BlockHeightInterval,
    /// First core block height
    pub first_core_block_height: CoreBlockHeight,
    /// Last core block height
    pub next_epoch_start_core_block_height: CoreBlockHeight,
    /// Total processing fees
    pub total_processing_fees: Credits,
    /// Total distributed storage fees
    pub total_distributed_storage_fees: Credits,
    /// Total created storage fees
    pub total_created_storage_fees: Credits,
    /// Total rewards given from core subsidy
    pub core_block_rewards: Credits,
    /// Block proposers
    #[cfg_attr(
        feature = "json-conversion",
        serde(with = "crate::serialization::json::safe_integer_map::json_safe_identifier_u64_map")
    )]
    pub block_proposers: BTreeMap<Identifier, u64>,
    /// Fee multiplier that you would divide by 1000 to get float value
    pub fee_multiplier_permille: u64,
    /// Protocol version
    pub protocol_version: u32,
    /// Gross archive share removed from the finalized epoch's pool, before redirecting any
    /// payout for a proposer without a balance to the current epoch's processing pool.
    pub total_distributed_archive_fees: Credits,
    /// Archive credits spread or retained at the epoch change that paid this epoch.
    pub total_created_archive_fees: Credits,
}
