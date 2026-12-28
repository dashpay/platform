//! A network whose nodes order blocks ahead of running them, in one thread and in simulated time.
//! Each node decides orders and completes their blocks at the same time, with the state machine,
//! the log, the guard, the stores and the gossip of a real one. The application is made up, see
//! [`super::platform`]. Quorums take turns, masternodes are banned, come back and leave, nodes
//! die, and some validators vote twice. The same seed always gives the same run.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use platform_consensus::machine::{
    Announcement, Config, Input, Output, Run, RunResult, Silence, SkipSignature, Task, Timeout,
};
use platform_consensus::proto::consensus::message::Sum;
use platform_consensus::proto::consensus::HasVotes;
use platform_consensus::proto::types as pb;
use platform_consensus::{
    digest, duplicate_vote_evidence, order_chain_id, BitArray, Block, BlockId, BlockSeed,
    ChainState, Changes, Commit, ConsensusParams, Message, PartSet, Proposal, ProposerHeartbeat,
    RoundSkipVote, SignatureScheme, Time, ValidatorSet, VerifiedBlock, Vote, VoteType, Witnesses,
    MILLISECOND, SECOND,
};
use platform_consensus_node::{
    adopt_order, describe_log, learn_keys, order_start, ready_input, Application, Chain,
    CompletedChain, Control, Follower, Genesis, Gossip, GossipSettings, LogStore, Node, NodeError,
    OrderStart, OrderedChain, Orderer, OtherChain, Parts, Runner, Store, Transactions, Validator,
    View, STATE_CHANNEL,
};
use platform_consensus_safety::{Guard, Record};
use prost::Message as _;

pub use super::parts::Cut;
use super::parts::{lock, Death, Disk, Disks, Fate, Power, SharedPool, Signed, Signer, CRASH};
use super::platform::{fault_of, params, refuses, Core, Platform, Rules, State, Status, VERSION};
use super::{index_of, peer, Sent};
use crate::mutate::Random;
use crate::steps::render_state;
use crate::world::{Pretend, Quorum, World};

/// The name of the chain.
const CHAIN: &str = "ahead";
/// How long an application takes for a block, and for each transaction.
const BLOCK_COST: i64 = 8 * MILLISECOND;
const TRANSACTION_COST: i64 = 4 * MILLISECOND;
const SLOW_COST: i64 = 1500 * MILLISECOND;
/// How long a node waits before it tries again what it could not run.
const RETRY: i64 = 500 * MILLISECOND;
/// Networks that stand still for minutes come to some hundred rounds.
const ROUNDS_LOOKED_AT: i32 = 300;
/// How long validators wait for a transaction where they come seldom.
const IDLE_INTERVAL: i64 = 5 * SECOND;

/// What a network goes through.
#[derive(Debug, Clone)]
pub struct Settings {
    /// The run.
    pub seed: u64,
    /// The members of a quorum.
    pub validators: usize,
    /// The votes that decide.
    pub threshold: usize,
    /// The masternodes. Every member of a quorum is one of them.
    pub masternodes: usize,
    /// The numbers of the quorums that take turns. A quorum has the masternodes from its number on.
    pub quorums: Vec<u64>,
    /// How many of the first masternodes vote twice. They have no node.
    pub byzantine: usize,
    /// Whether nodes die, one at a time.
    pub crashes: bool,
    /// Whether all nodes die at once, now and then.
    pub blackouts: bool,
    /// Whether masternodes are banned, come back and leave.
    pub bans: bool,
    /// Whether some transactions cannot be run on some nodes, or are run differently.
    pub faults: bool,
    /// Whether some transactions kill every node that runs them, for good. A process that dies of
    /// them keeps what it wrote.
    pub kills: bool,
    /// Whether transactions come seldom, and validators wait for them.
    pub idle: bool,
    /// Whether nothing but news of transactions makes idle validators order a block.
    pub patient: bool,
    /// Whether ordering ahead is never turned on.
    pub serial: bool,
    /// Whether nodes vote for orders without a look at their chain lock.
    pub careless: bool,
    /// Whether the dishonest validators make orders that are odd in any field, and Dash Core tells
    /// each node only the key shares of its own quorums, and some late.
    pub odd: bool,
    /// Whether some transactions ask for the seed of their block.
    pub draws: bool,
    /// The room for evidence in a block, in bytes.
    pub evidence_bytes: i64,
    /// How many times slower the last masternode runs blocks.
    pub slowness: i64,
    /// How long the disks take for each signature, in milliseconds and on average.
    pub disk: i64,
    /// How many of the last masternodes have such disks.
    pub slow_disks: usize,
    /// Whether half of the nodes die at once, now and then.
    pub halves: bool,
    /// The power cuts at signatures of orders, and how many of the nodes they hit at once.
    pub cut: Option<(Cut, usize)>,
    /// How many nodes lose their Dash Core at once, now and then, and for how many seconds.
    pub outage: Option<(usize, i64)>,
    /// Whether messages get lost or take long.
    pub bad_network: bool,
    /// Whether ordering ahead is turned off and on again.
    pub returns: bool,
    /// The time between two transactions, in milliseconds, on average.
    pub pace: usize,
    /// The simulated seconds with faults.
    pub seconds: i64,
    /// Whether to print every block when the first node decides it.
    pub trace: bool,
}

/// What came of a run.
#[derive(Debug, Default)]
pub struct Report {
    /// The completed height that every node reached.
    pub height: i64,
    /// How many blocks were ordered ahead.
    pub ordered: usize,
    /// How many blocks were completed in each round.
    pub rounds: BTreeMap<i32, usize>,
    /// How many orders were decided in each round.
    pub order_rounds: BTreeMap<i32, usize>,
    /// How many blocks left out transactions that could be paid.
    pub shortened: usize,
    /// How many orders were decided while the block below ran or was voted on.
    pub overlaps: usize,
    /// The crashes.
    pub crashes: usize,
    /// How many of them were power cuts at a signature of an order.
    pub cuts: usize,
    /// How often some nodes lost their Dash Core.
    pub outages: usize,
    /// How often a node asked again for the signature of its vote.
    pub asks: usize,
    /// How often a node stopped at a block that it runs differently, until it was repaired.
    pub halts: usize,
    /// How often all nodes died at once while one of them was locked on a block.
    pub locked_blackouts: usize,
    /// How often a node took an order from another one to go on.
    pub fetched: usize,
    /// How many blocks carry the seed of the one before.
    pub seeds: usize,
    /// How often a node took a seed from the block that carries it.
    pub late_seeds: usize,
    /// How often a node heard late of the keys of its quorum.
    pub learned: usize,
    /// Whether the network stopped for good before ordering ahead began.
    pub old_stalls: usize,
    /// The restarts that were checked to end in the state from before.
    pub replays: usize,
    /// How often another quorum took over.
    pub handovers: usize,
    /// How often ordering ahead was turned on.
    pub activations: usize,
    /// How many heights were serial after the first order.
    pub serial: usize,
    /// The signatures.
    pub signatures: usize,
    /// The messages of the engine by their kind, and their bytes.
    pub messages: BTreeMap<&'static str, (usize, usize)>,
    /// How often a node told of a single vote on an order, which it does in sets.
    pub single: usize,
    /// How often a node told a peer again of a vote on an order that it had told it of before.
    pub repeated: usize,
    /// The transactions that a completed block holds.
    pub transactions: usize,
    /// How many orders with a forged chain lock a node was shown.
    pub forged: usize,
    /// The time from an order to the next, and from an order to its block, in milliseconds, of
    /// every block that every node saw in time.
    pub intervals: Vec<i64>,
    /// See above.
    pub delays: Vec<i64>,
}

/// One of the two chains that a node works on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Side {
    Blocks,
    Orders,
}
use Side::*;

const SIDES: [Side; 2] = [Blocks, Orders];

enum Event {
    Deliver {
        link: u64,
        side: Side,
        to: usize,
        from: usize,
        message: Box<Sum>,
    },
    Timer(usize, Side, u64, Timeout),
    Asks(usize, Side, u64),
    Silence(usize, Side, u64, Silence),
    Heartbeat(usize, Side, u64, Announcement),
    SkipSigned(usize, Side, u64, Silence, i32),
    RunEnds(usize, u64),
    /// A run hangs for so long that the node ends itself.
    GivesUp(usize, u64),
    Gossip,
    Transaction,
    Activation,
    /// Enough shares of a seed may have come together at a node.
    Seed(usize, u64, i64),
    Restart(usize),
    Trouble,
    Equivocate,
}

struct Entry {
    at: Time,
    number: u64,
    event: Event,
}

impl PartialEq for Entry {
    fn eq(&self, other: &Self) -> bool {
        self.number == other.number
    }
}

impl Eq for Entry {}

impl PartialOrd for Entry {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Entry {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.at, self.number).cmp(&(other.at, other.number))
    }
}

/// A node's part in one chain, while the node lives.
struct Lane {
    node: Node,
    gossip: Gossip,
    timer: u64,
    watch: u64,
    /// The event that asks again for the signature of a vote, and the pause before it.
    asking: Option<(u64, (u32, i64))>,
    /// When what it signed is on the disk. It does nothing before.
    busy_until: Time,
}

fn height_of(member: &Member) -> i64 {
    lock(&member.state).height
}

/// A run in progress.
struct Running {
    /// The number of the event that ends it.
    token: u64,
    run: Run,
    started: Time,
    /// When each of its transactions is done, after the start, up to one that never is.
    done: Vec<i64>,
    /// How long it may take from the start when it is to end with what there is.
    limit: Option<i64>,
    /// The first transaction that ends the process.
    deadly: Option<Vec<u8>>,
    /// When it gets stuck in a transaction. Nothing can end it from then on but the end of the
    /// process.
    stuck_at: Option<Time>,
    /// Whether it is a check that fails, and starts over.
    fails: bool,
}

/// What a node notes before it runs something, to count the deaths.
#[derive(Debug, Clone, Default)]
struct Note {
    height: i64,
    deaths: usize,
    is_running: bool,
    /// The transactions that ended the process.
    killers: Vec<Vec<u8>>,
}

struct Member {
    pro_tx_hash: [u8; 32],
    blocks: Disk,
    /// The disk of the orders, one for each time that ordering ahead was turned on.
    orders: Disk,
    /// The height of the first order on that disk.
    orders_from: i64,
    state: Arc<Mutex<State>>,
    note: Note,
    fate: Fate,
    /// The next power cut at a signature of an order.
    power: Arc<Mutex<Power>>,
    is_dark: Arc<AtomicBool>,
    pool: SharedPool,
    lanes: BTreeMap<Side, Lane>,
    runner: Option<Runner>,
    cut: Arc<Mutex<Option<usize>>>,
    running: Option<Running>,
    /// What to run once the stuck run is gone, which takes the process with it.
    waiting: Option<Run>,
    life: u64,
    /// The height for which the pool announced its transactions last, and in which life of the node.
    announced: Option<(u64, Side, i64)>,
    skew: i64,
    slowness: i64,
    /// The last height whose seed it waits for.
    awaited: i64,
    /// The transactions that came back after their block left them out.
    returned: BTreeSet<Vec<u8>>,
    /// The transactions that ended the process twice, which it does not propose any more.
    quarantine: BTreeSet<Vec<u8>>,
}

/// Votes by round, type and place of the validator.
type ToldVotes = BTreeSet<(i32, i32, usize)>;

/// A running network.
pub struct AheadCluster {
    settings: Settings,
    random: Random,
    world: Arc<Mutex<World>>,
    bls: Arc<dyn SignatureScheme>,
    core: Arc<Core>,
    genesis: Genesis,
    now: Arc<Mutex<Time>>,
    members: Vec<Member>,
    byzantine: Vec<[u8; 32]>,
    signed: Signed,
    /// How many signatures the disks had to take so far.
    stored: usize,
    events: BinaryHeap<Reverse<Entry>>,
    number: u64,
    links: BTreeMap<(Side, usize, usize), u64>,
    arrivals: BTreeMap<(Side, usize, usize, u8), Time>,
    is_calm: bool,
    /// When the nodes that lost their Dash Core get it back.
    dark_until: Option<Time>,
    /// Whether a node starts over only to see where that leads.
    is_comparing: bool,
    is_repaired: Arc<Mutex<bool>>,
    transactions: u64,
    /// The block of each height, and when a node first and last decided it.
    decided: BTreeMap<(Side, i64), (BlockId, Time, usize, Time)>,
    /// The transactions that every node must complete some day.
    promised: BTreeSet<Vec<u8>>,
    /// The votes that a node told a peer of, at the last height it told of.
    told: BTreeMap<(usize, String), (i64, ToldVotes)>,
    report: Report,
}

type Failure = String;

impl AheadCluster {
    /// Sets up a network. Its chain starts without ordering ahead.
    pub fn new(settings: Settings) -> Result<Self, Failure> {
        let mut random = Random::new(settings.seed);
        let mut world = World::new(settings.seed, 100, settings.validators).pretending();
        let first = settings.quorums.first().copied().unwrap_or_default();
        let quorum = world.quorum(first).map_err(|error| error.to_string())?;
        for number in &settings.quorums {
            world.quorum(*number).map_err(|error| error.to_string())?;
        }
        let start = Time(1_700_000_000_000_000_000);
        let params = ConsensusParams {
            evidence_max_bytes: settings.evidence_bytes,
            ..params(settings.threshold, 0, 4)
        };
        let genesis = Genesis {
            chain: Chain {
                chain_id: CHAIN.to_string(),
                initial_height: 1,
            },
            time: start,
            core_height: 1000,
            quorum_type: 100,
            validators: Some(ValidatorSet {
                voting_power_threshold: settings.threshold as u64 * 100,
                ..quorum.set.clone()
            }),
            params,
            app_state: Vec::new(),
        };
        let all: Vec<_> = (0..settings.masternodes as u64)
            .map(|number| world.masternode(number))
            .collect();
        let mut core = Core {
            changes: BTreeMap::new(),
            quorums: settings.quorums.clone(),
            threshold: settings.threshold,
            nodes: all[settings.byzantine..].to_vec(),
            is_secretive: settings.odd,
            evidence_bytes: settings.evidence_bytes,
        };
        if settings.bans {
            // About one masternode is banned or gone at any time.
            let mut at = 1001 + random.below(6) as u32;
            let mut removed = 0;
            while at < 1000 + settings.seconds as u32 * 2 {
                let member = all[random.below(all.len())];
                let changes = core.changes.entry(member).or_default();
                let is_removed = matches!(changes.last(), Some((_, Status::Removed)));
                if !is_removed {
                    changes.push((at, Status::Banned));
                    let end = at + 1 + random.below(12) as u32;
                    // Not so many that a quorum loses its votes.
                    let spare = settings.validators - settings.threshold;
                    let leaves = removed + settings.byzantine < spare && random.below(4) == 0;
                    removed += usize::from(leaves);
                    changes.push((
                        end,
                        match leaves {
                            true => Status::Removed,
                            false => Status::Active,
                        },
                    ));
                    at = end;
                }
                at += 1 + random.below(6) as u32;
            }
        }
        let count = settings.masternodes - settings.byzantine;
        let members = (0..count)
            .map(|index| Member {
                pro_tx_hash: all[settings.byzantine + index],
                blocks: Disk::default(),
                orders: Disk::default(),
                orders_from: 0,
                state: Arc::default(),
                note: Note::default(),
                fate: Fate::default(),
                power: Arc::default(),
                is_dark: Arc::default(),
                pool: SharedPool::default(),
                lanes: BTreeMap::new(),
                runner: None,
                cut: Arc::default(),
                running: None,
                waiting: None,
                life: 0,
                skew: random.below(100) as i64 * MILLISECOND - 50 * MILLISECOND,
                slowness: match index + 1 == count {
                    true => settings.slowness,
                    false => 1,
                },
                awaited: 0,
                returned: BTreeSet::new(),
                quarantine: BTreeSet::new(),
                announced: None,
            })
            .collect();
        let mut cluster = Self {
            byzantine: all[..settings.byzantine].to_vec(),
            random,
            world: Arc::new(Mutex::new(world)),
            bls: Arc::new(Pretend),
            core: Arc::new(core),
            genesis,
            now: Arc::new(Mutex::new(start.plus(SECOND))),
            members,
            signed: Signed::default(),
            stored: 0,
            events: BinaryHeap::new(),
            number: 0,
            links: BTreeMap::new(),
            arrivals: BTreeMap::new(),
            is_calm: false,
            dark_until: None,
            is_comparing: false,
            is_repaired: Arc::default(),
            transactions: 0,
            decided: BTreeMap::new(),
            promised: BTreeSet::new(),
            told: BTreeMap::new(),
            report: Report::default(),
            settings,
        };
        for index in 0..count {
            cluster.start(index)?;
        }
        cluster.connect()?;
        // Bans can happen before the first list is fixed too.
        let start = match cluster.settings.bans {
            true => cluster.random.below(8) as i64 * SECOND,
            false => 0,
        };
        if !cluster.settings.serial {
            cluster.schedule(start, Event::Activation);
        }
        cluster.schedule(20 * MILLISECOND, Event::Gossip);
        cluster.schedule(SECOND, Event::Transaction);
        cluster.schedule(3 * SECOND, Event::Trouble);
        cluster.schedule(100 * MILLISECOND, Event::Equivocate);
        Ok(cluster)
    }

    fn time(&self) -> Time {
        *lock(&self.now)
    }

    fn schedule(&mut self, after: i64, event: Event) -> u64 {
        self.number += 1;
        let entry = Entry {
            at: self.time().plus(after.max(0)),
            number: self.number,
            event,
        };
        self.events.push(Reverse(entry));
        self.number
    }

    /// Runs the network through its faults and then lets it recover. Gives an account, or what
    /// went wrong.
    pub fn run(mut self) -> Result<Report, Failure> {
        let faults_end = self.time().plus(self.settings.seconds * SECOND);
        self.run_until(faults_end)?;
        self.is_calm = true;
        self.light_up();
        *lock(&self.is_repaired) = true;
        for index in 0..self.members.len() {
            self.members[index].fate.set(None);
            lock(&self.members[index].power).next = None;
            if self.members[index].lanes.is_empty() {
                self.start(index)?;
            }
        }
        let goal = match self.settings.patient {
            // Nobody orders a block without need.
            true => self.last_decided(Blocks),
            false => self.last_decided(Blocks) + 4,
        };
        let patience = self.time().plus(900 * SECOND);
        while self.lowest_height() < goal || !self.is_fulfilled() {
            if self.time() > patience {
                if self.is_old() {
                    if self.settings.trace {
                        eprintln!("{}", self.describe_stall(goal));
                    }
                    self.report.old_stalls = 1;
                    return Ok(self.report);
                }
                return Err(self.describe_stall(goal));
            }
            let next = self.time().plus(SECOND);
            self.run_until(next)?;
        }
        self.check_signatures()?;
        self.check_quorums()?;
        self.replay()?;
        self.check_pauses()?;
        self.count_changes()?;
        let cuts = self.members.iter().map(|member| lock(&member.power).cuts);
        self.report.cuts = cuts.sum();
        self.report.height = self.lowest_height();
        for height in 1..=self.report.height {
            let block = self.store(0, Blocks).block(height);
            let block = block.map_err(|error| error.to_string())?;
            let has_seed = block.is_some_and(|(block, _)| block.last_block_seed.is_some());
            self.report.seeds += usize::from(has_seed);
        }
        self.report.signatures = lock(&self.signed).len();
        let state = lock(&self.members[0].state);
        self.report.handovers = state.handovers;
        drop(state);
        Ok(self.report)
    }

    /// Whether every node is still before the consensus version that can order blocks ahead. These
    /// tests are not about the versions before it.
    fn is_old(&self) -> bool {
        let lanes = self.members.iter().map(|member| member.lanes.get(&Blocks));
        lanes.into_iter().all(|lane| {
            lane.is_none_or(|lane| !lane.node.machine().chain().params.fixes_validators())
        })
    }

    fn last_decided(&self, side: Side) -> i64 {
        let heights = self.decided.keys().filter(|(one, _)| *one == side);
        heights.map(|(_, height)| *height).max().unwrap_or(0)
    }

    fn lowest_height(&self) -> i64 {
        let heights = self.members.iter().map(|member| lock(&member.state).height);
        heights.min().unwrap_or(0)
    }

    /// Whether every transaction that can be paid is in a completed block.
    fn is_fulfilled(&self) -> bool {
        self.promised.is_empty()
    }

    fn describe_stall(&self, goal: i64) -> Failure {
        let mut lines = vec![format!(
            "no progress to height {goal} without faults, or {} transactions are lost, at {:.3}",
            self.promised.len(),
            (self.time().millis() % 100_000_000) as f64 / 1000.0
        )];
        for (index, member) in self.members.iter().enumerate() {
            lines.push(format!(
                "node {index} completed {}, note {:?}, runs {:?}",
                height_of(member),
                member.note,
                member.running.as_ref().map(|running| running.run.number)
            ));
            let orders = self.store(index, Orders);
            let state = orders.state(self.bls.as_ref()).ok().flatten();
            lines.push(format!(
                "  orders from {}: {:?}, state at {:?}",
                member.orders_from,
                orders.range().ok().flatten(),
                state.map(|state| state.last_height)
            ));
            for (side, lane) in &member.lanes {
                let machine = lane.node.machine();
                let state = machine.state();
                lines.push(format!(
                    "  {side:?} at {}/{}/{:?}, waits {}, proposal {}, valid {}, locked {}, \
                     commit {}, block {}, parts {:?}",
                    state.height,
                    state.round,
                    state.step,
                    machine.is_waiting(),
                    state.proposal.is_some(),
                    state.valid_round,
                    state.locked_round,
                    state.commit.is_some(),
                    state.proposal_block.is_some(),
                    state
                        .proposal_parts
                        .as_ref()
                        .map(|parts| (parts.count(), parts.header().total))
                ));
                if height_of(member) < goal || index < 4 {
                    lines.extend(lane.gossip.describe_peers());
                }
            }
        }
        lines.push(format!(
            "lost: {:?}",
            self.promised
                .iter()
                .take(5)
                .map(|tx| String::from_utf8_lossy(tx).to_string())
                .collect::<Vec<_>>()
        ));
        lines.join("\n  ")
    }

    fn run_until(&mut self, end: Time) -> Result<(), Failure> {
        while let Some(Reverse(entry)) = self.events.peek() {
            if entry.at > end {
                break;
            }
            let Some(Reverse(entry)) = self.events.pop() else {
                break;
            };
            *lock(&self.now) = entry.at;
            self.happen(entry.event)?;
            self.connect()?;
        }
        *lock(&self.now) = end;
        Ok(())
    }

    fn lane(&mut self, index: usize, side: Side) -> Option<&mut Lane> {
        self.members[index].lanes.get_mut(&side)
    }

    /// Which node has to do something when an event happens, and for which chain.
    fn place_of(event: &Event) -> Option<(usize, Side)> {
        match event {
            Event::Deliver { to, side, .. } => Some((*to, *side)),
            Event::Timer(index, side, ..)
            | Event::Asks(index, side, _)
            | Event::Silence(index, side, ..)
            | Event::Heartbeat(index, side, ..)
            | Event::SkipSigned(index, side, ..) => Some((*index, *side)),
            Event::RunEnds(index, _) => Some((*index, Blocks)),
            _ => None,
        }
    }

    /// How long a node still waits for its disk, with what it signed just now.
    fn wait_for_disk(&mut self, index: usize, side: Side) -> i64 {
        let now = self.time();
        let count = lock(&self.signed).len();
        let new = (count - self.stored) as i64;
        self.stored = count;
        let is_slow = index + self.settings.slow_disks >= self.members.len() && !self.is_calm;
        let time = match is_slow {
            true if new > 0 => {
                let most = 2 * new as usize * self.settings.disk.max(0) as usize;
                self.random.below(most + 1) as i64 * MILLISECOND
            }
            _ => 0,
        };
        let Some(lane) = self.lane(index, side) else {
            return 0;
        };
        lane.busy_until = lane.busy_until.max(now).plus(time);
        lane.busy_until.since(now)
    }

    fn happen(&mut self, event: Event) -> Result<(), Failure> {
        if let Some((index, side)) = Self::place_of(&event) {
            let wait = self.wait_for_disk(index, side);
            if wait > 0 {
                self.schedule(wait, event);
                return Ok(());
            }
        }
        match event {
            Event::Deliver {
                link,
                side,
                to,
                from,
                message,
            } => {
                if self.link(side, from, to) != Some(link) {
                    return Ok(());
                }
                self.deliver(side, from, link, to, *message)
            }
            Event::Timer(index, side, number, timeout) => {
                let lane = self.lane(index, side);
                if lane.is_some_and(|lane| lane.timer == number) {
                    self.feed(index, side, Input::Timeout(timeout))?;
                }
                Ok(())
            }
            Event::Asks(index, side, number) => {
                let Some(lane) = self.lane(index, side) else {
                    return Ok(());
                };
                if lane.asking.take_if(|(own, _)| *own == number).is_none() {
                    return Ok(());
                }
                let result = lane.node.sign_again();
                self.report.asks += 1;
                self.take_result(index, side, result)?;
                self.follow_other(index)
            }
            Event::Silence(index, side, number, silence) => {
                let lane = self.lane(index, side);
                if lane.is_some_and(|lane| lane.watch == number) {
                    self.feed(index, side, Input::ProposerSilent(silence))?;
                }
                Ok(())
            }
            Event::Heartbeat(index, side, number, announcement) => {
                let lane = self.lane(index, side);
                if lane.is_some_and(|lane| lane.watch == number) {
                    self.send_heartbeat(index, side, number, announcement)?;
                }
                Ok(())
            }
            Event::SkipSigned(index, side, life, silence, position) => {
                self.sign_skip(index, side, life, silence, position)
            }
            Event::RunEnds(index, token) => self.end_run(index, token),
            Event::GivesUp(index, token) => {
                let running = self.members[index].running.as_ref();
                match running.is_some_and(|running| running.token == token) {
                    true => self.fall(index, CRASH),
                    false => Ok(()),
                }
            }
            Event::Gossip => {
                self.schedule(20 * MILLISECOND, Event::Gossip);
                self.announce_transactions()?;
                self.gossip()
            }
            Event::Transaction => self.add_transaction(),
            Event::Activation => self.submit(b"ahead".to_vec()),
            Event::Seed(index, life, height) => {
                if self.members[index].life == life {
                    self.collect_seed(index, height)?;
                }
                Ok(())
            }
            Event::Restart(index) => {
                if self.members[index].lanes.is_empty() {
                    self.start(index)?;
                }
                Ok(())
            }
            Event::Trouble => {
                self.schedule(700 * MILLISECOND, Event::Trouble);
                self.make_trouble()
            }
            Event::Equivocate => {
                self.schedule(60 * MILLISECOND, Event::Equivocate);
                self.equivocate()
            }
        }
    }

    /// The parts of a node for one of its chains.
    fn parts(
        &self,
        index: usize,
        side: Side,
        genesis: Genesis,
        app: Box<dyn Application>,
        other: Option<Box<dyn OtherChain>>,
    ) -> Result<Parts, Failure> {
        let member = &self.members[index];
        let disk = match side {
            Blocks => member.blocks.clone(),
            Orders => member.orders.clone(),
        };
        let disks = || Disks {
            disk: disk.clone(),
            fate: member.fate.clone(),
        };
        let clock = {
            let (now, skew) = (self.now.clone(), member.skew);
            move || lock(&now).plus(skew)
        };
        // Whoever has no record never voted on an order: no node here loses one.
        if side == Orders {
            lock(&disk.record).get_or_insert_with(|| {
                let chain = &genesis.chain;
                Record::beginning(&chain.chain_id, member.pro_tx_hash, chain.initial_height)
            });
        }
        let signer = Signer {
            world: self.world.clone(),
            member: member.pro_tx_hash,
            signed: self.signed.clone(),
            record: disk.record.clone(),
            fate: member.fate.clone(),
            power: match side {
                Blocks => Arc::default(),
                Orders => member.power.clone(),
            },
            is_dark: member.is_dark.clone(),
        };
        let mut guard = Guard::open(
            Box::new(disks()) as Box<_>,
            Box::new(signer) as Box<_>,
            &genesis.chain.chain_id,
            member.pro_tx_hash,
            clock(),
        )
        .map_err(|error| error.to_string())?;
        if guard.record().is_none() {
            guard
                .start_new_chain(genesis.chain.initial_height, 0)
                .map_err(|error| error.to_string())?;
        }
        Ok(Parts {
            config: Config {
                create_empty_blocks: true,
                create_empty_blocks_interval: match self.settings.idle {
                    true if self.settings.patient && side == Orders => 1_000_000 * SECOND,
                    true => IDLE_INTERVAL,
                    false => 0,
                },
                proposed_app_version: 7,
                times_repeated_blocks: false,
            },
            genesis,
            app,
            store: Store::new(Arc::new(disks())),
            logs: Box::new(disks()),
            validator: Some(Validator {
                pro_tx_hash: member.pro_tx_hash,
                guard,
            }),
            transactions: Box::new(member.pool.clone()),
            bls: self.bls.clone(),
            clock: Box::new(clock),
            other,
        })
    }

    fn store(&self, index: usize, side: Side) -> Store {
        let member = &self.members[index];
        let disk = match side {
            Blocks => &member.blocks,
            Orders => &member.orders,
        };
        Store::new(Arc::new(Disks {
            disk: disk.clone(),
            fate: member.fate.clone(),
        }))
    }

    /// Gives a node the seed of its last block, once so many are at that block that their shares
    /// make one, or somebody there has it. Whoever is behind them does not get it.
    fn collect_seed(&mut self, index: usize, height: i64) -> Result<(), Failure> {
        let text = |error: std::io::Error| error.to_string();
        let store = self.store(index, Blocks);
        let Some(chain) = self.members[index].lanes.get(&Blocks) else {
            return Ok(());
        };
        let chain = chain.node.machine().chain().clone();
        if chain.last_height != height {
            return Ok(());
        }
        let (mut shares, mut is_known) = (0, false);
        for (other, member) in self.members.iter().enumerate() {
            let lane = member.lanes.get(&Blocks);
            let is_there = lane.is_some_and(|lane| {
                let own = lane.node.machine().chain();
                own.last_height == height && own.is_seed_due
            });
            if !is_there {
                continue;
            }
            let validators = &chain.last_validators;
            shares += usize::from(validators.index_of(&member.pro_tx_hash).is_some());
            is_known |= self
                .store(other, Blocks)
                .block_seed(height)
                .map_err(text)?
                .is_some();
        }
        if shares < self.settings.threshold && !is_known {
            let pause = 50 + self.random.below(200) as i64;
            let life = self.members[index].life;
            self.schedule(pause * MILLISECOND, Event::Seed(index, life, height));
            return Ok(());
        }
        let world = lock(&self.world);
        let quorum = world.quorum_of(&chain.last_validators);
        let quorum = quorum.ok_or("an unknown quorum")?.clone();
        drop(world);
        let item = BlockSeed::sign_item(&chain.chain_id, height, &chain.last_block_id);
        let signature = quorum.sign_together(&item).try_into();
        let signature = signature.map_err(|_| "a signature of another size")?;
        let seed = BlockSeed { height, signature };
        match store.save_block_seed(&seed, 1) {
            Err(error) if error.to_string().contains(CRASH) => self.fall(index, CRASH),
            Err(error) => Err(error.to_string()),
            Ok(()) => self.follow_other(index),
        }
    }

    /// Starts a node from its disks.
    fn start(&mut self, index: usize) -> Result<(), Failure> {
        let member = &mut self.members[index];
        member.life += 1;
        member.running = None;
        member.waiting = None;
        member.awaited = 0;
        if member.note.is_running {
            member.note.is_running = false;
            member.note.deaths += 1;
            if let [.., one, other] = member.note.killers.as_slice() {
                if one == other {
                    member.quarantine.insert(one.clone());
                }
            }
            for transaction in &member.quarantine {
                Transactions::remove(&mut *lock(&member.pool.0), transaction);
            }
        }
        let runner = Runner::new(Box::new(Platform {
            world: self.world.clone(),
            core: self.core.clone(),
            state: member.state.clone(),
            fate: member.fate.clone(),
            node: index,
            is_repaired: self.is_repaired.clone(),
            cut: member.cut.clone(),
            pace: Duration::ZERO,
            ran: None,
            is_held: Arc::default(),
        }));
        member.runner = Some(runner.clone());
        let other = Box::new(OrderedChain(self.store(index, Orders)));
        self.open(index, Blocks, self.genesis.clone(), Box::new(runner), other)
    }

    fn open(
        &mut self,
        index: usize,
        side: Side,
        genesis: Genesis,
        app: Box<dyn Application>,
        other: Box<dyn OtherChain>,
    ) -> Result<(), Failure> {
        let opened = self
            .parts(index, side, genesis, app, Some(other))
            .map_err(NodeError::from_text)
            .and_then(Node::open);
        let (node, outputs) = match opened {
            Ok(opened) => opened,
            Err(error) => return self.fall(index, &error.to_string()),
        };
        let seed = self.random.draw();
        self.number += 2;
        let gossip = Gossip::new(
            GossipSettings {
                interval: 20,
                repeat_interval: 400,
                vote_interval: 50,
            },
            Some(self.members[index].pro_tx_hash),
            node.store().clone(),
            seed,
        );
        let lane = Lane {
            node,
            gossip,
            timer: self.number,
            watch: self.number,
            asking: None,
            busy_until: self.time(),
        };
        self.members[index].lanes.insert(side, lane);
        self.links
            .retain(|(on, one, other), _| *on != side || (*one != index && *other != index));
        self.take_result(index, side, Ok(outputs))?;
        self.follow_other(index)
    }

    /// Starts or ends the chain of orders, and tells each chain what the other one reached.
    fn follow_other(&mut self, index: usize) -> Result<(), Failure> {
        loop {
            let member = &self.members[index];
            let Some(blocks) = member.lanes.get(&Blocks) else {
                return Ok(());
            };
            let chain = blocks.node.machine().chain().clone();
            let store = blocks.node.store();
            let seed = store.block_seed(chain.last_height);
            let lacks_seed = chain.is_seed_due && seed.is_ok_and(|seed| seed.is_none());
            if lacks_seed && member.awaited != chain.last_height {
                let (life, height) = (member.life, chain.last_height);
                self.members[index].awaited = height;
                let pause = 20 + self.random.below(600) as i64;
                self.schedule(pause * MILLISECOND, Event::Seed(index, life, height));
                continue;
            }
            let Some(orders) = member.lanes.get(&Orders) else {
                if !chain.params.orders_ahead() {
                    if let Some(input) = self.ready(index, Blocks, 0, false)? {
                        self.feed_one(index, Blocks, input)?;
                        continue;
                    }
                    return Ok(());
                }
                if !self.start_orders(index, &chain)? {
                    return Ok(());
                }
                continue;
            };
            if !chain.params.orders_ahead() {
                self.members[index].lanes.remove(&Orders);
                self.links.retain(|(side, one, other), _| {
                    *side != Orders || (*one != index && *other != index)
                });
                return Ok(());
            }
            let ordered = orders.node.machine().chain().last_height;
            let is_careful = member.note.deaths >= 2 && member.note.height == chain.next_height();
            if let Some(input) = self.ready(index, Blocks, ordered, is_careful)? {
                self.feed_one(index, Blocks, input)?;
                continue;
            }
            let Some(orders) = self.members[index].lanes.get(&Orders) else {
                return Ok(());
            };
            let ordering = orders.node.machine().chain();
            let lacks_keys = !ordering.validators.has_public_keys;
            if lacks_keys && learn_keys(&mut ChainState::clone(ordering), &chain) {
                self.members[index].lanes.remove(&Orders);
                self.report.learned += 1;
                continue;
            }
            if ordering.params.orders_ahead() {
                if let Some(input) = self.ready(index, Orders, chain.last_height, false)? {
                    self.feed_one(index, Orders, input)?;
                    continue;
                }
            }
            return Ok(());
        }
    }

    /// What a node may go on with.
    fn ready(
        &mut self,
        index: usize,
        side: Side,
        reached: i64,
        is_careful: bool,
    ) -> Result<Option<Input>, Failure> {
        let Some(lane) = self.members[index].lanes.get(&side) else {
            return Ok(None);
        };
        let (store, last) = (lane.node.store(), lane.node.machine().chain().last_height);
        let lacks_seed = |store: &Store| matches!(store.block_seed(last), Ok(None));
        let lacked = lane.node.machine().chain().is_seed_due && lacks_seed(store);
        let input = match ready_input(&lane.node, reached, is_careful) {
            Err(error) if error.to_string().contains(CRASH) => {
                self.fall(index, CRASH)?;
                return Ok(None);
            }
            input => input.map_err(|error| error.to_string())?,
        };
        self.report.late_seeds += usize::from(lacked && input.is_some());
        Ok(input)
    }

    /// Starts to order blocks. Says whether that worked: a node that lacks the order of the last
    /// completed block takes it from another one, when there is one that has it.
    fn start_orders(&mut self, index: usize, chain: &ChainState) -> Result<bool, Failure> {
        let first_order = chain.params.ordered_from;
        let member = &mut self.members[index];
        // What is there of these orders may hold the block that this validator is locked on, though
        // none is decided. The record goes on, as heights only rise.
        if member.orders_from != first_order {
            member.orders = Disk {
                record: member.orders.record.clone(),
                ..Disk::default()
            };
            member.orders_from = first_order;
        }
        let (blocks, orders) = (self.store(index, Blocks), self.store(index, Orders));
        let genesis = loop {
            let start = order_start(chain, &blocks, &orders, self.bls.as_ref());
            let start = match start.map_err(|error| error.to_string()) {
                Err(error) if error.contains(CRASH) => {
                    return self.fall(index, CRASH).map(|()| false);
                }
                start => start?,
            };
            match start {
                OrderStart::Go(genesis) => break *genesis,
                OrderStart::Wait => return Ok(false),
                OrderStart::Fetch(height) => {
                    let Some((parts, commit)) = self.order_of_others(index, height)? else {
                        return Ok(false);
                    };
                    let bytes = parts.bytes().ok_or("a part is gone")?;
                    let commit = commit.to_proto().encode_to_vec();
                    let order = (bytes.as_slice(), commit.as_slice(), None);
                    let adopted = adopt_order(chain, &blocks, &orders, self.bls.as_ref(), order);
                    match adopted {
                        Ok(()) => self.report.fetched += 1,
                        Err(error) if error.to_string().contains(CRASH) => {
                            return self.fall(index, CRASH).map(|()| false);
                        }
                        Err(error) => {
                            return Err(format!("node {index}, height {height}: {error}"))
                        }
                    }
                }
            }
        };
        let completed = CompletedChain {
            store: blocks,
            first_order,
            bls: self.bls.clone(),
        };
        let rules = Arc::new(self.rules(index));
        let orderer = Orderer::new(completed.clone(), orders.clone(), rules);
        // The other chain's files are of a later life than this one's.
        if let Some(lane) = self.members[index].lanes.get_mut(&Blocks) {
            lane.node.link(Box::new(OrderedChain(orders)));
        }
        self.open(
            index,
            Orders,
            genesis,
            Box::new(orderer),
            Box::new(completed),
        )?;
        // Whoever proposed before may have been told of transactions.
        if self.settings.idle && !self.is_comparing {
            self.feed(index, Orders, Input::TransactionsAvailable)?;
        }
        Ok(true)
    }

    fn rules(&self, node: usize) -> Rules {
        Rules {
            node,
            is_careless: self.settings.careless,
        }
    }

    /// The order of a height with its commit, from another node that is up.
    fn order_of_others(
        &mut self,
        index: usize,
        height: i64,
    ) -> Result<Option<(Arc<PartSet>, Commit)>, Failure> {
        let text = |error: std::io::Error| error.to_string();
        let start = self.random.below(self.members.len());
        let others = (0..self.members.len()).map(|offset| (start + offset) % self.members.len());
        for other in others.filter(|other| *other != index) {
            if !self.members[other].lanes.contains_key(&Orders) {
                continue;
            }
            let store = self.store(other, Orders);
            let block = store.block(height).map_err(text)?;
            let commit = store.seen_commit(height).map_err(text)?;
            if let Some(((_, parts), commit)) = block.zip(commit) {
                return Ok(Some((parts, commit)));
            }
        }
        Ok(None)
    }

    /// Lets a node die, if that is what the error is about.
    fn fall(&mut self, index: usize, error: &str) -> Result<(), Failure> {
        // With a vote of a Byzantine member, a block can be decided that this node runs differently.
        // As in the serial protocol, it stops there until it is repaired and starts over.
        let is_wrong = self.settings.faults
            && self.settings.byzantine > 0
            && error.contains("wrong application hash");
        // The repair reaches a node in the middle of a block that it ran wrongly before. No program
        // changes while it runs, so what ends here is the old one.
        let is_replaced = self.settings.faults
            && *lock(&self.is_repaired)
            && error.contains("differently than before");
        let is_wrong = is_wrong || is_replaced;
        if !error.contains(CRASH) && !is_wrong {
            let lanes = self.members[index].lanes.iter().map(|(side, lane)| {
                let state = render_state(lane.node.machine()).join("\n    ");
                format!("{side:?}\n    {state}")
            });
            let state = lanes.collect::<Vec<_>>().join("\n  ");
            return Err(format!("node {index} stopped: {error}\n  {state}"));
        }
        let member = &mut self.members[index];
        match self.settings.cut {
            Some(_) => {
                member.blocks.lose_all();
                member.orders.lose_all();
            }
            None => {
                member.blocks.crash(&mut self.random);
                member.orders.crash(&mut self.random);
            }
        }
        self.die(index, is_wrong);
        if self.settings.trace && is_wrong {
            eprintln!("node {index} halts: {error}");
        }
        Ok(())
    }

    /// Ends the process of a node. What it wrote stays, unless the disk forgot it before.
    fn die(&mut self, index: usize, is_wrong: bool) {
        self.report.crashes += 1;
        let member = &mut self.members[index];
        member.lanes.clear();
        member.runner = None;
        member.running = None;
        member.fate.set(None);
        self.links
            .retain(|(_, one, other), _| *one != index && *other != index);
        let pause = match self.is_calm {
            true => i64::from(is_wrong || self.settings.kills) * SECOND,
            false => self.random.below(4000) as i64 * MILLISECOND,
        };
        self.report.halts += usize::from(is_wrong);
        if !is_wrong || self.is_calm {
            self.schedule(pause, Event::Restart(index));
        }
    }

    fn feed(&mut self, index: usize, side: Side, input: Input) -> Result<(), Failure> {
        self.feed_one(index, side, input)?;
        self.follow_other(index)
    }

    fn feed_one(&mut self, index: usize, side: Side, input: Input) -> Result<(), Failure> {
        let Some(lane) = self.lane(index, side) else {
            return Ok(());
        };
        let result = lane.node.handle(input);
        self.take_result(index, side, result)
    }

    /// Follows what came of an input, and of the node's own messages after it.
    fn take_result(
        &mut self,
        index: usize,
        side: Side,
        mut result: Result<Vec<Output>, NodeError>,
    ) -> Result<(), Failure> {
        loop {
            match result {
                Ok(outputs) => self.follow(index, side, outputs)?,
                Err(NodeError(halt)) => return self.fall(index, &halt.to_string()),
            }
            self.check_decision(index, side)?;
            match self.lane(index, side) {
                Some(lane) if lane.node.has_own() => result = lane.node.go_on(),
                _ => break,
            }
        }
        self.plan_to_ask(index, side);
        Ok(())
    }

    /// Has a node ask again in time for a signature that it did not get.
    fn plan_to_ask(&mut self, index: usize, side: Side) {
        self.number += 1;
        let number = self.number;
        let Some(lane) = self.lane(index, side) else {
            return;
        };
        let pause = lane.node.pause();
        if lane.asking.map(|(_, pause)| pause) == pause {
            return;
        }
        lane.asking = pause.map(|pause| (number, pause));
        if let Some((_, pause)) = pause {
            self.schedule(pause, Event::Asks(index, side, number));
        }
    }

    /// Every node must decide a height on the same block.
    fn check_decision(&mut self, index: usize, side: Side) -> Result<(), Failure> {
        let now = self.time();
        let Some(lane) = self.members[index].lanes.get(&side) else {
            return Ok(());
        };
        let chain = lane.node.machine().chain().clone();
        if chain.last_height == 0 {
            return Ok(());
        }
        let (height, block_id) = (chain.last_height, chain.last_block_id.clone());
        let known = self.decided.get_mut(&(side, height));
        if let Some((known, _, count, last)) = known {
            if *known != block_id {
                return Err(format!(
                    "node {index} decided {side:?} {height} on {block_id:?}, another node on {known:?}"
                ));
            }
            // Its own copy of what follows is taken once.
            *count += 1;
            *last = now;
        } else {
            if self.settings.trace {
                let count = self
                    .store(index, side)
                    .block(height)
                    .ok()
                    .flatten()
                    .map(|(block, _)| block.transactions.len());
                eprintln!(
                    "{:.3} {side:?} {height} by node {index}, {count:?} transactions, round {:?}",
                    (now.millis() % 100_000_000) as f64 / 1000.0,
                    chain.previous.as_ref().map(|previous| previous.round)
                );
            }
            let entry = (block_id, now, 1, now);
            self.decided.insert((side, height), entry);
            if side == Orders {
                self.report.ordered += 1;
                let round = chain.previous.as_ref().map_or(0, |previous| previous.round);
                *self.report.order_rounds.entry(round).or_default() += 1;
                let completed = self.last_decided(Blocks);
                self.report.overlaps += usize::from(completed + 1 < height);
                let before = self.decided.get(&(Orders, height - 1));
                if let Some((_, before, _, _)) = before {
                    let interval = now.since(*before) / MILLISECOND;
                    self.report.intervals.push(interval);
                }
            } else {
                self.note_block(index, height, now)?;
            }
        }
        if side == Blocks {
            self.take_back(index, height)?;
        }
        Ok(())
    }

    /// Keeps account of a block when the first node completes it.
    fn note_block(&mut self, index: usize, height: i64, now: Time) -> Result<(), Failure> {
        let store = self.store(index, Blocks);
        let text = |error: std::io::Error| error.to_string();
        let block = store.block(height).map_err(text)?;
        let (block, _) = block.ok_or("a decided block is gone")?;
        let commit = store.seen_commit(height).map_err(text)?;
        let round = commit.map_or(0, |commit| commit.round);
        if let Some((order, _)) = self.store(index, Orders).block(height).map_err(text)? {
            let mut ordered = order.transactions.iter();
            let is_in_order = block
                .transactions
                .iter()
                .all(|tx| ordered.any(|other| other == tx));
            let is_same_header = block.header.time == order.header.time
                && block.header.proposer_pro_tx_hash == order.header.proposer_pro_tx_hash;
            if !is_in_order || !is_same_header {
                return Err(format!("block {height} does not follow from its order"));
            }
        }
        for transaction in &block.transactions {
            self.promised.remove(transaction);
            self.report.transactions += 1;
        }
        if let Some((_, ordered, _, _)) = self.decided.get(&(Orders, height)) {
            self.report.delays.push(now.since(*ordered) / MILLISECOND);
            *self.report.rounds.entry(round).or_default() += 1;
        }
        Ok(())
    }

    /// Gives the transactions back that a node's order had and its block has not.
    fn take_back(&mut self, index: usize, height: i64) -> Result<(), Failure> {
        let text = |error: std::io::Error| error.to_string();
        let order = self.store(index, Orders).block(height).map_err(text)?;
        let block = self.store(index, Blocks).block(height).map_err(text)?;
        let (Some((order, _)), Some((block, _))) = (order, block) else {
            return Ok(());
        };
        let member = &mut self.members[index];
        let left_out = order
            .transactions
            .iter()
            .filter(|tx| !block.transactions.contains(tx) && !tx.starts_with(b"unpaid"));
        let mut is_short = false;
        for transaction in left_out {
            is_short = true;
            // What kills or breaks nodes is not tried for ever.
            let is_plain = transaction.starts_with(b"plain") || transaction.starts_with(b"slow");
            if member.quarantine.contains(transaction) {
                continue;
            }
            if is_plain || member.returned.insert(transaction.clone()) {
                lock(&member.pool.0).add(transaction.clone());
            }
        }
        let is_first = matches!(self.decided.get(&(Blocks, height)), Some((_, _, 1, _)));
        self.report.shortened += usize::from(is_short && is_first);
        Ok(())
    }

    /// Two votes of a validator in one round of one chain must not differ, nor two proposals.
    fn check_signatures(&self) -> Result<(), Failure> {
        let mut messages = BTreeMap::new();
        let mut differ = BTreeMap::new();
        for given in lock(&self.signed).iter() {
            let Some(step) = given.step else { continue };
            let first = messages
                .entry((given.member, given.request, step))
                .or_insert(given.message);
            if *first != given.message {
                differ.insert(given.request, step);
            }
        }
        // Withdrawals share a request over all rounds, and heartbeats differ on purpose.
        match self.vote_among(&differ) {
            Some(step) => Err(format!("a validator signed twice at {step:?}")),
            None => Ok(()),
        }
    }

    /// The first of these requests that is one for a vote or a proposal.
    fn vote_among<T: Copy>(&self, requests: &BTreeMap<[u8; 32], T>) -> Option<T> {
        if requests.is_empty() {
            return None;
        }
        let last = self.last_decided(Orders).max(self.last_decided(Blocks)) + 3;
        for chain in [CHAIN.to_string(), order_chain_id(CHAIN)] {
            for height in 1..=last {
                for round in 0..ROUNDS_LOOKED_AT {
                    let commit = Commit {
                        height,
                        round,
                        ..Commit::empty()
                    };
                    let proposal = Proposal {
                        height,
                        round,
                        pol_round: -1,
                        block_id: BlockId::default(),
                        timestamp: Time::default(),
                        signature: Vec::new(),
                        core_chain_locked_height: 0,
                        core_chain_lock_update: None,
                        witnesses: None,
                    };
                    let items = [commit.sign_item(&chain), proposal.sign_item(&chain)];
                    let found = items.iter().find_map(|item| requests.get(&item.request_id));
                    if found.is_some() {
                        return found.copied();
                    }
                }
            }
        }
        None
    }

    /// The same quorum orders and completes a height, by the same list.
    fn check_quorums(&self) -> Result<(), Failure> {
        for index in 0..self.members.len() {
            let (blocks, orders) = (self.store(index, Blocks), self.store(index, Orders));
            let (last, announced) = {
                let state = lock(&self.members[index].state);
                (state.height, state.lists.clone())
            };
            for height in 1..=last {
                let lists = [&orders, &blocks]
                    .map(|store| store.validators(self.bls.as_ref(), height).ok().flatten());
                // The completed chain can know keys that the orders of the first heights did not.
                let lists = lists.map(|list| list.map(without_keys));
                if let [Some(orderers), Some(completers)] = &lists {
                    if orderers != completers {
                        return Err(format!("node {index} has two quorums at {height}"));
                    }
                }
                if let (Some(announced), Some(list)) = (announced.get(&height), &lists[1]) {
                    let voters = list.validators.iter().map(|member| member.pro_tx_hash);
                    let voters: Vec<_> = voters.collect();
                    let proposers = list.proposers().into_iter().map(|index| voters[index]);
                    if *announced != (voters.clone(), proposers.collect()) {
                        return Err(format!(
                            "node {index} has another list at {height} than was announced"
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    fn replay(&self) -> Result<(), Failure> {
        // The last masternode is not in every quorum, and lacks the keys of some.
        let others = self.settings.odd.then(|| self.members.len() - 1);
        for node in [0].into_iter().chain(others) {
            let result = self.replay_as(node);
            result.map_err(|error| format!("as node {node}: {error}"))?;
        }
        Ok(())
    }

    fn replay_as(&self, node: usize) -> Result<(), Failure> {
        let app = || Platform {
            world: self.world.clone(),
            core: self.core.clone(),
            state: Arc::default(),
            fate: Fate::default(),
            node,
            is_repaired: Arc::new(Mutex::new(true)),
            cut: Arc::default(),
            pace: Duration::ZERO,
            ran: None,
            is_held: Arc::default(),
        };
        let last = lock(&self.members[0].state).height;
        let blocks = self.store(0, Blocks);
        replay(&blocks, &self.genesis, self.bls.as_ref(), app(), last)?;

        // The same by the code that syncs blocks.
        let empty = Store::new(Arc::new(Disks {
            disk: Disk::default(),
            fate: Fate::default(),
        }));
        let mut follower = Follower::open(Box::new(app()), empty, self.bls.clone(), &self.genesis)
            .map_err(|error| error.to_string())?;
        for height in 1..=last {
            let text = |error: std::io::Error| error.to_string();
            let (_, parts) = blocks
                .block(height)
                .map_err(text)?
                .ok_or("a block is gone")?;
            let commit = blocks.seen_commit(height).map_err(text)?;
            let commit = commit.ok_or("a commit is gone")?.to_proto().encode_to_vec();
            follower
                .apply(&parts.bytes().ok_or("a part is gone")?, &commit, None)
                .map_err(|error| format!("a new node cannot sync height {height}: {error}"))?;
        }
        Ok(())
    }

    /// Whether validators that have no transactions wait for the next order.
    fn check_pauses(&self) -> Result<(), Failure> {
        if !self.settings.idle || self.settings.patient {
            return Ok(());
        }
        let store = self.store(0, Orders);
        let text = |error: std::io::Error| error.to_string();
        let Some((first, last)) = store.range().map_err(text)? else {
            return Ok(());
        };
        let mut hasty = 0;
        for height in first + 1..=last {
            let (Some((order, _)), Some(before)) = (
                store.block(height).map_err(text)?,
                store.meta(height - 1).map_err(text)?,
            ) else {
                continue;
            };
            let before = before.header.and_then(|header| header.time);
            let pause = order.time().since(Time::from(before.unwrap_or_default()));
            let is_empty = order.transactions.is_empty();
            hasty += u64::from(is_empty && pause < IDLE_INTERVAL - SECOND);
        }
        // A transaction that an earlier order has already can lead to an empty one.
        match hasty <= 2 * self.transactions + 4 {
            true => Ok(()),
            false => Err(format!(
                "{hasty} empty orders came early, with {} transactions",
                self.transactions
            )),
        }
    }

    /// Counts how often ordering ahead was turned on, and the serial blocks after that.
    fn count_changes(&mut self) -> Result<(), Failure> {
        let store = self.store(0, Blocks);
        let mut before = false;
        for height in 1..=lock(&self.members[0].state).height {
            let params = store.params(height).map_err(|error| error.to_string())?;
            let is_ahead = params.is_some_and(|params| params.orders_ahead());
            self.report.activations += usize::from(is_ahead && !before);
            self.report.serial += usize::from(!is_ahead && self.report.activations > 0);
            before = is_ahead;
            if is_ahead != self.decided.contains_key(&(Orders, height)) {
                return Err(format!("height {height} is ordered and serial, or neither"));
            }
        }
        Ok(())
    }

    fn follow(&mut self, index: usize, side: Side, outputs: Vec<Output>) -> Result<(), Failure> {
        let now = self.time();
        let mut sent = Sent::default();
        let member = &mut self.members[index];
        let skew = member.skew;
        if let Some(lane) = member.lanes.get_mut(&side) {
            lane.gossip
                .follow(Arc::new(View::of(lane.node.machine())), now.millis());
            for output in &outputs {
                lane.gossip.announce(output, now.plus(skew), &mut sent);
            }
        }
        self.dispatch(index, side, sent);
        for output in outputs {
            self.number += 1;
            let number = self.number;
            let life = self.members[index].life;
            let Some(lane) = self.lane(index, side) else {
                return Ok(());
            };
            match output {
                Output::Schedule(timeout) => {
                    lane.timer = number;
                    let event = Event::Timer(index, side, number, timeout);
                    self.schedule(timeout.duration, event);
                }
                Output::WatchProposer { silence, duration } => {
                    lane.watch = number;
                    let event = Event::Silence(index, side, number, silence);
                    self.schedule(duration, event);
                }
                Output::Announce(announcement) => {
                    lane.watch = number;
                    let event = Event::Heartbeat(index, side, number, announcement);
                    self.schedule(0, event);
                }
                Output::StopLiveness => lane.watch = number,
                Output::SignRoundSkip {
                    silence, index: at, ..
                } => {
                    let event = Event::SkipSigned(index, side, life, silence, at);
                    self.schedule(10 * MILLISECOND, event);
                }
                Output::Run(run) => self.begin_run(index, run),
                Output::HurryRun { number, within } => self.hurry_run(index, number, within),
                Output::StopRun => {
                    let member = &mut self.members[index];
                    let running = member.running.as_ref();
                    member.waiting = None;
                    if running.is_none_or(|one| one.stuck_at.is_none_or(|at| at > now)) {
                        member.running = None;
                        member.note.is_running = false;
                    }
                }
                Output::PeerError(peer) if self.byzantine.is_empty() => {
                    return Err(format!("node {index} blames {peer:?}"))
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn begin_run(&mut self, index: usize, run: Run) {
        let now = self.time();
        let is_repaired = *lock(&self.is_repaired);
        let member = &mut self.members[index];
        let stuck_at = member.running.as_ref().and_then(|running| running.stuck_at);
        if stuck_at.is_some_and(|at| at <= now) {
            member.waiting = Some(run);
            return;
        }
        let empty = BTreeSet::new();
        let (transactions, without) = match &run.task {
            Task::Build { order, without } => (&order.txs, without),
            Task::Check(request) => (&request.txs, &empty),
        };
        let mut at = run.pause + BLOCK_COST * member.slowness;
        let mut done = Vec::new();
        let (mut deadly, mut fails, mut hangs) = (None, false, false);
        for (place, transaction) in transactions.iter().enumerate() {
            if !without.contains(&place) {
                let fault = fault_of(transaction, index).filter(|_| !is_repaired);
                let is_check = matches!(run.task, Task::Check(_));
                // A build says what failed. A check has nobody to tell: it tries again, or the
                // application refuses the block.
                if let Some(is_failure) = fault {
                    fails = is_failure && is_check && !refuses(index);
                    hangs = !is_failure;
                    at += match is_check {
                        true => RETRY,
                        false => 0,
                    };
                    break;
                }
                if transaction.starts_with(b"kill") && deadly.is_none() {
                    deadly = Some(transaction.clone());
                }
                at += match transaction.starts_with(b"slow") {
                    true => SLOW_COST,
                    false => TRANSACTION_COST,
                } * member.slowness;
            }
            done.push(at);
        }
        let is_empty = transactions.len() == without.len();
        if member.note.height != run.height {
            member.note = Note {
                height: run.height,
                ..Note::default()
            };
        }
        member.note.is_running = !is_empty;
        self.number += 1;
        let token = self.number;
        self.members[index].running = Some(Running {
            token,
            run,
            started: now,
            done,
            limit: None,
            deadly,
            stuck_at: hangs.then(|| now.plus(at)),
            fails,
        });
        match hangs {
            true => self.schedule(at + 60 * SECOND, Event::GivesUp(index, token)),
            false => self.schedule(at, Event::RunEnds(index, token)),
        };
    }

    fn hurry_run(&mut self, index: usize, number: u64, within: i64) {
        let now = self.time();
        let Some(running) = &mut self.members[index].running else {
            return;
        };
        if running.run.number != number {
            return;
        }
        // Nothing ends a run that hangs already.
        if running.stuck_at.is_some_and(|at| at <= now) {
            return;
        }
        let elapsed = now.since(running.started);
        running.limit = Some(within);
        // What ran for longer starts over with fewer transactions.
        let wait = match elapsed <= within {
            true => within - elapsed,
            false => within,
        };
        let token = running.token;
        self.schedule(wait, Event::RunEnds(index, token));
    }

    fn end_run(&mut self, index: usize, token: u64) -> Result<(), Failure> {
        let now = self.time();
        let member = &mut self.members[index];
        let Some(running) = member.running.take_if(|running| running.token == token) else {
            return Ok(());
        };
        // The faults can end while this runs. Then the block runs whole, with all that is in it.
        let is_repaired = *lock(&self.is_repaired);
        let deadly = running.deadly.clone();
        let deadly = deadly.or_else(|| deadly_in(&running.run.task).filter(|_| is_repaired));
        if let Some(transaction) = deadly {
            member.note.killers.push(transaction);
            self.die(index, false);
            return Ok(());
        }
        if running.fails {
            self.begin_run(index, running.run);
            return Ok(());
        }
        let elapsed = now.since(running.started);
        let elapsed = running.limit.unwrap_or(elapsed).min(elapsed);
        let is_over = running.limit.is_some();
        let count = running.done.iter().filter(|at| **at <= elapsed).count();
        let total = match &running.run.task {
            Task::Build { order, .. } => order.txs.len(),
            Task::Check(request) => request.txs.len(),
        };
        *lock(&member.cut) = (is_over && count < total).then_some(count);
        member.note.is_running = false;
        let Some(runner) = member.runner.clone() else {
            return Ok(());
        };
        let result: RunResult = match runner.run(&running.run.task, &Control::default()) {
            Ok(Some(result)) => result,
            Ok(None) => return Ok(()),
            Err(error) => return self.fall(index, &error),
        };
        let input = Input::Ran {
            height: running.run.height,
            number: running.run.number,
            result,
        };
        self.feed(index, Blocks, input)
    }

    fn link(&self, side: Side, one: usize, other: usize) -> Option<u64> {
        let key = (side, one.min(other), one.max(other));
        self.links.get(&key).copied()
    }

    /// Makes connections, so that all nodes that work on a chain have one to each other.
    fn connect(&mut self) -> Result<(), Failure> {
        for side in SIDES {
            for one in 0..self.members.len() {
                for other in one + 1..self.members.len() {
                    let is_up = |index: usize| self.members[index].lanes.contains_key(&side);
                    let key = (side, one, other);
                    let can_talk = is_up(one) && is_up(other);
                    if can_talk == self.links.contains_key(&key) {
                        continue;
                    }
                    self.number += 1;
                    let number = self.number;
                    match can_talk {
                        true => self.links.insert(key, number),
                        false => self.links.remove(&key),
                    };
                    let now = self.time().millis();
                    for (index, peer_index) in [(one, other), (other, one)] {
                        let pro_tx_hash = self.members[peer_index].pro_tx_hash.to_vec();
                        let id = peer(peer_index, 0).id;
                        let Some(lane) = self.lane(index, side) else {
                            continue;
                        };
                        // It may only have started over.
                        lane.gossip.peer_down(&id);
                        let input = match can_talk {
                            true => {
                                lane.gossip.peer_up(id.clone(), pro_tx_hash, now);
                                Input::PeerConnected(id)
                            }
                            false => Input::PeerDisconnected(id),
                        };
                        self.feed(index, side, input)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn deliver(
        &mut self,
        side: Side,
        from: usize,
        link: u64,
        to: usize,
        message: Sum,
    ) -> Result<(), Failure> {
        let time = self.time();
        let from = peer(from, link);
        let mut sent = Sent::default();
        let member = &mut self.members[to];
        let received = time.plus(member.skew).canonical();
        let Some(lane) = member.lanes.get_mut(&side) else {
            return Ok(());
        };
        let input = lane
            .gossip
            .receive(&from, message, received, time.millis(), &mut sent)
            .map_err(|fault| format!("node {to} finds fault with {from:?}: {fault}"))?;
        self.dispatch(to, side, sent);
        match input {
            Some(input) => self.feed(to, side, input),
            None => Ok(()),
        }
    }

    fn note_told(&mut self, from: usize, peer: &str, set: &HasVotes) {
        let told = self.told.entry((from, peer.to_string())).or_default();
        if told.0 != set.height {
            *told = (set.height, BTreeSet::new());
        }
        let votes = set
            .votes
            .as_ref()
            .and_then(|bits| BitArray::from_proto(bits).ok());
        for index in votes.iter().flat_map(|votes| votes.ones()) {
            self.report.repeated += usize::from(!told.1.insert((set.round, set.r#type, index)));
        }
    }

    /// Puts messages on their way.
    fn dispatch(&mut self, from: usize, side: Side, sent: Sent) {
        let for_disk = self.wait_for_disk(from, side);
        for (peer, _, message) in &sent.0 {
            if let (Orders, Sum::HasVotes(set)) = (side, message) {
                self.note_told(from, peer, set);
            }
            self.report.single += usize::from(side == Orders && matches!(message, Sum::HasVote(_)));
            let (count, bytes) = self.report.messages.entry(kind_of(message)).or_default();
            *count += 1;
            let message = platform_consensus::proto::consensus::Message {
                sum: Some(message.clone()),
            };
            *bytes += message.encoded_len();
        }
        for (peer, channel, message) in sent.0 {
            let Some(to) = index_of(&peer) else { continue };
            let Some(link) = self.link(side, from, to) else {
                continue;
            };
            let is_bad = self.settings.bad_network && !self.is_calm;
            if channel == STATE_CHANNEL && is_bad && self.random.below(12) == 0 {
                continue;
            }
            let latency = match is_bad && self.random.below(12) == 0 {
                true => self.random.below(2000),
                false => 15 + self.random.below(50),
            };
            let now = self.time();
            let last = self
                .arrivals
                .entry((side, from, to, channel))
                .or_insert(now);
            *last = (*last).max(now.plus(latency as i64 * MILLISECOND));
            let wait = last.since(now) + for_disk;
            let message = Box::new(message);
            self.schedule(
                wait,
                Event::Deliver {
                    link,
                    side,
                    to,
                    from,
                    message,
                },
            );
        }
    }

    /// Lets each node send the others what they lack.
    fn gossip(&mut self) -> Result<(), Failure> {
        let blackouts = self.settings.blackouts && !self.is_calm;
        if blackouts && self.random.below(40) == 0 && self.is_locked() {
            self.report.locked_blackouts += 1;
            return self.black_out();
        }
        let time = self.time();
        for index in 0..self.members.len() {
            for side in SIDES {
                let member = &mut self.members[index];
                let skew = member.skew;
                let mut sent = Sent::default();
                if let Some(lane) = member.lanes.get_mut(&side) {
                    lane.gossip
                        .tick(time.plus(skew), time.millis(), &mut sent)
                        .map_err(|error| error.to_string())?;
                }
                self.dispatch(index, side, sent);
            }
        }
        Ok(())
    }

    /// Gives a transaction to every node, and tells whoever proposes the next block there.
    fn submit(&mut self, transaction: Vec<u8>) -> Result<(), Failure> {
        for index in 0..self.members.len() {
            let member = &self.members[index];
            if member.quarantine.contains(&transaction) {
                continue;
            }
            lock(&member.pool.0).add(transaction.clone());
        }
        Ok(())
    }

    /// Tells whoever proposes the next block that transactions wait, once for each height, as the
    /// mempool does.
    fn announce_transactions(&mut self) -> Result<(), Failure> {
        if !self.settings.idle {
            return Ok(());
        }
        for index in 0..self.members.len() {
            let member = &mut self.members[index];
            let side = match member.lanes.contains_key(&Orders) {
                true => Orders,
                false => Blocks,
            };
            let Some(lane) = member.lanes.get(&side) else {
                continue;
            };
            let place = (member.life, side, lane.node.machine().state().height);
            let is_empty = lock(&member.pool.0).is_empty();
            if !is_empty && member.announced != Some(place) {
                member.announced = Some(place);
                self.feed(index, side, Input::TransactionsAvailable)?;
            }
        }
        Ok(())
    }

    fn add_transaction(&mut self) -> Result<(), Failure> {
        // The network has to come to an end with those it has.
        if self.is_calm {
            return Ok(());
        }
        let pace = match self.settings.idle {
            true => 20 * self.settings.pace,
            false => self.settings.pace,
        };
        let pause = self.random.below(2 * pace) as i64 * MILLISECOND;
        self.schedule(pause, Event::Transaction);
        self.transactions += 1;
        let number = self.transactions;
        let node = self.random.below(self.members.len());
        let faults = self.settings.faults;
        let kills = self.settings.kills;
        let transaction = match self.random.below(200) {
            0..=3 if faults => format!("broken{node} {number}"),
            4..=6 if faults => format!("hang{node} {number}"),
            7 if faults => format!("differ {number}"),
            8 if kills => format!("kill {number}"),
            9..=11 => format!("slow {number}"),
            12..=30 => format!("unpaid {number}"),
            31..=90 if self.settings.draws => format!("draw {number}"),
            _ => format!("plain {number}"),
        };
        if transaction.starts_with("plain") {
            self.promised.insert(transaction.clone().into_bytes());
        }
        self.submit(transaction.into_bytes())
    }

    fn make_trouble(&mut self) -> Result<(), Failure> {
        if self.is_calm {
            return Ok(());
        }
        let is_ahead = self.is_ahead();
        if self.settings.returns && !self.settings.serial && self.random.below(12) == 0 {
            // Both are names that a pool takes only once.
            let word: &[u8] = match is_ahead {
                true => b"serial",
                false => b"ahead",
            };
            for member in &self.members {
                let mut pool = lock(&member.pool.0);
                platform_consensus_node::Transactions::remove(&mut *pool, word);
                pool.add(word.to_vec());
            }
        }
        if self.settings.blackouts && self.random.below(20) == 0 {
            return self.black_out();
        }
        if let Some((cut, count)) = self.settings.cut.filter(|_| is_ahead) {
            let is_next = self.members.iter().all(|member| {
                let power = lock(&member.power);
                member.lanes.contains_key(&Orders) && power.next.is_none() && power.silence == 0
            });
            for member in self.members.iter().take(count).filter(|_| is_next) {
                lock(&member.power).next = Some(cut);
            }
        }
        self.lose_core(is_ahead);
        if self.settings.halves && self.random.below(30) == 0 {
            for index in 0..self.members.len() / 2 {
                if !self.members[index].lanes.is_empty() {
                    self.fall(index, CRASH)?;
                }
            }
        }
        if !self.settings.crashes {
            return Ok(());
        }
        let index = self.random.below(self.members.len());
        match self.random.below(3) {
            0 => {
                let death = Death {
                    calls: self.random.below(60) as u64,
                    is_late: self.random.below(2) == 0,
                };
                self.members[index].fate.set(Some(death));
                Ok(())
            }
            1 => self.check_replay(index),
            _ => Ok(()),
        }
    }

    /// Lets some nodes lose their Dash Core, or get it back, while blocks are ordered ahead.
    fn lose_core(&mut self, is_ahead: bool) {
        let Some((count, seconds)) = self.settings.outage.filter(|_| is_ahead) else {
            return;
        };
        let now = self.time();
        if self.dark_until.is_some_and(|end| end <= now) {
            self.light_up();
        } else if self.dark_until.is_none() && self.random.below(4) == 0 {
            let first = self.random.below(self.members.len());
            let members = self.members.iter().cycle().skip(first).take(count);
            members.for_each(|member| member.is_dark.store(true, Relaxed));
            self.dark_until = Some(now.plus(seconds * SECOND));
            self.report.outages += 1;
        }
    }

    fn light_up(&mut self) {
        self.dark_until = None;
        for member in &self.members {
            member.is_dark.store(false, Relaxed);
        }
    }

    fn black_out(&mut self) -> Result<(), Failure> {
        for index in 0..self.members.len() {
            if !self.members[index].lanes.is_empty() {
                self.fall(index, CRASH)?;
            }
        }
        Ok(())
    }

    /// Whether a node has precommitted a block that is ordered already and not decided yet.
    fn is_locked(&self) -> bool {
        self.members.iter().any(|member| {
            let machine = member.lanes.get(&Blocks).map(|lane| lane.node.machine());
            machine.is_some_and(|one| one.is_completing() && one.state().locked_round >= 0)
        })
    }

    fn is_ahead(&self) -> bool {
        let lanes = self.members.iter().map(|member| &member.lanes);
        lanes.into_iter().any(|lanes| lanes.contains_key(&Orders))
    }

    /// Kills a node between two inputs without losing anything, and checks that both chains come
    /// back in the same state.
    fn check_replay(&mut self, index: usize) -> Result<(), Failure> {
        let states = |member: &Member| -> BTreeMap<Side, Vec<String>> {
            let lanes = member.lanes.iter();
            // What ran is forgotten on purpose where blocks run beside the state machine.
            let is_kept = |line: &String| !line.starts_with("uncommitted");
            lanes
                .map(|(side, lane)| {
                    let state = super::durable_state(&lane.node).into_iter();
                    (*side, state.filter(is_kept).collect())
                })
                .collect()
        };
        let before = states(&self.members[index]);
        if before.is_empty() {
            return Ok(());
        }
        // What waits to be handled is not in the log.
        self.members[index].lanes.clear();
        self.members[index].fate.set(None);
        self.members[index].note.is_running = false;
        self.links
            .retain(|(_, one, other), _| *one != index && *other != index);
        let fetched = self.report.fetched;
        self.is_comparing = true;
        self.start(index)?;
        self.is_comparing = false;
        let after = states(&self.members[index]);
        for (side, before) in &before {
            // Orders that are behind the completed blocks do not go on where they were.
            if *side == Orders && self.report.fetched > fetched {
                continue;
            }
            let Some(after) = after.get(side).filter(|after| *after != before) else {
                continue;
            };
            let lines: Vec<_> = before
                .iter()
                .zip(after)
                .filter(|(before, after)| before != after)
                .map(|(before, after)| format!("{before}\n    now {after}"))
                .collect();
            let member = &self.members[index];
            let height = member.lanes[side].node.machine().state().height;
            let disk = match side {
                Blocks => &member.blocks,
                Orders => &member.orders,
            };
            let log = disk.logs.clone().read(height).ok().flatten();
            return Err(format!(
                "node {index} came back in another state of {side:?}:\n  {}\n  its log:\n  {}",
                lines.join("\n  "),
                describe_log(&log.unwrap_or_default()).join("\n  ")
            ));
        }
        self.report.replays += 1;
        Ok(())
    }

    fn quorum_of(&self, index: usize, side: Side) -> Option<Arc<Quorum>> {
        let lane = self.members[index].lanes.get(&side)?;
        let validators = &lane.node.machine().chain().validators;
        lock(&self.world).quorum_of(validators).cloned()
    }

    fn chain_id(side: Side) -> String {
        match side {
            Blocks => CHAIN.to_string(),
            Orders => order_chain_id(CHAIN),
        }
    }

    fn send_heartbeat(
        &mut self,
        index: usize,
        side: Side,
        number: u64,
        announcement: Announcement,
    ) -> Result<(), Failure> {
        let member = &self.members[index];
        let Some(quorum) = self.quorum_of(index, side) else {
            return Ok(());
        };
        let timestamp = self.time().plus(member.skew).canonical();
        let mut heartbeat = ProposerHeartbeat {
            height: announcement.height,
            round: announcement.round,
            sequence: timestamp.millis() as u64,
            pro_tx_hash: member.pro_tx_hash,
            timestamp,
            signature: Vec::new(),
        };
        let item = heartbeat.sign_item(&Self::chain_id(side));
        heartbeat.signature = quorum.sign(&member.pro_tx_hash, &item).unwrap_or_default();
        let is_dark = member.is_dark.load(Relaxed);
        self.schedule(
            announcement.interval,
            Event::Heartbeat(index, side, number, announcement),
        );
        if is_dark {
            return Ok(());
        }
        let input = Input::HeartbeatSigned {
            generation: announcement.generation,
            heartbeat,
        };
        self.feed(index, side, input)
    }

    fn sign_skip(
        &mut self,
        index: usize,
        side: Side,
        life: u64,
        silence: Silence,
        position: i32,
    ) -> Result<(), Failure> {
        let member = &self.members[index];
        if member.life != life {
            return Ok(());
        }
        let vote = RoundSkipVote {
            height: silence.height,
            round: silence.round,
            pro_tx_hash: member.pro_tx_hash,
            index: position,
            signature: Vec::new(),
        };
        let item = vote.sign_item(&Self::chain_id(side));
        let signature = self
            .quorum_of(index, side)
            .filter(|_| !member.is_dark.load(Relaxed))
            .and_then(|quorum| quorum.sign(&member.pro_tx_hash, &item));
        let signature = match signature {
            Some(signature) => SkipSignature::Signed(signature),
            None => SkipSignature::Failed,
        };
        self.feed(index, side, Input::RoundSkipSigned { silence, signature })
    }

    /// Lets the validators that vote twice do so: different votes and proposals for each node.
    fn equivocate(&mut self) -> Result<(), Failure> {
        if self.is_calm {
            return Ok(());
        }
        for member in self.byzantine.clone() {
            let target = self.random.below(self.members.len());
            let side = SIDES[self.random.below(2)];
            let Some(quorum) = self.quorum_of(target, side) else {
                continue;
            };
            let Some(lane) = self.members[target].lanes.get(&side) else {
                continue;
            };
            let machine = lane.node.machine();
            let state = machine.state();
            let (height, round) = (state.height, state.round);
            let validators = machine.chain().validators.clone();
            let Some(place) = validators.index_of(&member) else {
                continue;
            };
            let is_proposer = machine.current_proposer() == Some(member);
            let known = [
                state.proposal.as_ref().map(|one| one.block_id.clone()),
                state.valid.as_ref().map(|one| one.id().clone()),
            ];
            if is_proposer && state.proposal.is_none() && self.random.below(2) == 0 {
                if let Some((proposal, parts)) = self.false_proposal(target, side, member) {
                    let mut proposal = proposal;
                    let item = proposal.sign_item(&Self::chain_id(side));
                    proposal.signature = quorum.sign(&member, &item).unwrap_or_default();
                    // Orders that differ for each node seldom get the votes of any quorum.
                    let targets = match self.settings.odd && side == Orders {
                        true => 0..self.members.len(),
                        false => target..target + 1,
                    };
                    let parts = (0..parts.count() as usize).filter_map(|at| parts.get(at).cloned());
                    let parts: Vec<_> = parts.collect();
                    for target in targets {
                        self.whisper(target, side, Message::Proposal(proposal.clone()));
                        for part in parts.clone() {
                            let message = Message::BlockPart {
                                height,
                                round,
                                part,
                            };
                            self.whisper(target, side, message);
                        }
                    }
                }
                continue;
            }
            let block_id = match self.random.below(3) {
                0 => BlockId::default(),
                one => known[one - 1].clone().unwrap_or_default(),
            };
            let vote_type = match self.random.below(2) {
                0 => VoteType::Prevote,
                _ => VoteType::Precommit,
            };
            let mut vote = platform_consensus::Vote {
                vote_type,
                height,
                round,
                block_id,
                pro_tx_hash: member,
                index: place as i32,
                signature: Vec::new(),
                extensions: Vec::new(),
            };
            if quorum.sign_vote(&Self::chain_id(side), &mut vote).is_some() {
                self.whisper(target, side, Message::Vote(Arc::new(vote)));
            }
        }
        Ok(())
    }

    /// What a dishonest proposer sends to a node: another order, or a block that leaves something
    /// out or does not follow from its order.
    fn false_proposal(
        &mut self,
        target: usize,
        side: Side,
        member: [u8; 32],
    ) -> Option<(Proposal, PartSet)> {
        let mut time = self.time().canonical();
        let mut evidence = Vec::new();
        let mut draw = self.random.draw();
        let lane = self.members[target].lanes.get(&side)?;
        let machine = lane.node.machine();
        let (state, chain) = (machine.state(), machine.chain().clone());
        let round = state.round;
        let mut app = Platform {
            world: self.world.clone(),
            core: self.core.clone(),
            state: self.members[target].state.clone(),
            fate: Fate::default(),
            node: target,
            is_repaired: self.is_repaired.clone(),
            cut: Arc::default(),
            pace: Duration::ZERO,
            ran: None,
            is_held: Arc::default(),
        };
        // The first order of a stretch follows on none. There is only one, so it is always odd.
        let is_first = state.height == chain.initial_height && side == Orders;
        if is_first && self.settings.odd {
            draw -= draw % 5;
        }
        // What the draw leaves over says how an odd order is odd.
        let oddity = draw / 5;
        let is_odd = self.settings.odd && side == Orders && draw.is_multiple_of(5);
        let last_commit = match is_first && self.settings.odd {
            true => Commit::empty(),
            false => state.last_commit.as_deref()?.clone(),
        };
        let (mut ahead, mut core_chain_lock) = (Vec::new(), None);
        let (header, transactions, response) = if side == Blocks {
            if !machine.is_completing() {
                return None;
            }
            let order = machine.order()?.block.clone();
            let mut transactions = order.transactions.clone();
            transactions.retain(|tx| !tx.starts_with(b"unpaid"));
            match draw % 3 {
                0 => transactions.truncate(transactions.len() / 2),
                1 => transactions.reverse(),
                _ => transactions.push(b"plain foreign".to_vec()),
            }
            let request = platform_consensus::proto::abci::RequestProcessProposal {
                txs: transactions.clone(),
                height: state.height,
                time: order.header.time,
                proposer_pro_tx_hash: order.header.proposer_pro_tx_hash.clone(),
                quorum_hash: chain.validators.quorum_hash.to_vec(),
                ..Default::default()
            };
            let response = app.process_proposal(request).ok()?;
            (order.header.clone(), transactions, response)
        } else {
            if machine.is_waiting() {
                return None;
            }
            let completed = CompletedChain {
                store: self.store(target, Blocks),
                first_order: chain.initial_height,
                bls: self.bls.clone(),
            };
            let mut commit = completed.clone().completed_commit(state.height).ok()?;
            // A part of the false orders is wrong where only the application can tell.
            if draw % 5 == 1 {
                commit = commit.map(|commit| Commit {
                    threshold_block_signature: vec![7; 96],
                    ..commit
                });
            }
            ahead = pb::OrderedAhead {
                completed_commit: commit.map(|commit| commit.to_proto()),
            }
            .encode_to_vec();
            if draw % 5 == 3 {
                self.report.forged += 1;
                core_chain_lock = Some(pb::CoreChainLock {
                    signature: vec![8; 96],
                    ..Core::chain_lock(chain.last_core_chain_locked_height + 1)
                });
            }
            let mut transactions = vec![format!("plain false {draw}").into_bytes()];
            if is_odd {
                match oddity % 8 {
                    0 | 1 => time = time.plus(1),
                    _ if is_first && !oddity.is_multiple_of(3) => time = time.plus(1),
                    2 | 3 => evidence = self.false_evidence(target, state.height, &chain),
                    4 => transactions = (0..3000).map(|n| vec![b'p', n as u8, 0, 1]).collect(),
                    5 => transactions = vec![Vec::new(), vec![b'p'; 1_900_000]],
                    _ => {}
                }
            }
            let store = self.store(target, Orders);
            let mut orderer = Orderer::new(completed, store, Arc::new(self.rules(target)));
            let request = platform_consensus::proto::abci::RequestProcessProposal {
                txs: transactions.clone(),
                height: state.height,
                ..Default::default()
            };
            let response = orderer.process_proposal(request).ok()?;
            let header = pb::Header {
                version: Some(platform_consensus::proto::version::Consensus {
                    block: 14,
                    app: match draw % 5 == 2 {
                        false => VERSION,
                        true if !self.settings.odd => VERSION + 1,
                        true => [0, VERSION + 1, 999, u64::MAX][(oddity % 4) as usize],
                    },
                }),
                time: Some(time.into()),
                proposer_pro_tx_hash: member.to_vec(),
                core_chain_locked_height: core_chain_lock
                    .as_ref()
                    .map_or(chain.last_core_chain_locked_height, |lock| {
                        lock.core_block_height
                    }),
                proposed_app_version: 7,
                ..Default::default()
            };
            (header, transactions, response)
        };
        let outcome = chain
            .outcome(self.bls.as_ref(), Changes::from(&response))
            .ok()?;
        let last_commit = match state.height == chain.initial_height {
            true => Commit::empty(),
            false => last_commit,
        };
        let header = pb::Header {
            chain_id: chain.chain_id.clone(),
            height: state.height,
            last_block_id: Some(chain.last_block_id.to_proto()),
            last_commit_hash: digest::commit_hash(&last_commit.threshold_block_signature).to_vec(),
            data_hash: digest::data_hash(&transactions).to_vec(),
            validators_hash: chain.validators.hash().to_vec(),
            next_validators_hash: outcome.validators.hash().to_vec(),
            consensus_hash: chain.params.hash().to_vec(),
            next_consensus_hash: outcome.params.hash().to_vec(),
            app_hash: outcome.app_hash,
            results_hash: outcome.results_hash.to_vec(),
            evidence_hash: digest::evidence_hash(
                &evidence
                    .iter()
                    .map(pb::DuplicateVoteEvidence::encode_to_vec)
                    .collect::<Vec<_>>(),
            )
            .to_vec(),
            ..header
        };
        let header = match is_odd && oddity % 8 > 5 {
            true => distort(header, oddity / 8),
            false => header,
        };
        let block = pb::Block {
            header: Some(header),
            data: Some(pb::Data { txs: transactions }),
            evidence: Some(pb::EvidenceList {
                evidence: evidence
                    .into_iter()
                    .map(|one| pb::Evidence {
                        sum: Some(pb::evidence::Sum::DuplicateVoteEvidence(one)),
                    })
                    .collect(),
            }),
            last_commit: Some(last_commit.to_proto()),
            core_chain_lock,
            witness_part_set_header: None,
            last_block_seed: self.false_seed(target, side, &chain, draw),
        };
        let parts = PartSet::from_bytes(&[block.encode_to_vec(), ahead].concat());
        let block = Block::from_parts(&parts, &chain.params).ok()?;
        // It may claim prevotes of a round that has none for it.
        let claims_votes =
            self.settings.odd && side == Orders && round > 0 && oddity.is_multiple_of(3);
        let pol_round = match claims_votes {
            true => (oddity / 3 % round as u64) as i32,
            false => -1,
        };
        let proposal = Proposal {
            height: state.height,
            round,
            pol_round,
            block_id: block.id.clone(),
            witnesses: None,
            timestamp: block.time(),
            signature: Vec::new(),
            core_chain_locked_height: block.header.core_chain_locked_height,
            core_chain_lock_update: None,
        };
        Some((proposal, parts))
    }

    /// The seed that a false block carries, which is the right one most of the time.
    fn false_seed(
        &self,
        target: usize,
        side: Side,
        chain: &ChainState,
        draw: u64,
    ) -> Option<pb::BlockSeed> {
        let is_wrong = self.settings.draws && draw.is_multiple_of(7);
        let seed = match is_wrong {
            true => Some(BlockSeed {
                height: chain.last_height,
                signature: [6; 96],
            }),
            false if side == Orders => None,
            false => {
                let store = self.store(target, Blocks);
                store.block_seed(chain.last_height).ok().flatten()
            }
        };
        let seed = seed.filter(|_| is_wrong || chain.is_seed_due);
        seed.as_ref().map(BlockSeed::to_proto)
    }

    /// Two votes that an honest member of an earlier quorum never signed.
    fn false_evidence(
        &self,
        target: usize,
        height: i64,
        chain: &ChainState,
    ) -> Vec<pb::DuplicateVoteEvidence> {
        let store = self.store(target, Blocks);
        let mut past = (1..height - 2).rev();
        let found = past.find_map(|height| {
            let validators = store.validators(self.bls.as_ref(), height).ok()??;
            let is_older = validators.quorum_hash != chain.validators.quorum_hash;
            let honest = validators
                .validators
                .iter()
                .position(|member| !self.byzantine.contains(&member.pro_tx_hash));
            let meta = store.meta(height).ok()??;
            is_older.then_some((height, validators, honest?, meta))
        });
        let Some((height, validators, place, meta)) = found else {
            return Vec::new();
        };
        let vote = |block_id| Vote {
            vote_type: VoteType::Precommit,
            height,
            round: 0,
            block_id,
            pro_tx_hash: validators.validators[place].pro_tx_hash,
            index: place as i32,
            signature: vec![7; 96],
            extensions: Vec::new(),
        };
        let time = meta.header.and_then(|header| header.time);
        let block_id = BlockId::from_proto(meta.block_id.as_ref()).unwrap_or_default();
        let (first, second) = (vote(BlockId::default()), vote(block_id));
        duplicate_vote_evidence(&first, &second, time.unwrap_or_default(), &validators)
            .into_iter()
            .collect()
    }

    /// Delivers a message that only one node gets, as if a neighbour had sent it.
    fn whisper(&mut self, to: usize, side: Side, message: Message) {
        let from = (to + 1) % self.members.len();
        let sum = message.to_proto().sum;
        if let Some((link, message)) = self.link(side, from, to).zip(sum) {
            let message = Box::new(message);
            self.schedule(
                MILLISECOND,
                Event::Deliver {
                    link,
                    side,
                    to,
                    from,
                    message,
                },
            );
        }
    }
}

fn without_keys(mut set: ValidatorSet) -> ValidatorSet {
    for member in &mut set.validators {
        member.public_key = None;
    }
    set.has_public_keys = false;
    set
}

fn kind_of(message: &Sum) -> &'static str {
    match message {
        Sum::HasVote(_) => "has vote",
        Sum::HasVotes(_) => "has votes",
        Sum::Vote(_) => "vote",
        Sum::NewRoundStep(_) => "step",
        Sum::VoteSetMaj23(_) | Sum::VoteSetBits(_) => "claims",
        Sum::BlockPart(_) => "block part",
        Sum::Commit(_) | Sum::HasCommit(_) => "commit",
        Sum::ProposerHeartbeat(_) => "heartbeat",
        _ => "other",
    }
}

/// The first transaction of a task that ends the process.
fn deadly_in(task: &Task) -> Option<Vec<u8>> {
    let empty = BTreeSet::new();
    let (transactions, without) = match task {
        Task::Build { order, without } => (&order.txs, without),
        Task::Check(request) => (&request.txs, &empty),
    };
    let mut kept = transactions.iter().enumerate();
    kept.find(|(place, one)| !without.contains(place) && one.starts_with(b"kill"))
        .map(|(_, one)| one.clone())
}

/// Changes one field of a header that was good.
fn distort(mut header: pb::Header, draw: u64) -> pb::Header {
    let fields = [
        &mut header.last_commit_hash,
        &mut header.data_hash,
        &mut header.validators_hash,
        &mut header.next_validators_hash,
        &mut header.consensus_hash,
        &mut header.next_consensus_hash,
        &mut header.app_hash,
        &mut header.results_hash,
        &mut header.evidence_hash,
        &mut header.proposer_pro_tx_hash,
    ];
    let count = fields.len() as u64 + 7;
    match (draw % count).checked_sub(7) {
        Some(place) => {
            if let Some(byte) = fields
                .into_iter()
                .nth(place as usize)
                .and_then(|one| one.first_mut())
            {
                *byte ^= 1;
            }
        }
        None => match draw % count {
            0 => header.chain_id.push('x'),
            1 => header.core_chain_locked_height += 1,
            2 => header.core_chain_locked_height = 0,
            3 => header.proposed_app_version = u64::MAX,
            4 => header.proposed_app_version = 0,
            5 => header.last_block_id = None,
            _ => {
                if let Some(version) = &mut header.version {
                    version.block += 1;
                }
            }
        },
    }
    header
}

/// Runs completed blocks through an application that knows nothing of orders, and through the checks
/// of a node that syncs blocks.
pub(super) fn replay(
    store: &Store,
    genesis: &Genesis,
    bls: &dyn SignatureScheme,
    mut app: Platform,
    last: i64,
) -> Result<(), Failure> {
    let text = |error: std::io::Error| error.to_string();
    let validators = genesis.validators.clone().ok_or("no validators")?;
    let mut chain = ChainState {
        chain_id: genesis.chain.chain_id.clone(),
        initial_height: 1,
        last_height: 0,
        last_block_id: BlockId::default(),
        last_block_time: genesis.time.into(),
        last_core_chain_locked_height: genesis.core_height,
        last_validators: validators.clone(),
        validators,
        params: genesis.params.clone(),
        last_app_version: 0,
        last_app_hash: vec![5; 32],
        last_results_hash: digest::results_hash(&[]).to_vec(),
        previous: None,
        is_seed_due: false,
    };
    for height in 1..=last {
        let (block, parts) = store
            .block(height)
            .map_err(text)?
            .ok_or("a block is gone")?;
        let commit = store
            .seen_commit(height)
            .map_err(text)?
            .ok_or("a commit is gone")?;
        let bytes = parts.bytes().ok_or("a part is gone")?;
        let verified: VerifiedBlock = chain
            .verify(bls, &bytes, &commit.to_proto().encode_to_vec())
            .map_err(|error| format!("the block of height {height}: {error}"))?;
        let request = platform_consensus::proto::abci::RequestProcessProposal::from_block(
            &block,
            commit.round,
            1,
            &chain.validators,
            Witnesses::None,
        );
        let response = app.process_proposal(request)?;
        chain = chain
            .apply(bls, &verified, &response)
            .map_err(|error| format!("height {height} in a serial run: {error}"))?;
        app.finalize_block(platform_consensus::proto::abci::RequestFinalizeBlock {
            height,
            round: commit.round,
            hash: block.id.hash.clone(),
            ..Default::default()
        })?;
    }
    Ok(())
}
