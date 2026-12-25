//! Commits: those peers send, those this node's precommits make, and how they are applied.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::witnesses::{bad_decision, Readiness};
use super::{halt, settle, Act, Env, Halt, Input, Machine, Output, Peer, RoundState, Step, Stop};
use crate::{BlockId, Commit, ConsensusError, HeightVoteSet};

/// Commits for the height that arrived while another one waited for its block, one a peer.
#[derive(Debug, Default)]
pub(super) struct Candidates {
    height: i64,
    commits: Vec<(Option<String>, Arc<Commit>)>,
}

impl Candidates {
    fn holds(&self, height: i64, peer: Option<&str>, commit: &Commit) -> bool {
        self.height == height
            && self
                .commits
                .iter()
                .any(|(sender, held)| sender.as_deref() == peer && is_same(held, commit))
    }

    fn add(
        &mut self,
        height: i64,
        peer: Option<&str>,
        commit: Arc<Commit>,
        connected: impl Fn(&str) -> bool,
    ) {
        self.reset(height);
        self.commits.retain(|(sender, _)| {
            sender.as_deref() == peer || sender.as_deref().is_none_or(&connected)
        });
        match self
            .commits
            .iter_mut()
            .find(|(sender, _)| sender.as_deref() == peer)
        {
            Some((_, held)) => *held = commit,
            None => self.commits.push((peer.map(str::to_string), commit)),
        }
    }

    fn take(&mut self, height: i64) -> Vec<Arc<Commit>> {
        self.reset(height);
        std::mem::take(&mut self.commits)
            .into_iter()
            .map(|(_, commit)| commit)
            .collect()
    }

    fn reset(&mut self, height: i64) {
        if self.height != height {
            self.height = height;
            self.commits.clear();
        }
    }
}

/// Whether two commits say the same, apart from the block signature.
fn is_same(a: &Commit, b: &Commit) -> bool {
    a.height == b.height
        && a.round == b.round
        && a.block_id == b.block_id
        && a.threshold_vote_extensions == b.threshold_vote_extensions
}

fn refused(reason: &'static str) -> ConsensusError {
    ConsensusError::Refused("commit", reason)
}

impl Machine {
    /// Handles a commit from a peer: applies it when its block is here, and otherwise collects
    /// the block.
    pub(super) fn try_add_commit(
        &mut self,
        env: &mut dyn Env,
        commit: &Arc<Commit>,
        from: Option<&Peer>,
    ) -> Act {
        let result = self.judge_commit(env, commit, from);
        if let (Err(Stop::Refused(ConsensusError::Signature(_))), Some(peer)) = (&result, from) {
            self.outputs.push(Output::PeerError(peer.clone()));
        }
        if !result? {
            return Ok(());
        }
        self.add_commit(env, commit, from)
    }

    /// Checks a peer's commit and says whether to apply it now.
    fn judge_commit(
        &mut self,
        env: &mut dyn Env,
        commit: &Arc<Commit>,
        from: Option<&Peer>,
    ) -> Act<bool> {
        if let Some(parked) = self.state.commit.clone() {
            if commit.height == self.state.height {
                self.queue_candidate(&parked, commit, from)?;
            }
            return Ok(false);
        }
        if commit.height != self.state.height {
            return Ok(false);
        }
        self.verify_commit(commit)?;
        let block_id = &commit.block_id;
        let wrong_block = self.state.collects(block_id)
            && self
                .state
                .proposal_block
                .as_ref()
                .is_some_and(|block| block.id != *block_id);
        if wrong_block {
            return Err(refused("its parts make another block").into());
        }

        if commit.round > self.state.round {
            self.park(commit)?;
            let held = self.holds_ready(block_id);
            if held {
                if let Err(stop) = self.verify_held_commit(env, commit) {
                    self.state.commit = None;
                    return Err(stop);
                }
            }
            self.enter_new_round(env, commit.height, commit.round)?;
            return Ok(held && self.holds_ready(block_id));
        }
        if !self.holds_ready(block_id) || self.is_refused(block_id) {
            self.park(commit)?;
            self.publish_valid_block();
            return Ok(false);
        }
        self.verify_held_commit(env, commit)?;
        self.state.commit = Some(commit.clone());
        Ok(true)
    }

    fn park(&mut self, commit: &Arc<Commit>) -> Result<(), Halt> {
        self.state.retarget(&commit.block_id);
        self.state.commit = Some(commit.clone());
        self.halt_on_bad_decision()
    }

    fn verify_commit(&self, commit: &Commit) -> Result<(), ConsensusError> {
        let electorate = self.electorate();
        electorate.validators.verify_commit(
            electorate.bls,
            electorate.chain_id,
            &commit.block_id,
            self.state.height,
            commit,
        )
    }

    fn has_candidate(&self, parked: &Commit, commit: &Commit, peer: Option<&str>) -> bool {
        is_same(parked, commit) || self.candidates.holds(self.state.height, peer, commit)
    }

    /// Whether a peer's commit is good, and this node does not have it yet.
    pub(super) fn is_new_commit(&self, commit: &Commit, peer: &str) -> bool {
        let parked = self.state.commit.as_ref();
        commit.height == self.state.height
            && !parked.is_some_and(|parked| self.has_candidate(parked, commit, Some(peer)))
            && self.verify_commit(commit).is_ok()
    }

    /// Keeps a second commit, in case the application rejects the first one's extensions.
    fn queue_candidate(
        &mut self,
        parked: &Commit,
        commit: &Arc<Commit>,
        from: Option<&Peer>,
    ) -> Act {
        let height = self.state.height;
        let peer = from.map(|peer| peer.id.as_str());
        if self.has_candidate(parked, commit, peer) {
            return Ok(());
        }
        self.verify_commit(commit)?;
        let peers = &self.peers;
        self.candidates
            .add(height, peer, commit.clone(), |peer| peers.contains(peer));
        Ok(())
    }

    /// Checks that the round's block is the one a commit names.
    fn check_commit_block(&self, commit: &Commit) -> Result<(), ConsensusError> {
        match self.state.holds(&commit.block_id) {
            true => Ok(()),
            false => Err(refused("its block is not here, or it is for another one")),
        }
    }

    /// Checks a commit whose block is here, which includes having the application run it.
    fn verify_held_commit(&mut self, env: &mut dyn Env, commit: &Commit) -> Act {
        self.check_commit_block(commit)?;
        self.refuse_unprocessed_commit(commit)?;
        if let Err(stop) = self.ensure_processed(env, commit.round) {
            let block = self.state.proposal_block.as_ref();
            let block = block.filter(|block| block.witnesses.is_some());
            return Err(match (&stop, block) {
                (Stop::Refused(ConsensusError::Rejected), Some(block)) => {
                    bad_decision(block).into()
                }
                _ => stop,
            });
        }
        self.validate_processed(env)?;
        self.verify_commit_extensions(env, commit)
    }

    /// Picks the first good commit once the block that commits waited for is complete. Commits
    /// of the round the application ran the block in go first, to spare it another run.
    pub(super) fn select_parked_commit(
        &mut self,
        env: &mut dyn Env,
    ) -> Result<Option<Arc<Commit>>, Halt> {
        let Some(parked) = self.state.commit.take() else {
            return Ok(None);
        };
        let mut candidates = vec![parked];
        candidates.extend(self.candidates.take(self.state.height));
        let mut ranks = BTreeMap::new();
        if let Some(uncommitted) = &self.state.uncommitted {
            if self.is_processed(uncommitted.round) {
                ranks.insert(uncommitted.round, 0);
            }
        }
        for (index, commit) in candidates.iter().enumerate() {
            ranks.entry(commit.round).or_insert(index + 1);
        }
        candidates.sort_by_key(|commit| ranks.get(&commit.round).copied());
        for commit in candidates {
            match self.verify_held_commit(env, &commit) {
                Ok(()) => {
                    self.state.commit = Some(commit.clone());
                    return Ok(Some(commit));
                }
                Err(Stop::Halt(halt)) => return Err(halt),
                Err(_) => {}
            }
        }
        Ok(None)
    }

    /// Applies a verified commit, and starts the next height.
    pub(super) fn add_commit(
        &mut self,
        env: &mut dyn Env,
        commit: &Arc<Commit>,
        from: Option<&Peer>,
    ) -> Act {
        self.collect_decided(&commit.block_id);
        if self.state.proposal_block.is_none() {
            return Ok(());
        }
        self.decide(env, commit.round)?;
        self.apply_commit(env, commit)?;
        self.outputs.push(Output::HasCommit(commit.clone()));
        self.begin_first_round(env)?;
        self.mark_useful(from);
        Ok(())
    }

    /// Moves to the step in which a block is decided.
    fn decide(&mut self, env: &mut dyn Env, round: i32) -> Result<(), Halt> {
        self.state.step = Step::ApplyCommit;
        self.state.commit_round = round;
        self.state.commit_time = Some(env.now()?);
        self.publish_step();
        Ok(())
    }

    /// Makes the round hold or collect the block a quorum decided on.
    fn collect_decided(&mut self, block_id: &BlockId) {
        self.state.use_locked_block(block_id);
        if !self.state.holds(block_id) {
            self.state.retarget(block_id);
            self.publish_valid_block();
        }
    }

    /// Acts on a majority of this node's own precommits.
    pub(super) fn enter_commit(&mut self, env: &mut dyn Env, height: i64, round: i32) -> Act {
        if self.state.height != height || self.state.step >= Step::ApplyCommit {
            return Ok(());
        }
        let Some(block_id) = self.votes.precommit_majority(round).cloned() else {
            return Err(halt("a decision without enough precommits").into());
        };
        self.collect_decided(&block_id);
        self.decide(env, round)?;
        settle(self.try_finalize(env, height))?;
        Ok(())
    }

    /// Applies the commit this node's precommits make, once the block is here.
    pub(super) fn try_finalize(&mut self, env: &mut dyn Env, height: i64) -> Act {
        if self.state.height != height {
            return Err(halt("a decision for another height").into());
        }
        let Some(commit) = self
            .votes
            .precommits(self.state.commit_round)
            .and_then(|precommits| precommits.commit(&self.chain.validators))
        else {
            return Ok(());
        };
        let has_block = self
            .state
            .proposal_block
            .as_ref()
            .is_some_and(|block| block.id == commit.block_id);
        if commit.block_id.is_nil() || !has_block || self.state.step != Step::ApplyCommit {
            return Ok(());
        }
        if self.readiness() != Readiness::Ready {
            return Ok(self.halt_on_bad_decision()?);
        }
        if self.refuse_unprocessed_commit(&commit).is_err() {
            return Ok(());
        }
        self.ensure_processed(env, commit.round)
            .map_err(Stop::fatal)?;
        match self.verify_commit_extensions(env, &commit) {
            Ok(()) => {}
            Err(Stop::Halt(halt)) => return Err(halt.into()),
            // A peer's commit may still come with extensions the application accepts.
            Err(_) => return Ok(()),
        }
        settle(self.apply_commit(env, &Arc::new(commit)))?;
        Ok(())
    }

    fn apply_commit(&mut self, env: &mut dyn Env, commit: &Arc<Commit>) -> Act {
        self.check_commit_block(commit)?;
        if self.readiness() != Readiness::Ready {
            return Err(refused("the witnesses of its block are not here").into());
        }
        self.ensure_processed(env, commit.round)
            .map_err(Stop::fatal)?;
        self.validate_processed(env).map_err(Stop::fatal)?;
        let Some(held) = self.state.held() else {
            return Err(refused("its block is not here").into());
        };
        let commit_time = self.state.commit_time;
        let start_time = commit_time.ok_or_else(|| halt("a decision without a time"))?;
        let witnesses = self.witness_parts();
        env.save_block(&held.block, &held.parts, commit, witnesses.as_deref())?;
        let (chain, immediately) = self.finalize(env, &held.block, commit, start_time)?;

        let height = chain.next_height();
        self.votes = HeightVoteSet::new(height, &chain.validators);
        self.chain = chain;
        let state = RoundState::new(height, start_time, Some(commit.clone()));
        let previous = std::mem::replace(&mut self.state, state);
        self.state.commit_time = commit_time;
        self.state.uncommitted = previous.uncommitted;
        self.state.processed_block_id = previous.processed_block_id;
        self.state.valid_receive_time = previous.valid_receive_time;
        self.state.propose_immediately = immediately;
        self.end_completion();
        self.check_proposer()?;
        env.log(&Input::Start)?;
        self.publish_step();
        self.schedule_start(env)?;
        Ok(())
    }
}
