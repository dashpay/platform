use crate::proto::abci::response_process_proposal::ProposalStatus;
use crate::proto::abci::ResponseProcessProposal;
use prost_types::Timestamp;

use crate::proposer::PreviousBlock;
use crate::{
    digest, proposer, Block, BlockId, Commit, ConsensusError, ConsensusParams, ValidatorSet,
};

/// What the blocks so far decide about the next one.
#[derive(Debug, Clone, PartialEq)]
pub struct ChainState {
    /// The chain.
    pub chain_id: String,
    /// The height of the chain's first block.
    pub initial_height: i64,
    /// The height of the last block, or 0.
    pub last_height: i64,
    /// The last block, or nil.
    pub last_block_id: BlockId,
    /// The last block's time, or the genesis time.
    pub last_block_time: Timestamp,
    /// The core chain lock height the last block refers to.
    pub last_core_chain_locked_height: u32,
    /// The quorum that decided the last block.
    pub last_validators: ValidatorSet,
    /// The quorum that decides the next block.
    pub validators: ValidatorSet,
    /// The parameters that hold for the next block.
    pub params: ConsensusParams,
    /// The application hash of the last block, or of the genesis state.
    pub last_app_hash: Vec<u8>,
    /// What the choice of the next proposer needs from the last block.
    pub previous: Option<PreviousBlock>,
}

/// A block that a quorum committed and that continues the chain. The application has yet to agree.
#[derive(Debug, Clone, PartialEq)]
pub struct VerifiedBlock {
    /// The block.
    pub block: Block,
    /// The commit that decided it.
    pub commit: Commit,
}

impl ChainState {
    /// Checks a block and the commit for it as a Tenderdash node that syncs blocks does.
    ///
    /// Evidence is checked for its form and size only.
    pub fn verify(&self, block: &[u8], commit: &[u8]) -> Result<VerifiedBlock, ConsensusError> {
        let block = Block::decode(block)?;
        let commit = Commit::decode(commit)?;
        self.validators
            .verify_commit(&self.chain_id, &block.id, block.height(), &commit)?;
        self.validate_block(&block)?;
        Ok(VerifiedBlock { block, commit })
    }

    /// Checks that a block continues the chain, without a commit for it.
    pub fn validate_block(&self, block: &Block) -> Result<(), ConsensusError> {
        let header = &block.header;
        let initial = header.height == self.initial_height;
        check(header.chain_id == self.chain_id, "chain ID")?;
        let next_height = if self.last_height == 0 {
            self.initial_height
        } else {
            self.last_height + 1
        };
        check(header.height == next_height, "height")?;
        check(block.last_block_id == self.last_block_id, "last block ID")?;

        match &block.core_chain_lock {
            Some(lock) => check(
                header.core_chain_locked_height == lock.core_block_height
                    && lock.core_block_height > self.last_core_chain_locked_height,
                "core chain locked height",
            )?,
            None => check(
                header.core_chain_locked_height == self.last_core_chain_locked_height,
                "core chain locked height",
            )?,
        }

        check(
            header.consensus_hash == self.params.hash(),
            "consensus hash",
        )?;
        check(
            header.validators_hash == self.validators.hash(),
            "validators hash",
        )?;
        if initial {
            check(
                block.last_commit.threshold_block_signature.is_empty(),
                "initial last commit",
            )?;
        } else {
            self.last_validators.verify_commit(
                &self.chain_id,
                &self.last_block_id,
                header.height - 1,
                &block.last_commit,
            )?;
        }
        if self
            .validators
            .index_of(&header.proposer_pro_tx_hash)
            .is_none()
        {
            return Err(ConsensusError::UnknownProposer);
        }

        let time = header.time.unwrap_or_default();
        let (time, last) = (
            (time.seconds, time.nanos),
            (self.last_block_time.seconds, self.last_block_time.nanos),
        );
        if time < last || (time == last && !initial) {
            return Err(ConsensusError::Time);
        }
        if block.evidence_size > self.params.evidence_max_bytes {
            return Err(ConsensusError::EvidenceTooLarge {
                got: block.evidence_size,
                max: self.params.evidence_max_bytes,
            });
        }
        Ok(())
    }

    /// Checks a verified block against what the application computed for it, and returns the
    /// state the next block continues.
    pub fn apply(
        &self,
        verified: &VerifiedBlock,
        response: &ResponseProcessProposal,
    ) -> Result<Self, ConsensusError> {
        let VerifiedBlock { block, commit } = verified;
        let header = &block.header;
        if response.status() != ProposalStatus::Accept {
            return Err(ConsensusError::Rejected);
        }
        if response.app_hash.len() != 32 {
            return Err(ConsensusError::Application(
                "the application hash is not 32 bytes".to_string(),
            ));
        }
        if response.tx_results.len() != block.transactions.len() {
            return Err(ConsensusError::Application(
                "the number of transaction results differs".to_string(),
            ));
        }
        let params = match &response.consensus_param_updates {
            Some(update) => self.params.update(update)?,
            None => self.params.clone(),
        };
        let validators = self
            .validators
            .update(response.validator_set_update.as_ref(), &params)?;

        check(header.app_hash == response.app_hash, "application hash")?;
        check(
            header.results_hash == digest::results_hash(&response.tx_results),
            "results hash",
        )?;
        check(
            header.next_validators_hash == validators.hash(),
            "next validators hash",
        )?;
        check(
            header.next_consensus_hash == params.hash(),
            "next consensus hash",
        )?;

        Ok(Self {
            chain_id: self.chain_id.clone(),
            initial_height: self.initial_height,
            last_height: header.height,
            last_block_id: block.id.clone(),
            last_block_time: header.time.unwrap_or_default(),
            last_core_chain_locked_height: header.core_chain_locked_height,
            last_validators: self.validators.clone(),
            validators,
            params,
            last_app_hash: response.app_hash.clone(),
            previous: Some(PreviousBlock {
                validators_hash: self.validators.hash(),
                proposer: header
                    .proposer_pro_tx_hash
                    .as_slice()
                    .try_into()
                    .map_err(|_| ConsensusError::UnknownProposer)?,
                round: commit.round,
            }),
        })
    }

    /// The proTxHash of the validator that proposes in a round of the next height.
    pub fn proposer(&self, round: i32) -> Result<[u8; 32], ConsensusError> {
        let index = proposer(
            &self.validators,
            &self.params,
            self.previous.as_ref(),
            round,
        )?;
        Ok(self.validators.validators[index].pro_tx_hash)
    }
}

fn check(matches: bool, what: &'static str) -> Result<(), ConsensusError> {
    if matches {
        Ok(())
    } else {
        Err(ConsensusError::Mismatch(what))
    }
}
