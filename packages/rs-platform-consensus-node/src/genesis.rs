//! Reads Tenderdash's `genesis.json`.

use std::fmt;
use std::io;

use base64::prelude::{Engine as _, BASE64_STANDARD as BASE64};
use platform_consensus::proto::abci::{ValidatorSetUpdate, ValidatorUpdate};
use platform_consensus::proto::crypto::{public_key, PublicKey};
use platform_consensus::{
    is_order_chain, Bls, ConsensusParams, Time, ValidatorSet, MILLISECOND, SECOND,
};
use prost_types::Timestamp;
use serde::de::{Deserializer, Error, MapAccess, SeqAccess, Visitor};
use serde::Deserialize;
use serde_json::{Map, Value};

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

/// JSON that can only be read one way. Tenderdash merges fields that are there twice and passes
/// over the case of their names, and another reading would start another chain.
struct Clear(Value);

impl<'de> Deserialize<'de> for Clear {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(ReadClear).map(Self)
    }
}

struct ReadClear;

impl<'de> Visitor<'de> for ReadClear {
    type Value = Value;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("JSON")
    }

    fn visit_bool<E>(self, value: bool) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_i64<E>(self, value: i64) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_u64<E>(self, value: u64) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_f64<E>(self, value: f64) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_str<E>(self, value: &str) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> Result<Value, A::Error> {
        let mut read = Vec::new();
        while let Some(Clear(item)) = items.next_element()? {
            read.push(item);
        }
        Ok(read.into())
    }

    fn visit_map<A: MapAccess<'de>>(self, mut fields: A) -> Result<Value, A::Error> {
        let mut read = Map::new();
        while let Some((name, Clear(value))) = fields.next_entry::<String, Clear>()? {
            let is_plain = |letter: char| matches!(letter, 'a'..='z' | '0'..='9' | '_');
            if !name.chars().all(is_plain) {
                return Err(A::Error::custom(format!(
                    "the field {name:?} has other letters than a to z"
                )));
            }
            if read.contains_key(&name) {
                return Err(A::Error::custom(format!(
                    "the field {name:?} is there twice"
                )));
            }
            read.insert(name, value);
        }
        Ok(read.into())
    }
}

/// A number that Tenderdash takes only as text. One that is missing is the default.
fn number(object: &Value, name: &str, default: i64) -> io::Result<i64> {
    let number = match &object[name] {
        Value::Null => return Ok(default),
        Value::String(text) => text.parse().ok(),
        _ => None,
    };
    number.ok_or_else(|| odd(&format!("{name} is not a number in quotes")))
}

/// A number that Tenderdash takes only without quotes. One that is missing is zero.
fn unsigned<T: TryFrom<u64>>(object: &Value, name: &str) -> io::Result<T> {
    let number = match &object[name] {
        Value::Null => Some(0),
        value => value.as_u64(),
    };
    number
        .and_then(|number| number.try_into().ok())
        .ok_or_else(|| odd(&format!("{name} is not a number, or out of range")))
}

/// The fields of an object, unless it is missing. Anything else in its place is a mistake.
fn fields<'a>(object: &'a Value, name: &str) -> io::Result<Option<&'a Value>> {
    match &object[name] {
        Value::Null => Ok(None),
        fields @ Value::Object(_) => Ok(Some(fields)),
        _ => Err(odd(&format!("{name} has no fields"))),
    }
}

fn read_params(file: &Value) -> io::Result<ConsensusParams> {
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
    let Some(params) = fields(file, "consensus_params")? else {
        return Ok(defaults);
    };
    // A group that is left out has its defaults. In one that is there, what is left out is zero,
    // except for durations.
    let mut read = defaults;
    let group = |name: &str| fields(params, name);
    if let Some(block) = group("block")? {
        read.block_max_bytes = number(block, "max_bytes", 0)?;
        read.block_max_gas = number(block, "max_gas", 0)?;
        read.max_witness_bytes = number(block, "max_witness_bytes", 0)?;
        read.witness_retention = number(block, "witness_retention", 0)?;
    }
    if let Some(evidence) = group("evidence")? {
        read.evidence_max_age_blocks = number(evidence, "max_age_num_blocks", 0)?;
        read.evidence_max_age = number(evidence, "max_age_duration", 0)?;
        read.evidence_max_bytes = number(evidence, "max_bytes", 0)?;
    }
    if let Some(validator) = group("validator")? {
        read.pub_key_types = match &validator["pub_key_types"] {
            Value::Null => Vec::new(),
            names => serde_json::from_value(names.clone())
                .map_err(|_| odd("pub_key_types is not a list of names"))?,
        };
        read.voting_power_threshold = match &validator["threshold"] {
            Value::Null => None,
            threshold => {
                let threshold = threshold.as_u64();
                Some(threshold.ok_or_else(|| odd("threshold is not a number"))?)
            }
        };
    }
    if let Some(version) = group("version")? {
        read.consensus_version = number(version, "consensus", 0)?
            .try_into()
            .map_err(|_| odd("consensus is out of range"))?;
    }
    if let Some(synchrony) = group("synchrony")? {
        read.message_delay = number(synchrony, "message_delay", read.message_delay)?;
        read.precision = number(synchrony, "precision", read.precision)?;
    }
    if let Some(timeout) = group("timeout")? {
        read.propose = number(timeout, "propose", read.propose)?;
        read.propose_delta = number(timeout, "propose_delta", read.propose_delta)?;
        read.vote = number(timeout, "vote", read.vote)?;
        read.vote_delta = number(timeout, "vote_delta", read.vote_delta)?;
        read.proposer_heartbeat = number(timeout, "proposer_heartbeat", 0)?;
        read.proposer_silence = number(timeout, "proposer_silence", 0)?;
    }
    if let Some(abci) = group("abci")? {
        read.recheck_tx = match &abci["recheck_tx"] {
            Value::Null => false,
            recheck => {
                let recheck = recheck.as_bool();
                recheck.ok_or_else(|| odd("recheck_tx is not true or false"))?
            }
        };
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
                    cannot_propose: false,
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
        let Clear(file) = serde_json::from_str(text)?;
        let chain_id = file["chain_id"].as_str().unwrap_or_default().to_string();
        if chain_id.is_empty() || chain_id.len() > 50 {
            return Err(odd("a chain ID has 1 to 50 letters"));
        }
        if is_order_chain(&chain_id) {
            return Err(odd("this chain ID would name the orders of another chain"));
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
        let initial_height = number(&file, "initial_height", 1)?;
        if initial_height < 0 {
            return Err(odd("initial_height is negative"));
        }
        let params = read_params(&file)?;
        params
            .check_witness_limits()
            .and_then(|()| params.validate())
            .map_err(|error| odd(&error.to_string()))?;
        Ok(Self {
            chain: Chain {
                chain_id,
                initial_height: initial_height.max(1),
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
        assert_eq!(genesis.app_state, br#"{"version":1}"#);
    }

    #[test]
    fn should_refuse_a_file_that_tenderdash_would_read_in_another_way() {
        for text in [
            r#"{"chain_id": "a", "Chain_ID": "b"}"#,
            r#"{"chain_id": "a", "consensus_params": {"block": {"max_gas": "1", "max_gas": "2"}}}"#,
            r#"{"chain_id": "a", "consensus_params": {"Block": {"max_gas": "1"}}}"#,
        ] {
            Genesis::read(text, Time(5)).expect_err(text);
        }
    }

    #[test]
    fn should_fill_in_only_what_tenderdash_fills_in() {
        let read = |params: &str| {
            let file = format!(r#"{{"consensus_params": {params}}}"#);
            read_params(&serde_json::from_str(&file).expect("JSON")).expect("parameters")
        };
        let all = read("null");
        assert_eq!((all.block_max_gas, all.propose), (-1, 3 * SECOND));
        let some = read(r#"{"block": {"max_bytes": "7"}, "timeout": {"propose": "0"}}"#);
        assert_eq!((some.block_max_bytes, some.block_max_gas), (7, 0));
        assert_eq!(
            (some.evidence_max_bytes, some.recheck_tx),
            (1_048_576, true)
        );
        assert_eq!((some.propose, some.vote), (0, SECOND));
    }

    #[test]
    fn should_hash_all_parameters_as_tenderdash_does() {
        // From Tenderdash's `spec/consensus/consensus-params-commitment-vectors.json`.
        let vectors: Value = serde_json::from_str(include_str!("../tests/fixtures/params.json"))
            .expect("the vectors are JSON");
        let read = |vector: &Value| {
            let file = serde_json::json!({"consensus_params": vector["params"]});
            read_params(&file).expect("parameters")
        };
        for vector in vectors["valid"].as_array().expect("a list") {
            let params = read(vector);
            assert_eq!(hex::encode(params.hash()), vector["hash"], "{vector}");
            let again = ConsensusParams::from_proto(&params.to_proto()).expect("parameters");
            assert_eq!(again, params);
        }
        for vector in vectors["invalid"].as_array().expect("a list") {
            assert!(read(vector).validate().is_err(), "{vector}");
        }
    }

    #[test]
    fn should_not_start_a_chain_whose_blocks_can_have_no_witnesses_as_they_should() {
        let vectors: Value = serde_json::from_str(include_str!("../tests/fixtures/params.json"))
            .expect("the vectors are JSON");
        let mut params = vectors["valid"][0]["params"].clone();
        let mut read = |bytes: &str, retention: &str| {
            params["block"]["max_witness_bytes"] = bytes.into();
            params["block"]["witness_retention"] = retention.into();
            let file = serde_json::json!({"chain_id": "chain", "consensus_params": params});
            Genesis::read(&file.to_string(), Time(0))
        };
        assert!(read("1000", "5").is_ok());
        assert!(read("0", "5").is_err());
        assert!(read("1000", "0").is_err());
    }

    #[test]
    fn should_refuse_what_is_no_genesis() {
        for text in [
            "",
            "{}",
            r#"{"chain_id": "chain", "initial_height": "x"}"#,
            r#"{"chain_id": "chain/orders"}"#,
            r#"{"chain_id": "chain", "genesis_time": "yesterday"}"#,
            r#"{"chain_id": "chain", "validators": [{}]}"#,
            r#"{"chain_id": "chain", "app_state": {}}"#,
            r#"{"chain_id": "chain", "initial_height": "-1"}"#,
            r#"{"chain_id": "chain", "initial_height": 1}"#,
            r#"{"chain_id": "chain", "validator_quorum_type": "6"}"#,
        ] {
            assert!(Genesis::read(text, Time(0)).is_err(), "{text}");
        }
        // Defaults must not take the place of what the file has by mistake.
        for params in [
            "5",
            r#"{"timeout": 5}"#,
            r#"{"synchrony": []}"#,
            r#"{"timeout": {"propose": 7}}"#,
            r#"{"abci": {"recheck_tx": "true"}}"#,
            r#"{"validator": {"pub_key_types": ["bls12381", null]}}"#,
        ] {
            let text = format!(r#"{{"chain_id": "chain", "consensus_params": {params}}}"#);
            assert!(Genesis::read(&text, Time(0)).is_err(), "{text}");
        }
    }
}
