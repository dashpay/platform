//! What a peer is known to have, so that it is sent only what it lacks.

use std::collections::VecDeque;

use platform_consensus::machine::Step;
use platform_consensus::{
    BitArray, BlockId, Commit, ConsensusParams, PartSetHeader, Proposal, Vote, VoteType,
};

/// The longest wait before a vote or a commit is sent again is the first one times two to this.
const MAX_DOUBLINGS: u32 = 3;
const REMEMBERED_ANSWERS: usize = 4;
/// How long to wait before passing on what others sent, in milliseconds: most peers get it from
/// them.
const RELAY_DELAY: i64 = 15;

/// Something that was sent and that the peer has not said it has. Times are in milliseconds.
#[derive(Debug, Clone, Copy)]
struct Unconfirmed {
    at: i64,
    doublings: u32,
}

impl Unconfirmed {
    fn is_due(&self, now: i64, interval: i64) -> bool {
        now - self.at >= interval << self.doublings
    }

    fn again(&mut self, now: i64) {
        self.at = now;
        self.doublings = (self.doublings + 1).min(MAX_DOUBLINGS);
    }
}

/// A budget that fills up over time.
#[derive(Debug, Clone)]
pub(crate) struct Budget {
    tokens: f64,
    per_second: f64,
    most: f64,
    at: i64,
}

impl Budget {
    pub(crate) fn new(per_second: f64, most: f64, now: i64) -> Self {
        Self {
            tokens: most,
            per_second,
            most,
            at: now,
        }
    }

    /// Whether there are enough tokens.
    pub(crate) fn has(&mut self, cost: f64, now: i64) -> bool {
        let earned = (now - self.at).max(0) as f64 / 1000.0 * self.per_second;
        self.tokens = (self.tokens + earned).min(self.most);
        self.at = now;
        self.tokens >= cost
    }

    /// Takes tokens, when there are enough.
    pub(crate) fn spend(&mut self, cost: f64, now: i64) -> bool {
        let is_enough = self.has(cost, now);
        if is_enough {
            self.tokens -= cost;
        }
        is_enough
    }
}

/// An answer to a peer's claim of a majority.
#[derive(Debug, Clone, PartialEq)]
struct Answer {
    claim: (i64, i32, VoteType, BlockId),
    votes: usize,
    at: i64,
}

/// The height and round a peer is in, and what it has there.
#[derive(Debug, Clone)]
pub struct PeerRound {
    /// The height, or 0 before the peer told of it.
    pub height: i64,
    /// The round, or -1.
    pub round: i32,
    /// The step, by its number.
    pub step: u32,
    /// Whether it has the round's proposal.
    pub has_proposal: bool,
    /// The parts of the round's block.
    pub part_set_header: PartSetHeader,
    /// Those it has.
    pub parts: Option<BitArray>,
    /// The parts of the block's witnesses that it collects, and those it has.
    pub witnesses: Option<(PartSetHeader, BitArray)>,
    /// The round whose prevotes the proposal refers to, or -1.
    pub pol_round: i32,
    /// Which of those prevotes it has.
    pub pol: Option<BitArray>,
    /// Which of the round's prevotes it has.
    pub prevotes: Option<BitArray>,
    /// Which of the round's precommits it has.
    pub precommits: Option<BitArray>,
    /// Whether it has the commit of its height.
    pub has_commit: bool,
    /// A round before its own whose prevotes this node passes on, and those that it said it has.
    pub earlier: Option<(i32, BitArray)>,
}

#[cfg(test)]
impl PeerRound {
    /// A peer that just got to a height.
    pub(crate) fn at_height(height: i64) -> Self {
        Self {
            height,
            ..PeerState::new(Vec::new(), 0).at
        }
    }
}

/// A connected peer.
#[derive(Debug, Clone)]
pub(super) struct PeerState {
    pub(super) pro_tx_hash: Vec<u8>,
    pub(super) at: PeerRound,
    /// The newest round skip certificate the peer has.
    round_skip: (i64, i32),
    /// The votes sent in the peer's round that it did not confirm: prevotes, then precommits.
    unconfirmed_votes: [Vec<Option<Unconfirmed>>; 2],
    next_vote_check: i64,
    unconfirmed_commit: Option<(i64, Unconfirmed)>,
    answers: VecDeque<Answer>,
    /// When the parts of an old block that were sent once may be sent again.
    pub(super) catch_up: CatchUp,
    pub(super) witness_catch_up: CatchUp,
    pub(super) sent_votes: Budget,
    pub(super) sent_data: Budget,
    pub(super) vote_budget: Budget,
    pub(super) extension_budget: Budget,
    pub(super) data_budget: Budget,
    pub(super) state_budget: Budget,
    pub(super) next_gossip: i64,
    /// When to send what this node made itself, and what others may have sent the peer already.
    pub(super) next_own: i64,
    pub(super) next_relay: i64,
    pub(super) next_query: i64,
    pub(super) turns: usize,
}

/// The parts of an old block go to a peer in passes, with a rest after each: the peer does not
/// say which of them it got.
#[derive(Debug, Clone, Default)]
pub(super) struct CatchUp {
    height: i64,
    sent: Option<BitArray>,
    rests_until: i64,
}

const CATCH_UP_REST: i64 = 500;

impl CatchUp {
    /// The next part to send, out of those the peer lacks.
    pub(super) fn next(&mut self, height: i64, had: &BitArray, now: i64) -> Option<usize> {
        if self.height != height {
            *self = Self {
                height,
                ..Self::default()
            };
        }
        if now < self.rests_until {
            return None;
        }
        let sent = self.sent.get_or_insert_with(|| BitArray::new(had.size()));
        let next = (0..had.size()).find(|index| !had.get(*index) && !sent.get(*index));
        if next.is_none() {
            self.sent = None;
            self.rests_until = now + CATCH_UP_REST;
        }
        next
    }

    pub(super) fn sent(&mut self, index: usize) {
        if let Some(sent) = &mut self.sent {
            sent.set(index, true);
        }
    }
}

fn slot(vote_type: VoteType) -> usize {
    match vote_type {
        VoteType::Prevote => 0,
        VoteType::Precommit => 1,
    }
}

impl PeerState {
    pub(super) fn new(pro_tx_hash: Vec<u8>, now: i64) -> Self {
        Self {
            pro_tx_hash,
            at: PeerRound {
                height: 0,
                round: -1,
                step: 0,
                has_proposal: false,
                part_set_header: PartSetHeader::default(),
                parts: None,
                witnesses: None,
                pol_round: -1,
                pol: None,
                prevotes: None,
                precommits: None,
                has_commit: false,
                earlier: None,
            },
            round_skip: (0, -1),
            unconfirmed_votes: [Vec::new(), Vec::new()],
            next_vote_check: 0,
            unconfirmed_commit: None,
            answers: VecDeque::new(),
            catch_up: CatchUp::default(),
            witness_catch_up: CatchUp::default(),
            sent_votes: Budget::new(550.0, 180.0, now),
            sent_data: Budget::new(250.0, 400.0, now),
            // What Tenderdash allows its peers.
            vote_budget: Budget::new(600.0, 200.0, now),
            // At once those of a whole quorum, as Tenderdash 2 sends them.
            extension_budget: Budget::new(600.0, 3300.0, now),
            data_budget: Budget::new(500.0, 1000.0, now),
            state_budget: Budget::new(5000.0, 10_000.0, now),
            next_gossip: now,
            next_own: now,
            next_relay: now,
            next_query: now,
            turns: 0,
        }
    }

    pub(super) fn describe(&self) -> String {
        let bits = |bits: &Option<BitArray>| match bits {
            Some(bits) => (0..bits.size())
                .map(|index| if bits.get(index) { 'x' } else { '_' })
                .collect(),
            None => "none".to_string(),
        };
        let at = &self.at;
        format!(
            "at {}/{}/{} proposal {} parts {} pol {} {} prevotes {} precommits {} commit {} \
             unconfirmed {:?}",
            at.height,
            at.round,
            at.step,
            at.has_proposal,
            bits(&at.parts),
            at.pol_round,
            bits(&at.pol),
            bits(&at.prevotes),
            bits(&at.precommits),
            at.has_commit,
            self.unconfirmed_votes,
        )
    }

    /// Looks at the peer soon, as it may need something.
    pub(super) fn hurry(&mut self, now: i64) {
        self.next_own = now;
        self.next_relay = self.next_relay.min(now + RELAY_DELAY);
    }

    /// Follows the peer to a new step. Gives whether that is news.
    pub(super) fn enter(&mut self, height: i64, round: i32, step: Step) -> bool {
        let step = step as u32;
        let at = &mut self.at;
        if (height, round, step) <= (at.height, at.round, at.step) {
            return false;
        }
        if (height, round) != (at.height, at.round) {
            let earlier = at.earlier.take().filter(|_| at.height == height);
            *at = PeerRound {
                height,
                round,
                step,
                earlier,
                ..Self::new(Vec::new(), 0).at
            };
            self.unconfirmed_votes = [Vec::new(), Vec::new()];
        }
        self.at.step = step;
        true
    }

    /// The peer collects a block, and has these parts of it.
    pub(super) fn collects(&mut self, header: PartSetHeader, parts: BitArray) {
        self.at.part_set_header = header;
        self.at.parts = Some(parts);
        self.at.witnesses = None;
    }

    /// The peer has a proposal. Nobody checked its signature yet, so no room is made for more
    /// witnesses than a block can have by the parameters of its height, when they are known.
    pub(super) fn has_proposal(&mut self, proposal: &Proposal, params: Option<&ConsensusParams>) {
        let at = &mut self.at;
        if (at.height, at.round) != (proposal.height, proposal.round) || at.has_proposal {
            return;
        }
        at.has_proposal = true;
        at.pol_round = proposal.pol_round;
        at.pol = None;
        if at.parts.is_none() {
            self.awaits(&proposal.block_id.part_set_header);
        }
        let at = &mut self.at;
        if at.witnesses.is_none() && at.part_set_header == proposal.block_id.part_set_header {
            at.witnesses = proposal
                .witnesses
                .as_ref()
                .filter(|header| params.is_some_and(|params| params.allows_commitment(header)))
                .map(|header| (header.clone(), BitArray::new(header.total as usize)));
        }
    }

    /// The peer lacks all parts of a block.
    pub(super) fn awaits(&mut self, header: &PartSetHeader) {
        self.collects(header.clone(), BitArray::new(header.total as usize));
    }

    pub(super) fn has_part(&mut self, height: i64, round: i32, index: u32) {
        if (self.at.height, self.at.round) == (height, round) {
            if let Some(parts) = &mut self.at.parts {
                parts.set(index as usize, true);
            }
        }
    }

    pub(super) fn has_witness_part(&mut self, height: i64, round: i32, index: u32) {
        if (self.at.height, self.at.round) == (height, round) {
            if let Some((_, parts)) = &mut self.at.witnesses {
                parts.set(index as usize, true);
            }
        }
    }

    /// The prevotes the peer has of the round its proposal refers to.
    pub(super) fn has_pol(&mut self, height: i64, pol_round: i32, votes: BitArray) {
        if (self.at.height, self.at.pol_round) == (height, pol_round) {
            self.at.pol = Some(votes);
        }
    }

    /// Makes room for the votes of a height.
    pub(super) fn expect_votes(&mut self, height: i64, validators: usize) {
        if self.at.height == height {
            for votes in [
                &mut self.at.prevotes,
                &mut self.at.precommits,
                &mut self.at.pol,
            ] {
                votes.get_or_insert_with(|| BitArray::new(validators));
            }
        }
    }

    /// The prevotes the peer said it has of a round before its own.
    pub(super) fn earlier_prevotes(&mut self, round: i32, validators: usize) -> &BitArray {
        let known = self.at.earlier.take().filter(|(own, _)| *own == round);
        let known = known.unwrap_or_else(|| (round, BitArray::new(validators)));
        &self.at.earlier.insert(known).1
    }

    /// The votes the peer has of a round, unless that is none of its concern.
    pub(super) fn votes(
        &mut self,
        height: i64,
        round: i32,
        vote_type: VoteType,
    ) -> Option<&mut BitArray> {
        let at = &mut self.at;
        if at.height != height {
            return None;
        }
        if at.round == round {
            return match vote_type {
                VoteType::Prevote => at.prevotes.as_mut(),
                VoteType::Precommit => at.precommits.as_mut(),
            };
        }
        if at.pol_round == round && vote_type == VoteType::Prevote {
            return at.pol.as_mut();
        }
        None
    }

    /// The peer has a vote. Gives `false` when there is no such validator.
    pub(super) fn has_vote(
        &mut self,
        height: i64,
        round: i32,
        vote_type: VoteType,
        index: usize,
    ) -> bool {
        if let Some(votes) = self.votes(height, round, vote_type) {
            if index >= votes.size() {
                return false;
            }
            votes.set(index, true);
        }
        if (self.at.height, self.at.round) == (height, round) {
            if let Some(entry) = self.unconfirmed_votes[slot(vote_type)].get_mut(index) {
                *entry = None;
            }
        }
        if let Some((earlier, votes)) = &mut self.at.earlier {
            let is_same = self.at.height == height && *earlier == round;
            if is_same && vote_type == VoteType::Prevote && index < votes.size() {
                votes.set(index, true);
            }
        }
        true
    }

    /// The votes for one block that the peer says it has. `ours` are those this node has, which
    /// the peer had the chance to compare.
    pub(super) fn has_votes(
        &mut self,
        (height, round, vote_type): (i64, i32, VoteType),
        said: &BitArray,
        ours: Option<&BitArray>,
    ) {
        let update = |votes: &mut BitArray| {
            for index in 0..votes.size() {
                let is_ours = ours.is_none_or(|ours| ours.get(index));
                let had = votes.get(index) && !is_ours;
                votes.set(index, had || said.get(index));
            }
        };
        if let Some(votes) = self.votes(height, round, vote_type) {
            update(votes);
        }
        if let Some((earlier, votes)) = &mut self.at.earlier {
            let is_same = self.at.height == height && *earlier == round;
            if is_same && vote_type == VoteType::Prevote {
                update(votes);
            }
        }
        if (self.at.height, self.at.round) == (height, round) {
            for index in said.ones() {
                if let Some(entry) = self.unconfirmed_votes[slot(vote_type)].get_mut(index) {
                    *entry = None;
                }
            }
        }
    }

    pub(super) fn vote_sent(&mut self, vote: &Vote, now: i64) {
        let index = vote.index as usize;
        let Some(votes) = self.votes(vote.height, vote.round, vote.vote_type) else {
            return;
        };
        let was_there = votes.get(index);
        votes.set(index, true);
        let size = votes.size();
        if was_there
            || index >= size
            || (self.at.height, self.at.round) != (vote.height, vote.round)
        {
            return;
        }
        let entries = &mut self.unconfirmed_votes[slot(vote.vote_type)];
        entries.resize(size, None);
        match &mut entries[index] {
            Some(entry) => entry.at = now,
            entry => {
                *entry = Some(Unconfirmed {
                    at: now,
                    doublings: 0,
                });
            }
        }
    }

    /// Offers votes again that the peer did not confirm for a while.
    pub(super) fn offer_votes_again(&mut self, now: i64, interval: i64) {
        if now < self.next_vote_check {
            return;
        }
        self.next_vote_check = now + interval;
        let at = &mut self.at;
        let votes = [&mut at.prevotes, &mut at.precommits];
        for (entries, votes) in self.unconfirmed_votes.iter_mut().zip(votes) {
            let Some(votes) = votes else { continue };
            for (index, entry) in entries.iter_mut().enumerate() {
                if let Some(entry) = entry.as_mut().filter(|entry| entry.is_due(now, interval)) {
                    votes.set(index, false);
                    entry.again(now);
                }
            }
        }
    }

    /// Follows the peer to the commit of a height.
    fn decided(&mut self, height: i64, round: i32) {
        let at = &mut self.at;
        if at.height < height || (at.height == height && at.round <= round) {
            at.height = height;
            at.round = round;
            at.step = Step::Propose as u32;
            at.has_commit = true;
        }
    }

    fn decided_block(&mut self, commit: &Commit) {
        let was_behind = (self.at.height, self.at.round) < (commit.height, commit.round);
        self.decided(commit.height, commit.round);
        if was_behind {
            self.awaits(&commit.block_id.part_set_header);
            self.at.pol_round = -1;
            self.at.pol = None;
        }
    }

    /// The peer sent a commit.
    pub(super) fn has_commit(&mut self, commit: &Commit) {
        self.decided_block(commit);
        self.confirm_commit(commit.height);
    }

    /// The peer says that it has the commit of its height.
    pub(super) fn says_committed(&mut self, height: i64, round: i32) {
        if self.at.height == height {
            self.decided(height, round);
            self.confirm_commit(height);
        }
    }

    fn confirm_commit(&mut self, height: i64) {
        if self
            .unconfirmed_commit
            .is_some_and(|(sent, _)| sent == height)
        {
            self.unconfirmed_commit = None;
        }
    }

    pub(super) fn commit_sent(&mut self, commit: &Commit, now: i64) {
        let known = self
            .unconfirmed_commit
            .filter(|(height, _)| *height == commit.height);
        self.decided_block(commit);
        if self.at.height == commit.height {
            let entry = known.map_or(
                Unconfirmed {
                    at: now,
                    doublings: 0,
                },
                |(_, entry)| Unconfirmed { at: now, ..entry },
            );
            self.unconfirmed_commit = Some((commit.height, entry));
        }
    }

    /// Offers a commit again that the peer did not confirm for a while.
    pub(super) fn offer_commit_again(&mut self, now: i64, interval: i64) {
        let Some((height, entry)) = &mut self.unconfirmed_commit else {
            return;
        };
        if self.at.height != *height {
            self.unconfirmed_commit = None;
        } else if self.at.has_commit && entry.is_due(now, interval) {
            self.at.has_commit = false;
            entry.again(now);
        }
    }

    pub(super) fn has_round_skip(&mut self, height: i64, round: i32) {
        self.round_skip = self.round_skip.max((height, round));
    }

    pub(super) fn knows_round_skip(&self, height: i64, round: i32) -> bool {
        height == self.round_skip.0 && round <= self.round_skip.1
    }

    /// Whether to answer a claim: not when the same answer went out lately.
    pub(super) fn wants_answer(
        &mut self,
        claim: (i64, i32, VoteType, BlockId),
        votes: usize,
        now: i64,
        interval: i64,
    ) -> bool {
        let known = self.answers.iter().position(|answer| answer.claim == claim);
        if let Some(position) = known {
            let answer = &self.answers[position];
            if answer.votes == votes && now - answer.at < 2 * interval {
                return false;
            }
            self.answers.remove(position);
        }
        self.answers.push_back(Answer {
            claim,
            votes,
            at: now,
        });
        if self.answers.len() > REMEMBERED_ANSWERS {
            self.answers.pop_front();
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use platform_consensus::Time;

    use super::*;

    fn header(total: u32) -> PartSetHeader {
        PartSetHeader {
            total,
            hash: vec![1; 32],
        }
    }

    fn told_of(witnesses: u32, params: Option<&ConsensusParams>) -> PeerRound {
        let mut peer = PeerState::new(vec![1; 32], 0);
        peer.enter(5, 0, Step::Propose);
        let proposal = Proposal {
            height: 5,
            round: 0,
            pol_round: -1,
            block_id: BlockId {
                hash: vec![2; 32],
                part_set_header: header(3),
                state_id: vec![3; 32],
            },
            timestamp: Time::default(),
            signature: vec![4; 96],
            core_chain_locked_height: 1,
            core_chain_lock_update: None,
            witnesses: Some(header(witnesses)),
        };
        peer.has_proposal(&proposal, params);
        peer.at
    }

    #[test]
    fn should_make_room_for_no_more_witnesses_than_a_block_can_have() {
        let params = ConsensusParams {
            consensus_version: 3,
            max_witness_bytes: 100_000,
            ..ConsensusParams::default()
        };
        let expected = Some((header(2), BitArray::new(2)));
        assert_eq!(told_of(2, Some(&params)).witnesses, expected);
        let older = ConsensusParams {
            consensus_version: 2,
            ..params.clone()
        };
        let refused = [
            (0, Some(&params)),
            (3, Some(&params)),
            (u32::MAX, Some(&params)),
            (2, Some(&older)),
            (2, None),
        ];
        for (total, params) in refused {
            let at = told_of(total, params);
            assert_eq!(at.witnesses, None);
            assert_eq!(at.parts, Some(BitArray::new(3)));
            assert!(at.has_proposal);
        }
    }
}
