//! Execution Tests
//!

use crate::config::PlatformConfig;
use dpp::version::ProtocolVersion;
use tenderdash_abci::proto::abci::RequestInitChain;
use tenderdash_abci::proto::google::protobuf::{Duration, Timestamp};
use tenderdash_abci::proto::types::{
    AbciParams, BlockParams, ConsensusParams, EvidenceParams, SynchronyParams, TimeoutParams,
    ValidatorParams, VersionParams,
};

/// Creates static init chain request fixture
pub fn static_init_chain_request(
    config: &PlatformConfig,
    protocol_version: ProtocolVersion,
) -> RequestInitChain {
    RequestInitChain {
        time: Some(Timestamp {
            seconds: 0,
            nanos: 0,
        }),
        chain_id: "strategy_tests".to_string(),
        consensus_params: Some(Default::default()),
        validator_set: None,
        app_state_bytes: serde_json::to_vec(&serde_json::json!({
            "version": 1,
            "initial_protocol_version": protocol_version,
        }))
        .expect("valid genesis app state"),
        initial_height: config.abci.genesis_height as i64,
        initial_core_height: config.abci.genesis_core_height,
    }
}

/// A complete consensus version 3 parameter set with an explicit voting power threshold.
pub fn complete_consensus_params(threshold: u64) -> ConsensusParams {
    let duration = |seconds, nanos| Some(Duration { seconds, nanos });
    ConsensusParams {
        block: Some(BlockParams {
            max_bytes: 22_020_096,
            max_gas: -1,
            max_witness_bytes: 1_048_576,
            witness_retention: 100_000,
        }),
        evidence: Some(EvidenceParams {
            max_age_num_blocks: 100_000,
            max_age_duration: duration(172_800, 0),
            max_bytes: 1_048_576,
        }),
        validator: Some(ValidatorParams {
            pub_key_types: vec!["bls12381".into()],
            voting_power_threshold: Some(threshold),
        }),
        version: Some(VersionParams {
            consensus_version: 3,
        }),
        synchrony: Some(SynchronyParams {
            precision: duration(0, 505_000_000),
            message_delay: duration(12, 0),
        }),
        timeout: Some(TimeoutParams {
            propose: duration(3, 0),
            propose_delta: duration(0, 500_000_000),
            vote: duration(1, 0),
            vote_delta: duration(0, 500_000_000),
            proposer_heartbeat: duration(2, 0),
            proposer_silence: duration(10, 0),
        }),
        abci: Some(AbciParams { recheck_tx: true }),
    }
}
