//! Makes up inputs: mostly what an honest network would send, with faults mixed in.

use std::collections::{BTreeSet, VecDeque};
use std::sync::Arc;

use platform_consensus::machine::{
    Announcement, Config, Input, Machine, Output, Peer, Silence, SkipSignature, Step, Timeout,
};
use platform_consensus::proto::types::{DuplicateVoteEvidence, Vote as ProtoVote};
use platform_consensus::{
    Block, BlockId, Bls, ChainState, Commit, ConsensusError, ConsensusParams, Message, Part,
    PartSet, PartSetHeader, Proposal, ProposerHeartbeat, RoundSkipCertificate, RoundSkipVote, Time,
    Vote, VoteType, MILLISECOND, SECOND,
};
use prost::Message as _;

use super::driver::Start;
use crate::mutate::Random;
use crate::world::{
    core_chain_lock, genesis_params, with_witness, witness_parts, App, Quorum, World, EDGE_UPDATES,
};

/// A quorum type and the size of its quorums. Some are smaller than the type allows.
const QUORUMS: [(u8, usize); 7] = [
    (100, 4),
    (106, 3),
    (103, 4),
    (100, 7),
    (105, 7),
    (101, 10),
    (100, 1),
];

/// An application that has extensions where the run's may have none.
const ALWAYS_EXTENDS: App = App {
    extends_votes: true,
    is_picky: false,
};

/// The chain, the node and the network of a run.
pub struct Scenario {
    pub(super) random: Random,
    pub(super) world: World,
    pub(super) app: App,
    pub(super) chain: Arc<ChainState>,
    pub(super) validator: Option<[u8; 32]>,
    pub(super) config: Config,
    pub(super) now: Time,
    pub(super) evidence: Vec<DuplicateVoteEvidence>,
    quorum_number: u64,
    /// Whether no transactions come, so that rounds wait and are skipped.
    pub(super) quiet: bool,
    /// Whether validators vote once a round, as far as the generator remembers.
    pub(super) orderly: bool,
}

impl Scenario {
    /// Makes up a scenario. One at the edges has parameters, times and rounds that chains seldom
    /// have, and an application that also asks for what no chain can take.
    pub fn new(seed: u64, edges: bool) -> Result<Self, ConsensusError> {
        let mut random = Random::new(seed);
        let (quorum_type, size) = QUORUMS[random.below(QUORUMS.len())];
        let mut world = World::new(seed, quorum_type, size);
        if edges {
            world = world.at_edges();
        }
        let quorum = world.quorum(0)?;
        let genesis_time = Time(1_700_000_000_000_000_000);
        let quiet = random.below(4) == 0;
        let consensus_version = match quiet {
            true => 2 + random.below(2),
            false => [0, 1, 2, 3, 3, 3][random.below(6)],
        };
        let mut params = genesis_params(consensus_version as i32);
        let mut validators = quorum.set.clone();
        if edges {
            at_edges(&mut params, &mut random);
        }
        if random.below(5) == 0 {
            let threshold = 100 * (1 + random.below(size)) as u64;
            params.voting_power_threshold = Some(threshold);
            validators.voting_power_threshold = threshold;
        }
        let chain = ChainState {
            chain_id: "steps".to_string(),
            initial_height: 1 + random.below(3) as i64,
            last_height: 0,
            last_block_id: BlockId::default(),
            last_block_time: genesis_time.into(),
            last_core_chain_locked_height: 1000,
            last_validators: validators.clone(),
            validators,
            params,
            last_app_version: 0,
            last_app_hash: vec![5; 32],
            last_results_hash: Vec::new(),
            previous: None,
            is_seed_due: false,
        };
        let validator =
            (random.below(12) != 0).then(|| world.masternode(random.below(size) as u64));
        let orderly = random.below(3) != 0;
        let create_empty_blocks = !quiet && random.below(3) == 0;
        Ok(Self {
            app: App {
                extends_votes: random.below(3) != 0,
                is_picky: true,
            },
            config: Config {
                create_empty_blocks,
                create_empty_blocks_interval: if edges {
                    pick(
                        &mut random,
                        &[0, 180 * SECOND, 100 * MILLISECOND, 2 * SECOND, 1],
                    )
                } else if random.below(3) == 0 {
                    180 * SECOND
                } else {
                    0
                },
                proposed_app_version: 7,
                times_repeated_blocks: true,
            },
            now: if edges {
                let ahead = [
                    0,
                    MILLISECOND,
                    SECOND,
                    2 * SECOND,
                    -5 * SECOND,
                    100 * SECOND,
                ];
                genesis_time.plus(pick(&mut random, &ahead))
            } else {
                genesis_time.plus(random.below(3) as i64 * SECOND)
            },
            chain: Arc::new(chain),
            validator,
            world,
            random,
            evidence: Vec::new(),
            quorum_number: 0,
            orderly,
            quiet,
        })
    }

    /// The scenario as the Go driver reads it.
    pub(super) fn start(&self) -> Start {
        let chain = &self.chain;
        Start {
            chain_id: chain.chain_id.clone(),
            initial_height: chain.initial_height,
            genesis_time: Time::from(chain.last_block_time).0 as i64,
            core_height: chain.last_core_chain_locked_height,
            app_hash: hex::encode(&chain.last_app_hash),
            validators: hex::encode(chain.validators.to_proto().encode_to_vec()),
            params: hex::encode(chain.params.to_proto().encode_to_vec()),
            pro_tx_hash: self.validator.map(hex::encode).unwrap_or_default(),
            create_empty_blocks: self.config.create_empty_blocks,
            create_empty_blocks_interval: self.config.create_empty_blocks_interval,
            proposed_app_version: self.config.proposed_app_version,
            now: self.now.0 as i64,
        }
    }

    /// Transactions for a block, some with witnesses when it can have any. An honest application's
    /// are not refused.
    pub(super) fn transactions(&mut self, honest: bool, has_witnesses: bool) -> Vec<Vec<u8>> {
        let edges = self.world.is_at_edges();
        let random = &mut self.random;
        let mut transactions: Vec<Vec<u8>> = (0..random.below(4))
            .map(|_| format!("transaction {}", random.draw()).into_bytes())
            .collect();
        match random.below(16) {
            0 => {
                self.quorum_number += 1 + random.below(2) as u64;
                transactions.push(format!("quorum{}", self.quorum_number).into_bytes());
            }
            1 | 6 if edges => {
                transactions.push(format!("params{}", random.below(EDGE_UPDATES)).into_bytes())
            }
            1 => transactions.push(format!("params{}", random.below(60)).into_bytes()),
            2 if random.below(4) == 0 => {
                // A quorum without its members' keys can still be followed by its commits.
                self.quorum_number += random.below(10).min(1) as u64;
                transactions.push(format!("bare{}", self.quorum_number).into_bytes())
            }
            3 => {
                // A block of a few parts.
                let mut transaction = random.draw().to_string().into_bytes();
                transaction.resize(150_000, b'0');
                transactions.push(transaction);
            }
            4 if honest => transactions.push(format!("drop {}", random.draw()).into_bytes()),
            5 if honest => transactions.push(format!("later {}", random.draw()).into_bytes()),
            4 => transactions.push(format!("reject {}", random.draw()).into_bytes()),
            5 if random.below(12) == 0 => transactions.push(b"unknown".to_vec()),
            _ => {}
        }
        // Without the rules for witnesses, these are like any other.
        if has_witnesses || random.below(20) == 0 {
            for _ in 0..random.below(3) {
                let size = ["small", "large"][usize::from(random.below(4) == 0)];
                let content = format!("{size} {}", random.draw());
                transactions.push(with_witness(content.as_bytes()));
            }
        }
        transactions
    }
}

/// A block of the current height.
#[derive(Clone)]
struct Known {
    block: Arc<Block>,
    parts: Arc<PartSet>,
    witnesses: Option<Arc<PartSet>>,
    /// Whether an honest majority could vote for it.
    good: bool,
}

/// Something the network is about to do.
enum Planned {
    Vote(VoteType, i32, BlockId, [u8; 32]),
    Part(i32, Arc<Part>),
    WitnessPart(i32, Arc<Part>),
    Skip(i32, [u8; 32]),
    Commit(i32, BlockId),
}

/// Makes up one input after the other, following the machine's state and outputs.
pub struct Generator {
    height: i64,
    known: Vec<Known>,
    planned: VecDeque<Planned>,
    voted: BTreeSet<(VoteType, i32, [u8; 32])>,
    own: VecDeque<Message>,
    sent: Vec<Message>,
    timer: Option<(Time, Timeout)>,
    past_timers: Vec<Timeout>,
    silence: Option<(Time, Silence)>,
    announcement: Option<Announcement>,
    signing: Option<Silence>,
    now: Time,
    started: bool,
    edges: bool,
}

impl Generator {
    /// A generator for the start of a scenario.
    pub fn new(scenario: &Scenario) -> Self {
        Self {
            height: 0,
            known: Vec::new(),
            planned: VecDeque::new(),
            voted: BTreeSet::new(),
            own: VecDeque::new(),
            sent: Vec::new(),
            timer: None,
            past_timers: Vec::new(),
            silence: None,
            announcement: None,
            signing: None,
            now: scenario.now,
            started: false,
            edges: scenario.world.is_at_edges(),
        }
    }

    /// The time of the last input.
    pub fn now(&self) -> Time {
        self.now
    }

    /// Notes what the machine asked the node to do.
    pub fn follow(&mut self, outputs: &[Output]) {
        for output in outputs {
            match output {
                Output::Enqueue(message) => self.own.push_back(message.clone()),
                Output::Schedule(timeout) => {
                    if let Some((_, timeout)) = self.timer {
                        self.past_timers.push(timeout);
                    }
                    self.timer = Some((self.later(timeout.duration), *timeout));
                }
                Output::WatchProposer { silence, duration } => {
                    self.silence = Some((self.later(*duration), *silence));
                    self.announcement = None;
                }
                Output::Announce(announcement) => {
                    self.announcement = Some(*announcement);
                    self.silence = None;
                }
                Output::StopLiveness => {
                    self.announcement = None;
                    self.silence = None;
                }
                Output::SignRoundSkip { silence, .. } => self.signing = Some(*silence),
                _ => {}
            }
        }
    }

    /// When a timer rings. At the edges one can be set for a nanosecond or for years, but a
    /// node's clock has milliseconds, and no run waits that long.
    fn later(&self, duration: i64) -> Time {
        if !self.edges {
            return self.now.plus(duration.max(0));
        }
        let at = self.now.plus(duration.clamp(0, 3600 * SECOND));
        match at == at.canonical() {
            true => at,
            false => at.canonical().plus(MILLISECOND),
        }
    }

    /// Makes up the next input.
    pub fn next(&mut self, machine: &Machine, scenario: &mut Scenario) -> Input {
        if !self.started {
            self.started = true;
            return Input::Start;
        }
        if machine.state().height != self.height {
            self.height = machine.state().height;
            self.known.clear();
            self.planned.clear();
            self.voted.clear();
        }
        let input = loop {
            if let Some(input) = self.try_next(machine, scenario) {
                break input;
            }
        };
        self.now = scenario.now;
        input
    }

    fn message(&mut self, scenario: &mut Scenario, message: Message) -> Input {
        if self.sent.len() < 400 {
            self.sent.push(message.clone());
        }
        let received = if scenario.world.is_at_edges() {
            let before = [0, 0, 0, 0, MILLISECOND, 2 * MILLISECOND, 3 * SECOND];
            scenario.now.plus(-pick(&mut scenario.random, &before))
        } else {
            scenario
                .now
                .plus(-(scenario.random.below(3) as i64) * MILLISECOND)
        };
        Input::Message {
            message,
            from: Some(peer(scenario)),
            received,
        }
    }

    fn try_next(&mut self, machine: &Machine, scenario: &mut Scenario) -> Option<Input> {
        if scenario.random.below(4) != 0 {
            if let Some(message) = self.own.pop_front() {
                return Some(Input::Message {
                    message,
                    from: None,
                    received: scenario.now,
                });
            }
        }
        if scenario.random.below(5) != 0 {
            if let Some(planned) = self.planned.pop_front() {
                let message = self.carry_out(machine, scenario, planned)?;
                return Some(self.message(scenario, message));
            }
        }
        let state = machine.state();
        let liveness = [6, 6, 7, 7, 8, 8, 8, 9, 24, 24, 25, 25];
        let draw = if scenario.quiet && scenario.random.below(3) != 0 {
            liveness[scenario.random.below(liveness.len())]
        } else {
            scenario.random.below(30)
        };
        match draw {
            0..=4 => {
                let (at, timeout) = self.timer.take()?;
                self.past_timers.push(timeout);
                scenario.now = scenario.now.max(at);
                Some(Input::Timeout(timeout))
            }
            5 => {
                if scenario.random.below(6) != 0 || self.past_timers.is_empty() {
                    return None;
                }
                let index = scenario.random.below(self.past_timers.len());
                Some(Input::Timeout(self.past_timers[index]))
            }
            6..=7 => {
                let (at, silence) = self.silence?;
                scenario.now = scenario.now.max(at);
                Some(Input::ProposerSilent(silence))
            }
            8 => self.sign_skip(machine, scenario),
            9 => self.sign_heartbeat(machine, scenario),
            10..=13 => {
                let message = self.propose(machine, scenario)?;
                Some(self.message(scenario, message))
            }
            14..=17 => {
                self.plan_votes(machine, scenario);
                None
            }
            18 => {
                let known = self.pick(scenario)?;
                let round = near(scenario, state.round);
                self.planned
                    .push_back(Planned::Commit(round, known.block.id.clone()));
                if scenario.random.below(2) == 0 {
                    self.plan_parts(scenario, &known, round);
                }
                None
            }
            19 => {
                let known = self.pick(scenario)?;
                let round = state.round;
                self.plan_parts(scenario, &known, round);
                None
            }
            20 => {
                let block_id = match self.pick(scenario) {
                    Some(known) if scenario.random.below(3) != 0 => known.block.id.clone(),
                    _ => BlockId::default(),
                };
                Some(Input::PeerMajority {
                    peer: peer(scenario).id,
                    height: state.height - i64::from(scenario.random.below(10) == 0),
                    round: near(scenario, state.round),
                    vote_type: vote_type(scenario),
                    block_id,
                })
            }
            21 => Some(if scenario.random.below(3) == 0 {
                Input::PeerDisconnected(peer(scenario).id)
            } else {
                Input::PeerConnected(peer(scenario).id)
            }),
            22 if !scenario.quiet || scenario.random.below(10) == 0 => {
                Some(Input::TransactionsAvailable)
            }
            23 => {
                scenario.now = scenario
                    .now
                    .plus(scenario.random.below(3000) as i64 * MILLISECOND);
                None
            }
            24 => {
                let message = self.heartbeat(machine, scenario)?;
                Some(self.message(scenario, message))
            }
            25 => {
                let round = state.round + scenario.random.below(2) as i32;
                let mut members = members(&machine.chain().validators);
                let count = scenario.random.below(members.len() + 1);
                members.truncate(count);
                self.planned.extend(
                    members
                        .into_iter()
                        .map(|member| Planned::Skip(round, member)),
                );
                None
            }
            26 => {
                let message = self.certificate(machine, scenario)?;
                Some(self.message(scenario, message))
            }
            27 => {
                if self.sent.is_empty() {
                    return None;
                }
                let index = scenario.random.below(self.sent.len());
                let message = self.sent[index].clone();
                Some(self.message(scenario, message))
            }
            28 if scenario.random.below(40) == 0 => Some(Input::CatchUp {
                height: state.height + scenario.random.below(3) as i64,
            }),
            _ => {
                self.equivocate(machine, scenario);
                None
            }
        }
    }

    fn pick(&self, scenario: &mut Scenario) -> Option<Known> {
        let index = scenario.random.below(self.known.len());
        self.known.get(index).cloned()
    }

    fn plan_parts(&mut self, scenario: &mut Scenario, known: &Known, round: i32) {
        let mut parts: Vec<_> = (0..known.parts.count() as usize)
            .filter_map(|index| known.parts.get(index).cloned())
            .collect();
        if scenario.random.below(3) == 0 {
            parts.reverse();
        }
        let mut planned: Vec<_> = parts
            .into_iter()
            .map(|part| Planned::Part(round, part))
            .collect();
        if let Some(witnesses) = &known.witnesses {
            for index in 0..witnesses.count() as usize {
                if let Some(part) = witnesses.get(index).cloned() {
                    let at = scenario.random.below(planned.len() + 1);
                    planned.insert(at, Planned::WitnessPart(round, part));
                }
            }
        }
        self.planned.extend(planned);
    }

    /// Plans the votes of some validators, mostly for one block.
    fn plan_votes(&mut self, machine: &Machine, scenario: &mut Scenario) {
        let state = machine.state();
        let proposal = state
            .proposal
            .as_ref()
            .map(|proposal| proposal.block_id.clone());
        let block_id = match scenario.random.below(10) {
            0..=5 => proposal.or_else(|| self.pick(scenario).map(|known| known.block.id.clone())),
            6..=7 => self.pick(scenario).map(|known| known.block.id.clone()),
            _ => None,
        }
        .unwrap_or_default();
        let vote_type = if state.step < Step::Prevote {
            VoteType::Prevote
        } else {
            vote_type(scenario)
        };
        let round = near(scenario, state.round);
        let mut members = members(&machine.chain().validators);
        for _ in 0..members.len() {
            let index = scenario.random.below(members.len());
            members.swap(0, index);
        }
        if scenario.random.below(3) == 0 {
            let count = scenario.random.below(members.len() + 1);
            members.truncate(count);
        }
        // A majority for a bad block stops every node, so that is left for a few runs.
        let is_bad = self
            .known
            .iter()
            .any(|known| known.block.id == block_id && !known.good);
        if is_bad && scenario.random.below(60) != 0 {
            members.truncate(members.len().saturating_sub(1) / 3);
        }
        for member in members {
            if Some(member) == scenario.validator && scenario.random.below(20) != 0 {
                continue;
            }
            if scenario.orderly && !self.voted.insert((vote_type, round, member)) {
                continue;
            }
            let block_id = if scenario.random.below(12) == 0 {
                BlockId::default()
            } else {
                block_id.clone()
            };
            self.planned
                .push_back(Planned::Vote(vote_type, round, block_id, member));
        }
    }

    /// Adds evidence for a later block of this node.
    fn equivocate(&mut self, machine: &Machine, scenario: &mut Scenario) {
        let state = machine.state();
        if scenario.random.below(20) != 0 || state.height == machine.chain().initial_height {
            scenario.evidence.clear();
            return;
        }
        let height = state.height - 1;
        let vote = |byte: u8| {
            let part = vec![byte; 32];
            ProtoVote {
                r#type: 1,
                height,
                round: 0,
                block_id: Some(platform_consensus::proto::types::BlockId {
                    hash: part.clone(),
                    part_set_header: Some(platform_consensus::proto::types::PartSetHeader {
                        total: 1,
                        hash: part.clone(),
                    }),
                    state_id: part,
                }),
                validator_pro_tx_hash: machine.chain().validators.validators[0]
                    .pro_tx_hash
                    .to_vec(),
                validator_index: 0,
                block_signature: vec![byte; 96],
                vote_extensions: Vec::new(),
            }
        };
        scenario.evidence = vec![DuplicateVoteEvidence {
            vote_a: Some(vote(1)),
            vote_b: Some(vote(2)),
            total_voting_power: machine.chain().validators.total_power(),
            validator_power: 100,
            timestamp: Some(machine.chain().last_block_time),
        }];
    }

    fn propose(&mut self, machine: &Machine, scenario: &mut Scenario) -> Option<Message> {
        let state = machine.state();
        let chain = machine.chain();
        let round = near(scenario, state.round);
        let proposer = chain.proposer(round).ok()?;
        if Some(proposer) == scenario.validator && scenario.random.below(10) != 0 {
            return None;
        }
        let quorum = scenario.world.quorum_of(&chain.validators)?.clone();
        let repeated = self
            .pick(scenario)
            .filter(|_| scenario.random.below(3) == 0);
        let (known, pol_round) = match repeated {
            Some(known) => {
                let pol_round = scenario.random.below(round as usize + 1) as i32 - 1;
                (known, pol_round)
            }
            None => (self.new_block(machine, scenario, proposer)?, -1),
        };
        let mut proposal = Proposal {
            height: state.height,
            round,
            pol_round,
            block_id: known.block.id.clone(),
            witnesses: known.block.witnesses.clone(),
            timestamp: known.block.time(),
            signature: Vec::new(),
            core_chain_locked_height: known.block.header.core_chain_locked_height,
            core_chain_lock_update: None,
        };
        match scenario.random.below(40) {
            0 => proposal.timestamp = proposal.timestamp.plus(MILLISECOND),
            1 => proposal.core_chain_locked_height += 1,
            2 => proposal.core_chain_locked_height = 3,
            3 => proposal.pol_round = round,
            4 => proposal.block_id.state_id = vec![4; 32],
            5 => proposal.block_id.hash = vec![4; 32],
            6 => proposal.height += 1,
            7 => proposal.witnesses = None,
            8 => {
                proposal.witnesses = Some(PartSetHeader {
                    total: 1 + scenario.random.below(20) as u32,
                    hash: vec![4; 32],
                });
            }
            _ => {}
        }
        let signer = self.signer(scenario, &quorum, proposer);
        proposal.signature = quorum.sign(&signer, &proposal.sign_item(&chain.chain_id))?;
        if scenario.random.below(8) != 0 {
            self.plan_parts(scenario, &known, round);
        }
        if pol_round >= 0 && known.good && scenario.random.below(3) != 0 {
            // The prevotes the proposal rests on, which this node may not have seen.
            for member in members(&chain.validators) {
                let vote =
                    Planned::Vote(VoteType::Prevote, pol_round, known.block.id.clone(), member);
                self.planned.push_back(vote);
            }
        }
        Some(Message::Proposal(proposal))
    }

    /// Mostly the member itself, and now and then another one that signs in its place.
    fn signer(&self, scenario: &mut Scenario, quorum: &Quorum, member: [u8; 32]) -> [u8; 32] {
        if scenario.random.below(40) == 0 {
            let index = scenario.random.below(quorum.set.validators.len());
            quorum.set.validators[index].pro_tx_hash
        } else {
            member
        }
    }

    fn new_block(
        &mut self,
        machine: &Machine,
        scenario: &mut Scenario,
        proposer: [u8; 32],
    ) -> Option<Known> {
        let chain = machine.chain();
        let initial = machine.state().height == chain.initial_height;
        let empty = Commit::empty();
        let last_commit = if initial {
            &empty
        } else {
            machine.state().last_commit.as_deref()?
        };
        let time = if initial && scenario.random.below(20) != 0 {
            chain.last_block_time.into()
        } else if scenario.world.is_at_edges() && scenario.random.below(3) != 0 {
            let round = machine.state().round;
            scenario
                .now
                .plus(time_at_edge(&mut scenario.random, chain, round))
        } else {
            let offset = match scenario.random.below(20) {
                0 => -40_000,
                1..=2 => 400 + scenario.random.below(400) as i64,
                _ => -(scenario.random.below(300) as i64),
            };
            scenario.now.plus(offset * MILLISECOND)
        };
        let transactions = scenario.transactions(false, chain.params.allows_witnesses());
        let lock = (scenario.random.below(4) == 0).then(|| {
            let ahead = scenario.random.below(4) as u32;
            core_chain_lock(chain.last_core_chain_locked_height + ahead)
        });
        let app = scenario.app.clone();
        let (block, parts) = app
            .block(
                &mut scenario.world,
                &Bls,
                chain,
                proposer,
                time,
                last_commit,
                transactions,
                lock,
            )
            .ok()?;
        let world = &mut scenario.world;
        let good = chain.validate_block(&Bls, &block).is_ok()
            && (!world.is_at_edges() || app.fits(world, chain, &block))
            && !block
                .transactions
                .iter()
                .any(|tx| tx.starts_with(b"reject") || tx.starts_with(b"unknown"));
        let witnesses = block.witnesses.as_ref();
        let witnesses = witnesses.and_then(|_| witness_parts(&block.transactions));
        let known = Known {
            block,
            parts,
            witnesses: witnesses.map(Arc::new),
            good,
        };
        self.known.push(known.clone());
        Some(known)
    }

    fn carry_out(
        &mut self,
        machine: &Machine,
        scenario: &mut Scenario,
        planned: Planned,
    ) -> Option<Message> {
        let chain = machine.chain();
        let height = machine.state().height;
        let quorum = scenario.world.quorum_of(&chain.validators)?.clone();
        Some(match planned {
            Planned::Part(round, part) => {
                let part = damaged_at_times(scenario, part)?;
                Message::BlockPart {
                    height,
                    round,
                    part,
                }
            }
            Planned::WitnessPart(round, part) => {
                let part = damaged_at_times(scenario, part)?;
                Message::WitnessPart {
                    height,
                    round,
                    part,
                }
            }
            Planned::Vote(vote_type, round, block_id, member) => {
                let extends = vote_type == VoteType::Precommit && !block_id.is_nil();
                let mut extensions = if extends {
                    scenario.app.vote_extensions(&block_id.hash, height, round)
                } else {
                    Vec::new()
                };
                if extends && scenario.random.below(20) == 0 {
                    match extensions.first_mut() {
                        Some(extension) => extension.extension[0] ^= 1,
                        None => {
                            extensions =
                                ALWAYS_EXTENDS.vote_extensions(&block_id.hash, height, round)
                        }
                    }
                }
                let mut vote = quorum.vote(
                    &chain.chain_id,
                    &member,
                    vote_type,
                    (height, round),
                    &block_id,
                    extensions,
                )?;
                self.damage(scenario, &quorum, &mut vote);
                Message::Vote(Arc::new(vote))
            }
            Planned::Skip(round, member) => {
                let signer = self.signer(scenario, &quorum, member);
                let mut vote = RoundSkipVote {
                    height,
                    round,
                    pro_tx_hash: member,
                    index: quorum.set.index_of(&member)? as i32
                        + i32::from(scenario.random.below(60) == 0),
                    signature: Vec::new(),
                };
                vote.signature = quorum.sign(&signer, &vote.sign_item(&chain.chain_id))?;
                Message::RoundSkipVote(vote)
            }
            Planned::Commit(round, block_id) => {
                let mut extensions = scenario.app.vote_extensions(&block_id.hash, height, round);
                if scenario.random.below(6) == 0 {
                    match extensions.first_mut() {
                        Some(extension) => extension.extension[0] ^= 1,
                        None => {
                            extensions =
                                ALWAYS_EXTENDS.vote_extensions(&block_id.hash, height, round)
                        }
                    }
                }
                let mut block_id = block_id;
                match scenario.random.below(40) {
                    0 => block_id.state_id = vec![8; 32],
                    1 => block_id.hash = vec![8; 32],
                    _ => {}
                }
                let height = height - i64::from(scenario.random.below(30) == 0);
                let mut commit =
                    quorum.commit(&chain.chain_id, (height, round), &block_id, extensions)?;
                match scenario.random.below(50) {
                    0 => commit.threshold_block_signature[90] ^= 1,
                    1 => commit.quorum_hash = vec![3; 32],
                    2 => commit.round += 1,
                    _ => {}
                }
                Message::Commit(Arc::new(commit))
            }
        })
    }

    fn damage(&self, scenario: &mut Scenario, quorum: &Quorum, vote: &mut Vote) {
        match scenario.random.below(120) {
            0 => vote.signature[50] ^= 1,
            1 => vote.index += 1,
            2 => vote.height -= 1,
            3 => vote.index = quorum.set.validators.len() as i32,
            4 => {
                if let Some(extension) = vote.extensions.first_mut() {
                    extension.signature[50] ^= 1;
                }
            }
            5 => vote.pro_tx_hash = [7; 32],
            _ => {}
        }
    }

    fn heartbeat(&mut self, machine: &Machine, scenario: &mut Scenario) -> Option<Message> {
        let chain = machine.chain();
        let round = near(scenario, machine.state().round);
        let quorum = scenario.world.quorum_of(&chain.validators)?.clone();
        let proposer = chain.proposer(round).ok()?;
        let signer = self.signer(scenario, &quorum, proposer);
        let age = scenario.random.below(8_000) as i64 - 1_000;
        let mut heartbeat = ProposerHeartbeat {
            height: machine.state().height,
            round,
            sequence: scenario.now.millis() as u64,
            pro_tx_hash: if scenario.random.below(30) == 0 {
                [3; 32]
            } else {
                proposer
            },
            timestamp: scenario.now.plus(-age * MILLISECOND),
            signature: Vec::new(),
        };
        heartbeat.signature = quorum.sign(&signer, &heartbeat.sign_item(&chain.chain_id))?;
        Some(Message::ProposerHeartbeat(heartbeat))
    }

    fn sign_heartbeat(&mut self, machine: &Machine, scenario: &mut Scenario) -> Option<Input> {
        let announcement = self.announcement?;
        let chain = machine.chain();
        let member = scenario.validator?;
        let quorum = scenario.world.quorum_of(&chain.validators)?;
        let mut heartbeat = ProposerHeartbeat {
            height: announcement.height,
            round: announcement.round,
            sequence: scenario.now.millis() as u64,
            pro_tx_hash: member,
            timestamp: scenario.now,
            signature: Vec::new(),
        };
        heartbeat.signature = quorum.sign(&member, &heartbeat.sign_item(&chain.chain_id))?;
        Some(Input::HeartbeatSigned {
            generation: announcement.generation - u64::from(scenario.random.below(10) == 0),
            heartbeat,
        })
    }

    fn sign_skip(&mut self, machine: &Machine, scenario: &mut Scenario) -> Option<Input> {
        let silence = self.signing.take()?;
        let chain = machine.chain();
        let member = scenario.validator?;
        let signature = match scenario.random.below(8) {
            0 => SkipSignature::Failed,
            1 => SkipSignature::Unsupported,
            _ => {
                let quorum = scenario.world.quorum_of(&chain.validators)?;
                let vote = RoundSkipVote {
                    height: silence.height,
                    round: silence.round,
                    pro_tx_hash: member,
                    index: 0,
                    signature: Vec::new(),
                };
                match quorum.sign(&member, &vote.sign_item(&chain.chain_id)) {
                    Some(signature) => SkipSignature::Signed(signature),
                    None => SkipSignature::Failed,
                }
            }
        };
        Some(Input::RoundSkipSigned { silence, signature })
    }

    fn certificate(&mut self, machine: &Machine, scenario: &mut Scenario) -> Option<Message> {
        if scenario.random.below(4) != 0 {
            return None;
        }
        let chain = machine.chain();
        let quorum = scenario.world.quorum_of(&chain.validators)?.clone();
        let height = machine.state().height;
        let round = near(scenario, machine.state().round);
        let mut certificate = RoundSkipCertificate {
            height,
            round,
            quorum_hash: quorum.set.quorum_hash,
            signature: Vec::new(),
        };
        certificate.signature = quorum.sign_together(&certificate.sign_item(&chain.chain_id));
        match scenario.random.below(12) {
            0 => certificate.signature[7] ^= 1,
            1 => certificate.quorum_hash = [1; 32],
            _ => {}
        }
        Some(Message::RoundSkipCertificate(certificate))
    }
}

fn pick(random: &mut Random, values: &[i64]) -> i64 {
    values[random.below(values.len())]
}

/// Parameters from a nanosecond to what nearly overflows, and those that an old chain left
/// unset.
fn at_edges(params: &mut ConsensusParams, random: &mut Random) {
    let delays = [
        32 * SECOND,
        MILLISECOND,
        200 * MILLISECOND,
        2 * SECOND,
        12 * SECOND,
        1,
    ];
    params.message_delay = pick(random, &delays);
    params.precision = pick(
        random,
        &[500 * MILLISECOND, 1, MILLISECOND, 505 * MILLISECOND],
    );
    params.propose = pick(random, &[30 * SECOND, MILLISECOND, 3 * SECOND, 1]);
    params.propose_delta = pick(random, &[SECOND, 1, i64::MAX / 8, 500 * MILLISECOND]);
    params.vote = pick(random, &[2 * SECOND, MILLISECOND, 1]);
    params.vote_delta = pick(random, &[500 * MILLISECOND, 1, i64::MAX / 8]);
    let is_old = !params.commits_to_all();
    if is_old && random.below(6) == 0 {
        match random.below(4) {
            0 => params.message_delay = 0,
            1 => params.precision = 0,
            2 => (params.propose, params.propose_delta) = (0, 0),
            _ => (params.vote, params.vote_delta) = (0, 0),
        }
    }
    if params.proposer_liveness() {
        // Only a chain that does not commit to all parameters can leave one of the two unset.
        let both = [
            (SECOND, 5 * SECOND),
            (300 * MILLISECOND, 400 * MILLISECOND),
            (2 * SECOND, 30 * SECOND),
            (0, 8 * SECOND),
            (2 * SECOND, 0),
            (0, 0),
            (0, 4),
        ];
        let index = random.below(if is_old { both.len() } else { 3 });
        (params.proposer_heartbeat, params.proposer_silence) = both[index];
    }
}

/// How far from now a block's time is: within a nanosecond or a millisecond of the earliest and
/// the latest time a proposal of the round may have, or somewhere in between.
fn time_at_edge(random: &mut Random, chain: &ChainState, round: i32) -> i64 {
    let params = chain.params.in_effect();
    let doublings =
        (round.max(0) as u32 / 10).min(params.message_delay.leading_zeros().saturating_sub(1));
    let late = (params.message_delay << doublings).saturating_add(params.precision);
    let around = pick(random, &[-1, 0, 1, MILLISECOND, -MILLISECOND]);
    let offset = match random.below(6) {
        0..=1 => -late,
        2..=3 => params.precision,
        4 => -(random.below(1000) as i64 * (late / 1000).max(1)),
        _ => -late / 2,
    };
    offset.saturating_add(around)
}

fn damaged_at_times(scenario: &mut Scenario, part: Arc<Part>) -> Option<Arc<Part>> {
    if scenario.random.below(60) != 0 {
        return Some(part);
    }
    let mut damaged = part.to_proto().clone();
    damaged.bytes.push(1);
    Part::from_proto(damaged).ok().map(Arc::new)
}

fn members(validators: &platform_consensus::ValidatorSet) -> Vec<[u8; 32]> {
    validators
        .validators
        .iter()
        .map(|validator| validator.pro_tx_hash)
        .collect()
}

fn peer(scenario: &mut Scenario) -> Peer {
    let number = scenario.random.below(5);
    Peer {
        id: format!("peer{number}"),
        connection: number as u64 + 1,
    }
}

fn vote_type(scenario: &mut Scenario) -> VoteType {
    if scenario.random.below(2) == 0 {
        VoteType::Prevote
    } else {
        VoteType::Precommit
    }
}

/// Mostly the round itself, and now and then one around it.
fn near(scenario: &mut Scenario, round: i32) -> i32 {
    match scenario.random.below(16) {
        0 => round + 1,
        1 => round + 1 + scenario.random.below(5) as i32,
        2 => (round - 1).max(0),
        3 if scenario.world.is_at_edges() && scenario.random.below(4) == 0 => {
            match scenario.random.below(4) {
                0 => round.saturating_add(10 * (1 + scenario.random.below(7) as i32)),
                1..=2 => round.saturating_add(100 + scenario.random.below(400) as i32),
                // Where the time a proposal may take doubles for the first time.
                _ => 9 + scenario.random.below(3) as i32,
            }
        }
        _ => round,
    }
}
