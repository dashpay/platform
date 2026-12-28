use crate::proto::types as pb;
use prost::Message;
use prost_types::Duration;

use crate::crypto::sha256;
use crate::witness::MAX_COMMITMENT_SIZE;
use crate::{ConsensusError, PartSetHeader, Time, BLOCK_PART_SIZE, MILLISECOND, SECOND};

const MAX_BLOCK_SIZE: i64 = 104_857_600;
/// What the bytes around a block's transactions may take: the block's own framing, its header
/// and its core chain lock.
pub(crate) const BLOCK_OVERHEAD: i64 = 11 + 726 + 132;
/// The most that a commit takes.
const COMMIT_OVERHEAD: i64 = 112 + 10 + 6 + 34 + 98;
const PUB_KEY_TYPES: [&str; 3] = ["bls12381", "ed25519", "secp256k1"];
/// The consensus version that adds proposer heartbeats and round skipping.
const PROPOSER_LIVENESS_VERSION: i32 = 2;
/// The consensus version that commits to every parameter and lets transactions have witnesses.
const WITNESS_VERSION: i32 = 3;
/// The consensus version whose quorums release seeds of their blocks.
const BLOCK_SEED_VERSION: i32 = 4;
/// The consensus version whose validators can order blocks before they run them.
const ORDERING_VERSION: i32 = 5;
/// The latest consensus version of this engine.
const LATEST_VERSION: i32 = ORDERING_VERSION;
/// What a block and its witnesses may take together, so that a message can hold both.
const MAX_BLOCK_AND_WITNESSES: i64 = MAX_BLOCK_SIZE - (1 << 20);
/// What the hash of all parameters starts with, which no hash of the older subset does.
const COMPLETE_HASH_DOMAIN: &[u8] = b"tenderdash/consensus-params/v2\0";

/// The consensus parameters of a height. Durations are in nanoseconds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConsensusParams {
    /// The largest block, in bytes.
    pub block_max_bytes: i64,
    /// The most gas a block may use, or -1 for no limit.
    pub block_max_gas: i64,
    /// The most bytes of witnesses beside a block, or 0 when transactions have none.
    pub max_witness_bytes: i64,
    /// How many of the latest blocks a node keeps the witnesses of, at least.
    pub witness_retention: i64,
    /// The first height of those whose blocks validators order before they run them, or 0 when
    /// they run each block before they decide on it.
    pub ordered_from: i64,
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
    /// The least time between two blocks that are ordered ahead.
    pub block_interval: i64,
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

    /// Reads the parameters that a node stored, as far as this engine can follow them.
    pub fn from_stored(params: &pb::ConsensusParams) -> Result<Self, ConsensusError> {
        let read = Self::from_proto(params)?;
        read.check_version()?;
        if read.commits_to_all() && read.voting_power_threshold.is_none() {
            return Err(invalid("validator.threshold"));
        }
        Ok(read)
    }

    /// The size that the transactions of a block can have at most, or `None` when the parameters
    /// leave them no room.
    pub fn room_for_transactions(&self) -> Option<i64> {
        let commitment_size = match self.max_witness_bytes > 0 {
            true => MAX_COMMITMENT_SIZE,
            false => 0,
        };
        let room = self.block_max_bytes - BLOCK_OVERHEAD - COMMIT_OVERHEAD - commitment_size;
        (room >= 0).then_some(room)
    }

    /// The parameters after an application's update, which holds from the next height.
    pub fn update(&self, update: &pb::ConsensusParams) -> Result<Self, ConsensusError> {
        if *update == pb::ConsensusParams::default() {
            return Ok(self.clone());
        }
        let mut next = self.clone();
        next.apply(update)?;
        if next.commits_to_all() && !names_threshold(update) {
            next.voting_power_threshold = self
                .voting_power_threshold
                .filter(|_| self.commits_to_all());
        }
        let timeout = update.timeout.unwrap_or_default();
        let (heartbeat, silence) = (timeout.proposer_heartbeat, timeout.proposer_silence);
        let turns_liveness_on = !self.proposer_liveness() && next.proposer_liveness();
        if next.commits_to_all() && !turns_liveness_on {
            let in_force = next.proposer_liveness_timeouts();
            next.proposer_heartbeat = nanos_or(heartbeat, in_force.0)?;
            next.proposer_silence = nanos_or(silence, in_force.1)?;
        } else if heartbeat.is_some() || silence.is_some() || turns_liveness_on {
            // The timeouts change as a pair, also when the update turns them on.
            next.proposer_heartbeat = nanos_or(heartbeat, 0)?;
            next.proposer_silence = nanos_or(silence, 0)?;
        }
        next.check_version()?;
        if !self.commits_to_all() && next.commits_to_all() {
            check_activation(update)?;
        }
        next.validate()?;
        if next.consensus_version < self.consensus_version {
            return Err(invalid("version.consensus_version: it goes back"));
        }
        Ok(next)
    }

    /// The parameters after the application's answer to the start of a chain. These hold for its
    /// first block.
    pub fn begin(&self, update: Option<&pb::ConsensusParams>) -> Result<Self, ConsensusError> {
        let begun = match update {
            Some(update) => self.update(update)?,
            None => self.clone(),
        };
        if !begun.commits_to_all() {
            return Ok(begun);
        }
        if !update.is_none_or(names_threshold) || begun.voting_power_threshold.is_none() {
            return Err(invalid("validator.voting_power_threshold"));
        }
        begun.check_witness_limits()?;
        Ok(begun)
    }

    /// Checks that parameters a chain starts with allow witnesses once their version has them.
    pub fn check_witness_limits(&self) -> Result<(), ConsensusError> {
        if self.commits_to_all() && (self.max_witness_bytes <= 0 || self.witness_retention <= 0) {
            return Err(invalid(
                "block.max_witness_bytes or block.witness_retention",
            ));
        }
        Ok(())
    }

    fn apply(&mut self, update: &pb::ConsensusParams) -> Result<(), ConsensusError> {
        if let Some(block) = &update.block {
            self.block_max_bytes = block.max_bytes;
            self.block_max_gas = block.max_gas;
            self.max_witness_bytes = block.max_witness_bytes;
            self.witness_retention = block.witness_retention;
            self.ordered_from = block.ordered_from;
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
            self.block_interval = nanos_or(timeout.block_interval, self.block_interval)?;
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
                max_witness_bytes: self.max_witness_bytes,
                witness_retention: self.witness_retention,
                ordered_from: self.ordered_from,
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
                block_interval: set(self.block_interval),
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

    /// Whether headers commit to every parameter, and transactions can have witnesses.
    pub fn commits_to_all(&self) -> bool {
        self.consensus_version >= WITNESS_VERSION
    }

    /// Whether blocks may have witnesses beside them.
    pub fn allows_witnesses(&self) -> bool {
        self.commits_to_all() && self.max_witness_bytes > 0
    }

    /// Whether a block can commit to witnesses with this header.
    pub fn allows_commitment(&self, header: &PartSetHeader) -> bool {
        self.allows_witnesses()
            && header.hash.len() == 32
            && (1..=self.max_witness_parts()).contains(&i64::from(header.total))
    }

    /// Whether the quorum of a block releases its seed, when the application asks for one.
    pub fn releases_seeds(&self) -> bool {
        self.consensus_version >= BLOCK_SEED_VERSION
    }

    /// Whether validators order blocks before they run them.
    pub fn orders_ahead(&self) -> bool {
        self.ordered_from > 0
    }

    /// Whether these parameters can follow others at a height: ordering ahead starts with the
    /// height that they name, and goes on until it ends.
    pub(crate) fn may_follow(&self, earlier: &Self, height: i64) -> bool {
        [0, height, earlier.ordered_from].contains(&self.ordered_from)
            && (self.ordered_from != height || !earlier.orders_ahead())
    }

    /// Whether the members of a quorum, and those of them that propose, are fixed for its term.
    pub fn fixes_validators(&self) -> bool {
        self.consensus_version >= ORDERING_VERSION
    }

    /// The most parts the witnesses of a block can have.
    fn max_witness_parts(&self) -> i64 {
        let size = BLOCK_PART_SIZE as i64;
        self.max_witness_bytes.max(0).saturating_add(size - 1) / size
    }

    fn hash_all(&self) -> [u8; 32] {
        let all = pb::HashedParamsV2 {
            consensus_version: self.consensus_version,
            block_max_bytes: self.block_max_bytes,
            block_max_gas: self.block_max_gas,
            evidence_max_age_num_blocks: self.evidence_max_age_blocks,
            evidence_max_age_duration_ns: self.evidence_max_age,
            evidence_max_bytes: self.evidence_max_bytes,
            validator_pub_key_types: self.pub_key_types.clone(),
            validator_voting_power_threshold: self.voting_power_threshold.unwrap_or_default(),
            synchrony_message_delay_ns: self.message_delay,
            synchrony_precision_ns: self.precision,
            timeout_propose_ns: self.propose,
            timeout_propose_delta_ns: self.propose_delta,
            timeout_vote_ns: self.vote,
            timeout_vote_delta_ns: self.vote_delta,
            abci_recheck_tx: self.recheck_tx,
            timeout_proposer_heartbeat_ns: self.proposer_heartbeat,
            timeout_proposer_silence_ns: self.proposer_silence,
            block_max_witness_bytes: self.max_witness_bytes,
            block_witness_retention: self.witness_retention,
            block_ordered_from: self.ordered_from,
            timeout_block_interval_ns: self.block_interval,
        };
        sha256(&[COMPLETE_HASH_DOMAIN, &all.encode_to_vec()].concat())
    }

    /// The hash a block's header holds.
    pub fn hash(&self) -> [u8; 32] {
        if self.commits_to_all() {
            return self.hash_all();
        }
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
    /// doubles every ten rounds. From version 5 on it is short, so it also grows with each round, as
    /// that for a proposal does: where disks or lines are slow, the first ten rounds would all fail.
    pub fn is_timely(&self, timestamp: Time, received: Time, round: i32) -> bool {
        let precision = self.clock_precision();
        let growth = match self.fixes_validators() {
            true => self
                .propose_timeout(round.max(0))
                .saturating_sub(self.propose_timeout(0)),
            false => 0,
        };
        let delay = or_default(self.message_delay, 12 * SECOND).saturating_add(growth);
        let doublings = (round.max(0) as u32 / 10).min(delay.leading_zeros().saturating_sub(1));
        received >= timestamp.plus(-precision)
            && received <= timestamp.plus(delay << doublings).plus(precision)
    }

    fn check_version(&self) -> Result<(), ConsensusError> {
        match (0..=LATEST_VERSION).contains(&self.consensus_version) {
            true => Ok(()),
            false => Err(invalid(
                "version.consensus_version: this engine has no such version",
            )),
        }
    }

    /// Checks the parameters by themselves.
    pub fn validate(&self) -> Result<(), ConsensusError> {
        self.check_version()?;
        let (heartbeat, silence) = self.proposer_liveness_timeouts();
        let all = self.commits_to_all();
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
            (
                self.max_witness_bytes >= 0 && (all || self.max_witness_bytes == 0),
                "block.max_witness_bytes",
            ),
            (
                self.witness_retention >= 0
                    && (all || self.witness_retention == 0)
                    && (self.max_witness_bytes == 0 || self.witness_retention > 0),
                "block.witness_retention",
            ),
            (
                self.max_witness_bytes == 0
                    || self.max_witness_bytes
                        <= MAX_BLOCK_AND_WITNESSES.saturating_sub(self.block_max_bytes),
                "block.max_bytes and block.max_witness_bytes together",
            ),
            (
                !all || (self.proposer_heartbeat > 0 && self.proposer_silence > 0),
                "timeout.proposer_*",
            ),
            (
                !all || self.voting_power_threshold.is_some(),
                "validator.voting_power_threshold",
            ),
            (
                self.ordered_from == 0 || (self.fixes_validators() && self.ordered_from > 0),
                "block.ordered_from",
            ),
            (
                self.block_interval >= 0 && (self.fixes_validators() || self.block_interval == 0),
                "timeout.block_interval",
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
            Some((_, name)) => Err(invalid(name)),
        }
    }
}

fn invalid(name: &str) -> ConsensusError {
    ConsensusError::Application(format!("invalid consensus parameter {name}"))
}

fn names_threshold(update: &pb::ConsensusParams) -> bool {
    let validator = update.validator.as_ref();
    validator.is_some_and(|validator| validator.voting_power_threshold.is_some())
}

/// Checks that the update which makes headers commit to every parameter names each of them: what
/// older headers did not commit to must not come from a node's own memory.
fn check_activation(update: &pb::ConsensusParams) -> Result<(), ConsensusError> {
    let is_positive = |duration: Option<Duration>| {
        duration.is_some_and(|duration| nanos_or(Some(duration), 0).is_ok_and(|nanos| nanos > 0))
    };
    let named = [
        update
            .block
            .as_ref()
            .is_some_and(|block| block.max_witness_bytes > 0 && block.witness_retention > 0),
        update
            .evidence
            .as_ref()
            .is_some_and(|evidence| is_positive(evidence.max_age_duration)),
        names_threshold(update),
        update.synchrony.as_ref().is_some_and(|synchrony| {
            synchrony.message_delay.is_some() && synchrony.precision.is_some()
        }),
        update.timeout.as_ref().is_some_and(|timeout| {
            timeout.propose.is_some()
                && timeout.propose_delta.is_some()
                && timeout.vote.is_some()
                && timeout.vote_delta.is_some()
                && is_positive(timeout.proposer_heartbeat)
                && is_positive(timeout.proposer_silence)
        }),
        update.abci.is_some(),
    ];
    match named.iter().all(|named| *named) {
        true => Ok(()),
        false => Err(invalid(
            "update: it leaves out a parameter that headers will commit to",
        )),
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
