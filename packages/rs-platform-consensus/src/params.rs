use crate::proto::types as pb;
use prost::Message;
use prost_types::Duration;

use crate::crypto::sha256;
use crate::{ConsensusError, Time, MILLISECOND, SECOND};

const MAX_BLOCK_SIZE: i64 = 104_857_600;
const PUB_KEY_TYPES: [&str; 3] = ["bls12381", "ed25519", "secp256k1"];
/// The consensus version that adds proposer heartbeats and round skipping.
const PROPOSER_LIVENESS_VERSION: i32 = 2;

/// The consensus parameters of a height. Durations are in nanoseconds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConsensusParams {
    /// The largest block, in bytes.
    pub block_max_bytes: i64,
    /// The most gas a block may use, or -1 for no limit.
    pub block_max_gas: i64,
    /// How many blocks evidence stays valid.
    pub evidence_max_age_blocks: i64,
    /// How long evidence stays valid.
    pub evidence_max_age: i64,
    /// The most evidence in a block, in bytes.
    pub evidence_max_bytes: i64,
    /// The key types validators may use.
    pub pub_key_types: Vec<String>,
    /// The voting power that decides, when it is not the quorum type's.
    pub voting_power_threshold: Option<u64>,
    /// The application's protocol version.
    pub app_version: u64,
    /// The consensus protocol's version, as encoded: 0 is `CONSENSUS_VERSION_0`.
    pub consensus_version: i32,
    /// How long a proposal may take to arrive.
    pub message_delay: i64,
    /// How far validators' clocks may differ.
    pub precision: i64,
    /// How long to wait for a proposal in round 0.
    pub propose: i64,
    /// How much longer to wait for a proposal in each later round.
    pub propose_delta: i64,
    /// How long to wait for more votes in round 0.
    pub vote: i64,
    /// How much longer to wait for votes in each later round.
    pub vote_delta: i64,
    /// The proposer's heartbeat interval, or 0 for the default.
    pub proposer_heartbeat: i64,
    /// How long a proposer may stay silent, or 0 for the default.
    pub proposer_silence: i64,
    /// Whether the application checks its transactions again after a block.
    pub recheck_tx: bool,
}

/// The parameters the header's consensus hash covers.
#[derive(Clone, PartialEq, Message)]
struct HashedParams {
    #[prost(int64, tag = "1")]
    block_max_bytes: i64,
    #[prost(int64, tag = "2")]
    block_max_gas: i64,
    #[prost(int32, tag = "3")]
    consensus_version: i32,
    #[prost(int64, tag = "4")]
    proposer_heartbeat_ns: i64,
    #[prost(int64, tag = "5")]
    proposer_silence_ns: i64,
}

impl ConsensusParams {
    /// Reads the parameters a chain starts with.
    pub fn from_proto(params: &pb::ConsensusParams) -> Result<Self, ConsensusError> {
        let mut read = Self::default();
        read.apply(params)?;
        let timeout = params.timeout.unwrap_or_default();
        read.proposer_heartbeat = nanos_or(timeout.proposer_heartbeat, 0)?;
        read.proposer_silence = nanos_or(timeout.proposer_silence, 0)?;
        Ok(read)
    }

    /// The parameters after an application's update, which holds from the next height.
    pub fn update(&self, update: &pb::ConsensusParams) -> Result<Self, ConsensusError> {
        if *update == pb::ConsensusParams::default() {
            return Ok(self.clone());
        }
        let mut next = self.clone();
        next.apply(update)?;
        // The proposer liveness timeouts change as a pair, also when the update turns them on.
        let timeout = update.timeout.unwrap_or_default();
        if timeout.proposer_heartbeat.is_some()
            || timeout.proposer_silence.is_some()
            || (!self.proposer_liveness() && next.proposer_liveness())
        {
            next.proposer_heartbeat = nanos_or(timeout.proposer_heartbeat, 0)?;
            next.proposer_silence = nanos_or(timeout.proposer_silence, 0)?;
        }
        next.validate()?;
        Ok(next)
    }

    fn apply(&mut self, update: &pb::ConsensusParams) -> Result<(), ConsensusError> {
        if let Some(block) = &update.block {
            self.block_max_bytes = block.max_bytes;
            self.block_max_gas = block.max_gas;
        }
        if let Some(evidence) = &update.evidence {
            self.evidence_max_age_blocks = evidence.max_age_num_blocks;
            self.evidence_max_age = nanos_or(evidence.max_age_duration, 0)?;
            self.evidence_max_bytes = evidence.max_bytes;
        }
        if let Some(validator) = &update.validator {
            self.pub_key_types = validator.pub_key_types.clone();
            self.voting_power_threshold = validator.voting_power_threshold;
        }
        if let Some(version) = &update.version {
            self.app_version = version.app_version;
            self.consensus_version = version.consensus_version;
        }
        if let Some(synchrony) = &update.synchrony {
            self.message_delay = nanos_or(synchrony.message_delay, self.message_delay)?;
            self.precision = nanos_or(synchrony.precision, self.precision)?;
        }
        if let Some(timeout) = &update.timeout {
            self.propose = nanos_or(timeout.propose, self.propose)?;
            self.propose_delta = nanos_or(timeout.propose_delta, self.propose_delta)?;
            self.vote = nanos_or(timeout.vote, self.vote)?;
            self.vote_delta = nanos_or(timeout.vote_delta, self.vote_delta)?;
        }
        if let Some(abci) = &update.abci {
            self.recheck_tx = abci.recheck_tx;
        }
        Ok(())
    }

    /// The parameters as Tenderdash stores and sends them.
    pub fn to_proto(&self) -> pb::ConsensusParams {
        let set = |nanos: i64| (nanos != 0).then(|| duration(nanos));
        pb::ConsensusParams {
            block: Some(pb::BlockParams {
                max_bytes: self.block_max_bytes,
                max_gas: self.block_max_gas,
            }),
            evidence: Some(pb::EvidenceParams {
                max_age_num_blocks: self.evidence_max_age_blocks,
                max_age_duration: Some(duration(self.evidence_max_age)),
                max_bytes: self.evidence_max_bytes,
            }),
            validator: Some(pb::ValidatorParams {
                pub_key_types: self.pub_key_types.clone(),
                voting_power_threshold: self.voting_power_threshold,
            }),
            version: Some(pb::VersionParams {
                app_version: self.app_version,
                consensus_version: self.consensus_version,
            }),
            synchrony: Some(pb::SynchronyParams {
                message_delay: Some(duration(self.message_delay)),
                precision: Some(duration(self.precision)),
            }),
            timeout: Some(pb::TimeoutParams {
                propose: Some(duration(self.propose)),
                propose_delta: Some(duration(self.propose_delta)),
                vote: Some(duration(self.vote)),
                vote_delta: Some(duration(self.vote_delta)),
                proposer_heartbeat: set(self.proposer_heartbeat),
                proposer_silence: set(self.proposer_silence),
            }),
            abci: Some(pb::AbciParams {
                recheck_tx: self.recheck_tx,
            }),
        }
    }

    /// Whether proposers announce themselves and silent ones are skipped.
    pub fn proposer_liveness(&self) -> bool {
        self.consensus_version >= PROPOSER_LIVENESS_VERSION
    }

    /// The hash a block's header holds.
    pub fn hash(&self) -> [u8; 32] {
        let (proposer_heartbeat_ns, proposer_silence_ns) = if self.proposer_liveness() {
            self.proposer_liveness_timeouts()
        } else {
            (0, 0)
        };
        sha256(
            &HashedParams {
                block_max_bytes: self.block_max_bytes,
                block_max_gas: self.block_max_gas,
                consensus_version: self.consensus_version,
                proposer_heartbeat_ns,
                proposer_silence_ns,
            }
            .encode_to_vec(),
        )
    }

    /// The heartbeat interval and the silence in effect, each derived from the other when only
    /// one is set.
    pub fn proposer_liveness_timeouts(&self) -> (i64, i64) {
        const HEARTBEAT: i64 = 1_000_000_000;
        const SILENCE: i64 = 5_000_000_000;
        const HEARTBEATS: i64 = 5;
        match (self.proposer_heartbeat, self.proposer_silence) {
            (0, 0) => (HEARTBEAT, SILENCE),
            (0, silence) => (HEARTBEAT.min(silence / HEARTBEATS), silence),
            (heartbeat, 0) => (heartbeat, SILENCE.max(heartbeat.saturating_mul(HEARTBEATS))),
            both => both,
        }
    }

    /// How long to wait for the proposal of a round.
    pub fn propose_timeout(&self, round: i32) -> i64 {
        or_default(self.propose, 3 * SECOND).wrapping_add(
            or_default(self.propose_delta, 500 * MILLISECOND).wrapping_mul(round.into()),
        )
    }

    /// How long to wait for more votes in a round.
    pub fn vote_timeout(&self, round: i32) -> i64 {
        or_default(self.vote, SECOND)
            .wrapping_add(or_default(self.vote_delta, 500 * MILLISECOND).wrapping_mul(round.into()))
    }

    /// How long the proposer of a round may stay silent: one heartbeat longer with each round.
    pub fn silence_timeout(&self, round: i32) -> i64 {
        let (heartbeat, silence) = self.proposer_liveness_timeouts();
        if round <= 0 || heartbeat <= 0 {
            return silence;
        }
        silence.saturating_add(heartbeat.saturating_mul(round.into()))
    }

    /// The parameters in effect: those of the timeouts and of the clocks that are not set have
    /// defaults.
    pub fn in_effect(&self) -> Self {
        let (proposer_heartbeat, proposer_silence) = self.proposer_liveness_timeouts();
        Self {
            message_delay: or_default(self.message_delay, 12 * SECOND),
            precision: self.clock_precision(),
            propose: or_default(self.propose, 3 * SECOND),
            propose_delta: or_default(self.propose_delta, 500 * MILLISECOND),
            vote: or_default(self.vote, SECOND),
            vote_delta: or_default(self.vote_delta, 500 * MILLISECOND),
            proposer_heartbeat,
            proposer_silence,
            ..self.clone()
        }
    }

    /// How far apart the clocks of validators may be, in nanoseconds.
    pub fn clock_precision(&self) -> i64 {
        or_default(self.precision, 505 * MILLISECOND)
    }

    /// Whether a proposal with this timestamp may arrive at this time. The time it may take
    /// doubles every ten rounds.
    pub fn is_timely(&self, timestamp: Time, received: Time, round: i32) -> bool {
        let precision = self.clock_precision();
        let delay = or_default(self.message_delay, 12 * SECOND);
        let doublings = (round.max(0) as u32 / 10).min(delay.leading_zeros().saturating_sub(1));
        received >= timestamp.plus(-precision)
            && received <= timestamp.plus(delay << doublings).plus(precision)
    }

    pub(crate) fn validate(&self) -> Result<(), ConsensusError> {
        let (heartbeat, silence) = self.proposer_liveness_timeouts();
        let checks = [
            (
                self.block_max_bytes > 0 && self.block_max_bytes <= MAX_BLOCK_SIZE,
                "block.max_bytes",
            ),
            (self.block_max_gas >= -1, "block.max_gas"),
            (
                self.evidence_max_age_blocks > 0,
                "evidence.max_age_num_blocks",
            ),
            (self.evidence_max_age > 0, "evidence.max_age_duration"),
            (
                (0..=self.block_max_bytes).contains(&self.evidence_max_bytes),
                "evidence.max_bytes",
            ),
            (self.message_delay > 0, "synchrony.message_delay"),
            (self.precision > 0, "synchrony.precision"),
            (self.propose > 0, "timeout.propose"),
            (self.propose_delta > 0, "timeout.propose_delta"),
            (self.vote > 0, "timeout.vote"),
            (self.vote_delta > 0, "timeout.vote_delta"),
            (
                self.proposer_heartbeat >= 0 && self.proposer_silence >= 0,
                "timeout.proposer_*",
            ),
            (heartbeat > 0, "timeout.proposer_heartbeat"),
            (silence > heartbeat, "timeout.proposer_silence"),
            (
                !self.pub_key_types.is_empty()
                    && self
                        .pub_key_types
                        .iter()
                        .all(|key_type| PUB_KEY_TYPES.contains(&key_type.as_str())),
                "validator.pub_key_types",
            ),
        ];
        match checks.iter().find(|(valid, _)| !valid) {
            None => Ok(()),
            Some((_, name)) => Err(ConsensusError::Application(format!(
                "invalid consensus parameter {name}"
            ))),
        }
    }
}

fn or_default(nanos: i64, default: i64) -> i64 {
    if nanos == 0 {
        default
    } else {
        nanos
    }
}

fn duration(nanos: i64) -> Duration {
    Duration {
        seconds: nanos / 1_000_000_000,
        nanos: (nanos % 1_000_000_000) as i32,
    }
}

fn nanos_or(duration: Option<Duration>, unset: i64) -> Result<i64, ConsensusError> {
    let Some(duration) = duration else {
        return Ok(unset);
    };
    duration
        .seconds
        .checked_mul(1_000_000_000)
        .and_then(|nanos| nanos.checked_add(duration.nanos.into()))
        .ok_or_else(|| ConsensusError::Application("a duration is out of range".to_string()))
}
