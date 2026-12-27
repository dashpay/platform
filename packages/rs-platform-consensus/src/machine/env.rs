use std::sync::Arc;

use crate::proto::abci::{
    RequestExtendVote, RequestFinalizeBlock, RequestPrepareProposal, RequestProcessProposal,
    RequestVerifyVoteExtension, ResponseExtendVote, ResponseFinalizeBlock, ResponsePrepareProposal,
    ResponseProcessProposal, ResponseVerifyVoteExtension,
};
use crate::proto::types::DuplicateVoteEvidence;

use super::{Beginning, Input, Order, Outcome};
use crate::{
    Block, BlockId, BlockSeed, ChainState, Commit, PartSet, Proposal, Time, ValidatorSet, Vote,
};

/// The machine cannot go on: a disk, the application or an invariant failed. The process must
/// stop, and nothing it has not yet sent may be sent.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("consensus halted: {0}")]
pub struct Halt(pub String);

/// What a validator is asked to sign.
#[derive(Debug, Clone, PartialEq)]
pub enum SignRequest<'a> {
    /// A proposal, whose signature is still empty.
    Proposal(&'a Proposal),
    /// A vote and its extensions, whose signatures are still empty.
    Vote {
        /// The vote.
        vote: &'a Vote,
        /// The round and the block the machine is locked on.
        lock: Option<(i32, &'a BlockId)>,
        /// The earlier round whose prevotes the round's proposal rests on, or -1.
        pol_round: i32,
    },
    /// The seed of a block that is decided. The state machine never asks for one.
    SeedShare {
        /// The commit of the block, as it is stored.
        commit: &'a Commit,
        /// The quorum that decided it.
        validators: &'a ValidatorSet,
    },
}

/// The signatures for a [`SignRequest`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signatures {
    /// The signature of the proposal, or of the vote for its block.
    pub signature: Vec<u8>,
    /// One signature for each vote extension.
    pub extensions: Vec<Vec<u8>>,
}

impl Signatures {
    /// Puts the signatures into the vote they are for.
    pub fn complete(self, mut vote: Vote) -> Result<Vote, Halt> {
        if self.extensions.len() != vote.extensions.len() {
            return Err(Halt("the signer left out a vote extension".to_string()));
        }
        vote.signature = self.signature;
        for (extension, signature) in vote.extensions.iter_mut().zip(self.extensions) {
            extension.signature = signature;
        }
        Ok(vote)
    }
}

/// A transaction with its witness, which is empty when it needs none.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Witnessed {
    /// The transaction.
    pub transaction: Vec<u8>,
    /// Its witness.
    pub witness: Vec<u8>,
}

impl From<Vec<u8>> for Witnessed {
    fn from(transaction: Vec<u8>) -> Self {
        Self {
            transaction,
            witness: Vec::new(),
        }
    }
}

/// A block the machine decided and the application finalized.
#[derive(Debug)]
pub struct Decided<'a> {
    /// The state from the next height.
    pub state: &'a ChainState,
    /// The block.
    pub block: &'a Block,
    /// What the application answered to the block's proposal.
    pub response: &'a ResponseProcessProposal,
    /// The height below which the application needs no blocks, or 0.
    pub retain_height: i64,
    /// What the next height starts with.
    pub beginning: Beginning,
}

/// Everything the machine needs from outside. The calls block, as the calls of Tenderdash's
/// single writer do, and an error stops the machine for good.
pub trait Env {
    /// The current time, cut to a millisecond.
    fn now(&mut self) -> Result<Time, Halt>;

    /// Records an input before it is handled. A message of the validator's own must be on disk
    /// when this returns, unless every signature waits for all that was recorded before. A step can
    /// record more inputs that it makes up itself: the start of the next height, and a round skip
    /// certificate made of the votes that arrived.
    fn log(&mut self, input: &Input) -> Result<(), Halt>;

    /// Hears that the input that is handled next changes nothing, and is not recorded.
    fn skip_log(&mut self) {}

    /// Puts everything recorded so far on disk, or has the next signature do so first.
    fn flush(&mut self) -> Result<(), Halt>;

    /// Asks for signatures. `None` means there are none: the signer refuses, fails, or takes
    /// longer than `timeout` nanoseconds.
    fn sign(&mut self, request: SignRequest<'_>, timeout: i64) -> Result<Option<Signatures>, Halt>;

    /// Evidence for a new block, of no more than `max_bytes`, with its size.
    fn pending_evidence(
        &mut self,
        max_bytes: i64,
    ) -> Result<(Vec<DuplicateVoteEvidence>, i64), Halt>;

    /// Whether the evidence of a proposed block is good.
    fn check_evidence(&mut self, evidence: &[DuplicateVoteEvidence]) -> Result<bool, Halt>;

    /// Transactions for a new block, whose witnesses may take `max_witness_bytes`.
    fn transactions(
        &mut self,
        max_bytes: i64,
        max_gas: i64,
        max_witness_bytes: i64,
    ) -> Result<Vec<Witnessed>, Halt>;

    /// Forgets a transaction the application removed from a proposal.
    fn remove_transaction(&mut self, transaction: &[u8]) -> Result<(), Halt>;

    /// Asks the application to make a proposal.
    fn prepare_proposal(
        &mut self,
        request: RequestPrepareProposal,
    ) -> Result<ResponsePrepareProposal, Halt>;

    /// Asks the application to run a proposal.
    fn process_proposal(
        &mut self,
        request: RequestProcessProposal,
    ) -> Result<ResponseProcessProposal, Halt>;

    /// Asks the application for the extensions of a precommit.
    fn extend_vote(&mut self, request: RequestExtendVote) -> Result<ResponseExtendVote, Halt>;

    /// Asks the application whether the extensions of a precommit or a commit are good.
    fn verify_vote_extension(
        &mut self,
        request: RequestVerifyVoteExtension,
    ) -> Result<ResponseVerifyVoteExtension, Halt>;

    /// Stores a decided block with the parts of its witnesses, when it has any. It must be on disk
    /// when this returns.
    fn save_block(
        &mut self,
        block: &Block,
        parts: &PartSet,
        commit: &Commit,
        witnesses: Option<&PartSet>,
    ) -> Result<(), Halt>;

    /// Records that a height is decided, on disk, with what the application answered to the
    /// block's proposal.
    fn end_height(&mut self, height: i64, response: &ResponseProcessProposal) -> Result<(), Halt>;

    /// Asks the application to commit a decided block.
    fn finalize_block(
        &mut self,
        request: RequestFinalizeBlock,
    ) -> Result<ResponseFinalizeBlock, Halt>;

    /// The decided order of a height, which is on disk with its commit.
    fn order(&mut self, height: i64) -> Result<Arc<Order>, Halt> {
        Err(Halt(format!("there is no order of height {height}")))
    }

    /// The seed of the last block, when the next one has to carry it. It is on disk.
    fn block_seed(&mut self, height: i64) -> Result<BlockSeed, Halt> {
        Err(Halt(format!("there is no seed of block {height}")))
    }

    /// The commit of a completed block that the order of a height has to hold, if any.
    fn completed_commit(&mut self, _height: i64) -> Result<Option<Commit>, Halt> {
        Ok(None)
    }

    /// Whether the order of a height may hold this commit of a completed block.
    fn check_completed_commit(
        &mut self,
        _height: i64,
        commit: Option<&Commit>,
    ) -> Result<bool, Halt> {
        Ok(commit.is_none())
    }

    /// Whether this node should vote for a new order. It is not asked about one that a quorum took.
    fn check_order(&mut self, _request: RequestProcessProposal) -> Result<bool, Halt> {
        Ok(true)
    }

    /// Moves the stores, the mempool and the evidence to the next height.
    fn decided(&mut self, decided: Decided<'_>) -> Result<(), Halt>;
}

/// A proposal the application ran or made, with what follows from it.
#[derive(Debug, Clone, PartialEq)]
pub struct Uncommitted {
    /// The height of the proposal.
    pub height: i64,
    /// The round the application ran it in.
    pub round: i32,
    /// Whether the application checked the block, rather than made it.
    pub processed: bool,
    /// What the block's header must hold, and what holds from the next height.
    pub outcome: Outcome,
    /// The application's answer.
    pub response: ResponseProcessProposal,
}
