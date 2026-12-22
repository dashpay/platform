//! A network of whole nodes in one thread. Messages are late or lost, the network splits, nodes
//! die at any call and come back with what was on their disks, some lose their logs, and some
//! validators vote twice. The same seed always gives the same run.

mod parts;

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};
use std::sync::{Arc, Mutex};

use platform_consensus::machine::{
    Announcement, Config, Input, Output, Peer, Silence, SkipSignature, Step, Timeout,
};
use platform_consensus::{
    BlockId, Bls, Commit, Message, Proposal, ProposerHeartbeat, RoundSkipVote, SignatureScheme,
    Time, Vote, VoteType, MILLISECOND, SECOND,
};
use platform_consensus_node::{
    describe_log, Chain, Genesis, LogStore, Node, NodeError, Parts, Validator,
};
use platform_consensus_safety::Guard;

use crate::mutate::Random;
use crate::steps::render_state;
use crate::world::{genesis_params, App, Pretend, Quorum, World};
use parts::{lock, Death, Disk, Disks, Fate, SharedPool, Signed, Signer, SimulatedApp, CRASH};

/// What a network goes through.
#[derive(Debug, Clone)]
pub struct Settings {
    /// The run.
    pub seed: u64,
    /// The members of a quorum.
    pub validators: usize,
    /// The nodes that are no members at first.
    pub others: usize,
    /// The validators that vote twice. They have no node.
    pub byzantine: usize,
    /// Whether nodes crash.
    pub crashes: bool,
    /// Whether one node loses its log in some crashes. It may be locked on a block that is gone
    /// with the log, so the others must be able to do without it.
    pub lost_logs: bool,
    /// Whether the network splits.
    pub partitions: bool,
    /// Whether transactions are rare and blocks wait for them, so that silent proposers are
    /// skipped.
    pub quiet: bool,
    /// Whether to use real signatures.
    pub real_signatures: bool,
    /// The height of the first block.
    pub initial_height: i64,
    /// The simulated seconds with faults.
    pub seconds: i64,
}

/// What came of a run.
#[derive(Debug, Default)]
pub struct Report {
    /// The height every node reached.
    pub height: i64,
    /// The highest round.
    pub round: i32,
    /// The crashes.
    pub crashes: usize,
    /// The crashes that took the log with them.
    pub lost_logs: usize,
    /// The restarts that were checked to end in the state from before.
    pub replays: usize,
    /// The rounds that were skipped.
    pub skipped: usize,
    /// The signatures.
    pub signatures: usize,
    /// The pieces of evidence in blocks.
    pub evidence: usize,
}

enum Event {
    Deliver {
        to: usize,
        from: usize,
        message: Message,
    },
    Timer(usize, u64, Timeout),
    Silence(usize, u64, Silence),
    Heartbeat(usize, u64, Announcement),
    SkipSigned(usize, u64, Silence, i32),
    Gossip,
    Transaction,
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

struct Member {
    pro_tx_hash: [u8; 32],
    disk: Disk,
    fate: Fate,
    pool: SharedPool,
    node: Option<Node>,
    /// The number of the node's current life.
    life: u64,
    /// The number of the current timer of each kind. Earlier ones do not count.
    timer: u64,
    watch: u64,
    /// The height the node was told of transactions at.
    notified: i64,
    /// How far its clock is off.
    skew: i64,
}

/// A running network.
pub struct Cluster {
    settings: Settings,
    random: Random,
    world: Arc<Mutex<World>>,
    bls: Arc<dyn SignatureScheme>,
    app: App,
    genesis: Genesis,
    now: Arc<Mutex<Time>>,
    members: Vec<Member>,
    byzantine: Vec<[u8; 32]>,
    signed: Signed,
    events: BinaryHeap<Reverse<Entry>>,
    number: u64,
    /// The side of a split each node is on.
    sides: Vec<usize>,
    is_calm: bool,
    transactions: u64,
    /// The block each height was decided on.
    decided: BTreeMap<i64, BlockId>,
    report: Report,
}

type Failure = String;

impl Cluster {
    /// Sets up a network.
    pub fn new(settings: Settings) -> Result<Self, Failure> {
        let mut random = Random::new(settings.seed);
        let quorum_type = match settings.validators {
            3 => 106,
            4 => 103,
            _ => 100,
        };
        let mut world = World::new(settings.seed, quorum_type, settings.validators);
        let bls: Arc<dyn SignatureScheme> = if settings.real_signatures {
            Arc::new(Bls)
        } else {
            world = world.pretending();
            Arc::new(Pretend)
        };
        let quorum = world.quorum(0).map_err(|error| error.to_string())?;
        let start = Time(1_700_000_000_000_000_000);
        let consensus_version = if settings.quiet {
            2
        } else {
            random.below(4).min(2)
        };
        let genesis = Genesis {
            chain: Chain {
                chain_id: "cluster".to_string(),
                initial_height: settings.initial_height,
            },
            time: start,
            core_height: 1000,
            params: genesis_params(consensus_version as i32),
            quorum_type,
            validators: Some(quorum.set.clone()),
            app_state: Vec::new(),
        };
        let byzantine: Vec<_> = (0..settings.byzantine)
            .map(|number| world.masternode(number as u64))
            .collect();
        let count = settings.validators + settings.others - settings.byzantine;
        let members = (0..count)
            .map(|index| Member {
                pro_tx_hash: world.masternode((settings.byzantine + index) as u64),
                disk: Disk::default(),
                fate: Fate::default(),
                pool: SharedPool::default(),
                node: None,
                life: 0,
                timer: 0,
                watch: 0,
                notified: 0,
                skew: random.below(200) as i64 * MILLISECOND - 100 * MILLISECOND,
            })
            .collect();
        let mut cluster = Self {
            app: App {
                extends_votes: random.below(3) != 0,
                is_picky: false,
            },
            random,
            world: Arc::new(Mutex::new(world)),
            bls,
            genesis,
            now: Arc::new(Mutex::new(start.plus(SECOND))),
            members,
            byzantine,
            signed: Signed::default(),
            events: BinaryHeap::new(),
            number: 0,
            sides: vec![0; count],
            is_calm: false,
            transactions: 0,
            decided: BTreeMap::new(),
            report: Report::default(),
            settings,
        };
        for index in 0..count {
            cluster.start(index)?;
        }
        cluster.schedule(50 * MILLISECOND, Event::Gossip);
        cluster.schedule(SECOND, Event::Transaction);
        cluster.schedule(SECOND, Event::Trouble);
        cluster.schedule(100 * MILLISECOND, Event::Equivocate);
        Ok(cluster)
    }

    fn time(&self) -> Time {
        *lock(&self.now)
    }

    fn schedule(&mut self, after: i64, event: Event) {
        self.number += 1;
        let entry = Entry {
            at: self.time().plus(after.max(0)),
            number: self.number,
            event,
        };
        self.events.push(Reverse(entry));
    }

    /// Runs the network through its faults and then lets it recover. Gives an account, or what
    /// went wrong.
    pub fn run(mut self) -> Result<Report, Failure> {
        let faults_end = self.time().plus(self.settings.seconds * SECOND);
        self.run_until(faults_end)?;

        self.is_calm = true;
        self.sides.fill(0);
        for index in 0..self.members.len() {
            self.members[index].fate.set(None);
            if self.members[index].node.is_none() {
                self.start(index)?;
            }
        }
        // Enough decisions for every node to see one that began after the faults ended.
        let goal = self.decided.keys().last().copied().unwrap_or(0) + 3;
        let patience = self.time().plus(3600 * SECOND);
        while self.lowest_height() < goal {
            if self.time() > patience {
                return Err(self.describe_stall(goal));
            }
            let next = self.time().plus(SECOND);
            self.run_until(next)?;
        }
        self.check_signatures()?;
        self.report.height = self.lowest_height();
        self.report.signatures = lock(&self.signed).len();
        Ok(self.report)
    }

    fn lowest_height(&self) -> i64 {
        self.members
            .iter()
            .map(|member| lock(&member.disk.app).height)
            .min()
            .unwrap_or(0)
    }

    fn describe_stall(&self, goal: i64) -> Failure {
        let mut lines = vec![format!("no progress to height {goal} without faults")];
        for (index, member) in self.members.iter().enumerate() {
            if let Some(node) = &member.node {
                let record = lock(&member.disk.record).clone();
                let position = record.as_ref().map(|record| record.position);
                let stopped = record.and_then(|record| record.stopped);
                lines.push(format!("node {index} signed {position:?}, {stopped:?}:"));
                let round = node.machine().state().round;
                let is_old = |line: &str| {
                    (0..round - 1).any(|round| {
                        line.starts_with(&format!("prevotes {round} "))
                            || line.starts_with(&format!("precommits {round} "))
                    })
                };
                let state = render_state(node.machine());
                lines.extend(state.into_iter().filter(|line| !is_old(line)));
            }
        }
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
        }
        *lock(&self.now) = end;
        Ok(())
    }

    fn happen(&mut self, event: Event) -> Result<(), Failure> {
        match event {
            Event::Deliver { to, from, message } => {
                let is_up = self.members[to].node.is_some();
                if !is_up || self.sides[to] != self.sides[from] {
                    return Ok(());
                }
                let input = Input::Message {
                    message,
                    from: Some(peer(from)),
                    received: self.time().plus(self.members[to].skew).canonical(),
                };
                self.feed(to, input)
            }
            Event::Timer(index, number, timeout) => {
                if self.members[index].timer == number {
                    self.feed(index, Input::Timeout(timeout))?;
                }
                Ok(())
            }
            Event::Silence(index, number, silence) => {
                if self.members[index].watch == number {
                    self.feed(index, Input::ProposerSilent(silence))?;
                }
                Ok(())
            }
            Event::Heartbeat(index, number, announcement) => {
                if self.members[index].watch == number {
                    self.send_heartbeat(index, number, announcement)?;
                }
                Ok(())
            }
            Event::SkipSigned(index, life, silence, position) => {
                self.sign_skip(index, life, silence, position)
            }
            Event::Gossip => {
                self.schedule(50 * MILLISECOND, Event::Gossip);
                self.gossip()
            }
            Event::Transaction => self.add_transaction(),
            Event::Restart(index) => {
                if self.members[index].node.is_none() {
                    self.start(index)?;
                }
                Ok(())
            }
            Event::Trouble => {
                self.schedule(500 * MILLISECOND, Event::Trouble);
                self.make_trouble()
            }
            Event::Equivocate => {
                self.schedule(100 * MILLISECOND, Event::Equivocate);
                self.equivocate()
            }
        }
    }

    /// Starts a node from its disk.
    fn start(&mut self, index: usize) -> Result<(), Failure> {
        let settings = &self.settings;
        let member = &mut self.members[index];
        member.life += 1;
        member.timer += 1;
        member.watch += 1;
        member.notified = 0;
        let (disk, fate) = (member.disk.clone(), member.fate.clone());
        let disks = || Disks {
            disk: disk.clone(),
            fate: fate.clone(),
        };
        let clock = {
            let (now, skew) = (self.now.clone(), member.skew);
            move || lock(&now).plus(skew)
        };
        let signer = Signer {
            world: self.world.clone(),
            member: member.pro_tx_hash,
            signed: self.signed.clone(),
            record: disk.record.clone(),
            fate: fate.clone(),
        };
        let mut guard = Guard::open(
            Box::new(disks()) as Box<_>,
            Box::new(signer) as Box<_>,
            &self.genesis.chain.chain_id,
            member.pro_tx_hash,
            clock(),
        )
        .map_err(|error| error.to_string())?;
        if lock(&disk.app).height == 0 && guard.record().is_none() {
            // The chain is new, and this validator has not signed yet.
            if let Err(error) = guard.start_new_chain(settings.initial_height, 0) {
                return self.fall(index, &error.to_string());
            }
        }
        let parts = Parts {
            config: Config {
                create_empty_blocks: !settings.quiet,
                create_empty_blocks_interval: 0,
                proposed_app_version: 7,
            },
            genesis: self.genesis.clone(),
            app: Box::new(SimulatedApp {
                app: self.app.clone(),
                world: self.world.clone(),
                disk: disk.app.clone(),
                fate: fate.clone(),
                life: member.life,
                ran: None,
            }),
            database: Arc::new(disks()),
            logs: Box::new(disks()),
            validator: Some(Validator {
                pro_tx_hash: member.pro_tx_hash,
                guard,
            }),
            transactions: Box::new(member.pool.clone()),
            bls: self.bls.clone(),
            clock: Box::new(clock),
        };
        match Node::open(parts) {
            Ok((node, outputs)) => {
                self.members[index].node = Some(node);
                self.follow(index, outputs)?;
                for other in 0..self.members.len() {
                    if other != index && self.sides[other] == self.sides[index] {
                        self.feed(index, Input::PeerConnected(peer(other).id))?;
                    }
                }
                Ok(())
            }
            Err(error) => self.fall(index, &error.to_string()),
        }
    }

    /// Lets a node die, if that is what the error is about.
    fn fall(&mut self, index: usize, error: &str) -> Result<(), Failure> {
        if !error.contains(CRASH) {
            let state = self.members[index]
                .node
                .as_ref()
                .map(|node| render_state(node.machine()).join("\n  "));
            return Err(format!(
                "node {index} stopped: {error}\n  {}",
                state.unwrap_or_default()
            ));
        }
        self.report.crashes += 1;
        let member = &mut self.members[index];
        member.node = None;
        member.fate.set(None);
        member.timer += 1;
        member.watch += 1;
        member.disk.crash(&mut self.random);
        if self.settings.lost_logs && index == 0 && self.random.below(2) == 0 {
            member.disk.logs.clear();
            self.report.lost_logs += 1;
        }
        let pause = if self.is_calm {
            0
        } else {
            self.random.below(8000) as i64 * MILLISECOND
        };
        self.schedule(pause, Event::Restart(index));
        Ok(())
    }

    fn feed(&mut self, index: usize, input: Input) -> Result<(), Failure> {
        let Some(node) = &mut self.members[index].node else {
            return Ok(());
        };
        let result = node.handle(input);
        self.check_decision(index)?;
        match result {
            Ok(outputs) => self.follow(index, outputs)?,
            Err(NodeError(halt)) => return self.fall(index, &halt.to_string()),
        }
        self.notify(index)
    }

    /// Tells a node once a height that transactions wait.
    fn notify(&mut self, index: usize) -> Result<(), Failure> {
        let member = &mut self.members[index];
        let Some(node) = &member.node else {
            return Ok(());
        };
        let height = node.machine().state().height;
        if member.notified == height || lock(&member.pool.0).is_empty() {
            return Ok(());
        }
        member.notified = height;
        self.feed(index, Input::TransactionsAvailable)
    }

    /// Every node must decide a height on the same block.
    fn check_decision(&mut self, index: usize) -> Result<(), Failure> {
        let Some(node) = &self.members[index].node else {
            return Ok(());
        };
        let chain = node.machine().chain();
        self.report.round = self.report.round.max(node.machine().state().round);
        if chain.last_height == 0 {
            return Ok(());
        }
        let (height, block_id) = (chain.last_height, chain.last_block_id.clone());
        match self.decided.get(&height) {
            Some(known) if *known == block_id => Ok(()),
            Some(known) => Err(format!(
                "node {index} decided height {height} on {block_id:?}, another node on {known:?}"
            )),
            None => {
                let block = node
                    .store()
                    .block(height)
                    .map_err(|error| error.to_string())?;
                self.report.evidence += block.map_or(0, |(block, _)| block.evidence.len());
                self.decided.insert(height, block_id);
                Ok(())
            }
        }
    }

    /// No validator may sign two things for one step.
    fn check_signatures(&self) -> Result<(), Failure> {
        let mut requests = BTreeMap::new();
        let highest = self.decided.keys().last().copied().unwrap_or(0) + 1;
        for height in self.settings.initial_height..=highest {
            for round in 0..=self.report.round {
                let vote = Vote {
                    vote_type: VoteType::Prevote,
                    height,
                    round,
                    block_id: BlockId::default(),
                    pro_tx_hash: [0; 32],
                    index: 0,
                    signature: Vec::new(),
                    extensions: Vec::new(),
                };
                let item = vote.sign_item("");
                requests.insert(item.request_id, (height, round));
                let proposal = Proposal {
                    height,
                    round,
                    pol_round: -1,
                    block_id: BlockId::default(),
                    timestamp: Time::default(),
                    signature: Vec::new(),
                    core_chain_locked_height: 0,
                    core_chain_lock_update: None,
                };
                requests.insert(proposal.sign_item("").request_id, (height, round));
            }
        }
        let mut messages = BTreeMap::new();
        for given in lock(&self.signed).iter() {
            let Some((height, round)) = requests.get(&given.request) else {
                continue;
            };
            let first = messages
                .entry((given.member, given.request, given.step))
                .or_insert(given.message);
            if *first != given.message {
                let step = given.step;
                return Err(format!(
                    "a validator signed twice at {height}/{round}/{step:?}"
                ));
            }
        }
        Ok(())
    }

    fn follow(&mut self, index: usize, outputs: Vec<Output>) -> Result<(), Failure> {
        for output in outputs {
            let member = &mut self.members[index];
            match output {
                Output::Schedule(timeout) => {
                    member.timer += 1;
                    let event = Event::Timer(index, member.timer, timeout);
                    self.schedule(timeout.duration, event);
                }
                Output::WatchProposer { silence, duration } => {
                    member.watch += 1;
                    let event = Event::Silence(index, member.watch, silence);
                    self.schedule(duration, event);
                }
                Output::Announce(announcement) => {
                    member.watch += 1;
                    let event = Event::Heartbeat(index, member.watch, announcement);
                    self.schedule(0, event);
                }
                Output::StopLiveness => member.watch += 1,
                Output::SignRoundSkip {
                    silence, index: at, ..
                } => {
                    let event = Event::SkipSigned(index, member.life, silence, at);
                    self.schedule(20 * MILLISECOND, event);
                }
                Output::Broadcast(message) => {
                    if matches!(message, Message::RoundSkipCertificate(_)) {
                        self.report.skipped += 1;
                    }
                    self.broadcast(index, None, message);
                }
                Output::Relay(message, from) => self.broadcast(index, from, message),
                Output::PeerError(peer) if self.byzantine.is_empty() => {
                    return Err(format!("node {index} blames {peer:?}"))
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn broadcast(&mut self, from: usize, except: Option<Peer>, message: Message) {
        for to in 0..self.members.len() {
            if to != from && except.as_ref() != Some(&peer(to)) {
                self.send(from, to, message.clone());
            }
        }
    }

    fn send(&mut self, from: usize, to: usize, message: Message) {
        if self.sides[from] != self.sides[to] {
            return;
        }
        if !self.is_calm && self.random.below(12) == 0 {
            return;
        }
        let latency = if self.is_calm || self.random.below(10) != 0 {
            1 + self.random.below(60)
        } else {
            self.random.below(3000)
        };
        self.schedule(
            latency as i64 * MILLISECOND,
            Event::Deliver { to, from, message },
        );
    }

    /// Lets each node send another one what that one lacks.
    fn gossip(&mut self) -> Result<(), Failure> {
        for from in 0..self.members.len() {
            let to = self.random.below(self.members.len());
            if to == from || self.sides[from] != self.sides[to] {
                continue;
            }
            let (messages, claims) = match (&self.members[from].node, &self.members[to].node) {
                (Some(sender), Some(receiver)) => {
                    let messages =
                        missing_messages(sender, receiver).map_err(|error| error.to_string())?;
                    (messages, claims(sender, receiver))
                }
                _ => continue,
            };
            for message in messages {
                self.send(from, to, message);
            }
            for (height, round, vote_type, block_id) in claims {
                self.feed(
                    to,
                    Input::PeerMajority {
                        peer: peer(from).id,
                        height,
                        round,
                        vote_type,
                        block_id,
                    },
                )?;
            }
        }
        Ok(())
    }

    fn add_transaction(&mut self) -> Result<(), Failure> {
        let longest = if self.settings.quiet && !self.is_calm {
            60_000
        } else {
            4_000
        };
        let pause = self.random.below(longest) as i64 * MILLISECOND;
        self.schedule(pause, Event::Transaction);
        self.transactions += 1;
        let number = self.transactions;
        let others = self.settings.others as u64 + 1;
        let transaction = match self.random.below(20) {
            0 if others > 1 => format!("quorum{}", self.random.draw() % others),
            1 => format!("params{}", self.random.below(60)),
            2 => format!("drop {number}"),
            _ => format!("transaction {number}"),
        };
        for index in 0..self.members.len() {
            lock(&self.members[index].pool.0).add(transaction.clone().into_bytes());
            self.notify(index)?;
        }
        Ok(())
    }

    fn make_trouble(&mut self) -> Result<(), Failure> {
        if self.is_calm {
            return Ok(());
        }
        let index = self.random.below(self.members.len());
        if self.settings.crashes && self.random.below(2) == 0 {
            let death = Death {
                calls: self.random.below(40) as u64,
                is_late: self.random.below(2) == 0,
            };
            self.members[index].fate.set(Some(death));
        }
        if self.settings.crashes && self.random.below(4) == 0 {
            self.check_replay(index)?;
        }
        if self.settings.partitions && self.random.below(12) == 0 {
            let is_split = self.random.below(3) != 0;
            for side in &mut self.sides {
                *side = if is_split { self.random.below(2) } else { 0 };
            }
        }
        Ok(())
    }

    /// Kills a node between two inputs without losing anything, and checks that it comes back in
    /// the same state.
    fn check_replay(&mut self, index: usize) -> Result<(), Failure> {
        let Some(node) = self.members[index].node.take() else {
            return Ok(());
        };
        let before = durable_state(&node);
        drop(node);
        let member = &mut self.members[index];
        member.fate.set(None);
        self.start(index)?;
        let Some(node) = &self.members[index].node else {
            return Err(format!("node {index} did not come back"));
        };
        let after = durable_state(node);
        if before != after {
            let lines: Vec<_> = before
                .iter()
                .zip(&after)
                .filter(|(before, after)| before != after)
                .map(|(before, after)| format!("{before}\n    now {after}"))
                .collect();
            let height = node.machine().state().height;
            let log = self.members[index].disk.logs.clone().read(height);
            let log = log.ok().flatten().unwrap_or_default();
            return Err(format!(
                "node {index} came back in another state:\n  {}\n  its log:\n  {}",
                lines.join("\n  "),
                describe_log(&log).join("\n  ")
            ));
        }
        self.report.replays += 1;
        Ok(())
    }

    fn send_heartbeat(
        &mut self,
        index: usize,
        number: u64,
        announcement: Announcement,
    ) -> Result<(), Failure> {
        let member = &self.members[index];
        let Some(quorum) = self.quorum_of(index) else {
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
        let item = heartbeat.sign_item(&self.genesis.chain.chain_id);
        heartbeat.signature = quorum.sign(&member.pro_tx_hash, &item).unwrap_or_default();
        self.schedule(
            announcement.interval,
            Event::Heartbeat(index, number, announcement),
        );
        self.feed(
            index,
            Input::HeartbeatSigned {
                generation: announcement.generation,
                heartbeat,
            },
        )
    }

    fn sign_skip(
        &mut self,
        index: usize,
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
        let item = vote.sign_item(&self.genesis.chain.chain_id);
        let signature = self
            .quorum_of(index)
            .and_then(|quorum| quorum.sign(&member.pro_tx_hash, &item));
        let signature = match signature {
            Some(signature) if self.is_calm || self.random.below(8) != 0 => {
                SkipSignature::Signed(signature)
            }
            _ => SkipSignature::Failed,
        };
        self.feed(index, Input::RoundSkipSigned { silence, signature })
    }

    fn quorum_of(&self, index: usize) -> Option<Arc<Quorum>> {
        let node = self.members[index].node.as_ref()?;
        let validators = &node.machine().chain().validators;
        lock(&self.world).quorum_of(validators).cloned()
    }

    /// Lets the validators that vote twice do so: different votes and proposals for each node.
    fn equivocate(&mut self) -> Result<(), Failure> {
        for member in self.byzantine.clone() {
            let target = self.random.below(self.members.len());
            let Some(quorum) = self.quorum_of(target) else {
                continue;
            };
            let Some(node) = &self.members[target].node else {
                continue;
            };
            if quorum.set.index_of(&member).is_none() {
                continue;
            }
            let state = node.machine().state();
            let (height, round) = (state.height, state.round);
            let chain = node.machine().chain().clone();
            let proposed = state
                .proposal
                .as_ref()
                .map(|proposal| proposal.block_id.clone());
            let last_commit = state.last_commit.clone();
            let is_proposer = chain.proposer(round).ok() == Some(member);
            if is_proposer && state.proposal.is_none() && self.random.below(2) == 0 {
                let commit = last_commit.unwrap_or_else(|| Arc::new(Commit::empty()));
                let time = if height == 1 {
                    self.genesis.time
                } else {
                    self.time().canonical()
                };
                let transactions = vec![format!("bad {}", self.random.draw()).into_bytes()];
                let made = self.app.clone().block(
                    &mut lock(&self.world),
                    self.bls.as_ref(),
                    &chain,
                    member,
                    time,
                    &commit,
                    transactions,
                    None,
                );
                let Ok((block, parts)) = made else {
                    continue;
                };
                let mut proposal = Proposal {
                    height,
                    round,
                    pol_round: -1,
                    block_id: block.id.clone(),
                    timestamp: block.time(),
                    signature: Vec::new(),
                    core_chain_locked_height: block.header.core_chain_locked_height,
                    core_chain_lock_update: None,
                };
                let item = proposal.sign_item(&chain.chain_id);
                proposal.signature = quorum.sign(&member, &item).unwrap_or_default();
                self.whisper(target, Message::Proposal(proposal));
                for part in (0..parts.count()).filter_map(|index| parts.get(index as usize)) {
                    let message = Message::BlockPart {
                        height,
                        round,
                        part: part.clone(),
                    };
                    self.whisper(target, message);
                }
                continue;
            }
            let block_id = match self.random.below(3) {
                0 => BlockId::default(),
                _ => proposed.unwrap_or_default(),
            };
            let vote_type = if self.random.below(2) == 0 {
                VoteType::Prevote
            } else {
                VoteType::Precommit
            };
            let extensions = if vote_type == VoteType::Precommit && !block_id.is_nil() {
                self.app.vote_extensions(&block_id.hash, height, round)
            } else {
                Vec::new()
            };
            let vote = quorum.vote(
                &chain.chain_id,
                &member,
                vote_type,
                (height, round),
                &block_id,
                extensions,
            );
            if let Some(vote) = vote {
                self.whisper(target, Message::Vote(Arc::new(vote)));
            }
        }
        Ok(())
    }

    /// Delivers a message that only one node gets, as if a neighbour had sent it.
    fn whisper(&mut self, to: usize, message: Message) {
        let from = (to + 1) % self.members.len();
        self.schedule(MILLISECOND, Event::Deliver { to, from, message });
    }
}

fn peer(index: usize) -> Peer {
    Peer {
        id: format!("node{index}"),
        connection: 1,
    }
}

/// The state as far as a log brings it back. Watching proposers and votes to skip rounds start
/// over, and nobody needs the last height's proposal.
fn durable_state(node: &Node) -> Vec<String> {
    let height = node.machine().state().height;
    render_state(node.machine())
        .into_iter()
        .filter(|line| {
            !line.starts_with("watching")
                && !line.starts_with("skips")
                && !line.starts_with(&format!("uncommitted {}/", height - 1))
                && !line.starts_with("commit round")
        })
        .collect()
}

type Claim = (i64, i32, VoteType, BlockId);

/// The majorities a node saw in the round another one is in.
fn claims(sender: &Node, receiver: &Node) -> Vec<Claim> {
    let (ours, theirs) = (sender.machine().state(), receiver.machine().state());
    if ours.height != theirs.height {
        return Vec::new();
    }
    [VoteType::Prevote, VoteType::Precommit]
        .into_iter()
        .filter_map(|vote_type| {
            let votes = sender.machine().votes().get(theirs.round, vote_type)?;
            let block_id = votes.majority()?.clone();
            Some((theirs.height, theirs.round, vote_type, block_id))
        })
        .collect()
}

/// What a node has and another one lacks. The simulator looks into both.
fn missing_messages(sender: &Node, receiver: &Node) -> std::io::Result<Vec<Message>> {
    let (ours, theirs) = (sender.machine().state(), receiver.machine().state());
    let mut messages = Vec::new();
    if ours.height < theirs.height {
        return Ok(messages);
    }
    if ours.height > theirs.height {
        let Some(commit) = sender.store().seen_commit(theirs.height)? else {
            return Ok(messages);
        };
        let header = &commit.block_id.part_set_header;
        let wants_parts = theirs
            .proposal_parts
            .as_ref()
            .filter(|parts| parts.header() == header);
        let Some(parts) = wants_parts else {
            messages.push(Message::Commit(Arc::new(commit)));
            return Ok(messages);
        };
        if parts.is_complete() {
            messages.push(Message::Commit(Arc::new(commit)));
            return Ok(messages);
        }
        for index in 0..header.total {
            if !parts.present().get(index as usize) {
                if let Some(part) = sender.store().part(theirs.height, index)? {
                    messages.push(Message::BlockPart {
                        height: theirs.height,
                        round: theirs.round,
                        part,
                    });
                }
            }
        }
        if theirs.commit.is_none() {
            messages.push(Message::Commit(Arc::new(commit)));
        }
        return Ok(messages);
    }

    if let Some(commit) = ours.commit.as_ref().filter(|_| theirs.commit.is_none()) {
        messages.push(Message::Commit(commit.clone()));
    }
    if let Some(certificate) = &ours.round_skip {
        if theirs.round <= certificate.round && theirs.step == Step::NewRound {
            messages.push(Message::RoundSkipCertificate(certificate.clone()));
        }
    }
    if ours.round == theirs.round && theirs.proposal.is_none() {
        messages.extend(ours.proposal.clone().map(Message::Proposal));
    }
    if let (Some(have), Some(want)) = (&ours.proposal_parts, &theirs.proposal_parts) {
        if have.header() == want.header() {
            for index in 0..have.header().total as usize {
                if let (Some(part), false) = (have.get(index), want.present().get(index)) {
                    messages.push(Message::BlockPart {
                        height: ours.height,
                        round: ours.round,
                        part: part.clone(),
                    });
                }
            }
        }
    }
    let mut rounds = vec![theirs.round, ours.round];
    rounds.extend(theirs.proposal.as_ref().map(|proposal| proposal.pol_round));
    rounds.extend([ours.valid_round, ours.locked_round]);
    rounds.sort();
    rounds.dedup();
    for round in rounds {
        for vote_type in [VoteType::Prevote, VoteType::Precommit] {
            let Some(votes) = sender.machine().votes().get(round, vote_type) else {
                continue;
            };
            let known = receiver.machine().votes().get(round, vote_type);
            for index in votes.present().ones() {
                let Some(vote) = votes.get(index) else {
                    continue;
                };
                let is_known = known
                    .and_then(|known| known.get(index))
                    .is_some_and(|known| known.block_id == vote.block_id);
                if !is_known {
                    messages.push(Message::Vote(vote.clone()));
                }
            }
        }
    }
    Ok(messages)
}
