//! Counting votes, and what a majority sets off.

use std::collections::BTreeSet;
use std::sync::Arc;

use super::{settle, Act, Env, Machine, Output, Peer, Step, Stop};
use crate::{BlockId, ConsensusError, Vote, VoteError, VoteType};

/// The most conflicting votes of a height to remember.
const MAX_REPORTED: usize = 4_096;

/// The conflicting votes that were turned into evidence, so that each is only once.
#[derive(Debug, Default)]
pub(super) struct ReportedVotes {
    height: i64,
    seen: BTreeSet<(i32, VoteType, i32, BlockId)>,
}

impl ReportedVotes {
    fn is_first(&mut self, vote: &Vote) -> bool {
        if self.height != vote.height {
            self.height = vote.height;
            self.seen.clear();
        }
        let key = (
            vote.round,
            vote.vote_type,
            vote.index,
            vote.block_id.clone(),
        );
        if self.seen.contains(&key) {
            return false;
        }
        if self.seen.len() < MAX_REPORTED {
            self.seen.insert(key);
        }
        true
    }
}

impl Machine {
    pub(super) fn add_vote(
        &mut self,
        env: &mut dyn Env,
        vote: &Arc<Vote>,
        from: Option<&Peer>,
    ) -> Act {
        if vote.height != self.state.height || !self.chain.validators.has_public_keys {
            return Ok(());
        }
        if vote.index < 0 || vote.index as usize >= self.chain.validators.validators.len() {
            return Err(ConsensusError::Refused("vote", "no such validator index").into());
        }
        let own = self.validator == Some(vote.pro_tx_hash);
        let extended = vote.vote_type == VoteType::Precommit && !vote.block_id.is_nil() && !own;
        if extended && !self.check_extensions(env, vote)? {
            return Ok(());
        }
        let electorate = super::Electorate {
            bls: self.bls.as_ref(),
            chain_id: &self.chain.chain_id,
            validators: &self.chain.validators,
        };
        match self.votes.add(electorate, vote, extended) {
            Ok(false) => Ok(()),
            Ok(true) => {
                self.outputs.push(Output::HasVote(vote.clone()));
                let result = match vote.vote_type {
                    VoteType::Prevote => self.follow_prevote(env, vote),
                    VoteType::Precommit => self.follow_precommit(env, vote.round),
                };
                self.mark_useful(from);
                Ok(result?)
            }
            Err(VoteError::Refused(error)) => Err(error.into()),
            Err(VoteError::Conflicting { first, added }) => {
                if self.validator.is_some() && !own && self.reported.is_first(vote) {
                    self.outputs
                        .push(Output::ConflictingVotes(first, vote.clone()));
                }
                if added {
                    self.mark_useful(from);
                    // It counts like any other vote, because a peer claimed the majority it is of.
                    if self.chain.params.fixes_validators() {
                        self.outputs.push(Output::HasVote(vote.clone()));
                        match vote.vote_type {
                            VoteType::Prevote => self.follow_prevote(env, vote)?,
                            VoteType::Precommit => self.follow_precommit(env, vote.round)?,
                        }
                    }
                }
                Err(ConsensusError::Refused("vote", "the validator voted twice").into())
            }
        }
    }

    /// Checks the signatures and the extensions of another validator's precommit. Says whether
    /// the vote still has to be counted.
    fn check_extensions(&mut self, env: &mut dyn Env, vote: &Arc<Vote>) -> Act<bool> {
        let index = vote.index as usize;
        let known = self
            .votes
            .precommits(vote.round)
            .and_then(|precommits| precommits.get(index));
        if known.is_some_and(|known| {
            known.signature == vote.signature && known.has_same_extensions(vote)
        }) {
            return Ok(false);
        }
        let validators = &self.chain.validators;
        let voter = &validators.validators[index];
        if voter.pro_tx_hash != vote.pro_tx_hash {
            return Err(
                ConsensusError::Refused("vote", "the validator is not at its index").into(),
            );
        }
        vote.verify(
            self.bls.as_ref(),
            &self.chain.chain_id,
            validators,
            voter.public_key.as_deref(),
        )?;
        self.ensure_own_round(env)?;
        self.verify_extensions(
            env,
            &vote.block_id,
            vote.height,
            vote.round,
            Some(&vote.pro_tx_hash),
            &vote.extensions,
        )?;
        Ok(true)
    }

    fn follow_prevote(&mut self, env: &mut dyn Env, vote: &Vote) -> Result<(), super::Halt> {
        let round = vote.round;
        let majority = self.votes.prevote_majority(round).cloned();
        if let Some(block_id) = majority.as_ref().filter(|block_id| !block_id.is_nil()) {
            if self.state.valid_round < round && round == self.state.round {
                if self
                    .state
                    .proposal_block
                    .as_ref()
                    .is_some_and(|block| block.id == *block_id)
                {
                    self.update_valid_block(env)?;
                }
                self.state.retarget(block_id);
                if self.state.step == Step::Precommit {
                    self.process_polka_block(env)?;
                }
                self.publish_valid_block();
            }
        }

        let height = self.state.height;
        let any = self
            .votes
            .prevotes(round)
            .is_some_and(|prevotes| prevotes.has_any_majority());
        let rests_on_round = self
            .state
            .proposal
            .as_ref()
            .is_some_and(|proposal| proposal.pol_round >= 0 && proposal.pol_round == round);
        if self.state.round < round && any {
            settle(self.enter_new_round(env, height, round))
        } else if self.state.round == round && self.state.step >= Step::Prevote {
            if majority.is_some_and(|block_id| self.is_proposal_complete() || block_id.is_nil()) {
                settle(self.enter_precommit(env, height, round))
            } else if any {
                settle(self.enter_prevote_wait(height, round))
            } else {
                Ok(())
            }
        } else if rests_on_round && self.is_proposal_complete() {
            settle(self.enter_prevote(env, height, self.state.round))
        } else if self.waiting_for_transactions()
            && (majority.is_some() || (round == self.state.round && round > 0))
        {
            settle(self.enter_propose(env, height, self.state.round))
        } else {
            Ok(())
        }
    }

    fn follow_precommit(&mut self, env: &mut dyn Env, round: i32) -> Result<(), super::Halt> {
        let height = self.state.height;
        let Some(precommits) = self.votes.precommits(round) else {
            return Ok(());
        };
        let Some(block_id) = precommits.majority() else {
            if self.state.round <= round && precommits.has_any_majority() {
                settle(self.enter_new_round(env, height, round))?;
                settle(self.enter_precommit_wait(height, round))?;
            }
            return Ok(());
        };
        let is_nil = block_id.is_nil();
        settle(self.enter_new_round(env, height, round))?;
        settle(self.enter_precommit(env, height, round))?;
        if is_nil {
            return settle(self.enter_precommit_wait(height, round));
        }
        settle(self.enter_commit(env, height, round))?;
        if self.state.step == Step::NewHeight {
            self.begin_first_round(env)?;
        }
        Ok(())
    }
}

impl From<VoteError> for Stop {
    fn from(error: VoteError) -> Self {
        match error {
            VoteError::Refused(error) => Self::Refused(error),
            VoteError::Conflicting { .. } => {
                Self::Refused(ConsensusError::Refused("vote", "the validator voted twice"))
            }
        }
    }
}
