use std::sync::Arc;

use super::witnesses::Sidecar;
use super::Uncommitted;
use crate::{Block, BlockId, Commit, PartSet, Proposal, RoundSkipCertificate, Time};

/// Where in a round the machine is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Step {
    /// Waiting for the height to start.
    NewHeight = 1,
    /// Waiting for transactions before the round's proposal.
    NewRound = 2,
    /// Waiting for the proposal.
    Propose = 3,
    /// Prevoted, waiting for prevotes.
    Prevote = 4,
    /// Enough validators prevoted, but not for one block.
    PrevoteWait = 5,
    /// Precommitted, waiting for precommits.
    Precommit = 6,
    /// Enough validators precommitted, but not for one block.
    PrecommitWait = 7,
    /// A block is decided.
    ApplyCommit = 8,
}

impl Step {
    /// Its name for subscribers.
    pub fn name(self) -> &'static str {
        match self {
            Self::NewHeight => "RoundStepNewHeight",
            Self::NewRound => "RoundStepNewRound",
            Self::Propose => "RoundStepPropose",
            Self::Prevote => "RoundStepPrevote",
            Self::PrevoteWait => "RoundStepPrevoteWait",
            Self::Precommit => "RoundStepPrecommit",
            Self::PrecommitWait => "RoundStepPrecommitWait",
            Self::ApplyCommit => "RoundStepApplyCommit",
        }
    }
}

impl TryFrom<u8> for Step {
    type Error = u8;

    fn try_from(step: u8) -> Result<Self, u8> {
        Ok(match step {
            1 => Self::NewHeight,
            2 => Self::NewRound,
            3 => Self::Propose,
            4 => Self::Prevote,
            5 => Self::PrevoteWait,
            6 => Self::Precommit,
            7 => Self::PrecommitWait,
            8 => Self::ApplyCommit,
            _ => return Err(step),
        })
    }
}

/// A block with its parts, which are complete.
#[derive(Debug, Clone, PartialEq)]
pub struct BlockAndParts {
    /// The block.
    pub block: Arc<Block>,
    /// Its parts.
    pub parts: Arc<PartSet>,
}

impl BlockAndParts {
    /// The block's ID.
    pub fn id(&self) -> &BlockId {
        &self.block.id
    }
}

/// The block this validator precommitted last.
#[derive(Debug, Clone, PartialEq)]
pub struct Locked {
    /// The block's ID.
    pub id: BlockId,
    /// The block, which a validator that lost its log does not have.
    pub block: Option<BlockAndParts>,
}

/// What the machine knows about the height it works on, except for the votes.
#[derive(Debug, Clone, PartialEq)]
pub struct RoundState {
    /// The height.
    pub height: i64,
    /// The round.
    pub round: i32,
    /// The step of the round.
    pub step: Step,
    /// When the height started, or is to start.
    pub start_time: Time,
    /// When the last block was decided.
    pub commit_time: Option<Time>,
    /// The round's proposal.
    pub proposal: Option<Proposal>,
    /// When the proposal arrived.
    pub proposal_receive_time: Time,
    /// The block the round collects, once it is complete.
    pub proposal_block: Option<Arc<Block>>,
    /// The parts of the block the round collects.
    pub proposal_parts: Option<Arc<PartSet>>,
    /// The witnesses of the block the round collects.
    pub witnesses: Option<Sidecar>,
    /// The last round this validator precommitted a block in, or -1.
    pub locked_round: i32,
    /// The block this validator is locked on.
    pub locked: Option<Locked>,
    /// The witnesses of that block.
    pub locked_witnesses: Option<Sidecar>,
    /// The last round whose prevotes agreed on a block this node has, or -1.
    pub valid_round: i32,
    /// The block of that round.
    pub valid: Option<BlockAndParts>,
    /// The witnesses of that block.
    pub valid_witnesses: Option<Sidecar>,
    /// When that block's proposal arrived.
    pub valid_receive_time: Time,
    /// A commit that waits for its block, or is being applied.
    pub commit: Option<Arc<Commit>>,
    /// The round this node's own precommits decided, or -1.
    pub commit_round: i32,
    /// The commit of the previous block.
    pub last_commit: Option<Arc<Commit>>,
    /// Whether the timeout for more precommits runs already.
    pub triggered_precommit_wait: bool,
    /// Whether the application wants this height's block without waiting for transactions.
    pub propose_immediately: bool,
    /// The newest proof that a round of this height was skipped.
    pub round_skip: Option<RoundSkipCertificate>,
    /// Whether transactions were reported at this height.
    pub transactions_reported: bool,
    /// The proposal the application last ran or made.
    pub uncommitted: Option<Uncommitted>,
    /// The block the application last checked, or nil.
    pub processed_block_id: BlockId,
}

impl RoundState {
    pub(super) fn new(height: i64, start_time: Time, last_commit: Option<Arc<Commit>>) -> Self {
        Self {
            height,
            round: 0,
            step: Step::NewHeight,
            start_time,
            commit_time: None,
            proposal: None,
            proposal_receive_time: Time::default(),
            proposal_block: None,
            proposal_parts: None,
            witnesses: None,
            locked_round: -1,
            locked: None,
            locked_witnesses: None,
            valid_round: -1,
            valid: None,
            valid_witnesses: None,
            valid_receive_time: Time::default(),
            commit: None,
            commit_round: -1,
            last_commit,
            triggered_precommit_wait: false,
            propose_immediately: false,
            round_skip: None,
            transactions_reported: false,
            uncommitted: None,
            processed_block_id: BlockId::default(),
        }
    }

    /// The complete block the round collects.
    pub(super) fn held(&self) -> Option<BlockAndParts> {
        Some(BlockAndParts {
            block: self.proposal_block.clone()?,
            parts: self.proposal_parts.clone()?,
        })
    }

    /// Whether the round holds the block with this ID.
    pub(super) fn holds(&self, block_id: &BlockId) -> bool {
        self.proposal_block
            .as_ref()
            .is_some_and(|block| block.id == *block_id)
    }

    /// Whether the round collects the parts of this block.
    pub(super) fn collects(&self, block_id: &BlockId) -> bool {
        self.proposal_parts
            .as_ref()
            .is_some_and(|parts| *parts.header() == block_id.part_set_header)
    }

    pub(super) fn drop_proposal(&mut self) {
        self.proposal = None;
        self.proposal_receive_time = Time::default();
    }

    /// Makes the round collect a block, dropping what belongs to another one.
    pub(super) fn retarget(&mut self, block_id: &BlockId) {
        self.drop_stale_proposal(block_id);
        if !self.collects(block_id) {
            self.proposal_block = None;
            self.proposal_parts = Some(Arc::new(PartSet::from_header(
                block_id.part_set_header.clone(),
            )));
            self.turn_to_known_witnesses(block_id);
        } else if !self.holds(block_id) {
            // The same parts make a block with the same witnesses.
            self.proposal_block = None;
            self.prefer_known_witnesses(block_id);
        }
    }

    fn drop_stale_proposal(&mut self, block_id: &BlockId) {
        if self
            .proposal
            .as_ref()
            .is_some_and(|proposal| proposal.block_id != *block_id)
        {
            self.drop_proposal();
        }
    }

    /// Takes the block from the lock, when the lock is on it.
    pub(super) fn use_locked_block(&mut self, block_id: &BlockId) {
        let locked = self.locked.as_ref().filter(|locked| locked.id == *block_id);
        let Some(locked) = locked.and_then(|locked| locked.block.clone()) else {
            return;
        };
        self.drop_stale_proposal(block_id);
        self.use_locked_witnesses(&locked.block);
        self.proposal_block = Some(locked.block);
        self.proposal_parts = Some(locked.parts);
    }
}
