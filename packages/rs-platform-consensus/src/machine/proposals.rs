//! Proposals and the parts of their blocks.

use std::sync::Arc;

use super::completion::{all_parts, proposal_of};
use super::witnesses::Readiness;
use super::{Act, Env, EventKind, Machine, Output, Peer, SignRequest, Step, Stop};
use crate::{Block, ConsensusError, Message, Part, PartSet, Proposal, Time};

fn refused(reason: &'static str) -> Stop {
    ConsensusError::Refused("proposal", reason).into()
}

impl Machine {
    pub(super) fn handle_proposal(
        &mut self,
        env: &mut dyn Env,
        proposal: Proposal,
        received: Time,
    ) -> Act {
        self.set_proposal(proposal, received)?;
        if self.state.proposal.is_some() && self.waiting_for_transactions() {
            return self.enter_propose(env, self.state.height, self.state.round);
        }
        Ok(())
    }

    /// Checks a proposal. Gives it as this node understands it, and whether its signature could
    /// be checked, or nothing when the round has no use for it.
    pub(super) fn judge_proposal(&self, mut proposal: Proposal) -> Act<Option<(Proposal, bool)>> {
        let state = &self.state;
        if state.proposal.is_some()
            || proposal.height != state.height
            || proposal.round != state.round
        {
            return Ok(None);
        }
        // Nobody proposes in round 0 what everybody builds.
        if self.is_completing() && (self.is_waiting() || proposal.round == 0) {
            return Ok(None);
        }
        if state.commit.as_ref().is_some_and(|commit| {
            state.collects(&commit.block_id) && proposal.block_id != commit.block_id
        }) {
            return Ok(None);
        }
        if proposal.pol_round < -1 || proposal.pol_round >= proposal.round {
            return Err(refused("the earlier round is not earlier"));
        }
        if proposal.core_chain_locked_height < self.chain.last_core_chain_locked_height {
            return Err(refused("the core chain locked height went back"));
        }
        self.check_proposed_witnesses(&mut proposal)?;
        if let Some(block) = &state.proposal_block {
            if block.id != proposal.block_id {
                return Err(refused("it is not for the block that is here"));
            }
            if block.header.core_chain_locked_height != proposal.core_chain_locked_height {
                return Err(refused("its core chain locked height is not its block's"));
            }
            if block.witnesses != proposal.witnesses {
                return Err(refused("its witnesses are not its block's"));
            }
        }
        let is_signed = self.verify_proposal(&proposal)?;
        Ok(Some((proposal, is_signed)))
    }

    fn set_proposal(&mut self, proposal: Proposal, received: Time) -> Act {
        let Some((proposal, is_signed)) = self.judge_proposal(proposal)? else {
            return Ok(());
        };
        if self.state.proposal_parts.is_none() {
            let header = proposal.block_id.part_set_header.clone();
            self.state.proposal_parts = Some(Arc::new(PartSet::from_header(header)));
        }
        if let Some(header) = proposal.witnesses.as_ref().filter(|_| is_signed) {
            self.state
                .collect_proposed_witnesses(&proposal.block_id, header);
        }
        self.state.proposal = Some(proposal);
        self.state.proposal_receive_time = received;
        Ok(())
    }

    /// Says whether the signature could be checked, which alone covers the witnesses.
    fn verify_proposal(&self, proposal: &Proposal) -> Act<bool> {
        let chain = &self.chain;
        let proposer = &chain.validators.validators[self.round_proposer(self.state.round)?];
        let commit = self
            .state
            .commit
            .as_ref()
            .filter(|commit| commit.round == proposal.round);
        if commit.is_some_and(|commit| commit.block_id != proposal.block_id) {
            return Err(refused("the round decided on another block"));
        }
        if self.state.proposal_parts.is_some() && !self.state.collects(&proposal.block_id) {
            return Err(refused("the round collects another block"));
        }
        let Some(public_key) = &proposer.public_key else {
            return match commit {
                Some(_) => Ok(false),
                None => Err(refused("its proposer's key is unknown")),
            };
        };
        let sign_hash = chain
            .validators
            .sign_hash(&proposal.sign_item(&chain.chain_id));
        if !self.bls.verify(public_key, &sign_hash, &proposal.signature) {
            return Err(ConsensusError::Signature("proposal").into());
        }
        Ok(true)
    }

    /// Proposes the valid block again, or a new one.
    pub(super) fn propose(&mut self, env: &mut dyn Env, round: i32) -> Act {
        let Some(proposer) = self.validator else {
            return Err(refused("this node is no validator"));
        };
        let repeated = self
            .state
            .valid
            .clone()
            .filter(|valid| self.may_repeat(&valid.block))
            .filter(|_| !self.state.has_bad_valid_block());
        let (block, parts, witnesses, pol_round) = match repeated {
            Some(valid) => {
                let witnesses = self.state.valid_witness_parts();
                (valid.block, valid.parts, witnesses, self.state.valid_round)
            }
            None => {
                let (block, parts, witnesses) = self.create_block(env, proposer, round)?;
                (block, parts, witnesses.map(Arc::new), -1)
            }
        };
        let proposal = proposal_of(&block, round, pol_round);
        self.send_proposal(env, proposal, &parts, witnesses.as_deref())
    }

    /// Signs a proposal and hands it back to this machine, with the parts of its block.
    pub(super) fn send_proposal(
        &mut self,
        env: &mut dyn Env,
        mut proposal: Proposal,
        parts: &PartSet,
        witnesses: Option<&PartSet>,
    ) -> Act {
        let (height, round) = (proposal.height, proposal.round);
        let request = SignRequest::Proposal(&proposal);
        let Some(signatures) = env.sign(request, self.chain.params.propose)? else {
            return Err(refused("this validator cannot sign it"));
        };
        proposal.signature = signatures.signature;
        self.outputs
            .push(Output::Enqueue(Message::Proposal(proposal)));
        for part in all_parts(parts) {
            self.outputs.push(Output::Enqueue(Message::BlockPart {
                height,
                round,
                part,
            }));
        }
        for part in witnesses.map(all_parts).unwrap_or_default() {
            self.outputs.push(Output::Enqueue(Message::WitnessPart {
                height,
                round,
                part,
            }));
        }
        Ok(())
    }

    /// Whether to propose the valid block again.
    fn may_repeat(&self, block: &Block) -> bool {
        if !self.config.times_repeated_blocks || self.chain.params.fixes_validators() {
            return true;
        }
        if self.starts_at_genesis() {
            return block.time() == self.chain.last_block_time.into();
        }
        self.chain.params.is_timely(
            block.time(),
            self.state.valid_receive_time,
            self.state.valid_round,
        )
    }

    pub(super) fn add_part(
        &mut self,
        env: &mut dyn Env,
        height: i64,
        part: &Arc<Part>,
        from: Option<&Peer>,
    ) -> Act {
        let had_commit = self.state.commit.is_some();
        let mut added = false;
        let result = self.collect_part(env, height, part, from, &mut added);
        let result = result.and_then(|()| {
            let commit_gone = self.state.commit.is_none() && self.state.height == height;
            let is_complete = self
                .state
                .proposal_parts
                .as_ref()
                .is_some_and(|parts| parts.is_complete());
            if added && (!had_commit || commit_gone) && is_complete {
                self.complete_proposal(env, height)
            } else {
                Ok(())
            }
        });
        if added {
            self.mark_useful(from);
        }
        result
    }

    fn collect_part(
        &mut self,
        env: &mut dyn Env,
        height: i64,
        part: &Arc<Part>,
        from: Option<&Peer>,
        added: &mut bool,
    ) -> Act {
        if self.state.height != height {
            return Ok(());
        }
        let max_bytes = self.max_block_bytes();
        let Some(parts) = &mut self.state.proposal_parts else {
            return Ok(());
        };
        *added = Arc::make_mut(parts).add(part.clone())?;
        if parts.byte_size() > max_bytes {
            return Err(refused("its block is too large"));
        }
        if !*added || !parts.is_complete() {
            return Ok(());
        }
        let block = Block::from_parts(parts, &self.chain.params)?;
        if let Some(proposal) = &mut self.state.proposal {
            if block.id.hash == proposal.block_id.hash
                && block.id.part_set_header == proposal.block_id.part_set_header
                && block.witnesses == proposal.witnesses
            {
                // The proposal's signature covers neither of these.
                proposal.core_chain_locked_height = block.header.core_chain_locked_height;
                proposal.block_id = block.id.clone();
            } else {
                self.state.drop_proposal();
            }
        }
        let block_id = block.id.clone();
        self.state.proposal_block = Some(Arc::new(block));
        if self.adopt_witnesses()? {
            self.announce_witnesses();
        }
        if self.state.commit.is_some() && self.readiness() == Readiness::Ready {
            if let Some(commit) = self.select_parked_commit(env)? {
                return self.add_commit(env, &commit, from);
            }
        }
        self.event(EventKind::CompleteProposal(block_id));
        Ok(())
    }

    /// Goes on with the round once its block is complete.
    pub(super) fn complete_proposal(&mut self, env: &mut dyn Env, height: i64) -> Act {
        let round = self.state.round;
        let majority = self.votes.prevote_majority(round).cloned();
        let block_id = self.state.proposal_block.as_ref().map(|block| &block.id);
        if self.state.valid_round < round && majority.is_some() && majority.as_ref() == block_id {
            self.update_valid_block(env)?;
        }
        if self.state.step <= Step::Propose && self.is_proposal_complete() {
            self.enter_prevote(env, height, round)?;
            if majority.is_some() {
                return self.enter_precommit(env, height, self.state.round);
            }
            return Ok(());
        }
        if self.state.step == Step::ApplyCommit {
            return self.try_finalize(env, height);
        }
        Ok(self.process_polka_block(env)?)
    }
}
