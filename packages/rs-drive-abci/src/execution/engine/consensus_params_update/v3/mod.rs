use crate::platform_types::epoch_info::v0::EpochInfoV0Methods;
use crate::platform_types::epoch_info::EpochInfo;
use dpp::dashcore::Network;
use dpp::version::PlatformVersion;
use tenderdash_abci::proto::google::protobuf::Duration;
use tenderdash_abci::proto::types::{BlockParams, ConsensusParams, EvidenceParams, VersionParams};

/// Generation 2, plus the block policy: when the protocol versions' block policies differ, the
/// update carries the new one whole, since Tenderdash replaces the full block message and resets
/// a field the update leaves out.
#[inline(always)]
pub(super) fn consensus_params_update_v3(
    network: Network,
    original_platform_version: &PlatformVersion,
    new_platform_version: &PlatformVersion,
    epoch_info: &EpochInfo,
) -> Option<ConsensusParams> {
    let block = if original_platform_version.consensus.block != new_platform_version.consensus.block
    {
        new_platform_version
            .consensus
            .block
            .map(|policy| BlockParams {
                max_bytes: policy.max_bytes,
                max_gas: policy.max_gas,
            })
    } else {
        None
    };

    let evidence = if original_platform_version.consensus.evidence
        != new_platform_version.consensus.evidence
    {
        new_platform_version
            .consensus
            .evidence
            .map(|policy| EvidenceParams {
                max_age_num_blocks: policy.max_age_num_blocks,
                max_age_duration: Some(Duration {
                    seconds: policy.max_age_duration_seconds,
                    nanos: 0,
                }),
                max_bytes: policy.max_bytes,
            })
    } else {
        None
    };

    // These are emergency consensus updates
    let emergency_update = match network {
        Network::Mainnet => epoch_info.is_first_block_of_epoch(3),
        Network::Testnet => epoch_info.is_first_block_of_epoch(1480),
        _ => false,
    };
    let consensus_version = if emergency_update {
        // Forces at least version 1 without lowering a newer one.
        new_platform_version
            .consensus
            .tenderdash_consensus_version
            .max(1) as i32
    } else {
        // Update versions, the block policy or the evidence policy when they change
        if original_platform_version
            .consensus
            .tenderdash_consensus_version
            == new_platform_version.consensus.tenderdash_consensus_version
            && original_platform_version.protocol_version == new_platform_version.protocol_version
            && block.is_none()
            && evidence.is_none()
        {
            return None;
        }
        new_platform_version.consensus.tenderdash_consensus_version as i32
    };

    Some(ConsensusParams {
        block,
        evidence,
        validator: None,
        version: Some(VersionParams {
            app_version: new_platform_version.protocol_version as u64,
            consensus_version,
        }),
        synchrony: None,
        timeout: None,
        abci: None,
    })
}
