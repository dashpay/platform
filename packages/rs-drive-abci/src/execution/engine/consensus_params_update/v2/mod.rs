use crate::platform_types::epoch_info::v0::EpochInfoV0Methods;
use crate::platform_types::epoch_info::EpochInfo;
use dpp::dashcore::Network;
use dpp::version::PlatformVersion;
use tenderdash_abci::proto::google::protobuf::Duration;
use tenderdash_abci::proto::types::{ConsensusParams, EvidenceParams, VersionParams};

#[inline(always)]
pub(super) fn consensus_params_update_v2(
    network: Network,
    original_platform_version: &PlatformVersion,
    new_platform_version: &PlatformVersion,
    epoch_info: &EpochInfo,
) -> Option<ConsensusParams> {
    // Legacy hashes exclude the application version. Tenderdash takes it from
    // PrepareProposal, so only the consensus version belongs in the version group.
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
        // Update versions or the evidence policy when they change
        if original_platform_version
            .consensus
            .tenderdash_consensus_version
            == new_platform_version.consensus.tenderdash_consensus_version
            && original_platform_version.protocol_version == new_platform_version.protocol_version
            && evidence.is_none()
        {
            return None;
        }
        new_platform_version.consensus.tenderdash_consensus_version as i32
    };

    Some(ConsensusParams {
        block: None,
        evidence,
        validator: None,
        version: Some(VersionParams { consensus_version }),
        synchrony: None,
        timeout: None,
        abci: None,
    })
}
