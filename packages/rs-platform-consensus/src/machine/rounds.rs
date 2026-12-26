//! The steps of a round, up to the precommit.

use std::sync::Arc;

use super::witnesses::Readiness;
use super::{halt, settle, Act, Env, EventKind, Locked, Machine, Output, SignRequest, Step, Stop};
use crate::proto::abci::RequestProcessProposal;
use crate::proto::types::VoteExtension;
use crate::{Block, BlockId, ConsensusError, Message, Proposal, Time, Vote, VoteType, SECOND};

impl Machine {
    pub(super) fn enter_new_round(&mut self, env: &mut dyn Env, height: i64, round: i32) -> Act {
        let state = &mut self.state;
        if state.height != height
            || round < state.round
            || (round == state.round && state.step != Step::NewHeight)
        {
            return Ok(());
        }
        (state.round, state.step) = (round, Step::NewRound);
        if round > 0 {
            state.keep_witness_parts();
            state.drop_proposal();
            match state.commit.clone() {
                Some(commit) => state.retarget(&commit.block_id),
                None => {
                    state.proposal_block = None;
                    state.proposal_parts = None;
                    state.witnesses = None;
                }
            }
        }
        self.retry_refused();
        // The next round is followed too, so that votes for it can skip this one.
        self.votes.set_round(round + 1, &self.chain.validators);
        self.state.triggered_precommit_wait = false;
        // Without the order nobody knows who proposes.
        if !(self.is_completing() && self.is_waiting()) {
            let index = self.round_proposer(round)?;
            let proposer = self.chain.validators.validators.get(index);
            self.event(EventKind::NewRound {
                pro_tx_hash: proposer.map_or([0; 32], |proposer| proposer.pro_tx_hash),
                index,
            });
        }
        if self.state.commit.is_some() {
            self.publish_step();
            self.publish_valid_block();
        }

        let wait = self.config.waits_for_transactions()
            && (round == 0 || self.waits_after_round_skip(round))
            && !self.starts_at_genesis()
            && !self.is_completing()
            && !self.state.propose_immediately
            && !(self.state.proposal.is_some() && self.round_skipping());
        if !wait {
            return self.enter_propose(env, height, round);
        }
        if round > 0 && self.state.commit.is_none() {
            self.publish_step();
        }
        let mut wait = self.config.create_empty_blocks_interval;
        if wait > 0 {
            if round > 0 {
                wait = (wait - env.now()?.since(self.state.start_time)).max(0);
            }
            self.schedule(wait, round, Step::NewRound);
        }
        Ok(())
    }

    pub(super) fn enter_propose(&mut self, env: &mut dyn Env, height: i64, round: i32) -> Act {
        if self.is_past(height, round, Step::Propose) {
            return Ok(());
        }
        if self.is_waiting() {
            self.completion.is_due = true;
            return Ok(());
        }
        if self.is_completing() {
            self.enter_completion(height, round);
            return Ok(());
        }
        let last = Time::from(self.chain.last_block_time);
        let floor = last.plus(self.block_interval());
        if self.is_ordering() && round == 0 && self.state.proposal.is_none() {
            let now = env.now()?;
            if floor > now {
                self.schedule_anew(floor.since(now), round, Step::NewRound);
                return Ok(());
            }
        }
        let is_proposer = self.validator.is_some()
            && self.chain.proposer(self.state.round).ok() == self.validator;
        let applies_commit = self
            .state
            .commit
            .as_ref()
            .is_some_and(|commit| self.holds_ready(&commit.block_id));
        if is_proposer && !applies_commit {
            let now = env.now()?;
            if last > now {
                self.schedule(last.since(now), round, Step::NewRound);
                return Ok(());
            }
        }

        self.schedule(
            self.chain.params.propose_timeout(round),
            round,
            Step::Propose,
        );
        let proposed = if is_proposer && !applies_commit && {
            let now = env.now()?;
            self.may_propose(now)
        } {
            env.flush()?;
            self.propose(env, round)
        } else {
            Ok(())
        };
        if let Err(Stop::Halt(halt)) = proposed {
            return Err(halt.into());
        }
        (self.state.round, self.state.step) = (round, Step::Propose);
        self.publish_step();
        if self.is_proposal_complete() {
            settle(self.enter_prevote(env, height, round))?;
        }
        proposed
    }

    pub(super) fn enter_prevote(&mut self, env: &mut dyn Env, height: i64, round: i32) -> Act {
        if self.is_past(height, round, Step::Prevote) {
            return Ok(());
        }
        let prevoted = self.prevote(env);
        if let Err(Stop::Halt(halt)) = prevoted {
            return Err(halt.into());
        }
        (self.state.round, self.state.step) = (round, Step::Prevote);
        self.publish_step();
        prevoted
    }

    fn prevote(&mut self, env: &mut dyn Env) -> Act {
        if self.check_proposal().is_err() || !self.check_order(env)? {
            self.sign_vote(env, VoteType::Prevote, BlockId::default())?;
            return Ok(());
        }
        match self.ensure_processed(env, self.state.round) {
            Ok(()) => {}
            Err(Stop::Refused(error)) => {
                self.sign_vote(env, VoteType::Prevote, BlockId::default())?;
                return Err(error.into());
            }
            Err(fatal) => return Err(fatal.fatal().into()),
        }
        self.validate_processed(env).map_err(Stop::fatal)?;
        let block_id = match &self.state.proposal_block {
            Some(block) if self.may_prevote(&block.id) => block.id.clone(),
            _ => BlockId::default(),
        };
        self.sign_vote(env, VoteType::Prevote, block_id)?;
        Ok(())
    }

    /// Whether the round has a proposal worth running, before the application sees it.
    fn check_proposal(&self) -> Result<(), ConsensusError> {
        let refused = |reason| ConsensusError::Refused("prevote", reason);
        let state = &self.state;
        let block = state
            .proposal_block
            .as_ref()
            .ok_or_else(|| refused("no block"))?;
        let proposal = state
            .proposal
            .as_ref()
            .ok_or_else(|| refused("no proposal"))?;
        if self.readiness() != Readiness::Ready {
            return Err(refused("the block's witnesses are not here, or bad"));
        }
        if proposal.timestamp != block.time() {
            return Err(refused("the proposal has another time than its block"));
        }
        if !self.is_judged(proposal, block) {
            let timely = if self.is_completing() {
                // Its time was judged when it was ordered.
                true
            } else if self.starts_at_genesis() {
                proposal.timestamp == self.chain.last_block_time.into()
            } else {
                self.chain.params.is_timely(
                    proposal.timestamp,
                    state.proposal_receive_time,
                    state.round,
                )
            };
            if !timely {
                return Err(refused("the proposal is not timely"));
            }
        }
        self.chain.validate_core_chain_lock(block)?;
        if self.is_completing() {
            return self.check_against_order(block);
        }
        if self.is_ordering() && !self.keeps_interval(block) {
            return Err(refused("the order comes too soon after the last one"));
        }
        if proposal.pol_round == -1
            && block.header.proposer_pro_tx_hash != self.chain.proposer(state.round)?
        {
            return Err(refused("the block names another proposer than the round's"));
        }
        Ok(())
    }

    /// Whether a quorum has taken the block before, which says that it was good when it was new.
    fn is_judged(&self, proposal: &Proposal, block: &Block) -> bool {
        let is_valid_block = self
            .state
            .valid
            .as_ref()
            .is_some_and(|valid| *valid.id() == block.id);
        // By the older rule nobody can take a block again that only a few are locked on.
        let has_prevotes = self.chain.params.fixes_validators()
            && proposal.pol_round >= 0
            && self.votes.prevote_majority(proposal.pol_round) == Some(&block.id);
        is_valid_block || has_prevotes
    }

    /// Whether the evidence in the round's block is good, and the application would have it as an
    /// order. Both may depend on this node, on the keys that it knows and on its Dash Core, so they
    /// count for the vote on a new block and for nothing else.
    pub(super) fn check_order(&self, env: &mut dyn Env) -> Act<bool> {
        let state = &self.state;
        let (Some(proposal), Some(block)) = (&state.proposal, &state.proposal_block) else {
            return Ok(false);
        };
        if self.validator.is_none() || self.is_judged(proposal, block) {
            return Ok(true);
        }
        // The evidence of a block that was ordered was judged with its order, and is no other.
        let judges_evidence = self.chain.params.fixes_validators() && !self.is_completing();
        if judges_evidence {
            let has_room = block.evidence_size <= self.chain.params.evidence_max_bytes;
            if !has_room || !env.check_evidence(&block.evidence)? {
                return Ok(false);
            }
        }
        if !self.is_ordering() {
            return Ok(true);
        }
        let request = RequestProcessProposal::from_block(
            block,
            state.round,
            self.chain.initial_height,
            &self.chain.validators,
            self.held_witnesses(block)?,
        );
        Ok(env.check_order(request)?)
    }

    fn keeps_interval(&self, block: &Block) -> bool {
        let last = Time::from(self.chain.last_block_time);
        block.time() >= last.canonical().plus(self.block_interval())
    }

    /// The paper's rules for a prevote: a fresh proposal needs an open lock or one on the same
    /// block, a repeated one also passes with prevotes at least as new as the lock.
    fn may_prevote(&self, block_id: &BlockId) -> bool {
        let state = &self.state;
        let Some(proposal) = &state.proposal else {
            return false;
        };
        let is_locked = state
            .locked
            .as_ref()
            .is_some_and(|locked| locked.id == *block_id);
        if proposal.pol_round == -1 {
            return state.locked_round == -1 || is_locked;
        }
        self.votes.prevote_majority(proposal.pol_round) == Some(block_id)
            && (0..state.round).contains(&proposal.pol_round)
            && (state.locked_round <= proposal.pol_round || is_locked)
    }

    pub(super) fn enter_prevote_wait(&mut self, height: i64, round: i32) -> Act {
        if self.is_past(height, round, Step::PrevoteWait) {
            return Ok(());
        }
        if !self
            .votes
            .prevotes(round)
            .is_some_and(|prevotes| prevotes.has_any_majority())
        {
            return Err(halt("waiting for prevotes without enough of them").into());
        }
        self.schedule(
            self.chain.params.vote_timeout(round),
            round,
            Step::PrevoteWait,
        );
        (self.state.round, self.state.step) = (round, Step::PrevoteWait);
        self.publish_step();
        Ok(())
    }

    pub(super) fn enter_precommit(&mut self, env: &mut dyn Env, height: i64, round: i32) -> Act {
        if self.is_past(height, round, Step::Precommit) {
            return Ok(());
        }
        self.precommit(env, round)?;
        (self.state.round, self.state.step) = (round, Step::Precommit);
        Ok(())
    }

    fn precommit(&mut self, env: &mut dyn Env, round: i32) -> Result<(), super::Halt> {
        let Some(block_id) = self.votes.prevote_majority(round).cloned() else {
            return self.sign_vote(env, VoteType::Precommit, BlockId::default());
        };
        self.event(EventKind::Polka);
        if self.votes.last_majority_round() < Some(round) {
            return Err(halt("prevotes agreed in a round that is not followed"));
        }
        let held = self.state.held();
        let proposed = match (&self.state.proposal, &held) {
            (Some(proposal), Some(held)) if !block_id.is_nil() => {
                (proposal.timestamp == held.block.time()).then_some(held)
            }
            _ => None,
        };
        let Some(proposed) = proposed else {
            self.process_polka_block(env)?;
            return self.sign_vote(env, VoteType::Precommit, BlockId::default());
        };
        let is_locked = self
            .state
            .locked
            .as_ref()
            .is_some_and(|locked| locked.id == block_id);
        if *proposed.id() != block_id {
            if !is_locked {
                self.state.retarget(&block_id);
            }
            return self.sign_vote(env, VoteType::Precommit, BlockId::default());
        }

        // What ran elsewhere can run again. This node need not be the one that is right.
        if self.readiness() != Readiness::Ready || self.is_refused(&block_id) {
            return self.sign_vote(env, VoteType::Precommit, BlockId::default());
        }

        let checked = self
            .ensure_processed(env, round)
            .and_then(|()| self.validate_processed(env));
        match checked {
            Ok(()) => {}
            // By the older rule a node stops at a block that the others would have.
            Err(Stop::Refused(_)) if self.chain.params.fixes_validators() => {
                return self.sign_vote(env, VoteType::Precommit, BlockId::default());
            }
            Err(error) => return Err(error.fatal()),
        }
        if let Some(held) = held {
            let block = held.block.clone();
            self.state.locked = Some(Locked {
                id: block_id.clone(),
                block: Some(held),
            });
            self.state.keep_locked_witnesses(&block, !is_locked);
        }
        if is_locked {
            self.state.locked_round = round;
            self.event(EventKind::Relock);
            return self.sign_vote(env, VoteType::Precommit, block_id);
        }
        self.state.locked_round = self.state.round;
        self.event(EventKind::Lock);
        self.sign_vote(env, VoteType::Precommit, block_id)?;
        if self.update_valid_block(env)? {
            self.publish_valid_block();
        }
        Ok(())
    }

    pub(super) fn enter_precommit_wait(&mut self, height: i64, round: i32) -> Act {
        let state = &self.state;
        if state.height != height
            || round < state.round
            || (round == state.round && state.triggered_precommit_wait)
        {
            return Ok(());
        }
        if !self
            .votes
            .precommits(round)
            .is_some_and(|precommits| precommits.has_any_majority())
        {
            return Err(halt("waiting for precommits without enough of them").into());
        }
        self.schedule(
            self.chain.params.vote_timeout(round),
            round,
            Step::PrecommitWait,
        );
        self.state.triggered_precommit_wait = true;
        self.publish_step();
        Ok(())
    }

    /// Makes the round's block the valid block. Says whether it was another one.
    pub(super) fn update_valid_block(&mut self, env: &mut dyn Env) -> Result<bool, super::Halt> {
        let state = &mut self.state;
        state.valid_round = state.round;
        let Some(held) = state.held() else {
            return Ok(false);
        };
        if state
            .valid
            .as_ref()
            .is_some_and(|valid| valid.id() == held.id())
        {
            state.keep_valid_witnesses(&held.block, false);
            return Ok(false);
        }
        state.valid_receive_time = match &state.proposal {
            Some(proposal) if proposal.block_id == *held.id() => state.proposal_receive_time,
            _ => env.now()?,
        };
        let block = held.block.clone();
        state.valid = Some(held);
        state.keep_valid_witnesses(&block, true);
        Ok(true)
    }

    fn is_past(&self, height: i64, round: i32, step: Step) -> bool {
        let state = &self.state;
        state.height != height
            || round < state.round
            || (round == state.round && step <= state.step)
    }

    /// Signs a vote and hands it back to this machine as an input. Without a signature there is
    /// no vote, and the round goes on.
    fn sign_vote(
        &mut self,
        env: &mut dyn Env,
        vote_type: VoteType,
        block_id: BlockId,
    ) -> Result<(), super::Halt> {
        let Some((index, pro_tx_hash)) = self.validator_index() else {
            return Ok(());
        };
        env.flush()?;
        let mut vote = Vote {
            vote_type,
            height: self.state.height,
            round: self.state.round,
            block_id,
            pro_tx_hash,
            index,
            signature: Vec::new(),
            extensions: Vec::new(),
        };
        let mut timeout = SECOND;
        if vote_type == VoteType::Precommit && !vote.block_id.is_nil() {
            timeout = self.chain.params.vote_timeout(vote.round);
            vote.extensions = self.extend_vote(env, &vote.block_id, vote.height, vote.round)?;
        }
        let request = SignRequest::Vote {
            vote: &vote,
            lock: self
                .state
                .locked
                .as_ref()
                .map(|locked| (self.state.locked_round, &locked.id)),
            pol_round: self
                .state
                .proposal
                .as_ref()
                .map_or(-1, |proposal| proposal.pol_round),
        };
        let Some(signatures) = env.sign(request, timeout)? else {
            return Ok(());
        };
        if signatures.extensions.len() != vote.extensions.len() {
            return Err(halt("the signer left out a vote extension"));
        }
        vote.signature = signatures.signature;
        for (extension, signature) in vote.extensions.iter_mut().zip(signatures.extensions) {
            *extension = VoteExtension {
                signature,
                ..std::mem::take(extension)
            };
        }
        self.outputs
            .push(Output::Enqueue(Message::Vote(Arc::new(vote))));
        Ok(())
    }
}
