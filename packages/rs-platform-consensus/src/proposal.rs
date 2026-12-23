use crate::evidence::GO_ZERO_TIME;
use crate::proto::types as pb;
use crate::proto::types::SignedMsgType;
use crate::sign::{proposal_sign_item, SignItem};
use crate::{BlockId, ConsensusError, PartSetHeader, Time};

/// The proposer's signed announcement of a round's block.
#[derive(Debug, Clone, PartialEq)]
pub struct Proposal {
    /// The height of the block.
    pub height: i64,
    /// The round the block is proposed in.
    pub round: i32,
    /// The earlier round whose prevotes agreed on this block, or -1.
    pub pol_round: i32,
    /// The block.
    pub block_id: BlockId,
    /// The block's time.
    pub timestamp: Time,
    /// The proposer's signature.
    pub signature: Vec<u8>,
    /// The core chain lock height the block refers to. The signature does not cover it.
    pub core_chain_locked_height: u32,
    /// The block's new core chain lock, which only the proposer's own copy holds.
    pub core_chain_lock_update: Option<pb::CoreChainLock>,
    /// The parts of the block's witnesses, when it has any.
    pub witnesses: Option<PartSetHeader>,
}

impl Proposal {
    /// Reads a proposal and checks what needs no chain state.
    pub fn from_proto(proposal: &pb::Proposal) -> Result<Self, ConsensusError> {
        let read = Self {
            height: proposal.height,
            round: proposal.round,
            pol_round: proposal.pol_round,
            block_id: BlockId::from_proto(proposal.block_id.as_ref())?,
            timestamp: proposal.timestamp.unwrap_or(GO_ZERO_TIME).into(),
            signature: proposal.signature.clone(),
            core_chain_locked_height: proposal.core_chain_locked_height,
            // Tenderdash does not read it either.
            core_chain_lock_update: None,
            witnesses: proposal
                .witness_part_set_header
                .as_ref()
                .map(PartSetHeader::from_proto),
        };
        let malformed = |reason| Err(ConsensusError::malformed("proposal", reason));
        if proposal.r#type != i32::from(SignedMsgType::Proposal) {
            return malformed("not a proposal");
        }
        if read.height < 0 || read.round < 0 || read.pol_round < -1 {
            return malformed("a negative number");
        }
        if read.core_chain_locked_height == u32::MAX {
            return malformed("the core chain locked height is not set");
        }
        if !read.block_id.is_complete() {
            return malformed("the block ID is not complete");
        }
        if read.signature.is_empty() || read.signature.len() > 96 {
            return malformed("the signature is missing or too long");
        }
        Ok(read)
    }

    /// What the proposer signs.
    pub fn sign_item(&self, chain_id: &str) -> SignItem {
        proposal_sign_item(chain_id, self)
    }

    /// The proposal as messages hold it.
    pub fn to_proto(&self) -> pb::Proposal {
        pb::Proposal {
            r#type: SignedMsgType::Proposal.into(),
            height: self.height,
            round: self.round,
            pol_round: self.pol_round,
            block_id: Some(self.block_id.to_proto()),
            timestamp: Some(self.timestamp.into()),
            signature: self.signature.clone(),
            core_chain_locked_height: self.core_chain_locked_height,
            core_chain_lock_update: self.core_chain_lock_update.clone(),
            witness_part_set_header: self.witnesses.as_ref().map(PartSetHeader::to_proto),
        }
    }
}
