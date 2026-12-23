//! Finds out what a validator signed at the height in progress, from Tenderdash's log.
//!
//! Tenderdash puts what it was told on disk before it asks for a signature, and the signature
//! before it does anything with it. So whatever others can know of is in the log. A signature that
//! it asked for last and that the log lacks was seen by nobody, and the engine may give one in its
//! place. If it could not, too many validators that stop at the same moment would all pass over
//! the round, and the others would wait for them in vain.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use platform_consensus::machine::{Input, Step, Timeout};
use platform_consensus::{BlockId, Bls, ChainState, Message, Proposal, Vote, VoteType};
use platform_consensus_safety::{Lock, Position, Quorum, Record, RecordStep};
use serde::Deserialize;

use crate::wal::Entry;

/// What a validator signed itself.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Signed {
    Proposal(Box<Proposal>),
    Vote(Arc<Vote>),
}

impl Signed {
    /// The proposal or vote in an input that comes from this validator.
    pub(crate) fn of(input: &Input) -> Option<Self> {
        match input {
            Input::Message {
                message,
                from: None,
                ..
            } => match message {
                Message::Proposal(proposal) => Some(Self::Proposal(Box::new(proposal.clone()))),
                Message::Vote(vote) => Some(Self::Vote(vote.clone())),
                _ => None,
            },
            _ => None,
        }
    }

    pub(crate) fn position(&self) -> Position {
        let (height, round, step) = match self {
            Self::Proposal(proposal) => (proposal.height, proposal.round, RecordStep::Proposal),
            Self::Vote(vote) => (vote.height, vote.round, step_of(vote.vote_type)),
        };
        Position {
            height,
            round,
            step,
        }
    }
}

fn step_of(vote_type: VoteType) -> RecordStep {
    match vote_type {
        VoteType::Prevote => RecordStep::Prevote,
        VoteType::Precommit => RecordStep::Precommit,
    }
}

/// The height an input is about, and its round.
pub(crate) fn place_of(input: &Input) -> Option<(i64, i32)> {
    Some(match input {
        Input::Timeout(timeout) => (timeout.height, timeout.round),
        Input::Message { message, .. } => match message {
            Message::Proposal(proposal) => (proposal.height, proposal.round),
            Message::BlockPart { height, round, .. }
            | Message::WitnessPart { height, round, .. } => (*height, *round),
            Message::Vote(vote) => (vote.height, vote.round),
            Message::Commit(commit) => (commit.height, commit.round),
            Message::RoundSkipCertificate(certificate) => (certificate.height, certificate.round),
            Message::ProposerHeartbeat(_) | Message::RoundSkipVote(_) => return None,
        },
        _ => return None,
    })
}

/// The inputs of a height in the order Tenderdash got them, for the engine to go on from.
pub(crate) fn inputs(entries: &[Entry], height: i64) -> Vec<Input> {
    let mut inputs = Vec::new();
    let mut signed = BTreeSet::new();
    for entry in entries {
        match entry {
            Entry::Input(input) if place_of(input).is_some_and(|(at, _)| at == height) => {
                // A Tenderdash that starts again signs its votes again, and drops what differs.
                let position = Signed::of(input).map(|signed| signed.position());
                if position.is_none_or(|position| signed.insert(position)) {
                    inputs.push(input.clone());
                }
            }
            Entry::Step {
                height: at,
                round,
                step,
            } if *at == height && step == Step::Propose.name() => {
                // Neither the start of a height nor transactions that end the wait for them are
                // in the log.
                let start = Input::Timeout(Timeout {
                    duration: 0,
                    height,
                    round: 0,
                    step: Step::NewHeight,
                });
                // The log of an export has the start.
                if *round == 0 && !inputs.contains(&start) {
                    inputs.push(start);
                }
                inputs.push(Input::TransactionsAvailable);
            }
            _ => {}
        }
    }
    inputs
}

/// The voting power behind something, counting each validator once.
#[derive(Default)]
struct Votes {
    voters: BTreeSet<usize>,
    by_block: BTreeMap<BlockId, BTreeSet<usize>>,
}

/// What the log says about the rounds of a height.
struct Height<'a> {
    chain: &'a ChainState,
    me: [u8; 32],
    votes: BTreeMap<(i32, u8), Votes>,
    timeouts: BTreeSet<(i32, Step)>,
    /// The rounds that the validators agreed to skip.
    skipped: BTreeSet<i32>,
    /// The rounds that Tenderdash says it went to, or that a commit took it to.
    entered: BTreeSet<i32>,
    /// The number of parts of the block that each round's proposal is for.
    proposals: BTreeMap<i32, u32>,
    parts: BTreeSet<u32>,
    own: BTreeMap<Position, Signed>,
}

fn kind(vote_type: VoteType) -> u8 {
    step_of(vote_type) as u8
}

impl<'a> Height<'a> {
    fn new(chain: &'a ChainState, me: [u8; 32]) -> Self {
        Self {
            chain,
            me,
            votes: BTreeMap::new(),
            timeouts: BTreeSet::new(),
            skipped: BTreeSet::new(),
            entered: BTreeSet::new(),
            proposals: BTreeMap::new(),
            parts: BTreeSet::new(),
            own: BTreeMap::new(),
        }
    }

    fn follow(&mut self, input: &Input) {
        if let Some(signed) = Signed::of(input) {
            // The first one is what others got.
            self.own.entry(signed.position()).or_insert(signed);
        }
        let (message, is_own) = match input {
            Input::Timeout(timeout) => {
                self.timeouts.insert((timeout.round, timeout.step));
                return;
            }
            Input::Message { message, from, .. } => (message, from.is_none()),
            _ => return,
        };
        match message {
            Message::Proposal(proposal) => {
                let total = proposal.block_id.part_set_header.total;
                let least = self.proposals.entry(proposal.round).or_insert(total);
                *least = total.min(*least);
            }
            Message::BlockPart { part, .. } => {
                self.parts.insert(part.index());
            }
            Message::Vote(vote) if is_own || self.is_good(vote) => {
                let Some(voter) = self.chain.validators.index_of(&vote.pro_tx_hash) else {
                    return;
                };
                if vote.pro_tx_hash == self.me {
                    let signed = Signed::Vote(vote.clone());
                    self.own.entry(signed.position()).or_insert(signed);
                }
                let votes = self
                    .votes
                    .entry((vote.round, kind(vote.vote_type)))
                    .or_default();
                votes.voters.insert(voter);
                let block = votes.by_block.entry(vote.block_id.clone()).or_default();
                block.insert(voter);
            }
            Message::RoundSkipCertificate(certificate) => {
                let chain = self.chain;
                let is_good = certificate.verify(&Bls, &chain.chain_id, &chain.validators);
                if is_good.is_ok() {
                    self.skipped.insert(certificate.round);
                }
            }
            // A quorum's decision on a block that is not here moves Tenderdash to its round.
            Message::Commit(commit) => {
                let chain = self.chain;
                let is_good = chain.validators.verify_commit(
                    &Bls,
                    &chain.chain_id,
                    &commit.block_id,
                    chain.next_height(),
                    commit,
                );
                if is_good.is_ok() {
                    self.entered.insert(commit.round);
                }
            }
            _ => {}
        }
    }

    /// Anybody can send a vote, and Tenderdash logs it before it checks it.
    fn is_good(&self, vote: &Vote) -> bool {
        let validators = &self.chain.validators;
        let voter = usize::try_from(vote.index)
            .ok()
            .and_then(|index| validators.validators.get(index))
            .filter(|validator| validator.pro_tx_hash == vote.pro_tx_hash);
        voter.is_some_and(|voter| {
            let key = voter.public_key.as_deref();
            vote.verify(&Bls, &self.chain.chain_id, validators, key)
                .is_ok()
        })
    }

    fn is_enough(&self, voters: &BTreeSet<usize>) -> bool {
        let validators = &self.chain.validators;
        let power: i64 = voters
            .iter()
            .filter_map(|voter| validators.validators.get(*voter))
            .map(|validator| validator.voting_power)
            .sum();
        power >= validators.threshold_power()
    }

    fn has_any_majority(&self, round: i32, vote_type: VoteType) -> bool {
        let votes = self.votes.get(&(round, kind(vote_type)));
        votes.is_some_and(|votes| self.is_enough(&votes.voters))
    }

    fn majority(&self, round: i32, vote_type: VoteType) -> Option<&BlockId> {
        let votes = self.votes.get(&(round, kind(vote_type)))?;
        let mut blocks = votes.by_block.iter();
        blocks
            .find(|(_, voters)| self.is_enough(voters))
            .map(|(block, _)| block)
    }

    fn timed_out(&self, round: i32, since: Step) -> bool {
        let mut timeouts = self
            .timeouts
            .range((round, since)..=(round, Step::ApplyCommit));
        timeouts.next().is_some()
    }

    /// The rounds that Tenderdash can have entered.
    fn rounds(&self) -> BTreeSet<i32> {
        let mut rounds: BTreeSet<i32> = self.entered.clone();
        rounds.insert(0);
        rounds.extend(self.own.keys().map(|position| position.round));
        rounds.extend(self.timeouts.iter().map(|(round, _)| *round));
        let after = |round: &i32| round.saturating_add(1);
        rounds.extend(self.skipped.iter().map(after));
        let waits = self.timeouts.iter();
        let waits = waits.filter(|(_, step)| *step == Step::PrecommitWait);
        rounds.extend(waits.map(|(round, _)| after(round)));
        for vote_type in [VoteType::Prevote, VoteType::Precommit] {
            let voted = self.votes.keys().map(|(round, _)| *round);
            rounds.extend(voted.filter(|round| self.has_any_majority(*round, vote_type)));
        }
        rounds
    }

    /// Everything that Tenderdash can have asked a signature for.
    fn possible(&self) -> BTreeSet<Position> {
        let mut possible = BTreeSet::new();
        for round in self.rounds() {
            let mut add = |step| {
                possible.insert(Position {
                    height: self.chain.next_height(),
                    round,
                    step,
                })
            };
            if self.chain.proposer(round).ok() == Some(self.me) {
                add(RecordStep::Proposal);
            }
            let proposal = self.proposals.get(&round);
            let is_complete = proposal.is_some_and(|total| self.parts.len() >= *total as usize);
            if is_complete || self.timed_out(round, Step::Propose) {
                add(RecordStep::Prevote);
            }
            if self.timed_out(round, Step::PrevoteWait)
                || self.majority(round, VoteType::Prevote).is_some()
                || self.majority(round, VoteType::Precommit).is_some()
            {
                add(RecordStep::Precommit);
            }
        }
        possible
    }

    /// The last block that this validator precommitted up to a position, or can have.
    fn lock(&self, last: Position) -> Option<Lock> {
        let rounds = self.rounds().into_iter().rev();
        let mut locks = rounds.filter_map(|round| {
            let position = Position {
                height: self.chain.next_height(),
                round,
                step: RecordStep::Precommit,
            };
            if position > last {
                return None;
            }
            let block = match self.own.get(&position) {
                Some(Signed::Vote(vote)) => Some(&vote.block_id),
                _ => self.majority(round, VoteType::Prevote),
            };
            block
                .filter(|block| !block.is_nil())
                .map(|block| Lock::new(round, block))
        });
        locks.next()
    }
}

/// The record of a validator that signed nothing at a height.
pub(crate) fn nothing_signed(chain_id: &str, me: [u8; 32], height: i64) -> Record {
    Record {
        chain_id: chain_id.to_string(),
        pro_tx_hash: me,
        position: Position {
            height,
            round: 0,
            step: RecordStep::Start,
        },
        digest: [0; 32],
        lock: None,
        stopped: None,
    }
}

/// The record that keeps the engine from contradicting what Tenderdash signed at the next height,
/// or why nobody can tell.
pub(crate) fn record(
    chain: &ChainState,
    me: [u8; 32],
    entries: &[Entry],
) -> Result<Record, String> {
    let height = chain.next_height();
    let mut record = nothing_signed(&chain.chain_id, me, height);
    let mut seen = Height::new(chain, me);
    for entry in entries {
        match entry {
            Entry::Input(input) => {
                let own = Signed::of(input).map(|signed| signed.position().height);
                if own.is_some_and(|own| own > height) {
                    return Err("the log goes on past the last block".to_string());
                }
                if place_of(input).is_some_and(|(at, _)| at == height) {
                    seen.follow(input);
                }
            }
            Entry::Step {
                height: at, round, ..
            } if *at == height => {
                seen.entered.insert(*round);
            }
            Entry::Step { height: at, .. } | Entry::End(at) if *at >= height => {
                return Err("the log goes on past the last block".to_string());
            }
            Entry::Step { .. } | Entry::End(_) => {}
        }
    }
    let Some(index) = chain.validators.index_of(&me) else {
        // Tenderdash asks for no signature then.
        return match seen.own.is_empty() {
            true => Ok(record),
            false => Err("the log has votes of a node that is no validator".to_string()),
        };
    };
    let own_key = chain.validators.validators[index].public_key.clone();
    let public_key = own_key.ok_or("the validators' keys are not known")?;
    let quorum = Quorum {
        chain_id: chain.chain_id.clone(),
        quorum_type: chain.validators.quorum_type,
        quorum_hash: chain.validators.quorum_hash,
        public_key,
    };
    let last_own = seen.own.keys().max().copied();
    let mut possible = seen.possible();
    let last_possible = possible.pop_last();
    if last_possible <= last_own {
        possible.clear();
    }
    let Some(position) = last_own.max(possible.pop_last()) else {
        return Ok(record);
    };
    record.position = position;
    // Without a digest nothing is signed again there, not even the same.
    record.digest = match seen.own.get(&position) {
        Some(Signed::Proposal(proposal)) => quorum.proposal_digest(proposal),
        Some(Signed::Vote(vote)) => {
            let digest = quorum.vote_digest(vote);
            digest.map_err(|error| error.to_string())?
        }
        None => [0; 32],
    };
    record.lock = seen.lock(position);
    Ok(record)
}

/// Where Tenderdash's own signer was last, when the keys are in a file. Only test networks have
/// that.
#[derive(Deserialize)]
struct SignState {
    height: String,
    round: i32,
    step: u8,
}

/// Reads what Tenderdash's own signer remembers.
pub(crate) fn signer_position(state: &[u8]) -> Result<Position, String> {
    let odd = "Tenderdash's file of what it signed last cannot be read";
    let state: SignState = serde_json::from_slice(state).map_err(|_| odd)?;
    Ok(Position {
        height: state.height.parse().map_err(|_| odd)?,
        round: state.round,
        step: match state.step {
            0 => RecordStep::Start,
            1 => RecordStep::Proposal,
            2 => RecordStep::Prevote,
            3 => RecordStep::Precommit,
            _ => return Err(odd.to_string()),
        },
    })
}

/// Raises a record to right before what Tenderdash's own signer gave last. If the log does not have
/// that signature, nobody saw it.
pub(crate) fn follow_signer(record: &mut Record, state: &[u8]) -> Result<(), String> {
    let position = signer_position(state)?;
    if position.height > record.position.height {
        return Err("Tenderdash signed for a later height than its log has".to_string());
    }
    if position > record.position {
        let step = match position.step {
            RecordStep::Start | RecordStep::Proposal => RecordStep::Start,
            RecordStep::Prevote => RecordStep::Proposal,
            RecordStep::Precommit => RecordStep::Prevote,
        };
        let before = Position { step, ..position };
        if before > record.position {
            record.position = before;
            record.digest = [0; 32];
        }
    }
    Ok(())
}

/// The content of that file after the engine signed for a position. Tenderdash's signer then
/// refuses what comes before it, and the position itself.
pub(crate) fn sign_state(position: Position) -> String {
    let step = match position.step {
        RecordStep::Start => 0,
        RecordStep::Proposal => 1,
        RecordStep::Prevote => 2,
        RecordStep::Precommit => 3,
    };
    let state = serde_json::json!({
        "height": position.height.to_string(),
        "round": position.round,
        "step": step,
    });
    state.to_string()
}
