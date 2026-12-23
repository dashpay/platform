//! Leaving a round whose proposer is silent. While a round waits for transactions, its proposer
//! signs heartbeats. A validator that hears none for a while votes to skip the round, and enough
//! votes make a certificate that lets everyone move on.

use std::collections::BTreeMap;

use super::{settle, Act, Env, Halt, Input, Machine, Output, Peer, SkipSignature, Step};
use crate::{
    ConsensusError, Message, ProposerHeartbeat, RoundSkipCertificate, RoundSkipVote, Time,
    Validator, ValidatorSet, SECOND,
};

/// How far around the current round heartbeats and votes are followed.
const ROUNDS_AHEAD: i32 = 4;
const MAX_SEEN_HEARTBEATS: usize = 256;

/// The wait for a round's proposer, numbered so that an old one is told from the current one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Silence {
    /// The height waited in.
    pub height: i64,
    /// The round waited in.
    pub round: i32,
    /// The number of the wait.
    pub arm: u64,
}

/// A round this validator is to send heartbeats for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Announcement {
    /// The number to report heartbeats with.
    pub generation: u64,
    /// The height of the round.
    pub height: i64,
    /// The round.
    pub round: i32,
    /// The time from one heartbeat to the next, in nanoseconds.
    pub interval: i64,
}

#[derive(Debug)]
struct Target {
    height: i64,
    round: i32,
    proposer: Validator,
}

/// The rounds whose heartbeats are passed on, with their proposers.
#[derive(Debug)]
struct NearbyRounds {
    height: i64,
    quorum_hash: [u8; 32],
    first: i32,
    last: i32,
    proposers: BTreeMap<i32, Validator>,
}

/// The heartbeats of a round that may be passed on: two at once, then one every half interval.
/// This counts as Go's `rate.Limiter` does, rounding included, to agree with it to the nanosecond.
#[derive(Debug)]
struct Pace {
    tokens: f64,
    since: Time,
}

const PACE_BURST: f64 = 2.0;

fn seconds(nanos: i64) -> f64 {
    (nanos / SECOND) as f64 + (nanos % SECOND) as f64 / 1e9
}

type HeartbeatId = (i64, i32, u64, Time);

#[derive(Debug, Default)]
pub(super) struct Liveness {
    target: Option<Target>,
    announcing: bool,
    generation: u64,
    arm: u64,
    nearby: Option<NearbyRounds>,
    /// The heartbeats that were counted, with the times they were signed.
    seen: BTreeMap<HeartbeatId, Time>,
    paces: BTreeMap<i32, Pace>,
}

impl Liveness {
    pub(super) fn watched(&self) -> Option<(i64, i32, bool)> {
        self.target
            .as_ref()
            .map(|target| (target.height, target.round, self.announcing))
    }

    fn watches(&self, height: i64, round: i32) -> bool {
        self.target
            .as_ref()
            .is_some_and(|target| (target.height, target.round) == (height, round))
    }

    fn is_current(&self, silence: Silence) -> bool {
        silence.arm == self.arm && !self.announcing && self.watches(silence.height, silence.round)
    }

    fn reset(&mut self, target: Option<Target>) {
        self.generation += 1;
        self.arm += 1;
        self.target = target;
        self.announcing = false;
    }

    fn proposer_of(&self, height: i64, round: i32) -> Option<&Validator> {
        if let Some(target) = &self.target {
            if (target.height, target.round) == (height, round) {
                return Some(&target.proposer);
            }
        }
        self.nearby
            .as_ref()
            .filter(|nearby| nearby.height == height)?
            .proposers
            .get(&round)
    }

    fn remember(&mut self, heartbeat: &ProposerHeartbeat, now: Time, silence: i64) {
        self.seen.retain(|_, signed| now.since(*signed) <= silence);
        if self.seen.len() >= MAX_SEEN_HEARTBEATS {
            let oldest = self.seen.iter().min_by_key(|(_, signed)| **signed);
            if let Some(oldest) = oldest.map(|(id, _)| *id) {
                self.seen.remove(&oldest);
            }
        }
        self.seen.insert(id_of(heartbeat), heartbeat.timestamp);
    }

    /// How many heartbeats of a round may be passed on now.
    fn tokens(&self, round: i32, now: Time, interval: i64) -> f64 {
        match self.paces.get(&round) {
            Some(pace) if interval / 2 > 0 => {
                let rate = 1.0 / seconds(interval / 2);
                let elapsed = now.since(pace.since).max(0);
                (pace.tokens + seconds(elapsed) * rate).min(PACE_BURST)
            }
            _ => PACE_BURST,
        }
    }
}

fn id_of(heartbeat: &ProposerHeartbeat) -> HeartbeatId {
    (
        heartbeat.height,
        heartbeat.round,
        heartbeat.sequence,
        heartbeat.timestamp,
    )
}

#[derive(Debug, Default)]
struct SkipVotes {
    votes: BTreeMap<[u8; 32], RoundSkipVote>,
    power: i64,
    certified: bool,
}

/// The votes to skip the current round and the next few.
#[derive(Debug, Default)]
pub(super) struct RoundSkips {
    enabled: bool,
    height: i64,
    round: i32,
    quorum_hash: Option<[u8; 32]>,
    rounds: BTreeMap<i32, SkipVotes>,
    /// Whether the signer is still at work on an earlier vote.
    signing: bool,
}

impl RoundSkips {
    pub(super) fn tallies(&self) -> impl Iterator<Item = (i32, usize, bool)> + '_ {
        self.rounds
            .iter()
            .map(|(round, votes)| (*round, votes.votes.len(), votes.certified))
    }

    fn vote_of(&self, height: i64, round: i32, voter: &[u8; 32]) -> Option<&RoundSkipVote> {
        (self.height == height)
            .then(|| self.rounds.get(&round)?.votes.get(voter))
            .flatten()
    }

    /// Whether a vote is worth checking its signature.
    fn wants(
        &self,
        vote: &RoundSkipVote,
        validators: &ValidatorSet,
    ) -> Result<bool, ConsensusError> {
        if !self.enabled
            || vote.height != self.height
            || !(self.round..=self.round + ROUNDS_AHEAD).contains(&vote.round)
            || self
                .rounds
                .get(&vote.round)
                .is_some_and(|votes| votes.certified || votes.votes.contains_key(&vote.pro_tx_hash))
        {
            return Ok(false);
        }
        let is_validator = usize::try_from(vote.index)
            .ok()
            .and_then(|index| validators.validators.get(index))
            .is_some_and(|validator| validator.pro_tx_hash == vote.pro_tx_hash);
        if !is_validator {
            return Err(ConsensusError::Refused(
                "round skip vote",
                "the validator is not at its index",
            ));
        }
        Ok(true)
    }
}

impl Machine {
    /// Follows the state after every input: which proposer is watched, and which rounds count.
    pub(super) fn follow_liveness(&mut self) -> Result<(), Halt> {
        self.track_skips();
        self.follow_nearby_rounds();

        let (height, round) = (self.state.height, self.state.round);
        if !self.waiting_for_transactions() || self.state.proposal.is_some() {
            self.stop_liveness();
            return Ok(());
        }
        if self.liveness.watches(height, round) {
            return Ok(());
        }
        let Ok(index) = self.chain.proposer_index(round) else {
            self.stop_liveness();
            return Ok(());
        };
        let proposer = self.chain.validators.validators[index].clone();
        let own = self.validator == Some(proposer.pro_tx_hash);
        self.liveness.reset(Some(Target {
            height,
            round,
            proposer,
        }));
        if own {
            self.liveness.announcing = true;
            let (interval, _) = self.chain.params.proposer_liveness_timeouts();
            self.outputs.push(Output::Announce(Announcement {
                generation: self.liveness.generation,
                height,
                round,
                interval,
            }));
        } else {
            self.arm();
        }
        Ok(())
    }

    /// Watches the proposer, or announces this node as one, from now on.
    pub(super) fn restart_liveness(&mut self) {
        if !self.liveness.announcing {
            self.arm();
            return;
        }
        self.liveness.generation += 1;
        if let Some(target) = &self.liveness.target {
            let (interval, _) = self.chain.params.proposer_liveness_timeouts();
            self.outputs.push(Output::Announce(Announcement {
                generation: self.liveness.generation,
                height: target.height,
                round: target.round,
                interval,
            }));
        }
    }

    fn stop_liveness(&mut self) {
        if self.liveness.target.is_some() {
            self.liveness.reset(None);
            self.outputs.push(Output::StopLiveness);
        }
    }

    /// Starts the wait for the watched proposer over.
    fn arm(&mut self) {
        self.liveness.arm += 1;
        if let Some(target) = &self.liveness.target {
            self.outputs.push(Output::WatchProposer {
                silence: Silence {
                    height: target.height,
                    round: target.round,
                    arm: self.liveness.arm,
                },
                duration: self.chain.params.silence_timeout(target.round),
            });
        }
    }

    fn rearm(&mut self, silence: Silence) {
        if self.liveness.is_current(silence) {
            self.arm();
        }
    }

    fn track_skips(&mut self) {
        let enabled = self.round_skipping();
        let quorum_hash = Some(self.chain.validators.quorum_hash);
        let (height, round) = (self.state.height, self.state.round);
        let skips = &mut self.skips;
        skips.enabled = enabled;
        if skips.height != height || skips.quorum_hash != quorum_hash {
            skips.height = height;
            skips.quorum_hash = quorum_hash;
            skips.rounds.clear();
        }
        if skips.round != round {
            skips.round = round;
            skips.rounds.retain(|followed, _| *followed >= round);
        }
    }

    fn follow_nearby_rounds(&mut self) {
        if !self.round_skipping() {
            self.liveness.nearby = None;
            return;
        }
        let (height, round) = (self.state.height, self.state.round);
        let quorum_hash = self.chain.validators.quorum_hash;
        let first = (round - ROUNDS_AHEAD).max(0);
        let last = round + ROUNDS_AHEAD;
        let previous = self.liveness.nearby.as_ref();
        if previous.is_some_and(|nearby| {
            (nearby.height, nearby.first, nearby.last) == (height, first, last)
                && nearby.quorum_hash == quorum_hash
        }) {
            return;
        }
        if previous.is_none_or(|nearby| nearby.height != height) {
            self.liveness.seen.clear();
            self.liveness.paces.clear();
        }
        self.liveness
            .paces
            .retain(|round, _| (first..=last).contains(round));
        let proposers = (first..=last)
            .filter_map(|round| {
                let index = self.chain.proposer_index(round).ok()?;
                Some((round, self.chain.validators.validators[index].clone()))
            })
            .collect();
        self.liveness.nearby = Some(NearbyRounds {
            height,
            quorum_hash,
            first,
            last,
            proposers,
        });
    }

    /// Handles a peer's heartbeat, and passes it on when it is new.
    pub(super) fn hear(
        &mut self,
        env: &mut dyn Env,
        heartbeat: ProposerHeartbeat,
        from: Option<&Peer>,
    ) -> Act {
        let (height, round) = (heartbeat.height, heartbeat.round);
        let Some(proposer) = self.liveness.proposer_of(height, round) else {
            return Ok(());
        };
        if proposer.pro_tx_hash != heartbeat.pro_tx_hash {
            return Err(ConsensusError::Refused(
                "proposer heartbeat",
                "it is not from the round's proposer",
            )
            .into());
        }
        let now = env.now()?;
        let silence = self.chain.params.silence_timeout(round);
        let (interval, _) = self.chain.params.proposer_liveness_timeouts();
        let age = now.since(heartbeat.timestamp);
        let tokens = self.liveness.tokens(round, now, interval);
        let Some(public_key) = &proposer.public_key else {
            return Ok(());
        };
        if self.liveness.seen.contains_key(&id_of(&heartbeat))
            || !(-silence..=silence).contains(&age)
            || tokens < 1.0
        {
            return Ok(());
        }
        heartbeat.verify(
            self.bls.as_ref(),
            &self.chain.chain_id,
            &self.chain.validators,
            public_key,
        )?;
        self.liveness.remember(&heartbeat, now, silence);
        self.liveness.paces.insert(
            round,
            Pace {
                tokens: tokens - 1.0,
                since: now,
            },
        );
        if self.liveness.watches(height, round) && !self.liveness.announcing {
            self.arm();
        }
        self.outputs.push(Output::Relay(
            Message::ProposerHeartbeat(heartbeat),
            from.cloned(),
        ));
        Ok(())
    }

    /// Sends a heartbeat this validator signed, unless the round moved on meanwhile.
    pub(super) fn handle_own_heartbeat(&mut self, generation: u64, heartbeat: ProposerHeartbeat) {
        if generation != self.liveness.generation || !self.liveness.announcing {
            return;
        }
        let silence = self.chain.params.silence_timeout(heartbeat.round);
        self.liveness
            .remember(&heartbeat, heartbeat.timestamp, silence);
        self.outputs
            .push(Output::Broadcast(Message::ProposerHeartbeat(heartbeat)));
    }

    /// Votes to skip the round when its proposer was silent for too long.
    pub(super) fn handle_silence(
        &mut self,
        _env: &mut dyn Env,
        silence: Silence,
    ) -> Result<(), Halt> {
        if !self.is_silence_current(silence) {
            return Ok(());
        }
        let Some((index, pro_tx_hash)) = self.validator_index() else {
            return Ok(());
        };
        if !self.chain.validators.has_public_keys {
            return Ok(());
        }
        let own = self
            .skips
            .vote_of(silence.height, silence.round, &pro_tx_hash);
        if let Some(vote) = own.cloned() {
            self.outputs
                .push(Output::Broadcast(Message::RoundSkipVote(vote)));
            self.rearm(silence);
            return Ok(());
        }
        if self.skips.signing {
            self.rearm(silence);
            return Ok(());
        }
        self.skips.signing = true;
        self.outputs.push(Output::SignRoundSkip {
            silence,
            index,
            timeout: self.chain.params.silence_timeout(silence.round),
        });
        Ok(())
    }

    fn is_silence_current(&self, silence: Silence) -> bool {
        (silence.height, silence.round) == (self.state.height, self.state.round)
            && self.waiting_for_transactions()
            && self.state.proposal.is_none()
            && self.liveness.is_current(silence)
    }

    /// Counts and sends this validator's vote to skip a round, once it is signed.
    pub(super) fn handle_signed_skip(
        &mut self,
        env: &mut dyn Env,
        silence: Silence,
        signature: SkipSignature,
    ) -> Result<(), Halt> {
        self.skips.signing = false;
        if !self.is_silence_current(silence) || !self.chain.validators.has_public_keys {
            return Ok(());
        }
        let signature = match signature {
            SkipSignature::Signed(signature) => signature,
            SkipSignature::Unsupported => return Ok(()),
            SkipSignature::Failed => {
                self.rearm(silence);
                return Ok(());
            }
        };
        let Some((index, pro_tx_hash)) = self.validator_index() else {
            return Ok(());
        };
        let vote = RoundSkipVote {
            height: silence.height,
            round: silence.round,
            pro_tx_hash,
            index,
            signature,
        };
        let Ok((_, certificate)) = self.count_skip_vote(&vote, false) else {
            return Ok(());
        };
        self.outputs
            .push(Output::Broadcast(Message::RoundSkipVote(vote)));
        self.rearm(silence);
        match certificate {
            Some(certificate) => self.apply_recovered(env, certificate),
            None => Ok(()),
        }
    }

    /// Handles a peer's vote to skip a round, and passes it on when it is new.
    pub(super) fn add_skip_vote(
        &mut self,
        env: &mut dyn Env,
        vote: RoundSkipVote,
        from: Option<&Peer>,
    ) -> Act {
        let (added, certificate) = self.count_skip_vote(&vote, true)?;
        if added {
            self.outputs
                .push(Output::Relay(Message::RoundSkipVote(vote), from.cloned()));
        }
        if let Some(certificate) = certificate {
            self.apply_recovered(env, certificate)?;
        }
        Ok(())
    }

    fn apply_recovered(
        &mut self,
        env: &mut dyn Env,
        certificate: RoundSkipCertificate,
    ) -> Result<(), Halt> {
        env.log(&Input::Message {
            message: Message::RoundSkipCertificate(certificate.clone()),
            from: None,
            received: Time::default(),
        })?;
        settle(self.add_round_skip(env, certificate, true))
    }

    fn count_skip_vote(
        &mut self,
        vote: &RoundSkipVote,
        verify: bool,
    ) -> Result<(bool, Option<RoundSkipCertificate>), ConsensusError> {
        let validators = &self.chain.validators;
        if !self.skips.wants(vote, validators)? {
            return Ok((false, None));
        }
        let validator = &validators.validators[vote.index as usize];
        let (bls, chain_id) = (self.bls.as_ref(), &self.chain.chain_id);
        if verify {
            let Some(public_key) = &validator.public_key else {
                return Ok((false, None));
            };
            vote.verify(bls, chain_id, validators, public_key)?;
        }
        let round = self.skips.rounds.entry(vote.round).or_default();
        round.votes.insert(vote.pro_tx_hash, vote.clone());
        round.power += validator.voting_power;
        if round.power < validators.round_skip_power() {
            return Ok((true, None));
        }
        // A failure is tried again with the next vote.
        let certificate =
            RoundSkipCertificate::recover(bls, chain_id, validators, round.votes.values()).ok();
        round.certified = certificate.is_some();
        Ok((true, certificate))
    }

    /// Whether a certificate is for a later round of this height than the one held.
    pub(super) fn wants_round_skip(&self, certificate: &RoundSkipCertificate) -> bool {
        let state = &self.state;
        let held = state.round_skip.as_ref();
        self.round_skipping()
            && certificate.height == state.height
            && held.is_none_or(|held| certificate.round > held.round)
            && state.step < Step::ApplyCommit
    }

    pub(super) fn verify_round_skip(
        &self,
        certificate: &RoundSkipCertificate,
    ) -> Result<(), ConsensusError> {
        certificate.verify(
            self.bls.as_ref(),
            &self.chain.chain_id,
            &self.chain.validators,
        )
    }

    /// Moves past a round that a quorum gave up on.
    pub(super) fn add_round_skip(
        &mut self,
        env: &mut dyn Env,
        certificate: RoundSkipCertificate,
        verified: bool,
    ) -> Act {
        let (height, round) = (certificate.height, certificate.round);
        if !self.wants_round_skip(&certificate) {
            return Ok(());
        }
        if !verified {
            self.verify_round_skip(&certificate)?;
        }
        self.state.round_skip = Some(certificate.clone());
        self.outputs
            .push(Output::Broadcast(Message::RoundSkipCertificate(
                certificate,
            )));
        if round < self.state.round {
            return Ok(());
        }
        self.enter_new_round(env, height, round + 1)
    }
}
