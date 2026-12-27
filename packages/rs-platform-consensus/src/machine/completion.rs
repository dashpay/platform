//! Blocks that are ordered ahead: a chain decides the order of a block before anybody runs it, and
//! completes the block afterwards.
//!
//! The chain of orders runs this state machine as it is, but for its start of a height: it waits
//! until the block two heights below is completed, see [`Input::Ready`].
//!
//! To complete a block, the state machine follows the same rules for votes and locks. What differs
//! is where a block comes from. In round 0 nobody proposes: every validator builds the block from
//! its order and prevotes what it got, and its own build stands where a proposal would. The
//! proposers of later rounds follow the one of the order, and may only leave transactions out.
//!
//! The application runs blocks elsewhere, so that votes and timers go on meanwhile: the state
//! machine asks for one run at a time with [`Output::Run`] and hears of its end with
//! [`Input::Ran`]. A block that did not run yet is like one whose witnesses are still to come.

use std::collections::BTreeSet;
use std::sync::Arc;

use super::execution::{ordered_request, seed_bytes};
use super::witnesses::{Readiness, Sidecar};
#[cfg(doc)]
use super::Input;
use super::{Act, BlockAndParts, Env, Halt, Machine, Output, Step};
use crate::proto::abci::response_process_proposal::ProposalStatus;
use crate::proto::abci::{RequestProcessProposal, ResponsePrepareProposal};
use crate::{
    completer, is_order_chain, Block, BlockId, BlockSeed, Changes, ConsensusError, PartSet,
    Proposal, Witnesses, MILLISECOND, ROUNDS_TO_EMPTY, SECOND,
};

/// How long a validator builds in round 0 before it prevotes nil.
const BUILD_TIMEOUT: i64 = 10 * SECOND;
/// How long the first later rounds wait for a proposal that was run. It doubles every few rounds.
const PROPOSAL_TIMEOUT: i64 = 2 * SECOND;
const LONGEST_PROPOSAL_TIMEOUT: i64 = 120 * SECOND;
/// How long to wait at first before a build that failed starts over. It doubles as well.
const FIRST_BUILD_PAUSE: i64 = 250 * MILLISECOND;
const LONGEST_BUILD_PAUSE: i64 = SECOND;
/// How long to wait before a decided block runs again that the application refused. It doubles
/// each time.
const FIRST_PAUSE: i64 = SECOND;
const LONGEST_PAUSE: i64 = 60 * SECOND;

/// The decided order of a block.
#[derive(Debug, Clone, PartialEq)]
pub struct Order {
    /// The order, with its transactions and the header fields that the block takes over.
    pub block: Arc<Block>,
    /// The witnesses of its transactions, or nothing when none has any.
    pub witnesses: Vec<Vec<u8>>,
}

/// Something for the application to run. It takes the place of whatever ran before.
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    /// The height.
    pub height: i64,
    /// The number to report the end with, which tells it from other runs of the height.
    pub number: u64,
    /// How long to wait before the run starts, in nanoseconds.
    pub pause: i64,
    /// Whether enough validators ran the block before, so that it has to end some time.
    pub is_needed: bool,
    /// What to run.
    pub task: Task,
}

/// What the application is to run.
#[derive(Debug, Clone, PartialEq)]
pub enum Task {
    /// Build a block from an order.
    Build {
        /// The order as a proposal to run.
        order: Arc<RequestProcessProposal>,
        /// The transactions to leave out, by their place in the order.
        without: BTreeSet<usize>,
    },
    /// Run a block that somebody else built.
    Check(Arc<RequestProcessProposal>),
}

/// How a run ended.
#[derive(Debug, Clone, PartialEq)]
pub enum RunResult {
    /// A block was built.
    Built {
        /// The application's answer, as for a proposal of its own.
        response: Box<ResponsePrepareProposal>,
        /// Whether the run was cut short, so that the block has only the first transactions.
        is_cut: bool,
    },
    /// A block was run. What came of it is there for [`Env::process_proposal`] at once.
    Checked,
    /// No block could be built.
    Failed {
        /// The transaction at fault, by its place in the order.
        at: Option<usize>,
    },
}

/// How much of an order a block holds.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Extent {
    /// All that can be paid.
    Full,
    /// All but some that cannot be run.
    Without(BTreeSet<usize>),
    /// Nothing.
    Empty,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Job {
    Build(Extent),
    Check(BlockId),
}

/// A block this node built.
#[derive(Debug, Clone)]
struct Build {
    held: BlockAndParts,
    witnesses: Option<Sidecar>,
}

/// What a height that completes a block, or orders one, knows besides the state of its round.
#[derive(Debug, Default)]
pub(super) struct Completion {
    /// Whether everything is there that the height waits for before it starts.
    is_ready: bool,
    /// The order that the height completes.
    order: Option<Arc<Order>>,
    /// The seed of the last block, when the block has to carry it.
    pub(super) seed: Option<BlockSeed>,
    /// Whether runs of this order killed the node before, so that it runs nothing of it that
    /// others did not run.
    is_careful: bool,
    /// The blocks that the application ran.
    ran: BTreeSet<BlockId>,
    /// Those of them that it does not accept, or gives another result than their header. It may
    /// find otherwise in the next round.
    refused: BTreeSet<BlockId>,
    /// How often in a row it refused the block that is decided.
    refusals: u32,
    full: Option<Build>,
    empty: Option<Build>,
    /// A block without some transactions, for the round in which this validator proposes it.
    partial: Option<(i32, Build)>,
    /// The transactions that could not be run.
    broken: BTreeSet<usize>,
    /// What the application is running.
    running: Option<(u64, Job)>,
    /// The number of the last run.
    number: u64,
    /// What this node failed to build last, and how often in a row.
    failed: Option<(Extent, u32)>,
    /// Whether the run was asked to come to an end.
    is_hurried: bool,
    /// Whether the round would have begun, had the height not waited.
    pub(super) is_due: bool,
    /// The last round that this validator proposed in.
    proposed: Option<i32>,
}

impl Completion {
    fn fail(&mut self, extent: Extent) {
        let earlier = self.failed.take().filter(|(failed, _)| *failed == extent);
        let count = earlier.map_or(1, |(_, count)| count + 1);
        self.failed = Some((extent, count));
    }

    fn builds(&self) -> impl Iterator<Item = &Build> {
        let partial = self.partial.as_ref().map(|(_, build)| build);
        [self.full.as_ref(), self.empty.as_ref(), partial]
            .into_iter()
            .flatten()
    }

    fn build_of(&self, round: i32, extent: &Extent) -> Option<&Build> {
        match extent {
            Extent::Full => self.full.as_ref(),
            Extent::Empty => self.empty.as_ref(),
            Extent::Without(_) => {
                let partial = self.partial.as_ref().filter(|(at, _)| *at == round);
                partial.map(|(_, build)| build)
            }
        }
    }
}

fn refused(reason: &'static str) -> ConsensusError {
    ConsensusError::Refused("completion", reason)
}

/// Whether one list holds only things of another, in their sequence.
fn is_part_of(part: &[Vec<u8>], whole: &[Vec<u8>]) -> bool {
    let mut whole = whole.iter();
    part.iter().all(|one| whole.any(|other| other == one))
}

impl Machine {
    /// Whether the height completes a block that is ordered already.
    pub fn is_completing(&self) -> bool {
        self.chain.params.orders_ahead() && !self.is_ordering()
    }

    /// Whether the chain holds orders.
    pub fn is_ordering(&self) -> bool {
        is_order_chain(&self.chain.chain_id)
    }

    /// Whether the height still waits for what [`Input::Ready`] reports.
    pub fn is_waiting(&self) -> bool {
        let waits = self.is_completing() || self.is_ordering() || self.chain.is_seed_due;
        waits && !self.completion.is_ready
    }

    /// Whether the height runs no transactions but those that others have run, as they ended the
    /// process twice.
    pub fn is_careful(&self) -> bool {
        self.completion.is_careful
    }

    /// The order that the height completes, once it is here.
    pub fn order(&self) -> Option<&Arc<Order>> {
        self.completion.order.as_ref()
    }

    /// Whether the round's block ran, where that happens elsewhere.
    pub(super) fn has_run(&self, block: &Block) -> bool {
        match self.is_completing() {
            // A decided block needs no order: whoever is behind learns of it from its commit. When
            // the application finds otherwise, it has to run the block again until it agrees.
            true => {
                self.completion.ran.contains(&block.id)
                    && !(self.is_decided(&block.id) && self.is_refused(&block.id))
            }
            false => !self.is_waiting(),
        }
    }

    /// Whether the application ran a block and does not agree with it.
    pub(super) fn is_refused(&self, block_id: &BlockId) -> bool {
        self.completion.refused.contains(block_id)
    }

    /// Whether the first block takes the time of the genesis. Orders begin on a running chain.
    pub(super) fn starts_at_genesis(&self) -> bool {
        self.state.height == self.chain.initial_height && !self.is_ordering()
    }

    /// The position of the validator that proposes in a round.
    pub(super) fn round_proposer(&self, round: i32) -> Result<usize, ConsensusError> {
        if !self.is_completing() {
            return self.chain.proposer_index(round);
        }
        let order = self.completion.order.as_ref();
        let order = order.ok_or_else(|| refused("the order is not here"))?;
        let proposer = order.block.header.proposer_pro_tx_hash.as_slice();
        let proposer = proposer
            .try_into()
            .map_err(|_| ConsensusError::UnknownProposer)?;
        completer(&self.chain.validators, proposer, round)
    }

    /// The validator that proposes in the current round, when that is known.
    pub fn current_proposer(&self) -> Option<[u8; 32]> {
        let index = self.round_proposer(self.state.round).ok()?;
        Some(self.chain.validators.validators.get(index)?.pro_tx_hash)
    }

    /// Whether this validator proposes in the current round.
    pub(super) fn is_round_proposer(&self) -> bool {
        let index = self.round_proposer(self.state.round).ok();
        let index = index.and_then(|index| i32::try_from(index).ok());
        index.is_some() && self.validator_index().map(|(own, _)| own) == index
    }

    /// How long a round waits for its proposal.
    pub(super) fn proposal_timeout(&self, round: i32) -> i64 {
        match (self.is_completing(), round) {
            (false, _) => self.chain.params.propose_timeout(round),
            (true, 0) => BUILD_TIMEOUT,
            (true, _) => {
                let doublings = ((round - 1) / ROUNDS_TO_EMPTY).clamp(0, 16);
                (PROPOSAL_TIMEOUT << doublings).min(LONGEST_PROPOSAL_TIMEOUT)
            }
        }
    }

    /// Goes on once the height has what it waited for.
    pub(super) fn handle_ready(
        &mut self,
        env: &mut dyn Env,
        height: i64,
        is_careful: bool,
    ) -> Result<(), Halt> {
        if height != self.state.height {
            return Ok(());
        }
        if !self.is_waiting() {
            // A process that died after the start of the height hears of the deaths only now.
            self.completion.is_careful |= is_careful && self.is_completing();
            return Ok(());
        }
        if self.is_completing() {
            let order = env.order(height)?;
            // The first order names the commit that everybody takes, as no chain decided on it.
            let named = order.block.completed_commit.as_ref();
            if let Some(commit) = named.filter(|commit| commit.height == height - 1) {
                self.state.last_commit = Some(Arc::new(commit.clone()));
            }
            self.completion.order = Some(order);
            self.completion.is_careful = is_careful;
        }
        if self.chain.is_seed_due {
            self.completion.seed = Some(env.block_seed(height - 1)?);
        }
        self.completion.is_ready = true;
        let is_due = std::mem::take(&mut self.completion.is_due);
        let (round, step) = (self.state.round, self.state.step);
        match step {
            Step::NewHeight => {
                super::settle(self.enter_new_round(env, height, 0))?;
                // Transactions are announced once, and may have come during the wait.
                if is_due && self.state.step == Step::NewRound {
                    super::settle(self.enter_propose(env, height, 0))?;
                }
            }
            // The round may still wait for transactions.
            Step::NewRound if is_due => super::settle(self.enter_propose(env, height, round))?,
            _ => {}
        }
        // Blocks and commits may have come first.
        if self.state.height == height {
            self.go_on_with_block(env)?;
        }
        Ok(())
    }

    /// Starts to wait for a round's block, which this validator may have to propose.
    pub(super) fn enter_completion(&mut self, height: i64, round: i32) {
        if self.is_waiting() || self.state.height != height {
            return;
        }
        self.schedule(self.proposal_timeout(round), round, Step::Propose);
        (self.state.round, self.state.step) = (round, Step::Propose);
        self.publish_step();
    }

    /// Takes in how a run ended.
    pub(super) fn handle_run(
        &mut self,
        env: &mut dyn Env,
        (height, number): (i64, u64),
        result: RunResult,
    ) -> Result<(), Halt> {
        if height != self.state.height {
            return Ok(());
        }
        let running = self.completion.running.take_if(|(own, _)| *own == number);
        let Some((_, job)) = running else {
            return Ok(());
        };
        match (job, result) {
            (Job::Check(block_id), RunResult::Checked) => {
                self.completion.ran.insert(block_id.clone());
                self.judge_run(env, &block_id)?;
            }
            // It cannot be a block of this order, and may be one the next time.
            (Job::Build(extent), RunResult::Built { response, .. })
                if !self.is_of_order_version(&response) =>
            {
                self.completion.fail(extent);
            }
            (Job::Build(extent), RunResult::Built { response, is_cut }) => {
                let build = self.assemble(*response)?;
                self.completion.ran.insert(build.held.id().clone());
                let round = self.state.round;
                match extent {
                    Extent::Full if !is_cut => self.completion.full = Some(build),
                    Extent::Empty => self.completion.empty = Some(build),
                    _ => self.completion.partial = Some((round, build)),
                }
            }
            (Job::Build(extent), RunResult::Failed { at }) => {
                self.completion.fail(extent);
                self.completion.broken.extend(at);
            }
            _ => return Err(super::halt("a run ended as another one would")),
        }
        self.go_on_with_block(env)
    }

    fn is_of_order_version(&self, response: &ResponsePrepareProposal) -> bool {
        self.completion.order.as_ref().is_some_and(|order| {
            let version = order.block.header.version.unwrap_or_default();
            version.app == response.app_version
        })
    }

    /// Makes a block of what the application kept of the order.
    fn assemble(&mut self, response: ResponsePrepareProposal) -> Result<Build, Halt> {
        let order = self.completion.order.clone();
        let order = order.ok_or_else(|| super::halt("a block was built without its order"))?;
        let (block, parts, witness_parts) = self.build_block(&order, response)?;
        let witnesses = witness_parts.map(|parts| Sidecar {
            header: Some(parts.header().clone()),
            parts: Some(Arc::new(parts)),
            verdict: Some(true),
            from_block: true,
        });
        Ok(Build {
            held: BlockAndParts { block, parts },
            witnesses,
        })
    }

    /// Leaves a height behind that is decided.
    pub(super) fn end_completion(&mut self) {
        let completion = std::mem::take(&mut self.completion);
        if completion.running.is_some() {
            self.outputs.push(Output::StopRun);
        }
    }

    /// Forgets what ran, as the application does when the process starts over. A block that this
    /// node built stays, so that it never builds another one with another commit in it, but it
    /// runs again before anything rests on it.
    pub(super) fn forget_runs(&mut self) {
        if !self.is_completing() {
            return;
        }
        self.completion.ran.clear();
        self.completion.refused.clear();
        self.completion.refusals = 0;
        self.completion.broken.clear();
        self.completion.failed = None;
        self.completion.is_hurried = false;
        self.completion.running = None;
        self.state.uncommitted = None;
        self.state.processed_block_id = BlockId::default();
    }

    /// Lets blocks that were refused run again, now that a round begins.
    pub(super) fn retry_refused(&mut self) {
        let completion = &mut self.completion;
        for block_id in std::mem::take(&mut completion.refused) {
            completion.ran.remove(&block_id);
        }
    }

    /// Looks at what came of a block. A build that the application does not make a second time is
    /// dropped: whatever was wrong then or now is not to be proposed.
    fn judge_run(&mut self, env: &mut dyn Env, block_id: &BlockId) -> Result<(), Halt> {
        let Some(block) = self.known_block(block_id) else {
            return Ok(());
        };
        let request = self.request_to_run(&block)?;
        let response = env.process_proposal(request)?;
        let outcome = self
            .chain
            .outcome(self.bls.as_ref(), Changes::from(&response));
        let is_sound = response.status() == ProposalStatus::Accept
            && outcome.is_ok_and(|outcome| self.chain.validate_outcome(&block, &outcome).is_ok());
        let is_decided = self.is_decided(block_id);
        let completion = &mut self.completion;
        completion.refused.remove(block_id);
        if !is_sound {
            completion.refused.insert(block_id.clone());
            completion.refusals += u32::from(is_decided);
            let is_other = |build: &Build| build.held.id() != block_id;
            completion.full = completion.full.take().filter(is_other);
            completion.empty = completion.empty.take().filter(is_other);
            completion.partial = completion.partial.take().filter(|(_, one)| is_other(one));
        }
        Ok(())
    }

    /// Goes on with the round's block now that more is known of it.
    fn go_on_with_block(&mut self, env: &mut dyn Env) -> Result<(), Halt> {
        if self.readiness() != Readiness::Ready {
            return Ok(());
        }
        if self.state.commit.is_some() {
            if let Some(commit) = self.select_parked_commit(env)? {
                return super::settle(self.add_commit(env, &commit, None));
            }
        }
        super::settle(self.complete_proposal(env, self.state.height))
    }

    /// Does what follows from the state after every input: takes blocks this node has, proposes,
    /// and gives the application the next thing to run.
    pub(super) fn follow_completion(&mut self, env: &mut dyn Env) -> Result<(), Halt> {
        if !self.is_completing() {
            return Ok(());
        }
        let height = self.state.height;
        while self.take_known_block() || self.take_own_build() {
            self.go_on_with_block(env)?;
            if self.state.height != height {
                return Ok(());
            }
        }
        super::settle(self.propose_completion(env))?;
        self.choose_run()
    }

    /// A block that this node built, with its witnesses.
    pub(super) fn built_block(
        &self,
        block_id: &BlockId,
    ) -> Option<(BlockAndParts, Option<Sidecar>)> {
        let mut builds = self.completion.builds();
        let build = builds.find(|build| build.held.id() == block_id)?;
        Some((build.held.clone(), build.witnesses.clone()))
    }

    /// Fills the round with a block that it collects and this node has already.
    fn take_known_block(&mut self) -> bool {
        let state = &self.state;
        let Some(parts) = &state.proposal_parts else {
            return false;
        };
        if state.proposal_block.is_some() {
            return false;
        }
        let build = self.completion.builds();
        let build = build
            .filter(|build| build.held.parts.header() == parts.header())
            .map(|build| (build.held.clone(), build.witnesses.clone()))
            .next();
        let Some((held, witnesses)) = build else {
            return false;
        };
        self.state.proposal_block = Some(held.block);
        self.state.proposal_parts = Some(held.parts);
        self.state.witnesses = witnesses;
        true
    }

    /// Lets this node's own build stand for the proposal of round 0, which nobody sends.
    fn take_own_build(&mut self) -> bool {
        let state = &self.state;
        let Some(build) = &self.completion.full else {
            return false;
        };
        if !self.completion.ran.contains(build.held.id()) {
            return false;
        }
        let held = build.held.clone();
        let is_due = state.round == 0
            && (Step::Propose..Step::ApplyCommit).contains(&state.step)
            && state.proposal.is_none()
            && state.commit.is_none();
        // Enough prevotes for another block make the round collect that one.
        if !is_due || (state.proposal_parts.is_some() && !state.collects(held.id())) {
            return false;
        }
        let witnesses = build.witnesses.clone();
        let state = &mut self.state;
        state.proposal = Some(proposal_of(&held.block, 0, -1));
        state.proposal_receive_time = held.block.time();
        state.proposal_block = Some(held.block);
        state.proposal_parts = Some(held.parts);
        state.witnesses = witnesses;
        true
    }

    /// What the proposer of the round builds, when no block has enough prevotes yet.
    fn extent_to_propose(&self) -> Extent {
        let completion = &self.completion;
        if completion.is_careful || self.state.round % ROUNDS_TO_EMPTY == 0 {
            return Extent::Empty;
        }
        if completion.full.is_some() {
            return Extent::Full;
        }
        Extent::Without(completion.broken.clone())
    }

    fn is_to_propose(&self) -> bool {
        let state = &self.state;
        state.round > 0
            && state.step == Step::Propose
            && state.proposal.is_none()
            && state.commit.is_none()
            && self.completion.proposed != Some(state.round)
            && self.is_round_proposer()
    }

    /// Proposes in a later round: the block with the newest enough prevotes, or one that this node
    /// built.
    fn propose_completion(&mut self, env: &mut dyn Env) -> Act {
        if !self.is_to_propose() {
            return Ok(());
        }
        let round = self.state.round;
        let chosen = match self.state.valid.clone() {
            Some(valid) if !self.state.has_bad_valid_block() => {
                let witnesses = self.state.valid_witness_parts();
                if valid.block.witnesses.is_some() && witnesses.is_none() {
                    return Ok(());
                }
                Some((valid, witnesses, self.state.valid_round))
            }
            _ => {
                let extent = self.extent_to_propose();
                let build = self.completion.build_of(round, &extent);
                let ran = &self.completion.ran;
                let build = build.filter(|build| ran.contains(build.held.id()));
                build.map(|build| {
                    let witnesses = build.witnesses.as_ref();
                    let witnesses = witnesses.and_then(|sidecar| sidecar.parts.clone());
                    (build.held.clone(), witnesses, -1)
                })
            }
        };
        let Some((held, witnesses, pol_round)) = chosen else {
            return Ok(());
        };
        self.completion.proposed = Some(round);
        let now = env.now()?;
        if !self.may_propose(now) {
            return Ok(());
        }
        env.flush()?;
        let proposal = proposal_of(&held.block, round, pol_round);
        self.send_proposal(env, proposal, &held.parts, witnesses.as_deref())
    }

    /// Whether a block keeps to its order: it may only leave transactions out.
    pub(super) fn check_against_order(&self, block: &Block) -> Result<(), ConsensusError> {
        let order = self.completion.order.as_ref();
        let order = order.ok_or_else(|| refused("the order is not here"))?;
        let (header, ordered) = (&block.header, &order.block.header);
        let is_same = header.time == ordered.time
            && header.proposer_pro_tx_hash == ordered.proposer_pro_tx_hash
            && header.proposed_app_version == ordered.proposed_app_version
            && header.version == ordered.version
            && header.core_chain_locked_height == ordered.core_chain_locked_height
            && block.core_chain_lock == order.block.core_chain_lock
            && block.evidence == order.block.evidence;
        if !is_same {
            return Err(refused("the block has another header than its order"));
        }
        if !is_part_of(&block.transactions, &order.block.transactions) {
            return Err(refused("the block has other transactions than its order"));
        }
        // A quorum signs one seed for a block, and this node has it before it runs the next one.
        if block.last_block_seed != self.completion.seed {
            return Err(refused("the block has another seed of the last block"));
        }
        Ok(())
    }

    /// Whether enough validators prevoted a block in a round that is still known.
    fn has_prevotes(&self, block_id: &BlockId) -> bool {
        (0..=self.state.round).any(|round| self.votes.prevote_majority(round) == Some(block_id))
    }

    /// The block that most needs to be run, and whether many ran it before.
    fn block_to_run(&self) -> Option<(Arc<Block>, bool)> {
        let state = &self.state;
        let is_new = |block: &&Arc<Block>| !self.has_run(block);
        let collected = state.proposal_block.as_ref();
        let collected = collected.filter(|_| self.witness_readiness() == Readiness::Ready);
        let collected = collected.filter(is_new);
        let valid = state.valid.as_ref().map(|valid| &valid.block);
        let valid = valid.filter(is_new).filter(|valid| {
            valid.witnesses.is_none() || self.state.valid_witness_parts().is_some()
        });
        let is_wanted =
            |block: &&Arc<Block>| self.is_decided(&block.id) || self.has_prevotes(&block.id);
        let known = [collected, valid].into_iter().flatten().find(is_wanted);
        if let Some(block) = known {
            return Some((block.clone(), true));
        }
        let is_safe = |block: &Block| !self.completion.is_careful || block.transactions.is_empty();
        let proposed = collected.filter(|block| {
            let is_proposed = state
                .proposal
                .as_ref()
                .is_some_and(|proposal| proposal.block_id == block.id);
            is_proposed && is_safe(block) && self.check_against_order(block).is_ok()
        });
        // What this node built in an earlier life has to run again.
        let builds = self.completion.builds();
        let mut builds = builds.map(|build| &build.held.block);
        let built = builds.find(|block| is_new(block) && is_safe(block));
        proposed.or(built).map(|block| (block.clone(), false))
    }

    /// What the application is to run now, if anything.
    fn job(&self) -> Option<Job> {
        let completion = &self.completion;
        let order = completion.order.as_ref();
        if let Some((block, has_votes)) = self.block_to_run() {
            // This node's own build is likely to be the same block, and may be done soon.
            let is_building = completion.full.is_none()
                && !completion.is_careful
                && !completion.is_hurried
                && completion.broken.is_empty()
                && matches!(&completion.running, Some((_, Job::Build(Extent::Full))));
            let has_all = order.is_some_and(|order| {
                (has_votes && self.votes.prevote_majority(0) == Some(&block.id))
                    || block.transactions.len() == order.block.transactions.len()
            });
            let last_commit = self.state.last_commit.as_deref();
            let has_same_commit = last_commit.is_none_or(|own| *own == block.last_commit);
            return Some(match is_building && has_all && has_same_commit {
                true => Job::Build(Extent::Full),
                false => Job::Check(block.id.clone()),
            });
        }
        order?;
        // A decided block has to come from peers, and no other matters any more.
        if self.state.step == Step::ApplyCommit || self.state.commit.is_some() {
            return None;
        }
        if self.is_to_propose() && self.state.valid.is_none() {
            let extent = self.extent_to_propose();
            let is_there = completion.build_of(self.state.round, &extent).is_some();
            match extent {
                _ if is_there => {}
                // The run in progress only has to end early.
                Extent::Without(broken) if broken.is_empty() => {
                    return Some(Job::Build(Extent::Full))
                }
                extent => return Some(Job::Build(extent)),
            }
        }
        match completion.is_careful {
            true if completion.empty.is_none() => Some(Job::Build(Extent::Empty)),
            false if completion.full.is_none() => Some(Job::Build(Extent::Full)),
            _ => None,
        }
    }

    /// Asks for the next run, unless it is in progress.
    fn choose_run(&mut self) -> Result<(), Halt> {
        let Some(job) = self.job() else {
            if self.completion.running.take().is_some() {
                self.outputs.push(Output::StopRun);
            }
            return Ok(());
        };
        let is_running = matches!(&self.completion.running, Some((_, running)) if *running == job);
        if !is_running {
            self.completion.number += 1;
            self.completion.is_hurried = false;
            self.completion.running = Some((self.completion.number, job));
            let run = self.current_run()?;
            self.outputs.extend(run.map(Output::Run));
        }
        self.hurry_run();
        Ok(())
    }

    /// Asks once more for the run in progress, which the process forgot.
    pub(super) fn ask_again(&mut self) -> Result<(), Halt> {
        let run = self.current_run()?;
        self.outputs.extend(run.map(Output::Run));
        self.completion.is_hurried = false;
        self.hurry_run();
        Ok(())
    }

    /// Has the run in progress end early when this validator is to propose and has nothing else.
    fn hurry_run(&mut self) {
        let is_full = matches!(
            &self.completion.running,
            Some((_, Job::Build(Extent::Full)))
        );
        let is_due = is_full
            && !self.completion.is_hurried
            && self.is_to_propose()
            && self.state.valid.is_none();
        if let (true, Some((number, _))) = (is_due, &self.completion.running) {
            let number = *number;
            self.completion.is_hurried = true;
            self.outputs.push(Output::HurryRun {
                number,
                within: self.proposal_timeout(self.state.round) / 4,
            });
        }
    }

    /// The run in progress, as the application gets to hear of it.
    fn current_run(&self) -> Result<Option<Run>, Halt> {
        let Some((number, job)) = &self.completion.running else {
            return Ok(None);
        };
        let pause = match (job, self.completion.refusals) {
            (Job::Check(block_id), count) if count > 0 && self.is_decided(block_id) => {
                (FIRST_PAUSE << (count - 1).min(6)).min(LONGEST_PAUSE)
            }
            // The proposer of the round has no time to lose, and leaves out what failed.
            (Job::Build(extent), _) => match &self.completion.failed {
                Some((failed, count)) if failed == extent => {
                    (FIRST_BUILD_PAUSE << (count - 1).min(6)).min(LONGEST_BUILD_PAUSE)
                }
                _ => 0,
            },
            _ => 0,
        };
        let task = match job {
            Job::Check(block_id) => {
                let block = self.known_block(block_id);
                let block = block.ok_or_else(|| super::halt("the block to run is gone"))?;
                Task::Check(Arc::new(self.request_to_run(&block)?))
            }
            Job::Build(extent) => {
                let order = self.completion.order.as_ref();
                let order = order.ok_or_else(|| super::halt("the order to run is gone"))?;
                let last_commit = self.state.last_commit.as_deref();
                let mut request = ordered_request(&self.chain, order, last_commit)?;
                request.last_block_seed = seed_bytes(self.completion.seed.as_ref());
                let without = match extent {
                    Extent::Full => BTreeSet::new(),
                    Extent::Without(broken) => broken.clone(),
                    Extent::Empty => (0..order.block.transactions.len()).collect(),
                };
                Task::Build {
                    order: Arc::new(request),
                    without,
                }
            }
        };
        let is_needed = matches!(job, Job::Check(block_id)
            if self.is_decided(block_id) || self.has_prevotes(block_id));
        Ok(Some(Run {
            height: self.state.height,
            number: *number,
            pause,
            is_needed,
            task,
        }))
    }

    /// A block of this height that is here, wherever it is from.
    fn known_block(&self, block_id: &BlockId) -> Option<Arc<Block>> {
        let blocks = [
            self.state.proposal_block.as_ref(),
            self.state.valid.as_ref().map(|valid| &valid.block),
        ];
        let builds = self.completion.builds();
        let builds = builds.map(|build| &build.held.block);
        let mut blocks = blocks.into_iter().flatten().chain(builds);
        blocks.find(|block| block.id == *block_id).cloned()
    }

    fn request_to_run(&self, block: &Arc<Block>) -> Result<RequestProcessProposal, Halt> {
        let mut builds = self.completion.builds();
        let build = builds.find(|build| build.held.id() == &block.id);
        let parts = match build {
            Some(build) => build.witnesses.as_ref().and_then(|one| one.parts.clone()),
            None if self.state.holds(&block.id) => self.witness_parts(),
            None => self.state.valid_witness_parts(),
        };
        let witnesses = match parts {
            None => Witnesses::None,
            Some(parts) => Witnesses::Held(
                block
                    .read_witnesses(&parts, &self.chain.params)
                    .map_err(|error| Halt(error.to_string()))?,
            ),
        };
        Ok(RequestProcessProposal::from_block(
            block,
            self.state.round,
            self.chain.initial_height,
            &self.chain.validators,
            witnesses,
        ))
    }

    /// The least time from the last order to the next.
    pub(super) fn block_interval(&self) -> i64 {
        match self.is_ordering() {
            true => self.chain.params.block_interval.max(MILLISECOND),
            false => 0,
        }
    }
}

/// A proposal of a block, without its signature.
pub(super) fn proposal_of(block: &Block, round: i32, pol_round: i32) -> Proposal {
    Proposal {
        height: block.height(),
        round,
        pol_round,
        block_id: block.id.clone(),
        timestamp: block.time().canonical(),
        signature: Vec::new(),
        core_chain_locked_height: block.header.core_chain_locked_height,
        core_chain_lock_update: block.core_chain_lock.clone(),
        witnesses: block.witnesses.clone(),
    }
}

/// The parts of a block, in order.
pub(super) fn all_parts(parts: &PartSet) -> Vec<Arc<crate::Part>> {
    let indices = 0..parts.count() as usize;
    indices
        .filter_map(|index| parts.get(index).cloned())
        .collect()
}
