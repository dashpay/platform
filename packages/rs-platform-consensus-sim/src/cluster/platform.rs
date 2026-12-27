//! An application for networks that order blocks ahead. As Drive does, it runs a block on the state
//! after the last one, picks the validators from what Dash Core says, and has the next three
//! heights' validators in its state. Transactions tell it what to do:
//!
//! - `unpaid…` is left out of every block that is built;
//! - `slow…` takes long, `broken<n>…` cannot be run by node n, `hang<n>…` never ends there, and
//!   `kill…` ends the process of every node that runs it;
//! - `differ…` gives one result on even nodes and another on odd ones, in blocks ordered ahead;
//! - `ahead` turns ordering ahead on, and `serial` off;
//! - `draw…` asks for the seed of the block, which the next one draws from;
//! - after `next…` the application has something for the next block.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use platform_consensus::proto::abci::response_process_proposal::ProposalStatus;
use platform_consensus::proto::abci::response_verify_vote_extension::VerifyStatus;
use platform_consensus::proto::abci::tx_record::TxAction;
use platform_consensus::proto::abci::{
    Announcement, ExecTxResult, ExtendVoteExtension, RequestExtendVote, RequestFinalizeBlock,
    RequestInitChain, RequestPrepareProposal, RequestProcessProposal, RequestVerifyVoteExtension,
    ResponseExtendVote, ResponseFinalizeBlock, ResponseInitChain, ResponsePrepareProposal,
    ResponseProcessProposal, ResponseVerifyVoteExtension, TxRecord, ValidatorSetUpdate,
};
use platform_consensus::proto::types as pb;
use platform_consensus::proto::types::VoteExtensionType;
use platform_consensus::{ConsensusParams, Time, MILLISECOND, SECOND};
use platform_consensus_node::{
    AppInfo, Application, Built, Candidate, Control, Earlier, OrderRules, Picked, RunOrder, Space,
};

use super::parts::{lock, Fate};
use crate::world::{genesis_params, hash, World};

/// The version the application puts into headers.
pub const VERSION: u64 = 7;

/// What Dash Core says of a masternode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Banned,
    Active,
    Removed,
}

/// The node that hears of key shares only when the term begins.
const LATE_NODE: usize = 1;

/// Dash Core as all nodes see it: the masternodes and the quorums at each of its heights.
#[derive(Debug, Clone, Default)]
pub struct Core {
    /// The changes of each masternode, by the height they happen at.
    pub changes: BTreeMap<[u8; 32], Vec<(u32, Status)>>,
    /// The quorums, by their numbers, in the order they take turns.
    pub quorums: Vec<u64>,
    /// The votes that decide.
    pub threshold: usize,
    /// The masternode of each node.
    pub nodes: Vec<[u8; 32]>,
    /// Whether it tells the key shares of a quorum only to its members, and one of them late.
    pub is_secretive: bool,
    /// The room for evidence in a block, in bytes.
    pub evidence_bytes: i64,
}

impl Core {
    fn params(&self, ordered_from: i64) -> ConsensusParams {
        ConsensusParams {
            evidence_max_bytes: self.evidence_bytes,
            ..params(self.threshold, ordered_from, 5)
        }
    }

    /// What a node hears of the validators. The announcement of a term comes before its start.
    fn tell(
        &self,
        node: usize,
        mut update: ValidatorSetUpdate,
        is_announcement: bool,
    ) -> ValidatorSetUpdate {
        let own = self.nodes.get(node).filter(|_| self.is_secretive);
        let Some(own) = own else {
            return update;
        };
        let members = &mut update.validator_updates;
        let is_member = members.iter().any(|member| member.pro_tx_hash == own);
        for member in members.iter_mut() {
            let is_late = is_announcement && node == LATE_NODE && member.pro_tx_hash != own;
            if !is_member || is_late {
                member.pub_key = None;
            }
        }
        update
    }

    /// The height of Dash Core that a block refers to.
    fn height_at(height: i64) -> u32 {
        1000 + (height / 2) as u32
    }

    /// The chain lock of a height.
    pub fn chain_lock(core_height: u32) -> pb::CoreChainLock {
        pb::CoreChainLock {
            core_block_height: core_height,
            core_block_hash: hash(&[b"core", &core_height.to_le_bytes()]).to_vec(),
            signature: vec![9; 96],
        }
    }

    /// Whether every node can go on from a chain lock.
    fn takes(lock: Option<&pb::CoreChainLock>) -> bool {
        lock.is_none_or(|lock| *lock == Self::chain_lock(lock.core_block_height))
    }

    fn status(&self, member: &[u8; 32], core_height: u32) -> Status {
        let changes = self.changes.get(member);
        let last = changes.and_then(|changes| {
            let passed = changes.iter().rev();
            passed
                .filter(|(height, _)| *height <= core_height)
                .map(|(_, status)| *status)
                .next()
        });
        last.unwrap_or(Status::Active)
    }

    /// The members of a quorum that vote for its whole term, and those of them that propose. None
    /// when too few are left.
    fn list(&self, world: &mut World, number: u64, height: i64) -> Option<List> {
        let core_height = Self::height_at(height);
        let quorum = world.quorum(number).ok()?;
        let members = quorum.set.validators.iter();
        let members = members.map(|member| member.pro_tx_hash);
        let voters: Vec<_> = members
            .filter(|member| self.status(member, core_height) != Status::Removed)
            .collect();
        let active: BTreeSet<_> = voters
            .iter()
            .filter(|member| self.status(member, core_height) == Status::Active)
            .copied()
            .collect();
        // So many can be missing that nobody who proposes is among the others.
        let enough = quorum.set.validators.len() - self.threshold + 1;
        let proposers = match active.len() >= enough {
            true => active,
            false => voters.iter().copied().collect(),
        };
        (voters.len() >= self.threshold).then_some(List {
            number,
            voters,
            proposers,
        })
    }
}

/// What the application says of orders: their chain lock has to be one of Dash Core, which some
/// nodes hear of later than others.
pub struct Rules {
    /// The node.
    pub node: usize,
    /// Whether it takes any order.
    pub is_careless: bool,
}

impl OrderRules for Rules {
    fn pick(
        &self,
        draft: &RequestPrepareProposal,
        waiting: &[Candidate],
        _: &Earlier,
        space: &mut Space,
    ) -> Result<Picked, String> {
        Ok(Picked {
            choices: Picked::all(waiting, space),
            core_chain_lock: Some(Core::chain_lock(Core::height_at(draft.height))),
        })
    }

    fn check(&self, order: &RequestProcessProposal) -> Result<bool, String> {
        let app = order.version.map_or(0, |version| version.app);
        if app != VERSION {
            // Drive knows no such version. Its errors are for faults of the node itself.
            return Err(format!("no platform version {app}"));
        }
        if self.is_careless {
            return Ok(true);
        }
        let lock = order.core_chain_lock_update.as_ref();
        let place = [order.height.to_le_bytes(), (self.node as u64).to_le_bytes()].concat();
        let is_late = order.round == 0 && hash(&[b"late", &place])[0] < 16;
        Ok(lock.is_none() || !is_late && Core::takes(lock))
    }
}

/// The validators of a term.
#[derive(Debug, Clone, PartialEq, Eq)]
struct List {
    number: u64,
    voters: Vec<[u8; 32]>,
    proposers: BTreeSet<[u8; 32]>,
}

impl List {
    fn to_update(&self, world: &mut World) -> Result<ValidatorSetUpdate, String> {
        let quorum = world
            .quorum(self.number)
            .map_err(|error| error.to_string())?;
        let mut update = quorum.set.to_update();
        update.validator_updates.retain_mut(|member| {
            let hash = <[u8; 32]>::try_from(member.pro_tx_hash.as_slice()).unwrap_or_default();
            member.cannot_propose = !self.proposers.contains(&hash);
            self.voters.contains(&hash)
        });
        Ok(update)
    }

    fn digest(&self) -> [u8; 32] {
        let number = self.number.to_le_bytes();
        let mut parts: Vec<&[u8]> = vec![&number];
        parts.extend(self.voters.iter().map(|voter| voter.as_slice()));
        parts.push(b"propose");
        parts.extend(self.proposers.iter().map(|one| one.as_slice()));
        hash(&parts)
    }
}

/// How one height is decided.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Rule {
    list: List,
    /// The first height of those that are ordered ahead, or 0.
    ordered_from: i64,
}

/// The proTxHashes of those who vote, and of those who propose.
pub type VotersAndProposers = (Vec<[u8; 32]>, Vec<[u8; 32]>);

/// What the application committed.
#[derive(Debug, Clone, Default)]
pub struct State {
    pub height: i64,
    pub app_hash: Vec<u8>,
    /// The rules of the next three heights, once lists are fixed for a term.
    schedule: VecDeque<Rule>,
    /// When the last term was announced.
    term_since: Time,
    last_proposer: [u8; 32],
    /// The changes of validators that were announced.
    pub handovers: usize,
    /// Whether the next block has to carry the seed of the last one.
    pub draws: bool,
    /// Who votes and who proposes at each height with a fixed list, for the checks at the end.
    pub lists: BTreeMap<i64, VotersAndProposers>,
}

/// How long a term is, at least.
const TERM: i64 = 6 * SECOND;

/// The parameters of a network that can order blocks ahead.
pub fn params(threshold: usize, ordered_from: i64, version: i32) -> ConsensusParams {
    ConsensusParams {
        voting_power_threshold: Some(threshold as u64 * 100),
        // Before version 5 a block is judged by its time again when it is proposed again, which
        // takes the delay of today.
        message_delay: match version >= 5 {
            true => 800 * MILLISECOND,
            false => 32 * SECOND,
        },
        precision: 250 * MILLISECOND,
        propose: 600 * MILLISECOND,
        propose_delta: 200 * MILLISECOND,
        vote: 300 * MILLISECOND,
        vote_delta: 100 * MILLISECOND,
        proposer_heartbeat: 200 * MILLISECOND,
        proposer_silence: 600 * MILLISECOND,
        ordered_from,
        block_interval: match version >= 5 {
            true => 300 * MILLISECOND,
            false => 0,
        },
        ..genesis_params(version)
    }
}

struct Executed {
    state: State,
    params: Option<pb::ConsensusParams>,
    validators: Option<ValidatorSetUpdate>,
    announcement: Option<Announcement>,
    results: Vec<ExecTxResult>,
}

/// The number after a word at the start of a transaction, which ends with a space.
fn number_after(transaction: &[u8], word: &str) -> Option<usize> {
    let rest = std::str::from_utf8(transaction).ok()?.strip_prefix(word)?;
    rest.split(' ').next()?.parse().ok()
}

/// Whether a node cannot finish a transaction: whether it fails, and not hangs.
pub fn fault_of(transaction: &[u8], node: usize) -> Option<bool> {
    if number_after(transaction, "broken") == Some(node) {
        return Some(true);
    }
    (number_after(transaction, "hang") == Some(node)).then_some(false)
}

/// Whether the application of a node refuses the blocks of others with a transaction that it cannot
/// run, as Drive does when its Dash Core does not know something yet.
pub fn refuses(node: usize) -> bool {
    node.is_multiple_of(2)
}

/// The application of one node.
pub struct Platform {
    pub world: Arc<Mutex<World>>,
    pub core: Arc<Core>,
    pub state: Arc<Mutex<State>>,
    pub fate: Fate,
    /// The node's number, which some transactions ask for.
    pub node: usize,
    /// Whether transactions work here as they should.
    pub is_repaired: Arc<Mutex<bool>>,
    /// How many transactions the next build gets done, when it is cut short.
    pub cut: Arc<Mutex<Option<usize>>>,
    /// How long a transaction takes in real time.
    pub pace: Duration,
    pub ran: Option<(RequestProcessProposal, Vec<u8>, State)>,
    /// Whether the node stands still, as while its disk does not answer.
    pub is_held: Arc<AtomicBool>,
}

impl Platform {
    fn execute(&self, request: &RequestProcessProposal) -> Result<Executed, String> {
        let mut world = lock(&self.world);
        let before = lock(&self.state).clone();
        if request.height != before.height + 1 && before.height != 0 {
            return Err(format!(
                "asked for {} after {}",
                request.height, before.height
            ));
        }
        let height = request.height;
        let time = Time::from(request.time.unwrap_or_default());
        let proposer: [u8; 32] = request
            .proposer_pro_tx_hash
            .as_slice()
            .try_into()
            .map_err(|_| "no proposer")?;
        let has = |word: &[u8]| request.txs.iter().any(|tx| tx == word);
        let mut state = before.clone();
        state.height = height;
        state.last_proposer = proposer;
        // Drive refuses such a block. The engine must never show it one.
        if before.draws != (request.last_block_seed.len() == 96) {
            return Err(format!(
                "block {height} has a seed of {} bytes, and one is due: {}",
                request.last_block_seed.len(),
                before.draws
            ));
        }
        let (mut params_update, mut validators, mut announcement) = (None, None, None);

        if before.schedule.is_empty() {
            if has(b"ahead") {
                let current = self.first_list(&mut world, request)?;
                let update = current.to_update(&mut world)?;
                validators = Some(self.core.tell(self.node, update, false));
                params_update = Some(self.core.params(height + 1).to_proto());
                let rule = Rule {
                    list: current,
                    ordered_from: height + 1,
                };
                state.schedule = VecDeque::from(vec![rule; 3]);
                state.term_since = time;
            }
        } else {
            let (now, last) = (&before.schedule[0], &before.schedule[2]);
            let is_settled = before.schedule.iter().all(|rule| rule == last);
            let mut next = last.clone();
            if is_settled && now.ordered_from > 0 && has(b"serial") {
                next.ordered_from = 0;
            } else if is_settled && self.ends_term(&before, now, proposer, time) {
                if let Some(list) = self.next_list(&mut world, now.list.number, height) {
                    next.list = list;
                    state.term_since = time;
                    state.handovers += 1;
                }
            }
            if next != *last {
                announcement = Some(Announcement {
                    consensus_param_updates: (next.ordered_from != last.ordered_from)
                        .then(|| self.core.params(next.ordered_from).to_proto()),
                    app_version: 0,
                    validator_set_update: match next.list != last.list {
                        true => {
                            let update = next.list.to_update(&mut world)?;
                            Some(self.core.tell(self.node, update, true))
                        }
                        false => None,
                    },
                });
            }
            state.schedule.push_back(next);
            state.schedule.pop_front();
            // Nothing is ordered now, so it can start with the next block.
            if is_settled && now.ordered_from == 0 && has(b"ahead") {
                for rule in &mut state.schedule {
                    *rule = Rule {
                        ordered_from: height + 1,
                        ..now.clone()
                    };
                }
                announcement = None;
            }
            let after = &state.schedule[0];
            if after.ordered_from != now.ordered_from {
                params_update = Some(self.core.params(after.ordered_from).to_proto());
            }
            if after.list != now.list {
                let update = after.list.to_update(&mut world)?;
                validators = Some(self.core.tell(self.node, update, false));
            }
        }

        // The quorum that signs the seed has to decide the next block.
        let old = before.schedule.front().map(|rule| rule.list.number);
        let new = state.schedule.front().map(|rule| rule.list.number);
        let is_drawn = |tx: &Vec<u8>| tx.starts_with(b"draw");
        state.draws = (old.is_none() || old == new) && request.txs.iter().any(is_drawn);

        if let Some(Rule { list, .. }) = state.schedule.front() {
            let proposers = list.proposers.iter().copied().collect();
            state
                .lists
                .insert(height + 1, (list.voters.clone(), proposers));
        }

        // The serial protocol stops at such a transaction, which is nothing to look at here.
        let rule = before.schedule.front();
        let is_ordered = rule.is_some_and(|rule| rule.ordered_from > 0);
        let differs = is_ordered && !*lock(&self.is_repaired);
        let results: Vec<_> = request
            .txs
            .iter()
            .map(|tx| {
                let side = match differs && tx.starts_with(b"differ") {
                    true => (self.node % 2) as u8,
                    false => 0,
                };
                ExecTxResult {
                    code: u32::from(tx.len() % 7 == 0),
                    data: vec![side],
                    gas_used: tx.len() as i64,
                    info: format!("on node {}", self.node),
                    ..Default::default()
                }
            })
            .collect();
        let numbers = [height.to_le_bytes(), (time.millis()).to_le_bytes()].concat();
        let mut content: Vec<Vec<u8>> = vec![before.app_hash.clone(), numbers, proposer.to_vec()];
        content.push(request.last_block_seed.clone());
        for (tx, result) in request.txs.iter().zip(&results) {
            content.extend([tx.clone(), result.data.clone()]);
        }
        for rule in &state.schedule {
            content.push(rule.list.digest().to_vec());
            content.push(rule.ordered_from.to_le_bytes().to_vec());
        }
        let content: Vec<_> = content.iter().map(Vec::as_slice).collect();
        state.app_hash = hash(&content).to_vec();
        Ok(Executed {
            state,
            params: params_update,
            validators,
            announcement,
            results,
        })
    }

    /// The members of the quorum that is there already, none of which may lose its vote.
    fn first_list(
        &self,
        world: &mut World,
        request: &RequestProcessProposal,
    ) -> Result<List, String> {
        let number = self
            .core
            .quorums
            .iter()
            .copied()
            .find(|number| {
                let quorum = world.quorum(*number).ok();
                quorum.is_some_and(|quorum| quorum.set.quorum_hash[..] == request.quorum_hash)
            })
            .ok_or("an unknown quorum")?;
        self.core
            .list(world, number, request.height)
            .ok_or_else(|| "the first quorum lost too many members".to_string())
    }

    /// Whether the last block before a change that is settled now also ends a pass through the
    /// proposers of a term that is old enough.
    fn ends_term(&self, before: &State, now: &Rule, proposer: [u8; 32], time: Time) -> bool {
        if time.since(before.term_since) < TERM {
            return false;
        }
        let proposers = &now.list.proposers;
        let count = proposers.len();
        let place = |member: &[u8; 32]| proposers.iter().position(|one| one == member);
        let steps = |from: usize, to: usize| match (to + count - from) % count {
            0 => count,
            steps => steps,
        };
        let last_place = 3 * (count - 1) % count;
        match (place(&proposer), place(&before.last_proposer)) {
            (Some(this), Some(last)) => steps(last, last_place) <= steps(last, this),
            (this, _) => this == Some(last_place),
        }
    }

    fn next_list(&self, world: &mut World, current: u64, height: i64) -> Option<List> {
        let quorums = &self.core.quorums;
        let place = quorums.iter().position(|one| *one == current)?;
        (1..quorums.len())
            .map(|offset| quorums[(place + offset) % quorums.len()])
            .find_map(|number| self.core.list(world, number, height))
    }

    fn answer(executed: &Executed, status: ProposalStatus) -> ResponseProcessProposal {
        ResponseProcessProposal {
            status: status.into(),
            app_hash: executed.state.app_hash.clone(),
            tx_results: executed.results.clone(),
            consensus_param_updates: executed.params.clone(),
            validator_set_update: executed.validators.clone(),
            events: Vec::new(),
            seed_required: executed.state.draws,
            announcement: executed.announcement.clone(),
        }
    }

    /// Builds a block: runs what it can of what is offered.
    fn make(
        &mut self,
        order: &RequestProcessProposal,
        without: &BTreeSet<usize>,
        done: usize,
    ) -> Result<ResponsePrepareProposal, String> {
        let offered = order.txs.iter().enumerate().take(done);
        let kept: Vec<_> = offered
            .filter(|(index, tx)| !without.contains(index) && !tx.starts_with(b"unpaid"))
            .map(|(_, tx)| tx.clone())
            .collect();
        let request = RequestProcessProposal {
            txs: kept,
            ..order.clone()
        };
        let executed = self.execute(&request)?;
        let answer = Self::answer(&executed, ProposalStatus::Accept);
        let action = |tx: &Vec<u8>| match request.txs.contains(tx) {
            true => TxAction::Unmodified,
            false if tx.starts_with(b"unpaid") => TxAction::Removed,
            false => TxAction::Delayed,
        };
        let tx_records = order
            .txs
            .iter()
            .map(|tx| TxRecord {
                action: action(tx).into(),
                tx: tx.clone(),
                witness: Vec::new(),
            })
            .collect();
        self.ran = Some((request, Vec::new(), executed.state));
        Ok(ResponsePrepareProposal {
            tx_records,
            app_hash: answer.app_hash,
            tx_results: answer.tx_results,
            consensus_param_updates: answer.consensus_param_updates,
            core_chain_lock_update: None,
            validator_set_update: answer.validator_set_update,
            app_version: VERSION,
            seed_required: answer.seed_required,
            announcement: answer.announcement,
        })
    }

    fn extensions(&self, height: i64, state_hash: &[u8]) -> Vec<ExtendVoteExtension> {
        let content = hash(&[b"withdrawals", state_hash, &height.to_le_bytes()]);
        (0..u64::from(content[0] % 3))
            .map(|index| {
                let number = height as u64 * 4 + index;
                let request = [b"\x06plwdtx", number.to_le_bytes().as_slice()].concat();
                ExtendVoteExtension {
                    r#type: VoteExtensionType::ThresholdRecoverRaw.into(),
                    extension: hash(&[state_hash, &request]).to_vec(),
                    sign_request_id: Some(request),
                }
            })
            .collect()
    }

    fn work(&self, transaction: &[u8]) {
        if self.pace.is_zero() {
            return;
        }
        thread::sleep(match transaction.starts_with(b"slow") {
            true => 100 * self.pace,
            false => self.pace,
        });
    }

    fn knows(&self, height: i64, round: i32, hash: &[u8]) -> bool {
        self.ran.as_ref().is_some_and(|(ran, known, _)| {
            (ran.height, ran.round, known.as_slice()) == (height, round, hash)
        })
    }

    fn known_extensions(&self) -> Vec<ExtendVoteExtension> {
        let ran = self.ran.as_ref();
        ran.map_or_else(Vec::new, |(request, _, state)| {
            self.extensions(request.height, &state.app_hash)
        })
    }
}

impl Application for Platform {
    fn info(&mut self) -> Result<AppInfo, String> {
        let state = lock(&self.state);
        Ok(AppInfo {
            height: state.height,
            app_hash: state.app_hash.clone(),
            app_version: VERSION,
            seed_required: state.draws,
        })
    }

    fn init_chain(&mut self, request: RequestInitChain) -> Result<ResponseInitChain, String> {
        self.fate.run(|| ResponseInitChain {
            app_hash: vec![5; 32],
            initial_core_height: request.initial_core_height,
            ..Default::default()
        })
    }

    fn prepare_proposal(
        &mut self,
        request: RequestPrepareProposal,
    ) -> Result<ResponsePrepareProposal, String> {
        let order = RequestProcessProposal {
            txs: request.txs,
            height: request.height,
            time: request.time,
            proposer_pro_tx_hash: request.proposer_pro_tx_hash,
            quorum_hash: request.quorum_hash,
            last_block_seed: request.last_block_seed,
            ..Default::default()
        };
        self.fate.run(|| ())?;
        let lock = Core::chain_lock(Core::height_at(order.height));
        let response = self.make(&order, &BTreeSet::new(), usize::MAX)?;
        Ok(ResponsePrepareProposal {
            core_chain_lock_update: Some(lock),
            ..response
        })
    }

    fn build(
        &mut self,
        order: &RequestProcessProposal,
        without: &BTreeSet<usize>,
        control: &Control,
    ) -> Result<Built, String> {
        self.fate.run(|| ())?;
        if !Core::takes(order.core_chain_lock_update.as_ref()) {
            return Ok(Built::Failed { at: None });
        }
        let mut cut = lock(&self.cut).take();
        for (index, transaction) in order.txs.iter().enumerate() {
            if self.pace.is_zero() || without.contains(&index) {
                continue;
            }
            match control.next(index) {
                RunOrder::GoOn => {}
                RunOrder::Finish => {
                    cut = Some(index);
                    break;
                }
                RunOrder::Stop => return Ok(Built::Stopped),
            }
            self.work(transaction);
        }
        let count = order.txs.len();
        if !self.pace.is_zero() && without.len() < count && control.next(count) == RunOrder::Stop {
            return Ok(Built::Stopped);
        }
        let done = cut.unwrap_or(count);
        if !*lock(&self.is_repaired) {
            let runs = order.txs.iter().enumerate().take(done);
            let mut runs = runs.filter(|(index, _)| !without.contains(index));
            let failed = runs.find(|(_, tx)| fault_of(tx, self.node).is_some());
            if let Some((at, _)) = failed {
                return Ok(Built::Failed { at: Some(at) });
            }
        }
        let response = self.make(order, without, done)?;
        Ok(Built::Block {
            response: Box::new(response),
            is_cut: cut.is_some(),
        })
    }

    fn adopt(&mut self, request: &RequestProcessProposal) -> Result<(), String> {
        let Some((ran, known, _)) = &mut self.ran else {
            return Err("asked to adopt a block it did not run".to_string());
        };
        if ran.txs != request.txs || !(known.is_empty() || *known == request.hash) {
            return Err("asked to adopt another block than it ran".to_string());
        }
        known.clone_from(&request.hash);
        ran.round = request.round;
        Ok(())
    }

    fn process_proposal(
        &mut self,
        request: RequestProcessProposal,
    ) -> Result<ResponseProcessProposal, String> {
        self.fate.run(|| ())?;
        for transaction in &request.txs {
            self.work(transaction);
        }
        let executed = self.execute(&request)?;
        let is_bad = !Core::takes(request.core_chain_lock_update.as_ref());
        let status = match is_bad || request.txs.iter().any(|tx| tx.starts_with(b"unpaid")) {
            true => ProposalStatus::Reject,
            false => ProposalStatus::Accept,
        };
        // The serial protocol stops at such a block when others decide it.
        let is_ordered = {
            let state = lock(&self.state);
            let rule = state.schedule.front();
            rule.is_some_and(|rule| rule.ordered_from > 0)
        };
        let is_broken = |tx: &Vec<u8>| fault_of(tx, self.node) == Some(true);
        let has_fault = is_ordered && request.txs.iter().any(is_broken);
        if has_fault && !*lock(&self.is_repaired) {
            // It knows nothing of the block then.
            self.ran = None;
            return Ok(Self::answer(&executed, ProposalStatus::Reject));
        }
        let answer = Self::answer(&executed, status);
        let hash = request.hash.clone();
        self.ran = Some((request, hash, executed.state));
        Ok(answer)
    }

    fn extend_vote(&mut self, request: RequestExtendVote) -> Result<ResponseExtendVote, String> {
        if !self.knows(request.height, request.round, &request.hash) {
            return Err("asked to extend a vote for a proposal it does not know".to_string());
        }
        self.fate.run(|| ResponseExtendVote {
            vote_extensions: self.known_extensions(),
        })
    }

    fn verify_vote_extension(
        &mut self,
        request: RequestVerifyVoteExtension,
    ) -> Result<ResponseVerifyVoteExtension, String> {
        let is_good = self.knows(request.height, request.round, &request.hash)
            && self.known_extensions() == request.vote_extensions;
        self.fate.run(|| ResponseVerifyVoteExtension {
            status: match is_good {
                true => VerifyStatus::Accept.into(),
                false => VerifyStatus::Reject.into(),
            },
        })
    }

    fn finalize_block(
        &mut self,
        request: RequestFinalizeBlock,
    ) -> Result<ResponseFinalizeBlock, String> {
        while self.is_held.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(5));
        }
        if !self.knows(request.height, request.round, &request.hash) {
            return Err("asked to commit another proposal than it ran".to_string());
        }
        let (request, _, state) = self.ran.take().ok_or("asked to commit nothing")?;
        self.fate.run(|| {
            *lock(&self.state) = state;
            ResponseFinalizeBlock {
                propose_next_block_immediately: request
                    .txs
                    .iter()
                    .any(|transaction| transaction.starts_with(b"next")),
                ..Default::default()
            }
        })
    }
}
