use platform_consensus::proto::abci::{
    response_offer_snapshot::Result as OfferResult, RequestApplySnapshotChunk, RequestExtendVote,
    RequestFinalizeBlock, RequestInitChain, RequestOfferSnapshot, RequestPrepareProposal,
    RequestProcessProposal, RequestVerifyVoteExtension, ResponseApplySnapshotChunk,
    ResponseExtendVote, ResponseFinalizeBlock, ResponseInitChain, ResponseOfferSnapshot,
    ResponsePrepareProposal, ResponseProcessProposal, ResponseVerifyVoteExtension,
    ValidatorSetUpdate,
};
use platform_consensus::proto::types::CoreChainLock;
use platform_consensus::{ConsensusParams, Time, ValidatorSet};

/// What the application last committed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppInfo {
    /// The height, or 0.
    pub height: i64,
    /// The hash of its state.
    pub app_hash: Vec<u8>,
    /// Its protocol version.
    pub app_version: u64,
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
    /// Runs a decided order as if this node proposed a block with it, and leaves out what nobody pays
    /// for. The answer follows from the request and the state alone, unlike that to a proposal of
    /// this node's own: nothing depends on the time or on what Dash Core knows by now.
    fn complete_order(
        &mut self,
        _: RequestPrepareProposal,
        _: Option<CoreChainLock>,
    ) -> Result<ResponsePrepareProposal, String> {
        Err("it completes no orders".to_string())
    }
    /// The change of the validators that belongs to the orders [`LAG`](crate::LAG) heights after
    /// this one, which the application ran. An application that hands the chain to another quorum
    /// has to say so that many heights before its answer holds the change, so that one quorum
    /// orders and completes a height. `now` is the change that its answer holds.
    fn announced_validators(
        &mut self,
        _height: i64,
        now: Option<ValidatorSetUpdate>,
    ) -> Result<Option<ValidatorSetUpdate>, String> {
        Ok(now)
    }
    /// Runs a proposal.
    fn process_proposal(
        &mut self,
        request: RequestProcessProposal,
    ) -> Result<ResponseProcessProposal, String>;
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
