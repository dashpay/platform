//! The consensus state machine: a port of Tenderdash v3.0.0-dev.1's, function for function.
//!
//! [`Machine::step`] handles one [`Input`] to the end, calling [`Env`] for whatever it needs on
//! the way, and returns what is to be done afterwards. It has no clock, thread or disk of its
//! own, so the same inputs and answers always give the same outputs.

#[cfg(test)]
mod ahead_tests;
mod commits;
mod completion;
mod earlier;
mod env;
mod execution;
mod liveness;
mod news;
mod proposals;
mod rounds;
mod state;
mod votes;
mod witnesses;

use std::collections::BTreeSet;
use std::sync::Arc;

pub use crate::chain::Outcome;
pub use completion::{Order, Run, RunResult, Task};
pub use env::{Decided, Env, Halt, SignRequest, Signatures, Uncommitted, Witnessed};
pub use execution::abci_misbehavior;
pub use liveness::{Announcement, Silence};
pub use state::{BlockAndParts, Locked, RoundState, Step};
pub use witnesses::Sidecar;

use crate::crypto::SignatureScheme;
use crate::{
    BitArray, BlockId, ChainState, Commit, ConsensusError, Electorate, HeightVoteSet, Message,
    PartSetHeader, ProposerHeartbeat, Time, Vote, VoteType, MILLISECOND, SECOND,
};
use commits::Candidates;
use completion::Completion;
use execution::Execution;
use liveness::{Liveness, RoundSkips};
use votes::ReportedVotes;
use witnesses::Readiness;

/// How long a node that fell behind stays silent as a proposer, at most.
const MAX_CATCH_UP: i64 = 600 * SECOND;

/// The settings of a node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Whether to make blocks without waiting for transactions.
    pub create_empty_blocks: bool,
    /// How long to wait for transactions before an empty block, in nanoseconds, or 0.
    pub create_empty_blocks_interval: i64,
    /// The application version this node's proposals name.
    pub proposed_app_version: u64,
    /// Whether the time of a block that is proposed again counts as that of a new one does. So it is
    /// in Tenderdash v3.0.0-dev.1, and only comparisons with it need this: validators that are locked
    /// on such a block hold up the height until rounds are long enough for its age.
    pub times_repeated_blocks: bool,
}

impl Config {
    fn waits_for_transactions(&self) -> bool {
        !self.create_empty_blocks || self.create_empty_blocks_interval > 0
    }
}

/// A connection to a peer.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Peer {
    /// The peer's node ID.
    pub id: String,
    /// A number that tells this connection from earlier ones of the peer.
    pub connection: u64,
}

/// A wait for a step, which counts only while the machine is not past it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timeout {
    /// How long to wait, in nanoseconds. A negative time is over at once.
    pub duration: i64,
    /// The height the wait belongs to.
    pub height: i64,
    /// The round the wait belongs to.
    pub round: i32,
    /// The step the wait is for.
    pub step: Step,
}

/// What a signer made of a request for a round skip vote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkipSignature {
    /// The signature.
    Signed(Vec<u8>),
    /// The signer cannot sign such votes.
    Unsupported,
    /// The signer failed, and may succeed later.
    Failed,
}

/// Something that happened outside the machine.
#[derive(Debug, Clone, PartialEq)]
pub enum Input {
    /// A height starts, or the machine takes over in it.
    Start,
    /// The first round of a height starts without waiting, as the last one was just decided.
    FirstRound,
    /// A message, from a peer or from this validator itself.
    Message {
        /// The message.
        message: Message,
        /// The sender, or `None` for this validator.
        from: Option<Peer>,
        /// When the message arrived.
        received: Time,
    },
    /// The wait of the last [`Output::Schedule`] is over.
    Timeout(Timeout),
    /// The mempool has its first transactions of the height.
    TransactionsAvailable,
    /// The wait of an [`Output::WatchProposer`] is over.
    ProposerSilent(Silence),
    /// The answer to an [`Output::SignRoundSkip`].
    RoundSkipSigned {
        /// What the request named.
        silence: Silence,
        /// The answer.
        signature: SkipSignature,
    },
    /// A heartbeat this validator signed for an [`Output::Announce`].
    HeartbeatSigned {
        /// The number of the announcement.
        generation: u64,
        /// The heartbeat.
        heartbeat: ProposerHeartbeat,
    },
    /// A peer claims that a block has a majority.
    PeerMajority {
        /// The peer's node ID.
        peer: String,
        /// The height of the votes.
        height: i64,
        /// The round of the votes.
        round: i32,
        /// The type of the votes.
        vote_type: VoteType,
        /// The block.
        block_id: BlockId,
    },
    /// A peer connected.
    PeerConnected(String),
    /// A peer is gone.
    PeerDisconnected(String),
    /// The log that led to this state is incomplete: this validator signed in `round` already.
    Signed {
        /// The last round it signed in.
        round: i32,
        /// The round and block of its last precommit at this height.
        lock: Option<(i32, BlockId)>,
    },
    /// What a height waits for is there: the order that it completes, or the completed block that
    /// the next order names.
    Ready {
        /// The height.
        height: i64,
        /// Whether running the height's order killed the node before.
        is_careful: bool,
    },
    /// The run of an [`Output::Run`] is over.
    Ran {
        /// The height of the run.
        height: i64,
        /// The number of the run.
        number: u64,
        /// How it ended.
        result: RunResult,
    },
    /// The process started over, and the application forgot what it ran at this height.
    Restarted,
    /// The node synced blocks and others may be ahead: it proposes nothing up to this height.
    CatchUp {
        /// The last height that is known to be decided.
        height: i64,
    },
}

/// Something for the node to do after a step, in order.
#[derive(Debug, Clone, PartialEq)]
pub enum Output {
    /// Hand a message of this validator's own back as an [`Input::Message`], in order and before
    /// the messages of peers. It is not on disk yet and must not be sent before it is.
    Enqueue(Message),
    /// Set the one timer, in place of whatever it was set to.
    Schedule(Timeout),
    /// Tell peers the height, round and step.
    NewRoundStep {
        /// The height.
        height: i64,
        /// The round.
        round: i32,
        /// The step.
        step: Step,
        /// When the height started.
        start_time: Time,
        /// The round the previous block was decided in, or -1.
        last_commit_round: i32,
    },
    /// Tell peers which block the round collects.
    NewValidBlock {
        /// The height.
        height: i64,
        /// The round.
        round: i32,
        /// The step.
        step: Step,
        /// The block's parts.
        part_set_header: PartSetHeader,
        /// The parts that are there.
        parts: BitArray,
        /// Whether a quorum decided the block.
        is_commit: bool,
        /// The parts of the block's witnesses, as far as they are known, and those that are there.
        witnesses: Option<(PartSetHeader, BitArray)>,
        /// Whether subscribers hear of it too, not only peers that may have witnesses to send.
        is_event: bool,
    },
    /// Tell peers of a vote that was counted.
    HasVote(Arc<Vote>),
    /// Tell peers of a block that was decided.
    HasCommit(Arc<Commit>),
    /// Send peers a heartbeat, a round skip vote or a round skip certificate of this node's own.
    Broadcast(Message),
    /// Pass on a peer's heartbeat or round skip vote to the other peers.
    Relay(Message, Option<Peer>),
    /// Start the timer for a silent proposer, in place of an earlier one.
    WatchProposer {
        /// What to report when the time is over.
        silence: Silence,
        /// How long to wait, in nanoseconds.
        duration: i64,
    },
    /// Sign and send heartbeats until told otherwise, as this validator's turn to propose waits
    /// for transactions.
    Announce(Announcement),
    /// Stop the timer for a silent proposer, and the heartbeats.
    StopLiveness,
    /// Sign a vote to skip a round, and report it as [`Input::RoundSkipSigned`].
    SignRoundSkip {
        /// What to report with the answer.
        silence: Silence,
        /// This validator's position in the set.
        index: i32,
        /// How long the signer may take, in nanoseconds.
        timeout: i64,
    },
    /// Have the application run something, in place of what it runs now, and report the end as
    /// [`Input::Ran`].
    Run(Run),
    /// Have the run with this number end with the first transactions, as many as run within a time,
    /// so that the others can run the block too before the round is over.
    HurryRun {
        /// The number of the run.
        number: u64,
        /// How long the transactions of the block may take from the first one on, in nanoseconds.
        within: i64,
    },
    /// Stop what the application runs, as nobody needs it any more.
    StopRun,
    /// Turn two votes of one validator into evidence.
    ConflictingVotes(Arc<Vote>, Arc<Vote>),
    /// Disconnect a peer that sent a signature that cannot be an honest mistake.
    PeerError(Peer),
    /// Remember that a peer's message helped.
    Useful(Peer),
    /// Tell subscribers what happened. Nothing in consensus depends on it.
    Event(Event),
}

/// Something for subscribers, and where the machine was then.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    /// The height.
    pub height: i64,
    /// The round.
    pub round: i32,
    /// The step.
    pub step: Step,
    /// What happened.
    pub kind: EventKind,
}

/// What can happen besides what peers hear of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventKind {
    /// A round began.
    NewRound {
        /// The masternode that proposes.
        pro_tx_hash: [u8; 32],
        /// Its position among the validators.
        index: usize,
    },
    /// The round's block arrived.
    CompleteProposal(BlockId),
    /// Enough prevotes agreed.
    Polka,
    /// The machine locked on a block.
    Lock,
    /// The machine locked on the same block again.
    Relock,
    /// The proposal did not come in time.
    TimeoutPropose,
    /// The votes that were missing did not come in time.
    TimeoutWait,
}

impl EventKind {
    /// Its name for subscribers.
    pub fn name(&self) -> &'static str {
        match self {
            Self::NewRound { .. } => "NewRound",
            Self::CompleteProposal(_) => "CompleteProposal",
            Self::Polka => "Polka",
            Self::Lock => "Lock",
            Self::Relock => "Relock",
            Self::TimeoutPropose => "TimeoutPropose",
            Self::TimeoutWait => "TimeoutWait",
        }
    }
}

/// Why an action ended early.
#[derive(Debug, Clone, PartialEq)]
enum Stop {
    /// The input is refused, which its sender may be at fault for.
    Refused(ConsensusError),
    /// The application's answer makes no sense. Whether that is fatal depends on the action.
    Broken(ConsensusError),
    /// The machine cannot go on.
    Halt(Halt),
}

impl From<ConsensusError> for Stop {
    fn from(error: ConsensusError) -> Self {
        Self::Refused(error)
    }
}

impl From<Halt> for Stop {
    fn from(halt: Halt) -> Self {
        Self::Halt(halt)
    }
}

impl Stop {
    /// Treats every failure as one that ends the machine.
    fn fatal(self) -> Halt {
        match self {
            Self::Refused(error) | Self::Broken(error) => Halt(error.to_string()),
            Self::Halt(halt) => halt,
        }
    }
}

type Act<T = ()> = Result<T, Stop>;

/// Forgets why an action was refused, as nothing depends on it.
fn settle(result: Act) -> Result<(), Halt> {
    match result {
        Err(Stop::Halt(halt)) => Err(halt),
        _ => Ok(()),
    }
}

fn halt(reason: &str) -> Halt {
    Halt(reason.to_string())
}

/// What a height starts with besides the chain. Together with everything the environment was asked
/// and told since, it leads to the machine's state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Beginning {
    /// When the height starts.
    pub start_time: Time,
    /// When the last block was decided, if this machine was there.
    pub commit_time: Option<Time>,
    /// Whether the application wants this height's block without waiting for transactions.
    pub propose_immediately: bool,
    /// The peers that are connected.
    pub peers: BTreeSet<String>,
    /// The height up to which this node proposes nothing, and when that ends anyway.
    pub catch_up: Option<(i64, Time)>,
}

impl Beginning {
    /// A start without a history, at `now`.
    pub fn fresh(now: Time) -> Self {
        Self {
            start_time: now,
            commit_time: None,
            propose_immediately: false,
            peers: BTreeSet::new(),
            catch_up: None,
        }
    }
}

/// The state machine of one node.
pub struct Machine {
    config: Config,
    /// This node's proTxHash, when it has a validator's key.
    validator: Option<[u8; 32]>,
    bls: Arc<dyn SignatureScheme>,
    chain: Arc<ChainState>,
    state: RoundState,
    votes: HeightVoteSet,
    execution: Execution,
    candidates: Candidates,
    reported: ReportedVotes,
    liveness: Liveness,
    skips: RoundSkips,
    completion: Completion,
    /// The wait that was scheduled last. Waits for earlier steps do not replace it.
    timeout: Option<Timeout>,
    peers: BTreeSet<String>,
    /// The height up to which this node proposes nothing, and when that ends anyway.
    catch_up: Option<(i64, Time)>,
    /// Whether a decision in this step started the height, whose first round follows at once.
    first_round: bool,
    outputs: Vec<Output>,
}

impl Machine {
    /// A machine that continues a chain, with the commit of the chain's last block.
    pub fn new(
        config: Config,
        validator: Option<[u8; 32]>,
        bls: Arc<dyn SignatureScheme>,
        chain: Arc<ChainState>,
        last_commit: Option<Arc<Commit>>,
        beginning: Beginning,
    ) -> Result<Self, Halt> {
        if chain.last_height > 0 && last_commit.is_none() {
            return Err(halt("the last block has no commit"));
        }
        let height = chain.next_height();
        let mut state = RoundState::new(height, beginning.start_time, last_commit);
        state.commit_time = beginning.commit_time;
        state.propose_immediately = beginning.propose_immediately;
        let mut machine = Self {
            config,
            validator,
            bls,
            state,
            votes: HeightVoteSet::new(height, &chain.validators),
            chain,
            execution: Execution::default(),
            candidates: Candidates::default(),
            reported: ReportedVotes::default(),
            liveness: Liveness::default(),
            skips: RoundSkips::default(),
            completion: Completion::default(),
            timeout: None,
            peers: beginning.peers,
            catch_up: beginning.catch_up,
            first_round: false,
            outputs: Vec::new(),
        };
        machine.check_proposer()?;
        Ok(machine)
    }

    /// The state of the current height.
    pub fn state(&self) -> &RoundState {
        &self.state
    }

    /// The votes of the current height.
    pub fn votes(&self) -> &HeightVoteSet {
        &self.votes
    }

    /// The chain up to the current height.
    pub fn chain(&self) -> &Arc<ChainState> {
        &self.chain
    }

    /// The wait that was scheduled last.
    pub fn timeout(&self) -> Option<Timeout> {
        self.timeout
    }

    /// The proposer or round that is watched: its height, its round, and whether this validator
    /// is the proposer.
    pub fn watched(&self) -> Option<(i64, i32, bool)> {
        self.liveness.watched()
    }

    /// The rounds of the current height with votes to skip them, each with the number of votes
    /// and whether they made a certificate.
    pub fn round_skip_votes(&self) -> impl Iterator<Item = (i32, usize, bool)> + '_ {
        self.skips.tallies()
    }

    /// Handles one input and returns what is to be done.
    pub fn step(&mut self, input: Input, env: &mut dyn Env) -> Result<Vec<Output>, Halt> {
        match self.is_news(&input) {
            true => env.log(&input)?,
            false => env.skip_log(),
        }
        match input {
            Input::Start => {
                self.publish_step();
                self.schedule_start(env)?;
            }
            Input::FirstRound => self.first_round = true,
            Input::Message {
                message,
                from,
                received,
            } => self.handle_message(env, message, from.as_ref(), received)?,
            Input::Timeout(timeout) => self.handle_timeout(env, timeout)?,
            Input::TransactionsAvailable => self.handle_transactions(env)?,
            Input::ProposerSilent(silence) => self.handle_silence(env, silence)?,
            Input::RoundSkipSigned { silence, signature } => {
                self.handle_signed_skip(env, silence, signature)?
            }
            Input::HeartbeatSigned {
                generation,
                heartbeat,
            } => self.handle_own_heartbeat(generation, heartbeat),
            Input::PeerMajority {
                peer,
                height,
                round,
                vote_type,
                block_id,
            } => {
                if height == self.state.height {
                    // A refused claim changes nothing.
                    let _ = self.votes.claim(&peer, round, vote_type, &block_id);
                }
            }
            Input::Signed { round, lock } => self.restore(env, round, lock)?,
            Input::Ready { height, is_careful } => self.handle_ready(env, height, is_careful)?,
            Input::Restarted => self.forget_runs(),
            Input::Ran {
                height,
                number,
                result,
            } => self.handle_run(env, (height, number), result)?,
            Input::PeerConnected(peer) => {
                self.peers.insert(peer);
            }
            Input::PeerDisconnected(peer) => {
                self.peers.remove(&peer);
            }
            Input::CatchUp { height } => {
                self.catch_up = Some((height, env.now()?.plus(MAX_CATCH_UP)));
            }
        }
        loop {
            if std::mem::take(&mut self.first_round) {
                settle(self.enter_new_round(env, self.state.height, 0))?;
            }
            self.follow_other_rounds(env)?;
            self.follow_completion(env)?;
            // That can decide a height too. The next one begins before the next input, as it does
            // when the log is replayed.
            if !self.first_round {
                break;
            }
        }
        self.follow_liveness()?;
        Ok(std::mem::take(&mut self.outputs))
    }

    /// Starts the timers over, for a machine that was brought to its state by replaying a log.
    pub fn restart_timers(&mut self) -> Result<Vec<Output>, Halt> {
        self.outputs.extend(self.timeout.map(Output::Schedule));
        self.restart_liveness();
        self.ask_again()?;
        Ok(std::mem::take(&mut self.outputs))
    }

    /// Whether nothing makes the current height begin, so that it needs [`Input::Start`].
    pub fn must_start(&self) -> bool {
        self.state.step == Step::NewHeight && self.timeout.is_none()
    }

    /// Lets the first round of a height follow its decision in the same step.
    fn begin_first_round(&mut self, env: &mut dyn Env) -> Result<(), Halt> {
        env.log(&Input::FirstRound)?;
        self.first_round = true;
        Ok(())
    }

    /// Takes over what this validator is known to have signed. No vote of the rounds up to
    /// `round` can come from it any more, so it moves on: a third of the validators that lost
    /// their logs at once would otherwise keep the rest waiting for them.
    fn restore(
        &mut self,
        env: &mut dyn Env,
        round: i32,
        lock: Option<(i32, BlockId)>,
    ) -> Result<(), Halt> {
        if let Some((locked_round, id)) = lock {
            let known = self.state.locked.as_ref();
            let is_same = known.is_some_and(|locked| locked.id == id);
            if locked_round >= self.state.locked_round && !is_same {
                self.state.locked = Some(Locked { id, block: None });
            }
            self.state.locked_round = self.state.locked_round.max(locked_round);
        }
        // A decision stands, whatever this validator signed.
        if self.state.step == Step::ApplyCommit {
            return Ok(());
        }
        let Some(next) = round.checked_add(1) else {
            return Err(halt("there is no round after the last one"));
        };
        settle(self.enter_new_round(env, self.state.height, next))
    }

    fn handle_message(
        &mut self,
        env: &mut dyn Env,
        message: Message,
        from: Option<&Peer>,
        received: Time,
    ) -> Result<(), Halt> {
        let result = match message {
            Message::Proposal(proposal) => self.handle_proposal(env, proposal, received),
            Message::BlockPart { height, part, .. } => self.add_part(env, height, &part, from),
            Message::WitnessPart { height, part, .. } => {
                self.add_witness_part(env, height, &part, from)
            }
            Message::Vote(vote) => self.add_vote(env, &vote, from),
            Message::Commit(commit) => self.try_add_commit(env, &commit, from),
            Message::RoundSkipCertificate(certificate) => {
                self.add_round_skip(env, certificate, from.is_none())
            }
            Message::ProposerHeartbeat(heartbeat) => self.hear(env, heartbeat, from),
            Message::RoundSkipVote(vote) => self.add_skip_vote(env, vote, from),
        };
        if let (Err(Stop::Refused(error)), Some(peer)) = (&result, from) {
            // Unlike a vote, these are checked before anyone passes them on.
            if matches!(
                error,
                ConsensusError::Signature(
                    "proposer heartbeat" | "round skip vote" | "round skip certificate"
                )
            ) {
                self.outputs.push(Output::PeerError(peer.clone()));
            }
        }
        settle(result)
    }

    fn handle_timeout(&mut self, env: &mut dyn Env, timeout: Timeout) -> Result<(), Halt> {
        let Timeout {
            height,
            round,
            step,
            ..
        } = timeout;
        let state = &self.state;
        if height != state.height || (round, step) < (state.round, state.step) {
            return Ok(());
        }
        match step {
            Step::NewHeight => settle(self.enter_new_round(env, height, 0)),
            Step::NewRound => settle(self.enter_propose(env, height, round)),
            Step::Propose => {
                self.event(EventKind::TimeoutPropose);
                settle(self.enter_prevote(env, height, round))
            }
            Step::PrevoteWait => {
                self.event(EventKind::TimeoutWait);
                settle(self.enter_precommit(env, height, round))
            }
            Step::PrecommitWait => {
                self.event(EventKind::TimeoutWait);
                settle(self.enter_precommit(env, height, round))?;
                settle(self.enter_new_round(env, height, round + 1))
            }
            Step::Prevote | Step::Precommit | Step::ApplyCommit => {
                Err(halt("a timeout for a step that has none"))
            }
        }
    }

    fn handle_transactions(&mut self, env: &mut dyn Env) -> Result<(), Halt> {
        let (height, round) = (self.state.height, self.state.round);
        let waiting = round == 0 || self.may_wait_after_round_skip(round);
        self.state.transactions_reported = true;
        if !waiting {
            return Ok(());
        }
        match self.state.step {
            Step::NewHeight if !self.starts_at_genesis() => {
                let wait = self.state.start_time.since(env.now()?);
                self.schedule(wait.saturating_add(MILLISECOND), 0, Step::NewRound);
                Ok(())
            }
            Step::NewRound => settle(self.enter_propose(env, height, round)),
            _ => Ok(()),
        }
    }

    /// Sets the timer, unless it is set for a later step.
    fn schedule(&mut self, duration: i64, round: i32, step: Step) {
        let timeout = Timeout {
            duration,
            height: self.state.height,
            round,
            step,
        };
        let position = |timeout: &Timeout| (timeout.height, timeout.round, timeout.step);
        if self
            .timeout
            .is_some_and(|current| position(&timeout) <= position(&current))
        {
            return;
        }
        self.timeout = Some(timeout);
        self.outputs.push(Output::Schedule(timeout));
    }

    /// Sets the timer for the current step, in place of a later end of it.
    fn schedule_anew(&mut self, duration: i64, round: i32, step: Step) {
        let at = (self.state.height, round, step);
        self.timeout
            .take_if(|current| (current.height, current.round, current.step) == at);
        self.schedule(duration, round, step);
    }

    fn schedule_start(&mut self, env: &mut dyn Env) -> Result<(), Halt> {
        let wait = self.state.start_time.since(env.now()?);
        self.schedule(wait, 0, Step::NewHeight);
        Ok(())
    }

    fn electorate(&self) -> Electorate<'_> {
        Electorate {
            bls: self.bls.as_ref(),
            chain_id: &self.chain.chain_id,
            validators: &self.chain.validators,
        }
    }

    fn check_proposer(&mut self) -> Result<(), Halt> {
        if self.is_completing() {
            return Ok(());
        }
        self.chain
            .proposer_index(0)
            .map(|_| ())
            .map_err(|error| Halt(format!("cannot choose a proposer: {error}")))
    }

    fn event(&mut self, kind: EventKind) {
        self.outputs.push(Output::Event(Event {
            height: self.state.height,
            round: self.state.round,
            step: self.state.step,
            kind,
        }));
    }

    fn publish_step(&mut self) {
        let state = &self.state;
        self.outputs.push(Output::NewRoundStep {
            height: state.height,
            round: state.round,
            step: state.step,
            start_time: state.start_time,
            last_commit_round: state.last_commit.as_ref().map_or(-1, |commit| commit.round),
        });
    }

    fn publish_valid_block(&mut self) {
        self.tell_of_block(true);
    }

    /// Tells peers which witnesses the round collects for its block.
    fn announce_witnesses(&mut self) {
        self.tell_of_block(false);
    }

    fn tell_of_block(&mut self, is_event: bool) {
        let state = &self.state;
        let Some(parts) = &state.proposal_parts else {
            return;
        };
        let is_commit = state.step == Step::ApplyCommit
            || state.commit.as_ref().is_some_and(|commit| {
                commit.height == state.height && commit.block_id.part_set_header == *parts.header()
            });
        let witnesses = state.witnesses.as_ref();
        let witnesses = witnesses.and_then(|sidecar| sidecar.parts.as_ref());
        let witnesses = witnesses.map(|parts| (parts.header().clone(), parts.present().clone()));
        self.outputs.push(Output::NewValidBlock {
            height: state.height,
            round: state.round,
            step: state.step,
            part_set_header: parts.header().clone(),
            parts: parts.present().clone(),
            is_commit,
            witnesses,
            is_event,
        });
    }

    fn mark_useful(&mut self, from: Option<&Peer>) {
        if let Some(peer) = from {
            self.outputs.push(Output::Useful(peer.clone()));
        }
    }

    /// Whether the validators of this height skip rounds whose proposer is silent.
    fn round_skipping(&self) -> bool {
        self.chain.params.proposer_liveness()
            && self.chain.validators.round_skips_provable()
            && !self.is_completing()
    }

    /// Whether the round waits for transactions before its proposal.
    fn waiting_for_transactions(&self) -> bool {
        self.round_skipping() && self.state.step == Step::NewRound && self.state.commit.is_none()
    }

    fn may_wait_after_round_skip(&self, round: i32) -> bool {
        let state = &self.state;
        round > 0
            && state
                .round_skip
                .as_ref()
                .is_some_and(|skip| skip.round == round - 1)
            && state.locked_round == -1
            && state.valid_round == -1
            && !state.transactions_reported
    }

    fn waits_after_round_skip(&self, round: i32) -> bool {
        self.may_wait_after_round_skip(round)
            && self.votes.last_majority_round().is_none()
            && self
                .votes
                .prevotes(round)
                .is_none_or(|prevotes| prevotes.is_empty())
    }

    /// Whether the round's proposal and block are here, and the prevotes the proposal rests on.
    fn is_proposal_complete(&self) -> bool {
        match (&self.state.proposal, &self.state.proposal_block) {
            (Some(proposal), Some(_)) if self.readiness() == Readiness::Ready => {
                proposal.pol_round < 0 || self.votes.prevote_majority(proposal.pol_round).is_some()
            }
            _ => false,
        }
    }

    fn validator_index(&self) -> Option<(i32, [u8; 32])> {
        let validator = self.validator?;
        let index = self.chain.validators.index_of(&validator)?;
        Some((index as i32, validator))
    }

    fn may_propose(&mut self, now: Time) -> bool {
        match self.catch_up {
            Some((target, until)) if self.state.height <= target && now < until => false,
            _ => {
                self.catch_up = None;
                true
            }
        }
    }
}
