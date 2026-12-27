use std::collections::VecDeque;
use std::sync::Arc;

use platform_consensus::machine::{Beginning, Config, Env, Halt, Input, Machine, Output, Step};
use platform_consensus::proto::types::DuplicateVoteEvidence;
use platform_consensus::{BlockSeed, Commit, Message, Proposal, SignatureScheme, Time, VoteType};
use platform_consensus_safety::{Quorum, RecordStep};

use crate::ahead::OtherChain;
use crate::app::{Application, Genesis};
use crate::block_seed::SeedWave;
use crate::evidence::{EvidencePool, Verdict};
use crate::host::{Host, Unsigned, Validator};
use crate::log::LogStore;
use crate::pool::Transactions;
use crate::recovery::synchronize;
use crate::store::Store;

/// Why a node stopped. It must not go on: start it over instead.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(transparent)]
pub struct NodeError(#[from] pub Halt);

impl NodeError {
    /// A node that cannot start for this reason.
    pub fn from_text(reason: String) -> Self {
        Self(Halt(reason))
    }
}

pub(crate) fn halt(reason: impl ToString) -> NodeError {
    NodeError(Halt(reason.to_string()))
}

/// What a node is made of.
pub struct Parts {
    /// The settings of the state machine.
    pub config: Config,
    /// How the chain starts.
    pub genesis: Genesis,
    /// The application.
    pub app: Box<dyn Application>,
    /// The blocks and the state.
    pub store: Store,
    /// The log.
    pub logs: Box<dyn LogStore>,
    /// The validator, for a node that is one.
    pub validator: Option<Validator>,
    /// The transactions that wait for a block.
    pub transactions: Box<dyn Transactions>,
    /// The signature scheme.
    pub bls: Arc<dyn SignatureScheme>,
    /// The time.
    pub clock: Box<dyn FnMut() -> Time + Send>,
    /// The other chain, where one chain orders the blocks of the other.
    pub other: Option<Box<dyn OtherChain>>,
}

/// The state machine with everything it needs. It runs on one thread, and handles one input at a
/// time.
pub struct Node {
    machine: Machine,
    host: Host,
    /// This validator's own messages, which the state machine has not handled yet.
    own: VecDeque<Message>,
}

/// Whether a message is the one in the log, which leaves out the core chain lock of a proposal.
fn is_same(own: &Message, logged: &Message) -> bool {
    match own {
        Message::Proposal(proposal) => {
            *logged
                == Message::Proposal(Proposal {
                    core_chain_lock_update: None,
                    ..proposal.clone()
                })
        }
        _ => own == logged,
    }
}

impl Node {
    /// Starts a node where it stopped. The outputs are the first ones to follow.
    pub fn open(mut parts: Parts) -> Result<(Self, Vec<Output>), NodeError> {
        let store = parts.store;
        let chain = synchronize(
            parts.app.as_mut(),
            &store,
            parts.bls.as_ref(),
            &parts.genesis,
        )?;
        let last_commit = store
            .seen_commit(chain.last_height)
            .map_err(|error| Halt(error.to_string()))?
            .map(Arc::new);
        parts.transactions.follow_params(&chain.params);
        let mut host = Host::new(
            parts.app,
            store,
            parts.logs,
            parts.validator,
            parts.transactions,
            parts.bls.clone(),
            parts.clock,
            chain.clone(),
        );
        if let Some(blocks) = parts.other.as_ref().and_then(|one| one.completed_blocks()) {
            host.evidence.look_at(blocks);
        }
        host.other = parts.other;
        host.tell_app();
        host.tell_guard()?;
        host.evidence
            .follow_last_block()
            .map_err(|error| Halt(error.to_string()))?;
        let beginning = match host.open_log()? {
            Some(beginning) => beginning,
            None => {
                let beginning = Beginning::fresh((host.clock)().canonical());
                host.start_log(&beginning)?;
                beginning
            }
        };
        let machine = Machine::new(
            parts.config,
            host.validator
                .as_ref()
                .map(|validator| validator.pro_tx_hash),
            parts.bls,
            chain,
            last_commit,
            beginning,
        )?;
        let mut node = Self {
            machine,
            host,
            own: VecDeque::new(),
        };
        let outputs = node.resume()?;
        Ok((node, outputs))
    }

    /// Lets the node look at the other of two chains, where one orders the blocks of the other.
    pub fn link(&mut self, other: Box<dyn OtherChain>) {
        self.host.other = Some(other);
    }

    /// Lets the node release the seeds of the blocks that it decides from here on, and that of the last
    /// one.
    pub(crate) fn release_seeds(&mut self, seeds: SeedWave) -> Result<(), NodeError> {
        let is_required = self.host.chain.params.releases_seeds()
            && self.host.app.info().map_err(halt)?.seed_required;
        seeds.resume(&self.host.chain, is_required).map_err(halt)?;
        self.host.seeds = Some(seeds);
        Ok(())
    }

    /// Replays the log, and starts the current height when the log did not get that far.
    fn resume(&mut self) -> Result<Vec<Output>, Halt> {
        while let Some(input) = self.host.next_input() {
            if let Input::Message {
                message,
                from: None,
                ..
            } = &input
            {
                let is_next = self.own.front().is_some_and(|own| is_same(own, message));
                if is_next {
                    self.own.pop_front();
                }
            }
            let left = self.host.left_to_replay();
            self.step(input)?;
            if self.host.left_to_replay() == left {
                // The state machine had it already, so it did not ask for it to be logged.
                self.host.pass_over();
            }
        }
        self.host.go_live()?;
        let mut outputs = Vec::new();
        if self.machine.is_completing() {
            outputs.extend(self.step(Input::Restarted)?);
            self.host.tell_app();
        }
        outputs.extend(self.machine.restart_timers()?);
        if self.machine.must_start() {
            outputs.extend(self.step(Input::Start)?);
        }
        // What is known already changes nothing. The guard has a record of what was signed then.
        for input in self.host.handover()? {
            outputs.extend(self.step(input)?);
        }
        if let Some(input) = self.missing_signatures() {
            outputs.extend(self.step(input)?);
        }
        outputs.extend(self.handle_own()?);
        Ok(outputs)
    }

    /// What the signing record knows and the state machine does not, after the log was lost.
    fn missing_signatures(&self) -> Option<Input> {
        let record = self.host.validator.as_ref()?.guard.record()?;
        let state = self.machine.state();
        let position = record.position;
        if position.height != state.height || position.step == RecordStep::Start {
            return None;
        }
        let lock = record
            .lock
            .as_ref()
            .map(|lock| (lock.round, lock.block_id()));
        let knows_lock = match (&lock, &state.locked) {
            (None, _) => true,
            // The state machine locks before the guard hears of it.
            (Some((round, _)), _) if state.locked_round > *round => true,
            (Some((round, id)), Some(locked)) => state.locked_round == *round && locked.id == *id,
            (Some(_), None) => false,
        };
        let step = match position.step {
            RecordStep::Start => Step::NewHeight,
            RecordStep::Proposal => Step::Propose,
            RecordStep::Prevote => Step::Prevote,
            RecordStep::Precommit => Step::Precommit,
        };
        let is_behind = (state.round, state.step) < (position.round, step);
        let vote_type = match step {
            Step::Prevote => VoteType::Prevote,
            _ => VoteType::Precommit,
        };
        // Nobody may ever see that vote, and with too few of them no timer runs. Without the keys of
        // its quorum a node counts no votes, not even its own.
        let is_lost = self.host.chain.validators.has_public_keys
            && self.unsigned().is_none()
            && (state.round, state.step) == (position.round, step)
            && matches!(step, Step::Prevote | Step::Precommit)
            && !self.has_own_vote(position.round, vote_type);
        let round = match &lock {
            _ if is_behind || is_lost => position.round,
            // The round in progress goes on.
            Some((round, _)) if !knows_lock => *round,
            _ => return None,
        };
        Some(Input::Signed { round, lock })
    }

    /// Whether this validator's vote of a round is known, or about to be handled.
    fn has_own_vote(&self, round: i32, vote_type: VoteType) -> bool {
        let is_queued = self.own.iter().any(|message| {
            matches!(message, Message::Vote(vote) if vote.round == round && vote.vote_type == vote_type)
        });
        let own = self.host.validator.as_ref().map(|own| own.pro_tx_hash);
        let index = own.and_then(|own| self.host.chain.validators.index_of(&own));
        let votes = self.machine.votes().get(round, vote_type);
        is_queued
            || index
                .zip(votes)
                .is_some_and(|(index, votes)| votes.get(index).is_some())
    }

    /// The vote of the current round that the signer gave no signature for.
    fn unsigned(&self) -> Option<&Unsigned> {
        let state = self.machine.state();
        self.host.unsigned.as_ref().filter(|unsigned| {
            let vote = &unsigned.vote;
            (vote.height, vote.round) == (state.height, state.round)
                && !self.has_own_vote(vote.round, vote.vote_type)
        })
    }

    /// The same while others may wait for it.
    fn awaited(&self) -> Option<&Unsigned> {
        let state = self.machine.state();
        let is_open = state.step < Step::ApplyCommit && state.commit.is_none();
        self.unsigned().filter(|_| is_open)
    }

    /// When a vote has no signature: how many times the node asked for it again, and how long it
    /// waits until the next time.
    pub fn pause(&self) -> Option<(u32, i64)> {
        Some(self.awaited()?.pause(&self.host.chain.params))
    }

    /// Asks again for the signature of the vote that has none, and handles the vote.
    pub fn sign_again(&mut self) -> Result<Vec<Output>, NodeError> {
        let mut outputs = Vec::new();
        if self.awaited().is_some() {
            if let Some(vote) = self.host.sign_again()? {
                self.own.push_back(Message::Vote(Arc::new(vote)));
            } else if let Some(signed) = self.missing_signatures() {
                // The guard refused it for good, so the node must not wait for it.
                outputs = self.step(signed)?;
            }
        }
        outputs.extend(self.handle_own()?);
        Ok(outputs)
    }

    /// Handles an input and the messages of this validator's own that follow from it. Gives what
    /// is to be done, in order. [`Self::go_on`] handles what is left.
    pub fn handle(&mut self, input: Input) -> Result<Vec<Output>, NodeError> {
        let mut outputs = self.step(input)?;
        outputs.extend(self.handle_own()?);
        Ok(outputs)
    }

    /// Whether there are messages of this validator's own that it did not handle yet.
    pub fn has_own(&self) -> bool {
        !self.own.is_empty()
    }

    /// Handles this validator's own messages.
    pub fn go_on(&mut self) -> Result<Vec<Output>, NodeError> {
        Ok(self.handle_own()?)
    }

    /// Logs this validator's own messages that it did not handle yet, for the last time: the log
    /// then has everything it signed. The next start handles them.
    pub(crate) fn close(&mut self) -> Result<(), NodeError> {
        let received = (self.host.clock)().canonical();
        for message in std::mem::take(&mut self.own) {
            self.host.log(&Input::Message {
                message,
                from: None,
                received,
            })?;
        }
        self.host.sync()?;
        Ok(())
    }

    /// Handles own messages until there are none or a height is decided. A network's only
    /// validator would never come to an end otherwise.
    fn handle_own(&mut self) -> Result<Vec<Output>, Halt> {
        let height = self.machine.state().height;
        let mut outputs = Vec::new();
        while self.machine.state().height == height {
            let Some(message) = self.own.pop_front() else {
                break;
            };
            let received = (self.host.clock)().canonical();
            outputs.extend(self.step(Input::Message {
                message,
                from: None,
                received,
            })?);
        }
        Ok(outputs)
    }

    fn step(&mut self, input: Input) -> Result<Vec<Output>, Halt> {
        let mut outputs = Vec::new();
        if self.follow_own_votes(&input)? {
            // The state machine has to keep the lock too.
            if let Some(signed) = self.missing_signatures() {
                outputs = self.machine.step(signed, &mut self.host)?;
            }
        }
        outputs.extend(self.machine.step(input, &mut self.host)?);
        let is_certified = outputs
            .iter()
            .any(|output| matches!(output, Output::Broadcast(Message::RoundSkipCertificate(_))));
        if is_certified {
            self.host.sync()?;
        }
        outputs.retain(|output| match output {
            Output::Enqueue(message) => {
                self.own.push_back(message.clone());
                false
            }
            Output::ConflictingVotes(first, second) => {
                self.host.evidence.report(first.clone(), second.clone());
                false
            }
            _ => true,
        });
        Ok(outputs)
    }

    /// Shows the guard this validator's votes that come from peers: one it does not know was
    /// signed by another process, or before its record was lost. Says whether it learned of a lock.
    fn follow_own_votes(&mut self, input: &Input) -> Result<bool, Halt> {
        let Input::Message {
            message: Message::Vote(vote),
            from: Some(_),
            ..
        } = input
        else {
            return Ok(false);
        };
        let quorum = self.host.quorum();
        let Some((validator, quorum)) = self.host.validator.as_mut().zip(quorum) else {
            return Ok(false);
        };
        let height = self.host.chain.next_height();
        // One for a later height counts too, when this node is behind and the quorum is the same.
        if vote.pro_tx_hash != validator.pro_tx_hash || vote.height < height {
            return Ok(false);
        }
        // The workers verify only what a member can have sent, and this thread has no time to.
        let chain = &self.host.chain;
        let index = chain.validators.index_of(&vote.pro_tx_hash);
        if index.is_none_or(|index| usize::try_from(vote.index) != Ok(index))
            || vote.signatures(&chain.chain_id, &chain.validators).is_err()
        {
            return Ok(false);
        }
        let now = (self.host.clock)();
        let lock = |validator: &Validator| validator.guard.record()?.lock.clone();
        let before = lock(validator);
        validator
            .guard
            .follow_own_vote(self.host.bls.as_ref(), &quorum, vote, now)
            .map_err(|error| Halt(error.to_string()))?;
        Ok(lock(validator) != before)
    }

    /// This validator's share in the quorum of the current height, when it signs for it.
    pub(crate) fn signing_quorum(&self) -> Option<Quorum> {
        let guard = &self.host.validator.as_ref()?.guard;
        let height = self.host.chain.next_height();
        self.host.quorum().filter(|_| guard.may_sign_for(height))
    }

    /// This validator's share in the quorum of the current height, when it is a member.
    pub fn quorum(&self) -> Option<Quorum> {
        self.host.quorum()
    }

    /// The state machine.
    pub fn machine(&self) -> &Machine {
        &self.machine
    }

    /// The blocks and the state.
    pub fn store(&self) -> &Store {
        &self.host.store
    }

    /// Whether a seed is that of the last block.
    pub(crate) fn is_seed_good(&self, seed: &BlockSeed) -> bool {
        let chain = self.machine.chain();
        chain.check_seed(self.host.bls.as_ref(), Some(seed)).is_ok()
    }

    /// Takes in evidence from a peer or a client.
    pub(crate) fn judge_evidence(
        &mut self,
        evidence: &DuplicateVoteEvidence,
        is_from_peer: bool,
    ) -> Result<Verdict, NodeError> {
        let pool = &mut self.host.evidence;
        let verdict = match is_from_peer {
            true => pool.take_from_peer(evidence),
            false => pool.take(evidence),
        };
        verdict.map_err(|error| NodeError(Halt(format!("the evidence: {error}"))))
    }

    /// The evidence.
    pub fn evidence(&mut self) -> &mut EvidencePool {
        &mut self.host.evidence
    }

    /// The commit of the last block.
    pub fn last_commit(&self) -> Option<&Arc<Commit>> {
        self.machine.state().last_commit.as_ref()
    }
}
