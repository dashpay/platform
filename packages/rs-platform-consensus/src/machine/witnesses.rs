//! The witnesses beside the round's block: collecting their parts, and what they say of the block.
//!
//! The round has those of the block it collects. Those of the valid and the locked block stay next
//! to these, so that no part has to come twice when a later round proposes such a block again.

use std::sync::Arc;

use super::{Act, Env, Halt, Machine, Peer, RoundState, Stop};
use crate::witness::check_commitment;
use crate::{Block, BlockId, ConsensusError, Part, PartSet, PartSetHeader, Proposal, Witnesses};

/// What is known of the witnesses of one block.
#[derive(Debug, Clone, PartialEq)]
pub struct Sidecar {
    /// What the block or its proposal commits to, or nothing for a block that lacks the commitment
    /// it needs.
    pub header: Option<PartSetHeader>,
    /// The parts as they arrive, until it is known that they are of no use.
    pub parts: Option<Arc<PartSet>>,
    /// Whether they are good, once that is known.
    pub verdict: Option<bool>,
    /// Whether the block itself named them, and not only a proposal.
    pub from_block: bool,
}

/// Whether the round's block can be run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Readiness {
    /// It has no witnesses, or they are here and good.
    Ready,
    /// Its witnesses are still to come.
    Waiting,
    /// No witnesses can make it a good block.
    Bad,
}

impl Sidecar {
    fn collecting(parts: PartSet, from_block: bool) -> Self {
        Self {
            header: Some(parts.header().clone()),
            parts: Some(Arc::new(parts)),
            verdict: None,
            from_block,
        }
    }

    fn bad(header: Option<PartSetHeader>, from_block: bool) -> Self {
        Self {
            header,
            parts: None,
            verdict: Some(false),
            from_block,
        }
    }

    /// Whether these are the witnesses of a block, or say that it lacks a commitment to any.
    fn belongs_to(&self, block: &Block) -> bool {
        match &block.witnesses {
            Some(header) => self.header.as_ref() == Some(header),
            None => self.header.is_none() && self.from_block && self.verdict == Some(false),
        }
    }

    /// Whether they are all here and were found to be good for a block.
    pub(super) fn is_good_for(&self, block: &Block) -> bool {
        block.witnesses.is_some()
            && self.belongs_to(block)
            && self.from_block
            && self.verdict == Some(true)
            && self.parts.as_ref().is_some_and(|parts| parts.is_complete())
    }

    fn is_bad_for(&self, block: &Block) -> bool {
        self.belongs_to(block) && self.from_block && self.verdict == Some(false)
    }

    fn collects_for(&self, block: &Block) -> bool {
        block.witnesses.is_some()
            && self.belongs_to(block)
            && self.from_block
            && self.verdict.is_none()
            && self.parts.is_some()
    }

    /// Whether both are one and the same, and not only alike.
    fn is(&self, other: &Self) -> bool {
        let has_same_parts = match (&self.parts, &other.parts) {
            (Some(one), Some(other)) => Arc::ptr_eq(one, other),
            (None, None) => self.header == other.header,
            _ => false,
        };
        has_same_parts && self.verdict == other.verdict && self.from_block == other.from_block
    }
}

/// Adds the parts that others have to a set for the same witnesses. Parts of a wrong size stay out.
fn merge(into: &mut PartSet, other: &PartSet) {
    if into.header() != other.header() {
        return;
    }
    for index in 0..other.header().total as usize {
        let Some(part) = other.get(index).filter(|_| other.is_cut_evenly(index)) else {
            continue;
        };
        if into.get(index).is_none() {
            // It was checked against the same header before.
            let _ = into.add(part.clone());
        }
    }
}

/// What the slot of a block has after news of the same block's witnesses. Nothing takes the place
/// of a verdict but a better one.
fn refreshed(block: &Block, current: Option<Sidecar>, news: &Sidecar) -> Option<Sidecar> {
    let is = |sidecar: &Option<Sidecar>, test: fn(&Sidecar, &Block) -> bool| {
        sidecar.as_ref().is_some_and(|sidecar| test(sidecar, block))
    };
    if news.is_good_for(block) {
        return Some(news.clone());
    }
    if is(&current, Sidecar::is_good_for) {
        return current;
    }
    if news.is_bad_for(block) {
        return Some(news.clone());
    }
    if is(&current, Sidecar::is_bad_for) || !news.collects_for(block) {
        return current;
    }
    Some(news.clone())
}

impl RoundState {
    /// The valid and the locked block, for those of them that are the block with this ID, with
    /// what is known of their witnesses.
    fn kept(&self, block_id: &BlockId) -> impl Iterator<Item = (&Arc<Block>, &Sidecar)> {
        let locked = self.locked.as_ref();
        let locked = locked.and_then(|locked| locked.block.as_ref());
        let kept = [
            self.valid.as_ref().zip(self.valid_witnesses.as_ref()),
            locked.zip(self.locked_witnesses.as_ref()),
        ];
        let block_id = block_id.clone();
        kept.into_iter()
            .flatten()
            .filter(move |(held, _)| *held.id() == block_id)
            .map(|(held, sidecar)| (&held.block, sidecar))
    }

    /// The good witnesses of a block that this node had in an earlier round.
    pub(super) fn known_witnesses(&self, block_id: &BlockId) -> Option<Sidecar> {
        self.kept(block_id)
            .find(|(block, sidecar)| sidecar.is_good_for(block))
            .map(|(_, sidecar)| sidecar.clone())
    }

    /// The verdict of an earlier round that a block's witnesses are bad.
    fn known_bad(&self, block_id: &BlockId, header: &PartSetHeader) -> Option<Sidecar> {
        self.kept(block_id)
            .find(|(block, sidecar)| {
                block.witnesses.as_ref() == Some(header) && sidecar.is_bad_for(block)
            })
            .map(|(_, sidecar)| sidecar.clone())
    }

    /// Adds the parts that this node got for the same block in an earlier round.
    fn merge_kept(&self, block_id: &BlockId, into: &mut PartSet) {
        for (block, sidecar) in self.kept(block_id) {
            let parts = sidecar.parts.as_ref();
            if let Some(parts) = parts.filter(|_| sidecar.collects_for(block)) {
                merge(into, parts);
            }
        }
    }

    /// Collects the witnesses that a signed proposal names, unless its block did already.
    pub(super) fn collect_proposed_witnesses(
        &mut self,
        block_id: &BlockId,
        header: &PartSetHeader,
    ) {
        let current = self.witnesses.as_ref();
        if current.is_some_and(|sidecar| sidecar.from_block) {
            return;
        }
        let known = self.known_witnesses(block_id);
        if let Some(known) = known.filter(|known| known.header.as_ref() == Some(header)) {
            self.witnesses = Some(known);
            return;
        }
        let is_bad = self.known_bad(block_id, header).is_some();
        let current = current.filter(|sidecar| sidecar.header.as_ref() == Some(header));
        let mut parts = match current {
            None => PartSet::from_header(header.clone()),
            Some(Sidecar {
                parts: Some(parts),
                verdict: None,
                ..
            }) => parts.as_ref().clone(),
            Some(_) => return,
        };
        if !is_bad {
            self.merge_kept(block_id, &mut parts);
        }
        self.witnesses = Some(Sidecar::collecting(parts, false));
    }

    /// Keeps the parts of the round's witnesses with an earlier block that needs them, before the
    /// round ends.
    pub(super) fn keep_witness_parts(&mut self) {
        let (Some(proposal), Some(sidecar)) = (&self.proposal, &self.witnesses) else {
            return;
        };
        let is_open = !sidecar.from_block && sidecar.verdict.is_none();
        let is_proposed = sidecar.header.is_some() && sidecar.header == proposal.witnesses;
        let Some(new) = sidecar.parts.clone().filter(|_| is_open && is_proposed) else {
            return;
        };
        let block_id = proposal.block_id.clone();
        let locked = self.locked.as_ref();
        let locked = locked.and_then(|locked| locked.block.as_ref());
        for (held, sidecar) in [
            (self.valid.as_ref(), &mut self.valid_witnesses),
            (locked, &mut self.locked_witnesses),
        ] {
            let held = held.filter(|held| *held.id() == block_id);
            let (Some(held), Some(sidecar)) = (held, sidecar) else {
                continue;
            };
            if sidecar.collects_for(&held.block) {
                if let Some(parts) = &mut sidecar.parts {
                    merge(Arc::make_mut(parts), &new);
                }
            }
        }
    }

    /// Turns to the witnesses of another block, as far as they are here.
    pub(super) fn turn_to_known_witnesses(&mut self, block_id: &BlockId) {
        self.witnesses = self.known_witnesses(block_id);
    }

    /// Looks for good witnesses of the block that the same parts are to make.
    pub(super) fn prefer_known_witnesses(&mut self, block_id: &BlockId) {
        let is_open = self
            .witnesses
            .as_ref()
            .is_none_or(|sidecar| sidecar.verdict.is_none());
        if is_open {
            self.witnesses = self.known_witnesses(block_id).or(self.witnesses.take());
        }
    }

    /// Takes the witnesses of the locked block, which takes the place of the round's.
    pub(super) fn use_locked_witnesses(&mut self, block: &Block) {
        let is_good =
            |sidecar: &Option<Sidecar>| sidecar.as_ref().is_some_and(|one| one.is_good_for(block));
        if !is_good(&self.locked_witnesses) {
            let own = self.witnesses.clone().filter(|_| self.holds(&block.id));
            let better = own
                .filter(|own| own.is_good_for(block))
                .or_else(|| self.known_witnesses(&block.id));
            if better.is_some() {
                self.locked_witnesses = better;
            }
        }
        self.witnesses = self.locked_witnesses.clone();
    }

    /// Follows the round's block to where the valid block is. `is_new` says that it was not there.
    pub(super) fn keep_valid_witnesses(&mut self, block: &Block, is_new: bool) {
        if is_new {
            self.valid_witnesses = self.witnesses.clone();
        } else if let Some(news) = &self.witnesses {
            self.valid_witnesses = refreshed(block, self.valid_witnesses.take(), news);
        }
        if let Some(known) = self.known_witnesses(&block.id) {
            self.valid_witnesses = Some(known);
        }
    }

    /// Follows the round's block to where the locked block is.
    pub(super) fn keep_locked_witnesses(&mut self, block: &Block, is_new: bool) {
        if !is_new {
            if let Some(news) = &self.witnesses {
                self.locked_witnesses = refreshed(block, self.locked_witnesses.take(), news);
            }
            return;
        }
        self.locked_witnesses = self.witnesses.clone();
        if let Some(known) = self.known_witnesses(&block.id) {
            self.locked_witnesses = Some(known);
        }
    }

    /// Notes something new about the round's witnesses, also with earlier blocks that they belong
    /// to.
    fn update_witnesses(&mut self, sidecar: Sidecar) {
        if let Some(old) = self.witnesses.take() {
            for kept in [&mut self.valid_witnesses, &mut self.locked_witnesses] {
                if kept.as_ref().is_some_and(|kept| kept.is(&old)) {
                    *kept = Some(sidecar.clone());
                }
            }
        }
        self.witnesses = Some(sidecar);
        self.share_witnesses();
    }

    /// Lets the valid and the locked block have what is known of the round's block, when they are
    /// the same.
    fn share_witnesses(&mut self) {
        let (Some(news), Some(block)) = (&self.witnesses, &self.proposal_block) else {
            return;
        };
        // Parts from an earlier round are already among the new ones.
        let locked = self.locked.as_ref();
        let locked = locked.and_then(|locked| locked.block.as_ref());
        if self
            .valid
            .as_ref()
            .is_some_and(|valid| *valid.id() == block.id)
        {
            self.valid_witnesses = refreshed(block, self.valid_witnesses.take(), news);
        }
        if locked.is_some_and(|locked| *locked.id() == block.id) {
            self.locked_witnesses = refreshed(block, self.locked_witnesses.take(), news);
        }
    }

    /// The witnesses of the round's block, if anything is known of them.
    fn block_witnesses(&self) -> Option<&Sidecar> {
        let block = self.proposal_block.as_ref()?;
        let sidecar = self.witnesses.as_ref();
        sidecar.filter(|sidecar| sidecar.belongs_to(block))
    }

    /// The parts of the good witnesses of the valid block, for a new proposal of it.
    pub(super) fn valid_witness_parts(&self) -> Option<Arc<PartSet>> {
        let valid = self.valid.as_ref()?;
        self.known_witnesses(valid.id())?.parts
    }

    /// Whether no witnesses can make the valid block a good one.
    pub(super) fn has_bad_valid_block(&self) -> bool {
        let valid = self.valid.as_ref().zip(self.valid_witnesses.as_ref());
        valid.is_some_and(|(valid, sidecar)| sidecar.is_bad_for(&valid.block))
    }
}

impl Machine {
    /// Reads a proposal by the rules of this height, whose blocks may have no witnesses yet.
    pub(super) fn check_proposed_witnesses(&self, proposal: &mut Proposal) -> Act {
        if !self.chain.params.commits_to_all() {
            proposal.witnesses = None;
        }
        Ok(check_commitment(
            proposal.witnesses.as_ref(),
            &self.chain.params,
        )?)
    }

    /// Whether the round's block can be voted for: its witnesses are here, and it ran where that
    /// happens elsewhere.
    pub(super) fn readiness(&self) -> Readiness {
        match (self.witness_readiness(), &self.state.proposal_block) {
            (Readiness::Ready, Some(block)) if !self.has_run(block) => Readiness::Waiting,
            (readiness, _) => readiness,
        }
    }

    /// What is known of the witnesses of the round's block.
    pub(super) fn witness_readiness(&self) -> Readiness {
        let Some(block) = &self.state.proposal_block else {
            return Readiness::Waiting;
        };
        let verdict = self.state.block_witnesses().map(|sidecar| sidecar.verdict);
        match (verdict, &block.witnesses) {
            (Some(Some(false)), _) => Readiness::Bad,
            (_, None) | (Some(Some(true)), _) => Readiness::Ready,
            _ => Readiness::Waiting,
        }
    }

    /// Whether the round holds a block that can be run.
    pub(super) fn holds_ready(&self, block_id: &BlockId) -> bool {
        self.state.holds(block_id) && self.readiness() == Readiness::Ready
    }

    /// Turns to the witnesses the round's new block commits to. Says whether others were
    /// collected before, so that peers must hear of it.
    pub(super) fn adopt_witnesses(&mut self) -> Result<bool, Halt> {
        let is_new = self.adopt_block_witnesses();
        self.halt_on_bad_decision()?;
        Ok(is_new)
    }

    fn adopt_block_witnesses(&mut self) -> bool {
        let state = &mut self.state;
        let Some(block) = state.proposal_block.clone() else {
            state.witnesses = None;
            return false;
        };
        if block.check_witness_commitment(&self.chain.params).is_err() {
            state.witnesses = Some(Sidecar::bad(block.witnesses.clone(), true));
            state.share_witnesses();
            return false;
        }
        let commitment = block.witnesses.as_ref();
        let Some(header) = commitment.filter(|_| self.chain.params.commits_to_all()) else {
            state.witnesses = None;
            return false;
        };
        let is_good = |sidecar: &Sidecar| sidecar.is_good_for(&block);
        if let Some(known) = state.known_witnesses(&block.id) {
            state.update_witnesses(known);
            return false;
        }
        if !state.witnesses.as_ref().is_some_and(is_good) {
            if let Some(bad) = state.known_bad(&block.id, header) {
                state.update_witnesses(bad);
                return false;
            }
        }
        let current = state.witnesses.clone();
        let current = current.filter(|sidecar| sidecar.header.as_ref() == Some(header));
        let is_new = current.is_none();
        let sidecar = match current {
            Some(sidecar) if sidecar.verdict.is_some() => Sidecar {
                from_block: true,
                ..sidecar
            },
            current => {
                let parts = current.and_then(|sidecar| sidecar.parts);
                let mut parts = match parts {
                    Some(parts) => parts.as_ref().clone(),
                    None => PartSet::from_header(header.clone()),
                };
                state.merge_kept(&block.id, &mut parts);
                Sidecar::collecting(parts, true)
            }
        };
        if is_new {
            state.witnesses = Some(sidecar);
            state.share_witnesses();
        } else {
            state.update_witnesses(sidecar);
        }
        self.judge_witnesses();
        is_new
    }

    /// Checks the witnesses of the round's block once both are here.
    fn judge_witnesses(&mut self) {
        let Some(block) = self.state.proposal_block.clone() else {
            return;
        };
        let sidecar = self.state.block_witnesses();
        let Some(sidecar) = sidecar.filter(|sidecar| sidecar.collects_for(&block)) else {
            return;
        };
        let Some(parts) = sidecar.parts.clone().filter(|parts| parts.is_complete()) else {
            return;
        };
        let is_good = block.read_witnesses(&parts, &self.chain.params).is_ok();
        self.state.update_witnesses(match is_good {
            true => Sidecar {
                parts: Some(parts),
                verdict: Some(true),
                ..sidecar_of(&block)
            },
            false => sidecar_of(&block),
        });
    }

    /// Stops the node when a quorum decided on the round's block and its witnesses are bad: the
    /// node can neither run it nor go on.
    pub(super) fn halt_on_bad_decision(&self) -> Result<(), Halt> {
        let Some(block) = &self.state.proposal_block else {
            return Ok(());
        };
        if self.readiness() != Readiness::Bad || !self.is_decided(&block.id) {
            return Ok(());
        }
        Err(bad_decision(block))
    }

    pub(super) fn is_decided(&self, block_id: &BlockId) -> bool {
        let state = &self.state;
        let by_commit = state
            .commit
            .as_ref()
            .is_some_and(|commit| commit.height == state.height && commit.block_id == *block_id);
        by_commit
            || (state.commit_round >= 0
                && self.votes.precommit_majority(state.commit_round) == Some(block_id))
    }

    /// The witnesses to run the round's block with.
    pub(super) fn held_witnesses(&self, block: &Block) -> Result<Witnesses, ConsensusError> {
        let refused = |reason| Err(ConsensusError::Refused("witnesses", reason));
        match self.readiness() {
            Readiness::Waiting => return refused("they are not here"),
            Readiness::Bad => return refused("they are bad"),
            Readiness::Ready => {}
        }
        match self.witness_parts() {
            Some(parts) => Ok(Witnesses::Held(
                block.read_witnesses(&parts, &self.chain.params)?,
            )),
            None => Ok(Witnesses::None),
        }
    }

    /// The parts of the witnesses of the round's block, when they are all here and good.
    pub(super) fn witness_parts(&self) -> Option<Arc<PartSet>> {
        let sidecar = self.state.block_witnesses()?;
        let parts = sidecar.parts.clone();
        parts.filter(|_| sidecar.verdict == Some(true))
    }

    pub(super) fn add_witness_part(
        &mut self,
        env: &mut dyn Env,
        height: i64,
        part: &Arc<Part>,
        from: Option<&Peer>,
    ) -> Act {
        if self.state.height != height || !self.collect_witness_part(part)? {
            return Ok(());
        }
        if self.state.commit.is_some() {
            if let Some(commit) = self.select_parked_commit(env)? {
                return self.add_commit(env, &commit, from);
            }
        }
        self.complete_proposal(env, height)
    }

    /// Adds a part. Says whether it made the round's block ready.
    fn collect_witness_part(&mut self, part: &Arc<Part>) -> Act<bool> {
        let sidecar = self.state.witnesses.as_ref();
        let sidecar = sidecar.filter(|sidecar| sidecar.verdict.is_none());
        let Some(sidecar) = sidecar.cloned() else {
            return Ok(false);
        };
        let Some(old) = sidecar.parts.as_ref().filter(|parts| !parts.is_complete()) else {
            return Ok(false);
        };
        let mut parts = old.as_ref().clone();
        if !parts.add(part.clone())? {
            return Ok(false);
        }
        if !parts.is_cut_evenly(part.index() as usize) {
            // The proof holds, so the proposer is at fault and not the sender.
            let from_block = sidecar.from_block;
            let bad = Sidecar::bad(sidecar.header, from_block);
            self.state.update_witnesses(bad);
            self.halt_on_bad_decision()?;
            if !from_block {
                self.state.drop_proposal();
            }
            return Ok(false);
        }
        let is_complete = parts.is_complete();
        self.state.update_witnesses(Sidecar {
            parts: Some(Arc::new(parts)),
            ..sidecar
        });
        if !is_complete {
            return Ok(false);
        }
        self.judge_witnesses();
        self.halt_on_bad_decision()?;
        Ok(self.witness_parts().is_some())
    }

    /// Has the application run the block most validators prevoted, whatever this one votes. It
    /// can check the extensions of precommits only for blocks it ran, and a validator that drops
    /// all of them would never leave the round.
    pub(super) fn process_polka_block(&mut self, env: &mut dyn Env) -> Result<(), Halt> {
        let round = self.state.round;
        let is_due = self
            .votes
            .prevote_majority(round)
            .is_some_and(|block_id| !block_id.is_nil() && self.holds_ready(block_id));
        if !is_due {
            return Ok(());
        }
        match self.ensure_processed(env, round) {
            Err(Stop::Halt(halt)) => Err(halt),
            _ => Ok(()),
        }
    }
}

/// The verdict that the witnesses of a block are bad.
fn sidecar_of(block: &Block) -> Sidecar {
    Sidecar::bad(block.witnesses.clone(), true)
}

pub(super) fn bad_decision(block: &Block) -> Halt {
    Halt(format!(
        "the validators decided on block {} of height {}, whose witnesses are bad",
        block
            .id
            .hash
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect::<String>(),
        block.height(),
    ))
}
