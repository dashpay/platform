//! Reads Tenderdash's `genesis.json`.

use std::io;

use base64::prelude::{Engine as _, BASE64_STANDARD as BASE64};
use platform_consensus::proto::abci::{ValidatorSetUpdate, ValidatorUpdate};
use platform_consensus::proto::crypto::{public_key, PublicKey};
use platform_consensus::{Bls, ConsensusParams, Time, ValidatorSet, MILLISECOND, SECOND};
use prost_types::Timestamp;
use serde_json::Value;

use crate::app::{Chain, Genesis};

const HOUR: i64 = 3600 * SECOND;
const BLS_KEY: &str = "tendermint/PubKeyBLS12381";
const DEFAULT_POWER: i64 = 100;

fn odd(what: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("the genesis file: {what}"),
    )
}

/// A number, which Go writes as text when it has 64 bits. One that is missing is the default.
fn number(object: &Value, name: &str, default: i64) -> io::Result<i64> {
    let number = match &object[name] {
        Value::Null => return Ok(default),
        Value::String(text) => text.parse().ok(),
        value => value.as_i64(),
    };
    number.ok_or_else(|| odd(&format!("{name} is not a number")))
}

fn unsigned<T: TryFrom<i64>>(object: &Value, name: &str) -> io::Result<T> {
    number(object, name, 0)?
        .try_into()
        .map_err(|_| odd(&format!("{name} is out of range")))
}

/// A section, unless it is missing or holds nothing but zeros.
fn section<'a>(params: &'a Value, name: &str) -> Option<&'a Value> {
    let section = &params[name];
    let is_zero = |value: &Value| matches!(value.as_str(), Some("0" | "")) || value == 0;
    let is_set = section
        .as_object()
        .is_some_and(|fields| fields.values().any(|value| !is_zero(value)));
    is_set.then_some(section)
}

fn read_params(params: &Value) -> io::Result<ConsensusParams> {
    let defaults = ConsensusParams {
        block_max_bytes: 22_020_096,
        block_max_gas: -1,
        evidence_max_age_blocks: 100_000,
        evidence_max_age: 48 * HOUR,
        evidence_max_bytes: 1_048_576,
        pub_key_types: vec!["bls12381".to_string()],
        message_delay: 12 * SECOND,
        precision: 505 * MILLISECOND,
        propose: 3 * SECOND,
        propose_delta: 500 * MILLISECOND,
        vote: SECOND,
        vote_delta: 500 * MILLISECOND,
        recheck_tx: true,
        ..ConsensusParams::default()
    };
    if params.is_null() {
        return Ok(defaults);
    }
    let (block, evidence) = (&params["block"], &params["evidence"]);
    let (validator, version) = (&params["validator"], &params["version"]);
    // Only these two are filled in when the file has other parameters.
    let mut read = ConsensusParams {
        block_max_bytes: number(block, "max_bytes", 0)?,
        block_max_gas: number(block, "max_gas", 0)?,
        evidence_max_age_blocks: number(evidence, "max_age_num_blocks", 0)?,
        evidence_max_age: number(evidence, "max_age_duration", 0)?,
        evidence_max_bytes: number(evidence, "max_bytes", 0)?,
        pub_key_types: validator["pub_key_types"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|name| name.as_str().map(str::to_string))
            .collect(),
        voting_power_threshold: match &validator["threshold"] {
            Value::Null => None,
            _ => Some(unsigned(validator, "threshold")?),
        },
        app_version: unsigned(version, "app_version")?,
        consensus_version: unsigned(version, "consensus")?,
        recheck_tx: params["abci"]["recheck_tx"].as_bool().unwrap_or(false),
        ..defaults
    };
    if let Some(synchrony) = section(params, "synchrony") {
        read.message_delay = number(synchrony, "message_delay", 0)?;
        read.precision = number(synchrony, "precision", 0)?;
    }
    if let Some(timeout) = section(params, "timeout") {
        read.propose = number(timeout, "propose", 0)?;
        read.propose_delta = number(timeout, "propose_delta", 0)?;
        read.vote = number(timeout, "vote", 0)?;
        read.vote_delta = number(timeout, "vote_delta", 0)?;
        read.proposer_heartbeat = number(timeout, "proposer_heartbeat", 0)?;
        read.proposer_silence = number(timeout, "proposer_silence", 0)?;
    }
    Ok(read)
}

fn read_key(key: &Value) -> io::Result<Option<PublicKey>> {
    if key.is_null() {
        return Ok(None);
    }
    let bytes = key["value"].as_str().filter(|_| key["type"] == BLS_KEY);
    let bytes = bytes.and_then(|bytes| BASE64.decode(bytes).ok());
    let bytes = bytes.ok_or_else(|| odd("a public key that is none"))?;
    Ok(Some(PublicKey {
        sum: Some(public_key::Sum::Bls12381(bytes)),
    }))
}

fn read_hash(hash: &Value) -> io::Result<Vec<u8>> {
    let hash = hash.as_str().and_then(|hash| hex::decode(hash).ok());
    hash.ok_or_else(|| odd("a hash that is none"))
}

/// The validators, for a network whose application does not name them.
fn read_validators(
    file: &Value,
    quorum_type: u8,
    params: &ConsensusParams,
) -> io::Result<Option<ValidatorSet>> {
    let Some(validators) = file["validators"].as_array().filter(|all| !all.is_empty()) else {
        return Ok(None);
    };
    let update = ValidatorSetUpdate {
        validator_updates: validators
            .iter()
            .map(|validator| {
                Ok(ValidatorUpdate {
                    pub_key: read_key(&validator["pub_key"])?,
                    // Tenderdash does not look at the powers here.
                    power: DEFAULT_POWER,
                    pro_tx_hash: read_hash(&validator["pro_tx_hash"])?,
                    node_address: String::new(),
                })
            })
            .collect::<io::Result<_>>()?,
        threshold_public_key: read_key(&file["validator_quorum_threshold_public_key"])?,
        quorum_hash: read_hash(&file["validator_quorum_hash"])?,
    };
    ValidatorSet::from_update(&Bls, &update, quorum_type, params)
        .map(Some)
        .map_err(|error| odd(&error.to_string()))
}

impl Genesis {
    /// Reads Tenderdash's genesis file. A chain that names no time starts `now`, unless the
    /// application names one.
    pub fn read(text: &str, now: Time) -> io::Result<Self> {
        let file: Value = serde_json::from_str(text)?;
        let chain_id = file["chain_id"].as_str().unwrap_or_default().to_string();
        if chain_id.is_empty() || chain_id.len() > 50 {
            return Err(odd("a chain ID has 1 to 50 letters"));
        }
        let time = match &file["genesis_time"] {
            Value::Null => now,
            time => {
                let time = time
                    .as_str()
                    .and_then(|time| time.parse::<Timestamp>().ok());
                time.map(Time::from).ok_or_else(|| odd("an odd time"))?
            }
        };
        let app_state = match &file["app_state"] {
            Value::Null => Vec::new(),
            state => {
                let state = state.as_str().and_then(|text| BASE64.decode(text).ok());
                state.ok_or_else(|| odd("the application state is not in base 64"))?
            }
        };
        let quorum_type = match unsigned(&file, "validator_quorum_type")? {
            0 => unsigned(&file, "quorum_type")?,
            quorum_type => quorum_type,
        };
        let params = read_params(&file["consensus_params"])?;
        Ok(Self {
            chain: Chain {
                chain_id,
                initial_height: number(&file, "initial_height", 1)?.max(1),
            },
            time,
            core_height: unsigned(&file, "initial_core_chain_locked_height")?,
            validators: read_validators(&file, quorum_type, &params)?,
            params,
            quorum_type,
            app_state,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_read_the_genesis_file_of_a_network() {
        let text = r#"{
            "chain_id": "dash-testnet-51",
            "validator_quorum_type": 6,
            "consensus_params": {
                "block": {"max_bytes": "2097152", "max_gas": "57631392000", "time_iota_ms": "5000"},
                "evidence": {"max_age_num_blocks": "100000", "max_age_duration": "172800000000000",
                    "max_bytes": "512000"},
                "validator": {"pub_key_types": ["bls12381"]},
                "timeout": {"propose": "30000000000", "propose_delta": "1000000000",
                    "vote": "2000000000", "vote_delta": "500000000", "commit": "0"},
                "synchrony": {"message_delay": "32000000000", "precision": "500000000"},
                "abci": {"recheck_tx": true},
                "version": {"app_version": "1", "consensus": "0"}
            },
            "app_state": "eyJ2ZXJzaW9uIjoxfQ=="
        }"#;
        let genesis = Genesis::read(text, Time(5)).expect("a genesis");
        assert_eq!(genesis.chain.chain_id, "dash-testnet-51");
        assert_eq!(genesis.chain.initial_height, 1);
        assert_eq!((genesis.time, genesis.quorum_type), (Time(5), 6));
        assert_eq!(genesis.params.propose, 30 * SECOND);
        assert_eq!(genesis.params.message_delay, 32 * SECOND);
        assert_eq!(genesis.params.app_version, 1);
        assert_eq!(genesis.app_state, br#"{"version":1}"#);
    }

    #[test]
    fn should_fill_in_only_what_tenderdash_fills_in() {
        let read = |params: &str| {
            let text = format!(r#"{{"chain_id": "chain", "consensus_params": {params}}}"#);
            Genesis::read(&text, Time(0)).expect("a genesis").params
        };
        let all = read("null");
        assert_eq!((all.block_max_gas, all.propose), (-1, 3 * SECOND));
        let some = read(r#"{"block": {"max_bytes": "7"}, "timeout": {"propose": "0"}}"#);
        assert_eq!((some.block_max_bytes, some.block_max_gas), (7, 0));
        assert_eq!((some.evidence_max_bytes, some.recheck_tx), (0, false));
        assert_eq!((some.propose, some.vote), (3 * SECOND, SECOND));
        let timeout = read(r#"{"timeout": {"propose": "9"}}"#);
        assert_eq!((timeout.propose, timeout.vote), (9, 0));
    }

    #[test]
    fn should_refuse_what_is_no_genesis() {
        for text in [
            "",
            "{}",
            r#"{"chain_id": "chain", "initial_height": "x"}"#,
            r#"{"chain_id": "chain", "genesis_time": "yesterday"}"#,
            r#"{"chain_id": "chain", "validators": [{}]}"#,
            r#"{"chain_id": "chain", "app_state": {}}"#,
        ] {
            assert!(Genesis::read(text, Time(0)).is_err(), "{text}");
        }
    }
}
