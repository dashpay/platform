//! Execution Tests
//!

use crate::config::PlatformConfig;
use dpp::version::ProtocolVersion;
use tenderdash_abci::proto::abci::RequestInitChain;
use tenderdash_abci::proto::google::protobuf::Timestamp;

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
