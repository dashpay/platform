//! What a node that fell behind in rounds, or lost its log, learns from the votes of others.
//!
//! From consensus version 5 on some members vote and never propose. One of them can be the only one
//! that is locked on a block, or that has the prevotes for it, and the height cannot end without
//! it. So a node also takes up a block that got enough prevotes in a round that is over, and brings
//! it back when it proposes.

use std::collections::BTreeSet;

use super::witnesses::Sidecar;
use super::{settle, BlockAndParts, Env, Halt, Machine, Step};
use crate::{BlockId, VoteType};

impl Machine {
    /// Does what follows from the votes of other rounds, after every input.
    pub(super) fn follow_other_rounds(&mut self, env: &mut dyn Env) -> Result<(), Halt> {
        let state = &self.state;
        let is_open = (Step::NewRound..Step::ApplyCommit).contains(&state.step);
        if !self.chain.params.fixes_validators() || !is_open || state.commit.is_some() {
            return Ok(());
        }
        if let Some(round) = self.round_of_others() {
            settle(self.enter_new_round(env, self.state.height, round))?;
        }
        self.take_earlier_block();
        Ok(())
    }

    /// The last round that so many members are in, or past, that one of them is honest. The votes
    /// of the rounds before it may be gone, with the logs of those who cast them.
    fn round_of_others(&self) -> Option<i32> {
        let members = &self.chain.validators.validators;
        let mut ahead = BTreeSet::new();
        let mut rounds: Vec<_> = self.votes.rounds().collect();
        rounds.sort_unstable();
        let rounds = rounds.into_iter().rev();
        for round in rounds.take_while(|round| *round > self.state.round) {
            for vote_type in [VoteType::Prevote, VoteType::Precommit] {
                let votes = self.votes.get(round, vote_type);
                ahead.extend(votes.into_iter().flat_map(|votes| votes.present().ones()));
            }
            let power = ahead.iter().filter_map(|index| members.get(*index));
            let power: i64 = power.map(|member| member.voting_power).sum();
            if power.saturating_mul(2) > self.chain.validators.threshold_power() {
                return Some(round);
            }
        }
        None
    }

    /// The block with the newest enough prevotes of a round that is over, when this node did not
    /// take it up yet.
    fn earlier_block(&self) -> Option<(i32, BlockId)> {
        let state = &self.state;
        let mut rounds = (state.valid_round + 1..state.round).rev();
        rounds.find_map(|round| {
            let block_id = self.votes.prevote_majority(round)?;
            (!block_id.is_nil()).then(|| (round, block_id.clone()))
        })
    }

    fn take_earlier_block(&mut self) {
        let Some((round, block_id)) = self.earlier_block() else {
            return;
        };
        if let Some((held, witnesses)) = self.find_block(&block_id) {
            let state = &mut self.state;
            state.valid_round = round;
            state.valid_receive_time = held.block.time();
            state.valid = Some(held);
            state.valid_witnesses = witnesses;
            return;
        }
        // The round's own block goes first while it can still get anywhere.
        let state = &self.state;
        let is_free = match state.step {
            Step::Precommit | Step::PrecommitWait => true,
            Step::Prevote | Step::PrevoteWait => state.proposal_parts.is_none(),
            _ => false,
        };
        let has_block = self.votes.prevote_majority(state.round);
        let has_block = has_block.is_some_and(|block_id| !block_id.is_nil());
        if is_free && !has_block && !state.collects(&block_id) {
            self.state.retarget(&block_id);
            self.publish_valid_block();
        }
    }

    /// A block that this node has, with its witnesses when it has any.
    fn find_block(&self, block_id: &BlockId) -> Option<(BlockAndParts, Option<Sidecar>)> {
        let state = &self.state;
        let built = self.built_block(block_id);
        let locked = state.locked.as_ref();
        let locked = locked.and_then(|locked| locked.block.clone());
        let blocks = [state.held(), locked, state.valid.clone()];
        let known = blocks.into_iter().flatten();
        let known = known.map(|held| {
            let own = state.witnesses.as_ref();
            let own = own
                .filter(|sidecar| sidecar.is_good_for(&held.block))
                .cloned();
            let witnesses = own.or_else(|| state.known_witnesses(held.id()));
            (held, witnesses)
        });
        known.chain(built).find(|(held, witnesses)| {
            held.id() == block_id && (held.block.witnesses.is_none() || witnesses.is_some())
        })
    }
}
