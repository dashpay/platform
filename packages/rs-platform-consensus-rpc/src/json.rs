//! The chain's types as Tenderdash writes them in JSON.

use base64::prelude::{Engine as _, BASE64_STANDARD as BASE64};
use chrono::{DateTime, SecondsFormat, Utc};
use platform_consensus::proto::abci::{
    Event, ExecTxResult, ResponseCheckTx, ResponseProcessProposal, ResponseQuery,
    ValidatorSetUpdate,
};
use platform_consensus::proto::crypto::{public_key, PublicKey};
use platform_consensus::proto::types as pb;
use platform_consensus::{
    Block, BlockId, Commit, ConsensusParams, PartSetHeader, Validator, ValidatorSet,
};
use platform_consensus_node::{BlockMeta, Genesis};
use prost_types::{Duration, Timestamp};
use serde_json::{json, Map, Value};

/// Bytes in base 64, as Go writes them.
pub(crate) fn base64(bytes: &[u8]) -> String {
    BASE64.encode(bytes)
}

/// Bytes in hexadecimal, as Tenderdash writes hashes.
pub(crate) fn hex(bytes: &[u8]) -> String {
    hex::encode_upper(bytes)
}

pub(crate) fn time(time: Option<&Timestamp>) -> String {
    let Some(time) = time else {
        return "0001-01-01T00:00:00Z".to_string();
    };
    let nanos = u32::try_from(time.nanos).unwrap_or_default();
    let time = DateTime::<Utc>::from_timestamp(time.seconds, nanos).unwrap_or_default();
    let text = time.to_rfc3339_opts(SecondsFormat::Nanos, true);
    // Go leaves out the zeros at the end.
    let text = text.trim_end_matches('Z').trim_end_matches('0');
    format!("{}Z", text.trim_end_matches('.'))
}

/// Fields that are left out when they hold nothing.
struct Fields(Map<String, Value>);

impl Fields {
    fn new() -> Self {
        Self(Map::new())
    }

    fn set(self, name: &str, value: impl Into<Value>) -> Self {
        let value = value.into();
        let is_empty = match &value {
            Value::Null => true,
            Value::Bool(value) => !value,
            Value::Number(value) => value.as_i64() == Some(0),
            Value::String(value) => value.is_empty(),
            Value::Array(value) => value.is_empty(),
            Value::Object(_) => false,
        };
        if is_empty {
            return self;
        }
        self.always(name, value)
    }

    /// Sets a field that is there even when it holds nothing.
    fn always(mut self, name: &str, value: impl Into<Value>) -> Self {
        self.0.insert(name.to_string(), value.into());
        self
    }

    fn done(self) -> Value {
        Value::Object(self.0)
    }
}

/// A list as Go writes it: `null` when it holds nothing.
fn list<T>(items: &[T], write: impl Fn(&T) -> Value) -> Value {
    if items.is_empty() {
        return Value::Null;
    }
    items.iter().map(write).collect()
}

fn parts(header: &PartSetHeader) -> Value {
    json!({"total": header.total, "hash": hex(&header.hash)})
}

pub(crate) fn block_id(id: &BlockId) -> Value {
    json!({
        "hash": hex(&id.hash),
        "parts": parts(&id.part_set_header),
        "state_id": hex(&id.state_id),
    })
}

fn stored_block_id(id: Option<&pb::BlockId>) -> Value {
    block_id(&BlockId::from_proto(id).unwrap_or_default())
}

pub(crate) fn header(header: &pb::Header) -> Value {
    let version = header.version.unwrap_or_default();
    json!({
        "version": {"block": version.block.to_string(), "app": version.app.to_string()},
        "chain_id": header.chain_id,
        "height": header.height.to_string(),
        "core_chain_locked_height": header.core_chain_locked_height,
        "time": time(header.time.as_ref()),
        "last_block_id": stored_block_id(header.last_block_id.as_ref()),
        "last_commit_hash": hex(&header.last_commit_hash),
        "data_hash": hex(&header.data_hash),
        "validators_hash": hex(&header.validators_hash),
        "next_validators_hash": hex(&header.next_validators_hash),
        "consensus_hash": hex(&header.consensus_hash),
        "next_consensus_hash": hex(&header.next_consensus_hash),
        "app_hash": hex(&header.app_hash),
        "results_hash": hex(&header.results_hash),
        "evidence_hash": hex(&header.evidence_hash),
        "proposer_pro_tx_hash": hex(&header.proposer_pro_tx_hash),
        "proposed_protocol_version": header.proposed_app_version,
    })
}

fn extensions(extensions: &[pb::VoteExtension]) -> Value {
    list(extensions, |extension| {
        let request = extension.sign_request_id.as_ref();
        let request = request.map(|id| Fields::new().set("sign_request_id", base64(id)).done());
        Fields::new()
            .set("type", extension.r#type)
            .set("extension", base64(&extension.extension))
            .set("signature", base64(&extension.signature))
            .always("XSignRequestId", request)
            .done()
    })
}

pub(crate) fn commit(commit: &Commit) -> Value {
    json!({
        "height": commit.height,
        "round": commit.round,
        "block_id": block_id(&commit.block_id),
        "quorum_hash": hex(&commit.quorum_hash),
        // The commit before the first block has none.
        "threshold_block_signature": Some(&commit.threshold_block_signature)
            .filter(|signature| !signature.is_empty())
            .map(|signature| base64(signature)),
        "threshold_vote_extensions": extensions(&commit.threshold_vote_extensions),
    })
}

pub(crate) fn vote(vote: Option<&pb::Vote>) -> Value {
    let Some(vote) = vote else {
        return Value::Null;
    };
    json!({
        "type": vote.r#type,
        "height": vote.height.to_string(),
        "round": vote.round,
        "block_id": stored_block_id(vote.block_id.as_ref()),
        "validator_pro_tx_hash": hex(&vote.validator_pro_tx_hash),
        "validator_index": vote.validator_index,
        "block_signature": hex(&vote.block_signature),
        "vote_extensions": extensions(&vote.vote_extensions),
    })
}

pub(crate) fn evidence(evidence: &pb::DuplicateVoteEvidence) -> Value {
    json!({
        "type": "tendermint/DuplicateVoteEvidence",
        "value": {
            "vote_a": vote(evidence.vote_a.as_ref()),
            "vote_b": vote(evidence.vote_b.as_ref()),
            "TotalVotingPower": evidence.total_voting_power.to_string(),
            "ValidatorPower": evidence.validator_power.to_string(),
            "Timestamp": time(evidence.timestamp.as_ref()),
        },
    })
}

fn read_number<T: TryFrom<i64>>(value: &Value) -> Option<T> {
    let number = match value {
        Value::String(text) => text.parse().ok()?,
        value => value.as_i64()?,
    };
    number.try_into().ok()
}

fn read_hex(value: &Value) -> Option<Vec<u8>> {
    hex::decode(value.as_str()?).ok()
}

fn read_base64(value: &Value) -> Option<Vec<u8>> {
    match value {
        Value::Null => Some(Vec::new()),
        value => BASE64.decode(value.as_str()?).ok(),
    }
}

fn read_time(value: &Value) -> Option<Timestamp> {
    let time = DateTime::parse_from_rfc3339(value.as_str()?).ok()?;
    Some(Timestamp {
        seconds: time.timestamp(),
        nanos: i32::try_from(time.timestamp_subsec_nanos()).ok()?,
    })
}

fn read_vote(vote: &Value) -> Option<pb::Vote> {
    let id = &vote["block_id"];
    let parts = &id["parts"];
    let extensions = match &vote["vote_extensions"] {
        Value::Null => Vec::new(),
        extensions => extensions
            .as_array()?
            .iter()
            .map(|extension| {
                let request = &extension["XSignRequestId"]["sign_request_id"];
                Some(pb::VoteExtension {
                    r#type: read_number(&extension["type"])?,
                    extension: read_base64(&extension["extension"])?,
                    signature: read_base64(&extension["signature"])?,
                    sign_request_id: match request {
                        Value::Null => None,
                        request => Some(read_base64(request)?),
                    },
                })
            })
            .collect::<Option<_>>()?,
    };
    Some(pb::Vote {
        r#type: read_number(&vote["type"])?,
        height: read_number(&vote["height"])?,
        round: read_number(&vote["round"])?,
        block_id: Some(pb::BlockId {
            hash: read_hex(&id["hash"])?,
            part_set_header: Some(pb::PartSetHeader {
                total: read_number(&parts["total"])?,
                hash: read_hex(&parts["hash"])?,
            }),
            state_id: read_hex(&id["state_id"])?,
        }),
        validator_pro_tx_hash: read_hex(&vote["validator_pro_tx_hash"])?,
        validator_index: read_number(&vote["validator_index"])?,
        block_signature: read_hex(&vote["block_signature"])?,
        vote_extensions: extensions,
    })
}

/// Reads what [`evidence`] writes.
pub(crate) fn read_evidence(evidence: &Value) -> Option<pb::DuplicateVoteEvidence> {
    if evidence["type"] != "tendermint/DuplicateVoteEvidence" {
        return None;
    }
    let evidence = &evidence["value"];
    Some(pb::DuplicateVoteEvidence {
        vote_a: Some(read_vote(&evidence["vote_a"])?),
        vote_b: Some(read_vote(&evidence["vote_b"])?),
        total_voting_power: read_number(&evidence["TotalVotingPower"])?,
        validator_power: read_number(&evidence["ValidatorPower"])?,
        timestamp: Some(read_time(&evidence["Timestamp"])?),
    })
}

pub(crate) fn query(response: &ResponseQuery) -> Value {
    let proof = response.proof_ops.as_ref().map(|proof| {
        let ops = proof
            .ops
            .iter()
            .map(|op| json!({"type": op.r#type, "key": base64(&op.key), "data": base64(&op.data)}));
        json!({"ops": ops.collect::<Vec<_>>()})
    });
    json!({
        "code": response.code,
        "log": response.log,
        "info": response.info,
        "index": response.index.to_string(),
        "key": base64(&response.key),
        "value": base64(&response.value),
        "proofOps": proof,
        "height": response.height.to_string(),
        "codespace": response.codespace,
    })
}

pub(crate) fn transactions<'a>(transactions: impl Iterator<Item = &'a Vec<u8>>) -> Value {
    transactions.map(|bytes| base64(bytes)).collect()
}

pub(crate) fn block(block: &Block) -> Value {
    let chain_lock = block.core_chain_lock.as_ref().map(|lock| {
        let height = lock.core_block_height;
        let height = if height == 0 {
            String::new()
        } else {
            height.to_string()
        };
        Fields::new()
            .set("core_block_height", height)
            .set("core_block_hash", base64(&lock.core_block_hash))
            .set("signature", base64(&lock.signature))
            .done()
    });
    let mut value = json!({
        "header": header(&block.header),
        "data": {"txs": transactions(block.transactions.iter())},
        "core_chain_lock": chain_lock,
        "evidence": block.evidence.iter().map(evidence).collect::<Vec<_>>(),
        "last_commit": commit(&block.last_commit),
    });
    if let Some(witnesses) = &block.witnesses {
        value["witness_part_set_header"] = parts(witnesses);
    }
    value
}

pub(crate) fn block_meta(meta: &BlockMeta) -> Value {
    json!({
        "block_id": stored_block_id(meta.block_id.as_ref()),
        "block_size": meta.size.to_string(),
        "header": header(&meta.header.clone().unwrap_or_default()),
        "num_txs": meta.transactions.to_string(),
        "round": meta.round.to_string(),
        "has_core_chain_lock": meta.has_core_chain_lock,
    })
}

pub(crate) fn bls_key(key: &[u8]) -> Value {
    json!({"type": "tendermint/PubKeyBLS12381", "value": base64(key)})
}

fn public_key(key: Option<&PublicKey>) -> Value {
    match key.and_then(|key| key.sum.as_ref()) {
        Some(public_key::Sum::Bls12381(key)) => bls_key(key),
        Some(public_key::Sum::Ed25519(key)) => {
            json!({"type": "tendermint/PubKeyEd25519", "value": base64(key)})
        }
        _ => Value::Null,
    }
}

pub(crate) fn validator(validator: &Validator) -> Value {
    let key = validator.public_key.as_ref();
    Fields::new()
        .set("pub_key", key.map(|key| bls_key(key)))
        .always("voting_power", validator.voting_power.to_string())
        .always("pro_tx_hash", hex(&validator.pro_tx_hash))
        // Tenderdash never fills in these two.
        .always("address", json!({"NodeID": "", "Hostname": "", "Port": 0}))
        .always("proposer_priority", "0")
        .done()
}

pub(crate) fn proposer(pro_tx_hash: &[u8; 32], index: usize) -> Value {
    json!({"pro_tx_hash": hex(pro_tx_hash), "index": index})
}

pub(crate) fn validator_update(validators: &ValidatorSet) -> Value {
    json!({
        "validator_updates": validators.validators.iter().map(validator).collect::<Vec<_>>(),
        "threshold_public_key": bls_key(&validators.threshold_public_key),
        "quorum_hash": hex(&validators.quorum_hash),
    })
}

fn validator_set_update(update: &ValidatorSetUpdate) -> Value {
    let validators = list(&update.validator_updates, |validator| {
        json!({
            "pub_key": public_key(validator.pub_key.as_ref()),
            "power": validator.power,
            "pro_tx_hash": base64(&validator.pro_tx_hash),
            "node_address": validator.node_address,
        })
    });
    let key = public_key(update.threshold_public_key.as_ref());
    Fields::new()
        .set("quorum_hash", base64(&update.quorum_hash))
        .always("validator_updates", validators)
        .always("threshold_public_key", key)
        .done()
}

pub(crate) fn params(params: &ConsensusParams) -> Value {
    let mut validator = json!({"pub_key_types": params.pub_key_types});
    if let Some(threshold) = params.voting_power_threshold {
        validator["threshold"] = threshold.into();
    }
    json!({
        "block": {
            "max_bytes": params.block_max_bytes.to_string(),
            "max_gas": params.block_max_gas.to_string(),
            "max_witness_bytes": params.max_witness_bytes.to_string(),
            "witness_retention": params.witness_retention.to_string(),
        },
        "evidence": {
            "max_age_num_blocks": params.evidence_max_age_blocks.to_string(),
            "max_age_duration": params.evidence_max_age.to_string(),
            "max_bytes": params.evidence_max_bytes.to_string(),
        },
        "validator": validator,
        "version": {"consensus": params.consensus_version.to_string()},
        "synchrony": {
            "precision": params.precision.to_string(),
            "message_delay": params.message_delay.to_string(),
        },
        "timeout": {
            "propose": params.propose.to_string(),
            "propose_delta": params.propose_delta.to_string(),
            "vote": params.vote.to_string(),
            "vote_delta": params.vote_delta.to_string(),
            "proposer_heartbeat": params.proposer_heartbeat.to_string(),
            "proposer_silence": params.proposer_silence.to_string(),
        },
        "abci": {"recheck_tx": params.recheck_tx},
    })
}

fn nanos(duration: &Duration) -> i64 {
    duration.seconds * 1_000_000_000 + i64::from(duration.nanos)
}

/// The parameters as the types of the application's messages have them.
fn raw_params(params: &pb::ConsensusParams) -> Value {
    let duration = |duration: &Option<Duration>| duration.as_ref().map(nanos);
    Fields::new()
        .set(
            "block",
            params.block.as_ref().map(|block| {
                Fields::new()
                    .set("max_bytes", block.max_bytes)
                    .set("max_gas", block.max_gas)
                    .set("max_witness_bytes", block.max_witness_bytes)
                    .set("witness_retention", block.witness_retention)
                    .done()
            }),
        )
        .set(
            "evidence",
            params.evidence.as_ref().map(|evidence| {
                let age = duration(&evidence.max_age_duration).unwrap_or_default();
                Fields::new()
                    .set("max_age_num_blocks", evidence.max_age_num_blocks)
                    .set("max_bytes", evidence.max_bytes)
                    .always("max_age_duration", age)
                    .done()
            }),
        )
        .set(
            "validator",
            params.validator.as_ref().map(|validator| {
                Fields::new()
                    .set("pub_key_types", validator.pub_key_types.clone())
                    .done()
            }),
        )
        .set(
            "version",
            params.version.as_ref().map(|version| {
                Fields::new()
                    .set("consensus_version", version.consensus_version)
                    .done()
            }),
        )
        .set(
            "synchrony",
            params.synchrony.as_ref().map(|synchrony| {
                Fields::new()
                    .set("message_delay", duration(&synchrony.message_delay))
                    .set("precision", duration(&synchrony.precision))
                    .done()
            }),
        )
        .set(
            "timeout",
            params.timeout.as_ref().map(|timeout| {
                Fields::new()
                    .set("propose", duration(&timeout.propose))
                    .set("propose_delta", duration(&timeout.propose_delta))
                    .set("vote", duration(&timeout.vote))
                    .set("vote_delta", duration(&timeout.vote_delta))
                    .set("proposer_heartbeat", duration(&timeout.proposer_heartbeat))
                    .set("proposer_silence", duration(&timeout.proposer_silence))
                    .done()
            }),
        )
        .set(
            "abci",
            params
                .abci
                .as_ref()
                .map(|abci| Fields::new().set("recheck_tx", abci.recheck_tx).done()),
        )
        .done()
}

pub(crate) fn events(events: &[Event]) -> Value {
    list(events, |event| {
        let attributes = event.attributes.iter().map(|attribute| {
            json!({
                "key": attribute.key,
                "value": attribute.value,
                "index": attribute.index,
            })
        });
        Fields::new()
            .set("type", event.r#type.as_str())
            .set("attributes", attributes.collect::<Vec<_>>())
            .done()
    })
}

pub(crate) fn result(result: &ExecTxResult) -> Value {
    Fields::new()
        .set("code", result.code)
        .set("data", base64(&result.data))
        .set("log", result.log.as_str())
        .set("info", result.info.as_str())
        .set("gas_used", result.gas_used)
        .set("events", events(&result.events))
        .set("codespace", result.codespace.as_str())
        .done()
}

fn results(results: &[ExecTxResult]) -> Value {
    list(results, result)
}

pub(crate) fn block_results(height: i64, response: &ResponseProcessProposal) -> Value {
    let gas: i64 = response
        .tx_results
        .iter()
        .fold(0, |sum, result| sum.wrapping_add(result.gas_used));
    let updates = response
        .consensus_param_updates
        .as_ref()
        .map(|updates| params(&ConsensusParams::from_proto(updates).unwrap_or_default()));
    json!({
        "height": height.to_string(),
        "txs_results": results(&response.tx_results),
        "total_gas_used": gas.to_string(),
        "finalize_block_events": events(&response.events),
        "validator_set_updates": response.validator_set_update.as_ref().map(validator_set_update),
        "consensus_param_updates": updates,
    })
}

/// The answer to a proposal, as part of an event.
pub(crate) fn response(response: &ResponseProcessProposal) -> Value {
    Fields::new()
        .set("status", response.status)
        .set("app_hash", base64(&response.app_hash))
        .set("tx_results", results(&response.tx_results))
        .set(
            "consensus_param_updates",
            response.consensus_param_updates.as_ref().map(raw_params),
        )
        .set(
            "validator_set_update",
            response
                .validator_set_update
                .as_ref()
                .map(validator_set_update),
        )
        .set("events", events(&response.events))
        .done()
}

/// What the application says about a transaction. All fields are there, and 64 bits are text.
pub(crate) fn check(answer: &ResponseCheckTx) -> Value {
    json!({
        "code": answer.code,
        "data": base64(&answer.data),
        "info": answer.info,
        "gasWanted": answer.gas_wanted.to_string(),
        "codespace": answer.codespace,
        "sender": answer.sender,
        "priority": answer.priority.to_string(),
    })
}

pub(crate) fn genesis(genesis: &Genesis) -> Value {
    let set = genesis.validators.as_ref();
    let key = |key: Option<&Vec<u8>>| {
        key.map(|key| json!({"type": "tendermint/PubKeyBLS12381", "value": base64(key)}))
    };
    let mut fields = json!({
        "genesis_time": time(Some(&genesis.time.into())),
        "chain_id": genesis.chain.chain_id,
        "initial_height": genesis.chain.initial_height.to_string(),
        "consensus_params": params(&genesis.params),
        "validator_quorum_threshold_public_key": key(set.map(|set| &set.threshold_public_key)),
    });
    let validators = set.map_or(&[][..], |set| &set.validators);
    let validators: Vec<_> = validators
        .iter()
        .map(|validator| {
            json!({
                "pub_key": key(validator.public_key.as_ref()),
                "power": validator.voting_power,
                "name": "",
                "pro_tx_hash": hex(&validator.pro_tx_hash),
            })
        })
        .collect();
    let quorum_hash = set.map(|set| hex(&set.quorum_hash));
    let optional = Fields::new()
        .set("validators", validators)
        .set("validator_quorum_hash", quorum_hash)
        .set("app_state", base64(&genesis.app_state))
        .set("initial_core_chain_locked_height", genesis.core_height)
        .set("validator_quorum_type", genesis.quorum_type)
        .0;
    if let Some(fields) = fields.as_object_mut() {
        fields.extend(optional);
    }
    fields
}

#[cfg(test)]
mod tests {
    use platform_consensus::Time;

    use super::*;

    #[test]
    fn should_write_a_genesis_that_starts_the_same_chain() {
        let key = |byte| json!({"type": "tendermint/PubKeyBLS12381", "value": base64(&[byte; 48])});
        let file = json!({
            "chain_id": "chain",
            "genesis_time": "2026-12-23T04:26:40.12Z",
            "initial_height": "3",
            "validator_quorum_type": 100,
            "validator_quorum_hash": hex(&[4; 32]),
            "validator_quorum_threshold_public_key": key(5),
            "validators": [{
                "pub_key": key(5),
                "power": 100,
                "name": "",
                "pro_tx_hash": hex(&[6; 32]),
            }],
        });
        let read = |file: &Value| Genesis::read(&file.to_string(), Time(5)).expect("a genesis");
        let first = read(&file);
        let written = genesis(&first);
        for name in ["validators", "validator_quorum_hash", "genesis_time"] {
            assert_eq!(written[name], file[name], "{name}");
        }
        assert_eq!(read(&written).validators, first.validators);
        assert_eq!(read(&written).params, first.params);
    }

    #[test]
    fn should_write_times_as_go_does() {
        for (seconds, nanos, text) in [
            (0, 0, "1970-01-01T00:00:00Z"),
            (1_798_000_000, 120_000_000, "2026-12-23T04:26:40.12Z"),
            (1_798_000_000, 1, "2026-12-23T04:26:40.000000001Z"),
            (1_798_000_010, 0, "2026-12-23T04:26:50Z"),
        ] {
            assert_eq!(time(Some(&Timestamp { seconds, nanos })), text);
        }
        assert_eq!(time(None), "0001-01-01T00:00:00Z");
    }

    #[test]
    fn should_leave_out_what_go_leaves_out() {
        let result = result(&ExecTxResult {
            gas_used: 5,
            ..ExecTxResult::default()
        });
        assert_eq!(result, json!({"gas_used": 5}));
        let check = check(&ResponseCheckTx::default());
        assert_eq!(check["gasWanted"], "0");
    }
}
