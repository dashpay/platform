use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::platform_types::platform::{activation_consensus_version, validate_activation_params};
use dpp::dashcore::Network;
use dpp::version::PlatformVersion;
use tenderdash_abci::proto::google::protobuf::Duration;
use tenderdash_abci::proto::types::{
    AbciParams, BlockParams, ConsensusParams, EvidenceParams, SynchronyParams, TimeoutParams,
    ValidatorParams, VersionParams,
};

fn seconds(seconds: i64) -> Option<Duration> {
    Some(Duration { seconds, nanos: 0 })
}

/// The timings of blocks that validators run before they vote for them, as Dashmate sets them.
pub(crate) fn network_timings(network: Network) -> (SynchronyParams, TimeoutParams) {
    let half_second = Some(Duration {
        seconds: 0,
        nanos: 500_000_000,
    });
    // Mainnet, devnet and local chains use the base Dashmate timings.
    match network {
        Network::Testnet => (
            SynchronyParams {
                precision: half_second,
                message_delay: seconds(32),
            },
            TimeoutParams {
                propose: seconds(30),
                propose_delta: seconds(1),
                vote: seconds(2),
                vote_delta: half_second,
                proposer_heartbeat: seconds(1),
                proposer_silence: seconds(5),
            },
        ),
        _ => (
            SynchronyParams {
                precision: seconds(1),
                message_delay: seconds(70),
            },
            TimeoutParams {
                propose: seconds(50),
                propose_delta: seconds(5),
                vote: seconds(10),
                vote_delta: seconds(1),
                proposer_heartbeat: seconds(1),
                proposer_silence: seconds(5),
            },
        ),
    }
}

/// Build the complete snapshot for an upgrade from a legacy consensus version.
/// Drive owns block and evidence policy. The other groups match the network's
/// Tenderdash settings, including the explicit quorum-default threshold.
pub(crate) fn activation_consensus_params(
    network: Network,
    platform_version: &PlatformVersion,
) -> Result<ConsensusParams, Error> {
    let consensus = &platform_version.consensus;
    let block = consensus
        .block
        .ok_or(ExecutionError::CorruptedCodeExecution(
            "missing block policy at consensus parameter activation",
        ))?;
    let evidence = consensus
        .evidence
        .ok_or(ExecutionError::CorruptedCodeExecution(
            "missing evidence policy at consensus parameter activation",
        ))?;

    let (synchrony, timeout) = network_timings(network);
    let params = ConsensusParams {
        block: Some(BlockParams {
            max_bytes: block.max_bytes,
            max_gas: block.max_gas,
            max_witness_bytes: consensus.max_witness_bytes,
            witness_retention: consensus.witness_retention,
        }),
        evidence: Some(EvidenceParams {
            max_age_num_blocks: evidence.max_age_num_blocks,
            max_age_duration: seconds(evidence.max_age_duration_seconds),
            max_bytes: evidence.max_bytes,
        }),
        validator: Some(ValidatorParams {
            pub_key_types: vec!["bls12381".to_string()],
            voting_power_threshold: Some(0),
        }),
        version: Some(VersionParams {
            consensus_version: activation_consensus_version(platform_version),
        }),
        synchrony: Some(synchrony),
        timeout: Some(timeout),
        abci: Some(AbciParams { recheck_tx: true }),
    };
    validate_activation_params(&params, platform_version)
        .map_err(ExecutionError::InvalidConsensusActivationParams)?;
    Ok(params)
}
