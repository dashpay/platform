use std::collections::BTreeSet;

use platform_consensus::proto::abci::{
    response_offer_snapshot::Result as OfferResult, RequestApplySnapshotChunk, RequestExtendVote,
    RequestFinalizeBlock, RequestInitChain, RequestOfferSnapshot, RequestPrepareProposal,
    RequestProcessProposal, RequestVerifyVoteExtension, ResponseApplySnapshotChunk,
    ResponseExtendVote, ResponseFinalizeBlock, ResponseInitChain, ResponseOfferSnapshot,
    ResponsePrepareProposal, ResponseProcessProposal, ResponseVerifyVoteExtension,
    ValidatorSetUpdate,
};
use platform_consensus::{ConsensusParams, Time, ValidatorSet};

use crate::runner::Control;

/// What the application last committed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppInfo {
    /// The height, or 0.
    pub height: i64,
    /// The hash of its state.
    pub app_hash: Vec<u8>,
    /// Its protocol version.
    pub app_version: u64,
    /// Whether it needs the seed of the block at that height.
    pub seed_required: bool,
}

/// What came of building a block from its order.
#[derive(Debug, Clone, PartialEq)]
pub enum Built {
    /// A block, as the application answers for a proposal of its own.
    Block {
        /// The answer.
        response: Box<ResponsePrepareProposal>,
        /// Whether transactions are missing because the time was over.
        is_cut: bool,
    },
    /// Something could not be run.
    Failed {
        /// The transaction at fault, by its place in the order.
        at: Option<usize>,
    },
    /// The run was called off.
    Stopped,
}

/// The application behind the blocks. A call that fails ends the node, as nothing can tell what
/// it did.
pub trait Application: Send {
    /// What the application last committed.
    fn info(&mut self) -> Result<AppInfo, String>;
    /// Starts a chain.
    fn init_chain(&mut self, request: RequestInitChain) -> Result<ResponseInitChain, String>;
    /// Makes a proposal.
    fn prepare_proposal(
        &mut self,
        request: RequestPrepareProposal,
    ) -> Result<ResponsePrepareProposal, String>;
    /// Runs a proposal.
    fn process_proposal(
        &mut self,
        request: RequestProcessProposal,
    ) -> Result<ResponseProcessProposal, String>;
    /// Hears whether the state machine asks for runs from the next height on, instead of waiting for
    /// each.
    fn run_beside(&mut self, _is_beside: bool) {}
    /// Hears what it answered to a block before the process started over.
    fn remember(&mut self, _: RequestProcessProposal, _: ResponseProcessProposal) {}
    /// Whether this node should vote for a new order.
    fn check_order(&mut self, _: &RequestProcessProposal) -> Result<bool, String> {
        Ok(true)
    }
    /// Runs an order in its sequence, but for some of its transactions, and leaves out what
    /// nobody pays for. The result follows from the order and the state alone, unless `control`
    /// ends the run early.
    fn build(
        &mut self,
        _order: &RequestProcessProposal,
        _without: &BTreeSet<usize>,
        _control: &Control,
    ) -> Result<Built, String> {
        Err("it builds no blocks from orders".to_string())
    }
    /// Runs a block that others built, as [`Self::process_proposal`] does. Gives nothing when
    /// `control` called it off. Whoever never looks at that runs to the end.
    fn check(
        &mut self,
        request: &RequestProcessProposal,
        _control: &Control,
    ) -> Result<Option<ResponseProcessProposal>, String> {
        self.process_proposal(request.clone()).map(Some)
    }
    /// Hears that the block it ran or built last is this one, decided or voted for in this round.
    /// What it knows of the block counts for that round from now on.
    fn adopt(&mut self, request: &RequestProcessProposal) -> Result<(), String> {
        self.process_proposal(request.clone()).map(|_| ())
    }
    /// Extends this node's precommit.
    fn extend_vote(&mut self, request: RequestExtendVote) -> Result<ResponseExtendVote, String>;
    /// Checks the extensions of a precommit or a commit.
    fn verify_vote_extension(
        &mut self,
        request: RequestVerifyVoteExtension,
    ) -> Result<ResponseVerifyVoteExtension, String>;
    /// The validators of the next height, if the application can tell. No header names them all,
    /// and Dash Core also counts those that the application left out.
    fn validators(&mut self) -> Result<Option<ValidatorSetUpdate>, String> {
        Ok(None)
    }
    /// Whether to restore a snapshot that peers have.
    fn offer_snapshot(&mut self, _: RequestOfferSnapshot) -> Result<ResponseOfferSnapshot, String> {
        Ok(ResponseOfferSnapshot {
            result: OfferResult::RejectFormat.into(),
        })
    }
    /// Restores a part of the snapshot it accepted.
    fn apply_snapshot_chunk(
        &mut self,
        _: RequestApplySnapshotChunk,
    ) -> Result<ResponseApplySnapshotChunk, String> {
        Err("it restores no snapshots".to_string())
    }
    /// Commits a decided block, for good when this returns.
    fn finalize_block(
        &mut self,
        request: RequestFinalizeBlock,
    ) -> Result<ResponseFinalizeBlock, String>;
}

/// The chain a node belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chain {
    /// The chain's name.
    pub chain_id: String,
    /// The height of its first block.
    pub initial_height: i64,
}

/// How a chain starts, before the application has its say.
#[derive(Debug, Clone, PartialEq)]
pub struct Genesis {
    /// The chain.
    pub chain: Chain,
    /// The time of its first block, unless the application names another.
    pub time: Time,
    /// The core chain lock height it starts from.
    pub core_height: u32,
    /// Its parameters.
    pub params: ConsensusParams,
    /// The quorum type of its validators.
    pub quorum_type: u8,
    /// Its validators, unless the application names them.
    pub validators: Option<ValidatorSet>,
    /// What the application is told besides.
    pub app_state: Vec<u8>,
}
