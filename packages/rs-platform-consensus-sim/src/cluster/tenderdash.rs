//! Runs Tenderdash itself as a node of a live network.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use base64::prelude::{Engine, BASE64_STANDARD};
use platform_consensus::{ConsensusParams, ValidatorSet};
use platform_consensus_node::Genesis;
use platform_consensus_p2p::NodeAddress;
use serde_json::{json, Value};

use crate::world::Quorum;

/// What a Tenderdash node is made of.
pub(super) struct Setup<'a> {
    /// The program.
    pub(super) program: &'a Path,
    /// Its directory, which stays when the node stops.
    pub(super) home: PathBuf,
    /// Its secret node key, whose ID is that of the address.
    pub(super) node_key: String,
    pub(super) address: NodeAddress,
    pub(super) peers: Vec<NodeAddress>,
    pub(super) genesis: &'a Genesis,
    pub(super) pro_tx_hash: [u8; 32],
    /// The quorums the node may be in.
    pub(super) quorums: Vec<&'a Quorum>,
    /// The port of its application.
    pub(super) app_port: u16,
    pub(super) rpc_port: u16,
    /// Whether to start from a snapshot.
    pub(super) state_sync: bool,
}

/// A running Tenderdash, which is killed when this goes.
pub(super) struct Tenderdash(Child);

impl Drop for Tenderdash {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Tenderdash {
    pub(super) fn has_ended(&mut self) -> bool {
        !matches!(self.0.try_wait(), Ok(None))
    }
}

/// The transactions a second that dashmate lets a node send to a peer and take from one, unless
/// a network sets more. A node drops what a peer sends beyond ten times that at once, so a peer
/// that does not hold back loses transactions here as it would there.
pub(super) const TX_SEND_RATE: u32 = 10;
const TX_RECEIVE_RATE: u32 = 12;

fn upper(hash: &[u8]) -> String {
    hex::encode_upper(hash)
}

fn key(kind: &str, bytes: &[u8]) -> Value {
    json!({"type": format!("tendermint/{kind}BLS12381"), "value": BASE64_STANDARD.encode(bytes)})
}

fn params(params: &ConsensusParams) -> Value {
    let text = |number: i64| number.to_string();
    json!({
        "block": {
            "max_bytes": text(params.block_max_bytes),
            "max_gas": text(params.block_max_gas),
            "max_witness_bytes": text(params.max_witness_bytes),
            "witness_retention": text(params.witness_retention),
        },
        "evidence": {
            "max_age_num_blocks": text(params.evidence_max_age_blocks),
            "max_age_duration": text(params.evidence_max_age),
            "max_bytes": text(params.evidence_max_bytes),
        },
        "validator": {
            "pub_key_types": params.pub_key_types,
            "threshold": params.voting_power_threshold,
        },
        "version": {"consensus": params.consensus_version.to_string()},
        "synchrony": {
            "precision": text(params.precision),
            "message_delay": text(params.message_delay),
        },
        "timeout": {
            "propose": text(params.propose),
            "propose_delta": text(params.propose_delta),
            "vote": text(params.vote),
            "vote_delta": text(params.vote_delta),
            "proposer_heartbeat": text(params.proposer_heartbeat),
            "proposer_silence": text(params.proposer_silence),
        },
        "abci": {"recheck_tx": params.recheck_tx},
    })
}

fn genesis_file(genesis: &Genesis, set: &ValidatorSet) -> Result<Value, String> {
    let time = prost_types::Timestamp::from(genesis.time).to_string();
    let validators: Vec<_> = set
        .validators
        .iter()
        .map(|validator| {
            json!({
                "pub_key": key("PubKey", validator.public_key.as_deref().unwrap_or_default()),
                "power": validator.voting_power,
                "name": "",
                "pro_tx_hash": upper(&validator.pro_tx_hash),
            })
        })
        .collect();
    Ok(json!({
        "genesis_time": time,
        "chain_id": genesis.chain.chain_id,
        "initial_height": genesis.chain.initial_height.to_string(),
        "consensus_params": params(&genesis.params),
        "validators": validators,
        "initial_core_chain_locked_height": genesis.core_height,
        "validator_quorum_threshold_public_key": key("PubKey", &set.threshold_public_key),
        "validator_quorum_type": genesis.quorum_type,
        "validator_quorum_hash": upper(&set.quorum_hash),
    }))
}

/// Writes a node's files, unless they are there, and starts it.
pub(super) fn run(setup: &Setup<'_>) -> Result<Tenderdash, String> {
    let failed = |error: io::Error| error.to_string();
    write_files(setup)?;
    let log = File::options()
        .create(true)
        .append(true)
        .open(setup.home.join("log.txt"))
        .map_err(failed)?;
    Command::new(setup.program)
        .args(["start", "--home"])
        .arg(&setup.home)
        .stdin(Stdio::null())
        .stdout(log.try_clone().map_err(failed)?)
        .stderr(log)
        .spawn()
        .map(Tenderdash)
        .map_err(failed)
}

/// Writes a node's files, except for those that are there already.
pub(super) fn write_files(setup: &Setup<'_>) -> Result<(), String> {
    let failed = |error: io::Error| error.to_string();
    let config = setup.home.join("config");
    if !config.exists() {
        fs::create_dir_all(&config).map_err(failed)?;
        fs::create_dir_all(setup.home.join("data")).map_err(failed)?;
        let set = setup.genesis.validators.as_ref().ok_or("no validators")?;
        let write = |name: &str, value: &Value| {
            fs::write(config.join(name), value.to_string()).map_err(failed)
        };
        write("genesis.json", &genesis_file(setup.genesis, set)?)?;
        fs::write(config.join("node_key.json"), &setup.node_key).map_err(failed)?;
        let signed = json!({"height": "0", "round": 0, "step": 0});
        let path = setup.home.join("data").join("priv_validator_state.json");
        fs::write(path, signed.to_string()).map_err(failed)?;
        let keys: serde_json::Map<_, _> = setup
            .quorums
            .iter()
            .filter_map(|quorum| {
                let (secret, public) = quorum.share(&setup.pro_tx_hash)?;
                let keys = json!({
                    "priv_key": key("PrivKey", &secret),
                    "pub_key": key("PubKey", &public),
                    "threshold_public_key": key("PubKey", &quorum.set.threshold_public_key),
                });
                Some((upper(&quorum.set.quorum_hash), keys))
            })
            .collect();
        write(
            "priv_validator_key.json",
            &json!({
                "private_keys": keys,
                "update_heights": {},
                "first_height_of_quorums": {},
                "pro_tx_hash": upper(&setup.pro_tx_hash),
            }),
        )?;
    }
    let peers: Vec<_> = setup
        .peers
        .iter()
        .map(|peer| format!("{}@{}:{}", peer.id, peer.host, peer.port))
        .collect();
    let settings = format!(
        r#"moniker = "tenderdash"
mode = "validator"
log-level = "info"

[abci]
address = "tcp://127.0.0.1:{}"
transport = "socket"

[rpc]
laddr = "tcp://127.0.0.1:{}"

[p2p]
laddr = "tcp://127.0.0.1:{}"
persistent-peers = "{}"
flush-throttle-timeout = "10ms"

[consensus]
peer-gossip-sleep-duration = "10ms"
peer-query-maj23-sleep-duration = "500ms"

[mempool]
tx-send-rate-limit = {TX_SEND_RATE}
tx-recv-rate-limit = {TX_RECEIVE_RATE}

[statesync]
enable = {}
use-p2p = true
discovery-time = "5s"

[tx-index]
indexer = ["null"]
"#,
        setup.app_port,
        setup.rpc_port,
        setup.address.port,
        peers.join(","),
        setup.state_sync,
    );
    fs::write(config.join("config.toml"), settings).map_err(failed)
}
