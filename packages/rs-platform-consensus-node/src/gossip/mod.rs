//! Tells peers what this node has of the current height, and sends them what they lack.
//!
//! [`Gossip`] only decides. It gets the peers' messages, a [`View`] of the state machine after
//! every step, and a tick now and then; what it sends goes through a [`Wire`].

mod peer;

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::Arc;

use platform_consensus::machine::{Input, Machine, Output, Peer, RoundState, Step};
use platform_consensus::proto::consensus as pb;
use platform_consensus::proto::consensus::message::Sum;
use platform_consensus::{
    is_order_chain, BitArray, BlockId, ChainState, Commit, ConsensusError, HeightVoteSet, Message,
    PartSetHeader, ProposerHeartbeat, Time, Vote, VoteSet, VoteType, BLOCK_PART_SIZE,
    MAX_VOTE_EXTENSIONS, SECOND,
};
use rand::rngs::StdRng;
use rand::seq::IteratorRandom;
use rand::SeedableRng;

pub(crate) use self::peer::Budget;
pub use self::peer::PeerRound;

use self::peer::PeerState;
use crate::store::{BlockMeta, Store};

/// The channel of the peers' states, and of the messages about silent proposers.
pub const STATE_CHANNEL: u8 = 0x20;
/// The channel of proposals and block parts.
pub const DATA_CHANNEL: u8 = 0x21;
/// The channel of votes and commits.
pub const VOTE_CHANNEL: u8 = 0x22;
/// The channel of answers to claimed majorities.
pub const VOTE_SET_CHANNEL: u8 = 0x23;

/// How far around the current round heartbeats are passed on.
const ROUNDS_AHEAD: i32 = 4;
const MAX_VOTES: usize = 10_000;
const MAX_BLOCK_SIZE: usize = 104_857_600;
const MAX_PARTS: usize = MAX_BLOCK_SIZE / BLOCK_PART_SIZE + 1;
/// What a claim, or a message about a silent proposer, costs of what a peer may send.
const DEAR: f64 = 100.0;
const PROPOSAL_COST: f64 = 5.0;

/// The times between two messages, in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GossipSettings {
    /// How often to look for something to send to a peer.
    pub interval: i64,
    /// How often to repeat what a peer may have missed.
    pub repeat_interval: i64,
    /// How long to collect what this node counted before it tells the peers, from consensus
    /// version 5 on. With 0, and before, they hear of each vote at once.
    pub vote_interval: i64,
}

impl Default for GossipSettings {
    fn default() -> Self {
        Self {
            interval: 100,
            repeat_interval: 2000,
            vote_interval: 50,
        }
    }
}

/// What the state machine has, as of its last step.
#[derive(Debug, Clone)]
pub struct View {
    /// The current height and round.
    pub state: RoundState,
    /// The votes.
    pub votes: HeightVoteSet,
    /// The chain so far.
    pub chain: Arc<ChainState>,
    /// Who proposes in the current round, when that is known.
    pub proposer: Option<[u8; 32]>,
}

impl View {
    /// What a state machine has now.
    pub fn of(machine: &Machine) -> Self {
        Self {
            state: machine.state().clone(),
            votes: machine.votes().clone(),
            chain: machine.chain().clone(),
            proposer: machine.current_proposer(),
        }
    }

    fn is_validator(&self, pro_tx_hash: &[u8]) -> bool {
        self.chain.validators.index_of(pro_tx_hash).is_some()
    }

    fn skips_rounds(&self) -> bool {
        self.chain.params.proposer_liveness() && self.chain.validators.round_skips_provable()
    }
}

/// The way to the peers.
pub trait Wire {
    /// Sends a message, or gives `false` when the peer has too many waiting.
    fn send(&mut self, peer: &str, channel: u8, message: Sum) -> bool;
}

/// Something a peer did wrong.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Fault {
    /// No honest peer sends this.
    #[error("an invalid message: {0}")]
    Invalid(String),
    /// This can happen, but not often.
    #[error("an odd message: {0}")]
    Odd(&'static str),
}

impl From<ConsensusError> for Fault {
    fn from(error: ConsensusError) -> Self {
        Self::Invalid(error.to_string())
    }
}

/// Decides what to tell the peers.
pub struct Gossip {
    settings: GossipSettings,
    /// This node's masternode, when it is one.
    validator: Option<[u8; 32]>,
    store: Store,
    view: Option<Arc<View>>,
    peers: BTreeMap<String, PeerState>,
    random: StdRng,
    is_urgent: bool,
    /// The votes that the peers did not hear of yet, and when they will.
    counted: BTreeMap<(i64, i32, VoteType), BTreeSet<usize>>,
    next_counted: i64,
}

fn round_step(state: &RoundState, now: Time) -> Sum {
    Sum::NewRoundStep(pb::NewRoundStep {
        height: state.height,
        round: state.round,
        step: state.step as u32,
        seconds_since_start_time: now.since(state.start_time) / SECOND,
        last_commit_round: state.last_commit.as_ref().map_or(-1, |commit| commit.round),
    })
}

fn valid_block(state: &RoundState) -> Option<Sum> {
    let parts = state.proposal_parts.as_ref()?;
    let is_commit = state.step == Step::ApplyCommit
        || state.commit.as_ref().is_some_and(|commit| {
            commit.height == state.height && commit.block_id.part_set_header == *parts.header()
        });
    let witnesses = state.witnesses.as_ref();
    let witnesses = witnesses.and_then(|sidecar| sidecar.parts.as_ref());
    Some(Sum::NewValidBlock(pb::NewValidBlock {
        height: state.height,
        round: state.round,
        block_part_set_header: Some(parts.header().to_proto()),
        block_parts: Some(parts.present().to_proto()),
        is_commit,
        witness_part_set_header: witnesses.map(|parts| parts.header().to_proto()),
        witness_parts: witnesses.map(|parts| parts.present().to_proto()),
    }))
}

fn sum_of(message: &Message) -> Option<Sum> {
    message.to_proto().sum
}

/// How many signatures of extensions a message comes with.
fn extensions_of(message: &Sum) -> usize {
    match message {
        Sum::Vote(pb::Vote { vote: Some(vote) }) => vote.vote_extensions.len(),
        Sum::Commit(pb::Commit {
            commit: Some(commit),
        }) => commit.threshold_vote_extensions.len(),
        _ => 0,
    }
}

/// What a vote costs of what a peer takes: the signatures it has to verify.
fn cost_of(vote: &Vote) -> f64 {
    (1 + vote.extensions.len()) as f64
}

fn no_negatives(height: i64, round: i32) -> Result<(), Fault> {
    if height < 0 || round < 0 {
        return Err(Fault::Invalid("a negative number".to_string()));
    }
    Ok(())
}

fn bits(bits: Option<&platform_consensus::proto::libs::bits::BitArray>) -> Result<BitArray, Fault> {
    let bits = bits.map_or_else(|| Ok(BitArray::default()), BitArray::from_proto)?;
    if bits.size() > MAX_VOTES {
        return Err(Fault::Invalid("too many votes".to_string()));
    }
    Ok(bits)
}

impl Gossip {
    /// The gossip of a node. The seed decides which of the missing votes and parts go first.
    pub fn new(
        settings: GossipSettings,
        validator: Option<[u8; 32]>,
        store: Store,
        seed: u64,
    ) -> Self {
        Self {
            settings,
            validator,
            store,
            view: None,
            peers: BTreeMap::new(),
            random: StdRng::seed_from_u64(seed),
            is_urgent: false,
            counted: BTreeMap::new(),
            next_counted: 0,
        }
    }

    /// Takes in what the state machine has after a step. Before the first one the node syncs, and
    /// only listens.
    pub fn follow(&mut self, view: Arc<View>, now: i64) {
        self.view = Some(view);
        for peer in self.peers.values_mut() {
            peer.hurry(now);
        }
        self.is_urgent = true;
    }

    /// Whether something is to be sent without waiting for the next tick.
    pub fn is_urgent(&self) -> bool {
        self.is_urgent
    }

    /// What the state machine had after its last step.
    pub fn view(&self) -> Option<&Arc<View>> {
        self.view.as_ref()
    }

    /// A peer connected. The times here and below are in milliseconds, from any fixed moment.
    pub fn peer_up(&mut self, peer: String, pro_tx_hash: Vec<u8>, now: i64) {
        self.peers.insert(peer, PeerState::new(pro_tx_hash, now));
    }

    /// A peer is gone.
    pub fn peer_down(&mut self, peer: &str) {
        self.peers.remove(peer);
    }

    /// Handles a peer's message. Gives what the state machine has to hear.
    pub fn receive(
        &mut self,
        from: &Peer,
        message: Sum,
        received: Time,
        now: i64,
        wire: &mut dyn Wire,
    ) -> Result<Option<Input>, Fault> {
        let Some(peer) = self.peers.get_mut(&from.id) else {
            return Ok(None);
        };
        let is_paid = match &message {
            Sum::Vote(_) | Sum::Commit(_) => {
                let extensions = extensions_of(&message);
                // Such a message is odd, but a later version may allow it.
                extensions <= MAX_VOTE_EXTENSIONS
                    && peer.extension_budget.spend(extensions as f64, now)
                    && peer.vote_budget.spend(1.0, now)
            }
            Sum::Proposal(_) => peer.data_budget.spend(PROPOSAL_COST, now),
            Sum::BlockPart(_) | Sum::WitnessPart(_) | Sum::ProposalPol(_) => {
                peer.data_budget.spend(1.0, now)
            }
            Sum::VoteSetMaj23(_)
            | Sum::ProposerHeartbeat(_)
            | Sum::RoundSkipVote(_)
            | Sum::RoundSkipCertificate(_) => peer.state_budget.spend(DEAR, now),
            _ => peer.state_budget.spend(1.0, now),
        };
        if !is_paid {
            return Ok(None);
        }
        let message = match message {
            Sum::NewRoundStep(message) => {
                self.hear_step(from, &message, now)?;
                return Ok(None);
            }
            Sum::NewValidBlock(message) => {
                self.hear_valid_block(from, &message)?;
                return Ok(None);
            }
            Sum::HasCommit(message) => {
                no_negatives(message.height, message.round)?;
                peer.says_committed(message.height, message.round);
                return Ok(None);
            }
            Sum::HasVote(message) => {
                no_negatives(message.height, message.round)?;
                let vote_type = VoteType::try_from(message.r#type)?;
                let index = usize::try_from(message.index)
                    .map_err(|_| Fault::Invalid("a negative number".to_string()))?;
                if !peer.has_vote(message.height, message.round, vote_type, index) {
                    return Err(Fault::Odd("a vote of no validator"));
                }
                return Ok(None);
            }
            Sum::HasVotes(message) => {
                no_negatives(message.height, message.round)?;
                let vote_type = VoteType::try_from(message.r#type)?;
                let votes = bits(message.votes.as_ref())?;
                for index in votes.ones() {
                    if !peer.has_vote(message.height, message.round, vote_type, index) {
                        return Err(Fault::Odd("a vote of no validator"));
                    }
                }
                return Ok(None);
            }
            Sum::ProposalPol(message) => {
                no_negatives(message.height, message.proposal_pol_round)?;
                let votes = bits(message.proposal_pol.as_ref())?;
                if votes.size() == 0 {
                    return Err(Fault::Invalid("a proposal for no votes".to_string()));
                }
                peer.has_pol(message.height, message.proposal_pol_round, votes);
                return Ok(None);
            }
            Sum::VoteSetMaj23(message) => return self.hear_claim(from, &message, now, wire),
            Sum::VoteSetBits(message) => {
                self.hear_votes(from, &message)?;
                return Ok(None);
            }
            message => Message::from_proto(&pb::Message { sum: Some(message) })?,
        };
        let Some((message, view)) = message.zip(self.view.as_ref()) else {
            return Ok(None);
        };
        match &message {
            Message::Proposal(proposal) => {
                let is_current = proposal.height == view.state.height;
                peer.has_proposal(proposal, is_current.then_some(&view.chain.params));
            }
            Message::BlockPart {
                height,
                round,
                part,
            } => peer.has_part(*height, *round, part.index()),
            Message::WitnessPart {
                height,
                round,
                part,
            } => {
                if !view.chain.params.commits_to_all() {
                    return Err(Fault::Odd("witnesses before any block has them"));
                }
                peer.has_witness_part(*height, *round, part.index());
            }
            Message::Commit(commit) => peer.has_commit(commit),
            Message::RoundSkipCertificate(certificate) => {
                peer.has_round_skip(certificate.height, certificate.round);
            }
            Message::Vote(vote) => {
                // Who does not vote waits for the commit.
                if !self.validator.is_some_and(|own| view.is_validator(&own)) {
                    return Ok(None);
                }
                let height = view.state.height;
                peer.expect_votes(height, view.chain.validators.validators.len());
                let Ok(index) = usize::try_from(vote.index) else {
                    return Err(Fault::Invalid("a negative number".to_string()));
                };
                if !peer.has_vote(vote.height, vote.round, vote.vote_type, index) {
                    return Err(Fault::Odd("a vote of no validator"));
                }
                // Anybody can send a good vote again with other extensions.
                let votes = view.votes.get(vote.round, vote.vote_type);
                if vote.height == height
                    && votes.is_some_and(|votes| votes.same_vote(vote).is_some())
                {
                    return Ok(None);
                }
            }
            Message::ProposerHeartbeat(_) | Message::RoundSkipVote(_) => {}
        }
        Ok(Some(Input::Message {
            message,
            from: Some(from.clone()),
            received,
        }))
    }

    fn hear_step(
        &mut self,
        from: &Peer,
        message: &pb::NewRoundStep,
        now: i64,
    ) -> Result<(), Fault> {
        no_negatives(message.height, message.round)?;
        let step = u8::try_from(message.step)
            .ok()
            .and_then(|step| Step::try_from(step).ok())
            .ok_or_else(|| Fault::Invalid("an unknown step".to_string()))?;
        if message.last_commit_round < -1 {
            return Err(Fault::Invalid("a negative number".to_string()));
        }
        if let Some(view) = &self.view {
            let initial = view.chain.initial_height;
            let is_first = message.height == initial;
            if message.height < initial || is_first != (message.last_commit_round < 0) {
                // Ordering ahead can end and start again, and a peer be in another stretch of it.
                if is_order_chain(&view.chain.chain_id) {
                    return Ok(());
                }
                return Err(Fault::Odd("a height the chain does not have"));
            }
        }
        if let Some(peer) = self.peers.get_mut(&from.id) {
            if peer.enter(message.height, message.round, step) {
                peer.hurry(now);
                self.is_urgent = true;
            }
        }
        Ok(())
    }

    fn hear_valid_block(&mut self, from: &Peer, message: &pb::NewValidBlock) -> Result<(), Fault> {
        no_negatives(message.height, message.round)?;
        let parts = bits(message.block_parts.as_ref())?;
        let header = message.block_part_set_header.clone().unwrap_or_default();
        let is_fit = parts.size() == header.total as usize
            && (1..=MAX_PARTS).contains(&parts.size())
            && [0, 32].contains(&header.hash.len());
        if !is_fit {
            return Err(Fault::Invalid("the parts of no block".to_string()));
        }
        let has_witnesses = self
            .view
            .as_ref()
            .is_some_and(|view| view.chain.params.commits_to_all());
        let witnesses = match &message.witness_part_set_header {
            _ if !has_witnesses => None,
            None if message.witness_parts.is_some() => {
                return Err(Fault::Invalid("the parts of no witnesses".to_string()))
            }
            None => None,
            Some(header) => {
                let parts = bits(message.witness_parts.as_ref())?;
                let is_fit = parts.size() == header.total as usize
                    && (1..=MAX_PARTS).contains(&parts.size())
                    && header.hash.len() == 32;
                if !is_fit {
                    return Err(Fault::Invalid("the parts of no witnesses".to_string()));
                }
                Some((PartSetHeader::from_proto(header), parts))
            }
        };
        if let Some(peer) = self.peers.get_mut(&from.id) {
            let is_same_round = message.is_commit || peer.at.round == message.round;
            if peer.at.height == message.height && is_same_round {
                peer.collects(PartSetHeader::from_proto(&header), parts);
                peer.at.witnesses = witnesses;
            }
        }
        Ok(())
    }

    /// Handles a claim that a block has a majority, and answers with the votes this node has for
    /// it.
    fn hear_claim(
        &mut self,
        from: &Peer,
        message: &pb::VoteSetMaj23,
        now: i64,
        wire: &mut dyn Wire,
    ) -> Result<Option<Input>, Fault> {
        no_negatives(message.height, message.round)?;
        let vote_type = VoteType::try_from(message.r#type)?;
        let block_id = BlockId::from_proto(message.block_id.as_ref())?;
        if !block_id.is_nil() && !block_id.is_complete() {
            return Err(Fault::Invalid(
                "a claim for an incomplete block".to_string(),
            ));
        }
        let (height, round) = (message.height, message.round);
        let Some(view) = self
            .view
            .as_ref()
            .filter(|view| view.state.height == height)
        else {
            return Ok(None);
        };
        let ours = view
            .votes
            .get(round, vote_type)
            .and_then(|votes| votes.present_for(&block_id))
            .cloned()
            .unwrap_or_default();
        let claim = (height, round, vote_type, block_id.clone());
        let interval = self.settings.repeat_interval;
        let Some(peer) = self.peers.get_mut(&from.id) else {
            return Ok(None);
        };
        if peer.wants_answer(claim, ours.ones().count(), now, interval) {
            let answer = Sum::VoteSetBits(pb::VoteSetBits {
                height,
                round,
                r#type: message.r#type,
                block_id: message.block_id.clone(),
                votes: Some(ours.to_proto()),
            });
            wire.send(&from.id, VOTE_SET_CHANNEL, answer);
        }
        Ok(Some(Input::PeerMajority {
            peer: from.id.clone(),
            height,
            round,
            vote_type,
            block_id,
        }))
    }

    fn hear_votes(&mut self, from: &Peer, message: &pb::VoteSetBits) -> Result<(), Fault> {
        no_negatives(message.height, message.round)?;
        let vote_type = VoteType::try_from(message.r#type)?;
        let block_id = BlockId::from_proto(message.block_id.as_ref())?;
        let said = bits(message.votes.as_ref())?;
        let empty = BitArray::default();
        let ours = self
            .view
            .as_ref()
            .filter(|view| view.state.height == message.height)
            .map(|view| {
                view.votes
                    .get(message.round, vote_type)
                    .and_then(|votes| votes.present_for(&block_id))
                    .unwrap_or(&empty)
            });
        if let Some(peer) = self.peers.get_mut(&from.id) {
            peer.has_votes((message.height, message.round, vote_type), &said, ours);
        }
        Ok(())
    }

    /// Tells the peers what the state machine wants them to hear. Gives whether the output was
    /// for the peers.
    pub fn announce(&mut self, output: &Output, now: Time, wire: &mut dyn Wire) -> bool {
        let sum = match output {
            Output::NewRoundStep {
                height,
                round,
                step,
                start_time,
                last_commit_round,
            } => Some(Sum::NewRoundStep(pb::NewRoundStep {
                height: *height,
                round: *round,
                step: *step as u32,
                seconds_since_start_time: now.since(*start_time) / SECOND,
                last_commit_round: *last_commit_round,
            })),
            Output::NewValidBlock {
                height,
                round,
                step: _,
                part_set_header,
                parts,
                is_commit,
                witnesses,
                is_event: _,
            } => Some(Sum::NewValidBlock(pb::NewValidBlock {
                height: *height,
                round: *round,
                block_part_set_header: Some(part_set_header.to_proto()),
                block_parts: Some(parts.to_proto()),
                is_commit: *is_commit,
                witness_part_set_header: witnesses.as_ref().map(|(header, _)| header.to_proto()),
                witness_parts: witnesses.as_ref().map(|(_, parts)| parts.to_proto()),
            })),
            Output::HasVote(vote) if self.collects_votes() => {
                let set = (vote.height, vote.round, vote.vote_type);
                self.counted
                    .entry(set)
                    .or_default()
                    .insert(vote.index as usize);
                None
            }
            Output::HasVote(vote) => Some(Sum::HasVote(pb::HasVote {
                height: vote.height,
                round: vote.round,
                r#type: vote.vote_type.into(),
                index: vote.index,
            })),
            Output::HasCommit(commit) => Some(Sum::HasCommit(pb::HasCommit {
                height: commit.height,
                round: commit.round,
            })),
            Output::Broadcast(Message::ProposerHeartbeat(heartbeat)) => {
                self.send_heartbeat(heartbeat, None, wire);
                None
            }
            Output::Relay(Message::ProposerHeartbeat(heartbeat), from) => {
                self.send_heartbeat(heartbeat, from.as_ref(), wire);
                None
            }
            Output::Broadcast(message) | Output::Relay(message, _) => sum_of(message),
            _ => return false,
        };
        if let Some(sum) = sum {
            for peer in self.peers.keys() {
                wire.send(peer, STATE_CHANNEL, sum.clone());
            }
        }
        true
    }

    fn collects_votes(&self) -> bool {
        let view = self.view.as_ref();
        self.settings.vote_interval > 0
            && view.is_some_and(|view| view.chain.params.fixes_validators())
    }

    /// Tells the peers at once of all votes that were counted lately. One message for each vote
    /// would be more than all else together where many validators vote.
    fn announce_counted(&mut self, view: &View, now: i64, wire: &mut dyn Wire) {
        if self.counted.is_empty() || now < self.next_counted {
            return;
        }
        self.next_counted = now + self.settings.vote_interval;
        for ((height, round, vote_type), indices) in std::mem::take(&mut self.counted) {
            // Whoever is still at an earlier height hears of the commit.
            if height != view.state.height {
                continue;
            }
            let mut votes = BitArray::new(view.chain.validators.validators.len());
            for index in indices {
                votes.set(index, true);
            }
            let message = Sum::HasVotes(pb::HasVotes {
                height,
                round,
                r#type: vote_type.into(),
                votes: Some(votes.to_proto()),
            });
            for (id, peer) in &self.peers {
                if peer.at.height == height {
                    wire.send(id, STATE_CHANNEL, message.clone());
                }
            }
        }
    }

    /// Sends a heartbeat to the validators in rounds nearby.
    fn send_heartbeat(
        &self,
        heartbeat: &ProposerHeartbeat,
        from: Option<&Peer>,
        wire: &mut dyn Wire,
    ) {
        let Some(view) = &self.view else { return };
        let Some(sum) = sum_of(&Message::ProposerHeartbeat(heartbeat.clone())) else {
            return;
        };
        for (id, peer) in &self.peers {
            let is_near = peer.at.height == heartbeat.height
                && i64::from(peer.at.round).abs_diff(heartbeat.round.into()) <= ROUNDS_AHEAD as u64;
            let is_sender = from.is_some_and(|from| from.id == *id);
            if is_near && !is_sender && view.is_validator(&peer.pro_tx_hash) {
                wire.send(id, STATE_CHANNEL, sum.clone());
            }
        }
    }

    /// Sends the peers what they lack. An error comes from the store.
    pub fn tick(&mut self, time: Time, now: i64, wire: &mut dyn Wire) -> io::Result<()> {
        let Some(view) = self.view.clone() else {
            return Ok(());
        };
        self.is_urgent = false;
        self.announce_counted(&view, now, wire);
        let is_due = |peer: &PeerState| {
            let next = [
                peer.next_own,
                peer.next_relay,
                peer.next_gossip,
                peer.next_query,
            ];
            next.iter().any(|next| *next <= now)
        };
        if !self.peers.values().any(is_due) {
            return Ok(());
        }
        let blocks = self.store.range()?;
        for (id, peer) in self.peers.iter_mut().filter(|(_, peer)| is_due(peer)) {
            let mut turn = Turn {
                view: &view,
                store: &self.store,
                first_block: blocks.map(|(first, _)| first),
                id,
                is_validator: view.is_validator(&peer.pro_tx_hash),
                own: self.validator,
                peer,
                random: &mut self.random,
                now,
                repeat_interval: self.settings.repeat_interval,
                wire,
            };
            if turn.peer.next_query <= now {
                turn.peer.next_query = now + self.settings.repeat_interval;
                turn.repeat(time)?;
            }
            if turn.peer.next_own <= now {
                turn.peer.next_own = i64::MAX;
                turn.send_own(self.validator)?;
            }
            if turn.peer.next_gossip <= now {
                turn.peer.next_gossip = now + self.settings.interval;
                turn.peer.next_relay = i64::MAX;
                turn.send_votes_and_commits()?;
                turn.send_data()?;
            } else if turn.peer.next_relay <= now {
                turn.peer.next_relay = i64::MAX;
                turn.send_votes_and_commits()?;
            }
        }
        Ok(())
    }

    /// What the peers are thought to have, to look into a network that is stuck.
    pub fn describe_peers(&self) -> Vec<String> {
        let describe = |(id, peer): (&String, &PeerState)| format!("{id}: {}", peer.describe());
        self.peers.iter().map(describe).collect()
    }

    /// The peers' node IDs and masternodes, with what they are thought to have.
    pub fn peers(&self) -> impl Iterator<Item = (&str, &[u8], &PeerRound)> + Clone {
        self.peers
            .iter()
            .map(|(id, peer)| (id.as_str(), peer.pro_tx_hash.as_slice(), &peer.at))
    }
}

/// What is sent to one peer in one tick.
struct Turn<'a> {
    view: &'a View,
    store: &'a Store,
    first_block: Option<i64>,
    id: &'a str,
    peer: &'a mut PeerState,
    is_validator: bool,
    /// This node, when it is a validator.
    own: Option<[u8; 32]>,
    random: &'a mut StdRng,
    now: i64,
    repeat_interval: i64,
    wire: &'a mut dyn Wire,
}

impl Turn<'_> {
    fn send(&mut self, channel: u8, message: Option<Sum>) -> bool {
        message.is_some_and(|message| self.wire.send(self.id, channel, message))
    }

    fn send_message(&mut self, channel: u8, message: &Message) -> bool {
        self.send(channel, sum_of(message))
    }

    /// Sends a part, unless the peer gets no more for now.
    fn send_part(&mut self, message: &Message) -> bool {
        self.peer.sent_data.spend(1.0, self.now) && self.send_message(DATA_CHANNEL, message)
    }

    /// Whether this node can send the blocks from the peer's height on.
    fn has_blocks_for(&self) -> bool {
        self.first_block
            .is_some_and(|first| first <= self.peer.at.height)
    }

    /// Repeats what the peer may have missed: a lost message must not stop it for good.
    fn repeat(&mut self, time: Time) -> io::Result<()> {
        let state = &self.view.state;
        self.send(STATE_CHANNEL, Some(round_step(state, time)));
        if let Some(block) = valid_block(state) {
            self.send(STATE_CHANNEL, Some(block));
        }
        if let Some(certificate) = &state.round_skip {
            let is_new = self.peer.at.height == certificate.height
                && self.peer.at.step < Step::ApplyCommit as u32
                && !self
                    .peer
                    .knows_round_skip(certificate.height, certificate.round);
            if is_new {
                let message = Message::RoundSkipCertificate(certificate.clone());
                self.send_message(STATE_CHANNEL, &message);
            }
        }
        if self.is_validator {
            self.claim_majorities()?;
            self.repeat_round_votes();
            if self.view.chain.params.fixes_validators() {
                self.repeat_own_round();
                self.send_earlier_prevotes();
            }
        }
        Ok(())
    }

    fn claim_majorities(&mut self) -> io::Result<()> {
        let view = self.view;
        let (height, round) = (self.peer.at.height, self.peer.at.round);
        let mut claims = Vec::new();
        if view.state.height == height {
            let rounds = [
                (round, VoteType::Prevote),
                (self.peer.at.pol_round, VoteType::Prevote),
                (round, VoteType::Precommit),
            ];
            // A peer that got another vote of a member first takes a second one only for a block
            // that somebody claims to have enough votes.
            let earlier = self.earlier_round().map(|round| (round, VoteType::Prevote));
            for (round, vote_type) in rounds.into_iter().chain(earlier) {
                let votes = view.votes.get(round, vote_type);
                if let Some(block_id) = votes.and_then(VoteSet::majority) {
                    claims.push((round, vote_type, block_id.clone()));
                }
            }
            claims.dedup();
        }
        for (round, vote_type, block_id) in claims {
            let claim = Sum::VoteSetMaj23(pb::VoteSetMaj23 {
                height,
                round,
                r#type: vote_type.into(),
                block_id: Some(block_id.to_proto()),
            });
            self.send(STATE_CHANNEL, Some(claim));
        }
        Ok(())
    }

    /// Sends a vote of the round a peer is stuck in or of a later one, whatever it is thought to
    /// have. It can have missed a round skip certificate, or be unable to count the precommits of
    /// its round, as the application only checks extensions of a block it ran.
    fn repeat_round_votes(&mut self) {
        let view = self.view;
        let at = &self.peer.at;
        let is_far_behind = at.round.saturating_add(1) < view.state.round;
        let may_be_stuck = view.skips_rounds() || is_far_behind;
        if !may_be_stuck || at.height != view.state.height || at.round < 0 {
            return;
        }
        let (round, step) = (at.round, at.step);
        let votes = &view.votes;
        let sets: Vec<&VoteSet> = if round < view.state.round {
            let later = (round + 1..=view.state.round)
                .rev()
                .map(|round| [votes.prevotes(round), votes.precommits(round)])
                .map(|sets| {
                    let sets = sets.into_iter().flatten();
                    sets.filter(|votes| votes.has_any_majority())
                        .collect::<Vec<_>>()
                })
                .find(|sets| !sets.is_empty())
                .unwrap_or_default();
            [votes.prevotes(round), votes.precommits(round)]
                .into_iter()
                .flatten()
                .chain(later)
                .collect()
        } else if round == view.state.round && round > 0 && step == Step::NewRound as u32 {
            votes.prevotes(round).into_iter().collect()
        } else {
            return;
        };
        self.peer.turns += 1;
        let turns = self.peer.turns;
        let vote = (0..sets.len()).find_map(|offset| {
            let votes = sets[(turns + offset) % sets.len()];
            let index = votes.present().ones().choose(self.random)?;
            votes.get(index).cloned()
        });
        if let Some(vote) = vote {
            self.send_message(VOTE_CHANNEL, &Message::Vote(vote));
        }
    }

    /// Shows a peer in an earlier round that this validator is in a later one: enough others that
    /// say so bring it there, when the votes it waits for are lost.
    fn repeat_own_round(&mut self) {
        let view = self.view;
        let at = &self.peer.at;
        if at.height != view.state.height || at.round >= view.state.round {
            return;
        }
        let index = self
            .own
            .and_then(|own| view.chain.validators.index_of(&own));
        let mut rounds = (at.round + 1..=view.state.round).rev();
        let vote = rounds.find_map(|round| {
            let index = index?;
            let sets = [view.votes.precommits(round), view.votes.prevotes(round)];
            sets.into_iter()
                .flatten()
                .find_map(|votes| votes.get(index))
        });
        if let Some(vote) = vote.cloned() {
            self.send_message(VOTE_CHANNEL, &Message::Vote(vote));
        }
    }

    /// The round of the block that this node took up or is locked on, once it is over.
    fn earlier_round(&self) -> Option<i32> {
        let state = &self.view.state;
        let round = state.valid_round.max(state.locked_round);
        let is_over = self.view.chain.params.fixes_validators() && round < state.round;
        (is_over && round >= 0).then_some(round)
    }

    /// Passes on the prevotes behind the block that this node took up or is locked on. A peer that
    /// lacks them can neither accept that block again nor propose it.
    fn send_earlier_prevotes(&mut self) {
        let view = self.view;
        if self.peer.at.height != view.state.height {
            return;
        }
        let Some((round, votes)) = self
            .earlier_round()
            .and_then(|round| Some((round, view.votes.prevotes(round)?)))
        else {
            return;
        };
        let agreed = votes.majority().and_then(|id| votes.present_for(id));
        let Some(agreed) = agreed else { return };
        let validators = view.chain.validators.validators.len();
        let known = self.peer.earlier_prevotes(round, validators).clone();
        let missing = agreed.ones().filter(|index| !known.get(*index));
        for vote in missing.filter_map(|index| votes.get(index)) {
            if !self.peer.sent_votes.spend(cost_of(vote), self.now)
                || !self.send_message(VOTE_CHANNEL, &Message::Vote(vote.clone()))
            {
                return;
            }
        }
    }

    /// Sends this validator's own votes, and the block it proposes.
    fn send_own(&mut self, validator: Option<[u8; 32]>) -> io::Result<()> {
        let view = self.view;
        let state = &view.state;
        let validators = &view.chain.validators;
        let index = validator.and_then(|own| validators.index_of(&own));
        let Some((own, index)) = validator.zip(index) else {
            return Ok(());
        };
        if !self.is_validator || self.peer.at.height != state.height {
            return Ok(());
        }
        self.peer
            .expect_votes(state.height, validators.validators.len());
        for votes in [
            view.votes.prevotes(state.round),
            view.votes.precommits(state.round),
        ] {
            let vote = votes.and_then(|votes| votes.get(index));
            let Some(vote) = vote.cloned() else { continue };
            let had = self.peer.votes(vote.height, vote.round, vote.vote_type);
            let is_missing = had.is_some_and(|had| !had.get(index));
            if is_missing
                && self.peer.sent_votes.spend(cost_of(&vote), self.now)
                && self.send_message(VOTE_CHANNEL, &Message::Vote(vote.clone()))
            {
                self.peer.vote_sent(&vote, self.now);
            }
        }
        if state.proposal.is_some() && view.proposer == Some(own) {
            self.send_data()?;
        }
        Ok(())
    }

    fn send_votes_and_commits(&mut self) -> io::Result<()> {
        let (now, interval) = (self.now, self.repeat_interval);
        self.peer.offer_commit_again(now, interval);
        let (height, peer_height) = (self.view.state.height, self.peer.at.height);
        if peer_height > 0 && peer_height < height && !self.peer.at.has_commit {
            return self.send_commit();
        }
        if self.is_validator && peer_height == height {
            self.peer.offer_votes_again(now, interval);
            while let Some(vote) = self.missing_vote() {
                if !self.peer.sent_votes.spend(cost_of(&vote), now)
                    || !self.send_message(VOTE_CHANNEL, &Message::Vote(vote.clone()))
                {
                    break;
                }
                self.peer.vote_sent(&vote, now);
            }
        }
        Ok(())
    }

    /// A vote this node has and the peer needs, by what the peer waits for.
    fn missing_vote(&mut self) -> Option<Arc<Vote>> {
        let votes = &self.view.votes;
        let height = self.view.state.height;
        let (round, pol_round, step) = {
            let at = &self.peer.at;
            (at.round, at.pol_round, at.step)
        };
        let mut sets = Vec::with_capacity(4);
        if round != -1 && round <= self.view.state.round {
            if step <= Step::Propose as u32 {
                sets.push(votes.prevotes(pol_round));
            }
            if step <= Step::PrevoteWait as u32 {
                sets.push(votes.prevotes(round));
            }
            if step <= Step::PrecommitWait as u32 {
                sets.push(votes.precommits(round));
            }
            sets.push(votes.prevotes(round));
        }
        sets.push(votes.prevotes(pol_round));
        let validators = self.view.chain.validators.validators.len();
        self.peer.expect_votes(height, validators);
        for set in sets.into_iter().flatten() {
            let (round, vote_type) = (set.round(), set.vote_type());
            let Some(had) = self.peer.votes(height, round, vote_type) else {
                continue;
            };
            let missing = set.present().ones().filter(|index| !had.get(*index));
            if let Some(index) = missing.choose(self.random) {
                return set.get(index).cloned();
            }
        }
        None
    }

    fn send_commit(&mut self) -> io::Result<()> {
        if self.peer.at.has_commit {
            return Ok(());
        }
        let (height, peer_height) = (self.view.state.height, self.peer.at.height);
        let commit = if peer_height + 1 == height {
            self.view.state.last_commit.clone()
        } else if peer_height < height && self.has_blocks_for() {
            self.store.commit(peer_height)?.map(Arc::new)
        } else {
            None
        };
        if let Some(commit) = commit.filter(|commit: &Arc<Commit>| commit.height == peer_height) {
            if self.send_message(VOTE_CHANNEL, &Message::Commit(commit.clone())) {
                self.peer.commit_sent(&commit, self.now);
            }
        }
        Ok(())
    }

    fn send_data(&mut self) -> io::Result<()> {
        let state = &self.view.state;
        let (height, round) = (self.peer.at.height, self.peer.at.round);
        if height == state.height {
            // A peer that knows the proposal knows which parts to take.
            if let Some(proposal) = &state.proposal {
                let is_due = round == state.round && self.is_validator;
                if is_due && !self.peer.at.has_proposal {
                    self.send_proposal(proposal.clone());
                }
            }
            self.send_parts();
            self.send_witness_parts();
            return Ok(());
        }
        if height > 0 && height < state.height && self.has_blocks_for() {
            self.catch_up()?;
        }
        Ok(())
    }

    fn send_proposal(&mut self, proposal: platform_consensus::Proposal) {
        // What this node built itself stands for a proposal that nobody sends.
        if proposal.signature.is_empty() {
            return;
        }
        if !self.peer.sent_data.spend(PROPOSAL_COST, self.now)
            || !self.send_message(DATA_CHANNEL, &Message::Proposal(proposal.clone()))
        {
            return;
        }
        self.peer
            .has_proposal(&proposal, Some(&self.view.chain.params));
        if let Some(votes) = self.view.votes.prevotes(proposal.pol_round) {
            let pol = Sum::ProposalPol(pb::ProposalPol {
                height: proposal.height,
                proposal_pol_round: proposal.pol_round,
                proposal_pol: Some(votes.present().to_proto()),
            });
            self.send(DATA_CHANNEL, Some(pol));
        }
    }

    /// Sends parts of the block the round collects, or of an earlier one that the peer waits for.
    fn send_parts(&mut self) {
        let state = &self.view.state;
        let wanted = &self.peer.at.part_set_header;
        let locked = state.locked.as_ref();
        let locked = locked.and_then(|locked| locked.block.as_ref());
        // The others go on to the next round without a peer that lacks the block they agreed on.
        let earlier = [state.valid.as_ref(), locked].into_iter().flatten();
        let mut earlier = earlier.map(|held| &held.parts);
        let earlier = earlier.find(|parts| parts.header() == wanted);
        let is_behind = state.round < self.peer.at.round;
        let own = state.proposal_parts.as_ref().filter(|parts| {
            let is_wanted = earlier.is_none() || parts.header() == wanted;
            is_wanted && !is_behind
        });
        let Some(parts) = own.filter(|parts| parts.is_complete()).or(earlier).or(own) else {
            return;
        };
        let collects_same = self.peer.at.part_set_header == *parts.header();
        if !(self.is_validator && collects_same) && !self.peer.at.has_commit {
            return;
        }
        // Who does not vote learns of the block from its commit.
        if self.peer.at.parts.is_none() {
            self.peer.awaits(parts.header());
        }
        loop {
            let had = self.peer.at.parts.clone().unwrap_or_default();
            let missing = parts.present().ones().filter(|index| !had.get(*index));
            let Some(part) = missing
                .choose(self.random)
                .and_then(|index| parts.get(index))
            else {
                return;
            };
            let message = Message::BlockPart {
                height: state.height,
                round: state.round,
                part: part.clone(),
            };
            if !self.send_part(&message) {
                return;
            }
            // The peer may be in an earlier round and count the part all the same.
            if let Some(had) = &mut self.peer.at.parts {
                had.set(part.index() as usize, true);
            }
        }
    }

    /// Sends parts of the witnesses the peer collects.
    fn send_witness_parts(&mut self) {
        let state = &self.view.state;
        let Some((header, _)) = &self.peer.at.witnesses else {
            return;
        };
        let mut known = [
            &state.witnesses,
            &state.valid_witnesses,
            &state.locked_witnesses,
        ]
        .into_iter()
        .flatten()
        .filter_map(|sidecar| sidecar.parts.as_ref());
        let Some(parts) = known.find(|parts| parts.header() == header) else {
            return;
        };
        if !self.is_validator && !self.peer.at.has_commit {
            return;
        }
        for index in parts.present().ones() {
            let is_missing = self
                .peer
                .at
                .witnesses
                .as_ref()
                .is_some_and(|(_, had)| !had.get(index));
            let Some(part) = parts.get(index).filter(|_| is_missing) else {
                continue;
            };
            let message = Message::WitnessPart {
                height: state.height,
                round: state.round,
                part: part.clone(),
            };
            if !self.send_part(&message) {
                return;
            }
            if let Some((_, had)) = &mut self.peer.at.witnesses {
                had.set(index, true);
            }
        }
    }

    /// Sends parts of the witnesses of an old block, once the peer says that it collects them.
    fn send_old_witness_parts(&mut self, height: i64, meta: &BlockMeta) -> io::Result<()> {
        let Some((header, had)) = self.peer.at.witnesses.clone() else {
            return Ok(());
        };
        let ours = meta.witnesses.as_ref().map(PartSetHeader::from_proto);
        let is_theirs = ours == Some(header);
        while let Some(index) = self.peer.witness_catch_up.next(height, &had, self.now) {
            let part = self.store.witness_part(height, index as u32)?;
            let Some(part) = part.filter(|_| is_theirs) else {
                break;
            };
            let message = Message::WitnessPart {
                height,
                round: meta.round,
                part,
            };
            if !self.send_part(&message) {
                break;
            }
            self.peer.witness_catch_up.sent(index);
        }
        Ok(())
    }

    /// Sends parts of an old block, and its commit.
    fn catch_up(&mut self) -> io::Result<()> {
        let height = self.peer.at.height;
        let Some(meta) = self.store.meta(height)? else {
            return Ok(());
        };
        let block_id = BlockId::from_proto(meta.block_id.as_ref()).map_err(io::Error::other)?;
        if self.peer.at.parts.is_none() {
            self.peer.awaits(&block_id.part_set_header);
        }
        if self.peer.at.part_set_header == block_id.part_set_header {
            let had = self.peer.at.parts.clone().unwrap_or_default();
            while let Some(index) = self.peer.catch_up.next(height, &had, self.now) {
                let Some(part) = self.store.part(height, index as u32)? else {
                    break;
                };
                let message = Message::BlockPart {
                    height,
                    round: meta.round,
                    part,
                };
                if !self.send_part(&message) {
                    break;
                }
                self.peer.catch_up.sent(index);
            }
            self.send_old_witness_parts(height, &meta)?;
        }
        self.send_commit()
    }
}
