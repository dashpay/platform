use crate::proto::abci::response_process_proposal::ProposalStatus;
use crate::proto::abci::{ExecTxResult, ResponseProcessProposal, ValidatorSetUpdate};
use crate::proto::types as pb;
use prost_types::Timestamp;

use crate::crypto::SignatureScheme;
use crate::evidence::GO_ZERO_TIME;
use crate::proposer::PreviousBlock;
use crate::time::MILLISECOND;
use crate::{
    digest, is_order_chain, proposer, Block, BlockId, BlockSeed, Commit, ConsensusError,
    ConsensusParams, ValidatorSet,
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
    /// The application's version in the last block, or 0.
    pub last_app_version: u64,
    /// The application hash of the last block, or of the genesis state.
    pub last_app_hash: Vec<u8>,
    /// The hash of the last block's transaction results, or empty.
    pub last_results_hash: Vec<u8>,
    /// What the choice of the next proposer needs from the last block.
    pub previous: Option<PreviousBlock>,
    /// Whether the next block has to carry the seed of the last one, as the application asked for it.
    pub is_seed_due: bool,
}

/// A block that a quorum committed and that continues the chain. The application has yet to agree.
#[derive(Debug, Clone, PartialEq)]
pub struct VerifiedBlock {
    /// The block.
    pub block: Block,
    /// The commit that decided it.
    pub commit: Commit,
}

/// What the application says a proposal changes.
#[derive(Debug, Clone, Copy)]
pub struct Changes<'a> {
    /// The hash of the application's state after the block.
    pub app_hash: &'a [u8],
    /// The result of each transaction.
    pub tx_results: &'a [ExecTxResult],
    /// New consensus parameters.
    pub params: Option<&'a pb::ConsensusParams>,
    /// New validators.
    pub validators: Option<&'a ValidatorSetUpdate>,
    /// Whether the application needs the block's seed.
    pub seed_required: bool,
}

impl<'a> From<&'a ResponseProcessProposal> for Changes<'a> {
    fn from(response: &'a ResponseProcessProposal) -> Self {
        Self {
            app_hash: &response.app_hash,
            tx_results: &response.tx_results,
            params: response.consensus_param_updates.as_ref(),
            validators: response.validator_set_update.as_ref(),
            seed_required: response.seed_required,
        }
    }
}

/// What a header must hold for a proposal's changes, and what holds from the next height.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    /// The hash of the application's state after the block.
    pub app_hash: Vec<u8>,
    /// The hash of the transactions' results.
    pub results_hash: [u8; 32],
    /// The next height's parameters.
    pub params: ConsensusParams,
    /// The next height's validators.
    pub validators: ValidatorSet,
    /// Whether the next block has to carry the seed of this one.
    pub is_seed_due: bool,
}

impl ChainState {
    /// Checks a block and the commit for it as a Tenderdash node that syncs blocks does.
    ///
    /// Evidence is checked for its form and size only.
    pub fn verify(
        &self,
        bls: &dyn SignatureScheme,
        block: &[u8],
        commit: &[u8],
    ) -> Result<VerifiedBlock, ConsensusError> {
        if self.params.commits_to_all() && block.len() as i64 > self.params.block_max_bytes {
            return Err(ConsensusError::Refused("block", "it is too large"));
        }
        // The commit names the block by its bytes, so a wrong one need not be read.
        let commit = Commit::decode(commit)?;
        self.validators.verify_commit(
            bls,
            &self.chain_id,
            &commit.block_id,
            self.next_height(),
            &commit,
        )?;
        let is_signed = commit.block_id.part_set_header == digest::block_part_set_header(block);
        check(is_signed, "commit block ID")?;
        let block = Block::decode_at(block, &self.params)?;
        check(commit.block_id == block.id, "commit block ID")?;
        self.validate_block(bls, &block)?;
        Ok(VerifiedBlock { block, commit })
    }

    /// Checks that a block continues the chain, without a commit for it.
    pub fn validate_block(
        &self,
        bls: &dyn SignatureScheme,
        block: &Block,
    ) -> Result<(), ConsensusError> {
        let header = &block.header;
        let initial = header.height == self.initial_height;
        check(header.chain_id == self.chain_id, "chain ID")?;
        check(header.height == self.next_height(), "height")?;
        check(block.last_block_id == self.last_block_id, "last block ID")?;

        self.validate_core_chain_lock(block)?;
        block.check_witness_commitment(&self.params)?;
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
                bls,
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

        let time = header.time.unwrap_or(GO_ZERO_TIME);
        let (time, last) = (
            (time.seconds, time.nanos),
            (self.last_block_time.seconds, self.last_block_time.nanos),
        );
        if time < last || (time == last && !initial) {
            return Err(ConsensusError::Time);
        }
        // Proposals are signed with whole milliseconds, so nobody honest could propose this again.
        // Only the first block of all has a time that no proposer chose.
        let is_whole = i64::from(time.1) % MILLISECOND == 0;
        let is_genesis = initial && !is_order_chain(&self.chain_id);
        if self.params.fixes_validators() && !is_genesis && !is_whole {
            return Err(ConsensusError::Time);
        }
        self.check_seed(bls, block.last_block_seed.as_ref())?;
        if block.evidence_size > self.params.evidence_max_bytes {
            return Err(ConsensusError::EvidenceTooLarge {
                got: block.evidence_size,
                max: self.params.evidence_max_bytes,
            });
        }
        Ok(())
    }

    /// Checks what the next block carries as the seed of the last one: that seed when it is due, and
    /// nothing otherwise.
    pub fn check_seed(
        &self,
        bls: &dyn SignatureScheme,
        seed: Option<&BlockSeed>,
    ) -> Result<(), ConsensusError> {
        let bad = |reason| Err(ConsensusError::Refused("the last block's seed", reason));
        match (seed, self.is_seed_due) {
            (None, false) => Ok(()),
            (None, true) => bad("it is missing"),
            (Some(_), false) => bad("it is not due"),
            (Some(seed), true) if seed.height != self.last_height => bad("it is of another height"),
            (Some(seed), true) => seed.verify(
                bls,
                &self.chain_id,
                &self.last_block_id,
                &self.last_validators,
            ),
        }
    }

    /// The height of the next block.
    pub fn next_height(&self) -> i64 {
        if self.last_height == 0 {
            self.initial_height
        } else {
            self.last_height + 1
        }
    }

    /// Checks that a block refers to the last core chain lock, or holds a newer one.
    pub fn validate_core_chain_lock(&self, block: &Block) -> Result<(), ConsensusError> {
        let height = block.header.core_chain_locked_height;
        let valid = match &block.core_chain_lock {
            Some(lock) => {
                height == lock.core_block_height
                    && lock.core_block_height > self.last_core_chain_locked_height
            }
            None => height == self.last_core_chain_locked_height,
        };
        check(valid, "core chain locked height")
    }

    /// Works out what an application's changes to this state amount to.
    pub fn outcome(
        &self,
        bls: &dyn SignatureScheme,
        changes: Changes<'_>,
    ) -> Result<Outcome, ConsensusError> {
        let params = match changes.params {
            Some(update) => self.params.update(update)?,
            None => self.params.clone(),
        };
        if !params.may_follow(&self.params, self.next_height() + 1) {
            return Err(ConsensusError::Application(
                "blocks are ordered ahead from another height than the next".to_string(),
            ));
        }
        let validators = self.validators.update(bls, changes.validators, &params)?;
        // The quorum that signs the seed also has to decide the next block, so the seed needs no
        // validators that the chain could do without.
        let is_seed_due = self.params.releases_seeds() && changes.seed_required;
        if is_seed_due && validators.quorum_hash != self.validators.quorum_hash {
            return Err(ConsensusError::Application(
                "a block that hands over to another quorum cannot have a seed".to_string(),
            ));
        }
        Ok(Outcome {
            app_hash: changes.app_hash.to_vec(),
            results_hash: digest::results_hash(changes.tx_results),
            validators,
            params,
            is_seed_due,
        })
    }

    /// Checks that a block's header holds the hashes of an outcome.
    pub fn validate_outcome(&self, block: &Block, outcome: &Outcome) -> Result<(), ConsensusError> {
        let header = &block.header;
        check(header.app_hash == outcome.app_hash, "application hash")?;
        check(header.results_hash == outcome.results_hash, "results hash")?;
        check(
            header.next_validators_hash == outcome.validators.hash(),
            "next validators hash",
        )?;
        check(
            header.next_consensus_hash == outcome.params.hash(),
            "next consensus hash",
        )
    }

    /// The state after a block that was decided in `round`.
    pub fn next(
        &self,
        block: &Block,
        round: i32,
        outcome: Outcome,
    ) -> Result<Self, ConsensusError> {
        let header = &block.header;
        Ok(Self {
            chain_id: self.chain_id.clone(),
            initial_height: self.initial_height,
            last_height: header.height,
            last_block_id: block.id.clone(),
            last_block_time: header.time.unwrap_or(GO_ZERO_TIME),
            last_core_chain_locked_height: header.core_chain_locked_height,
            last_validators: self.validators.clone(),
            validators: outcome.validators,
            params: outcome.params,
            last_app_version: header.version.unwrap_or_default().app,
            last_app_hash: outcome.app_hash,
            last_results_hash: outcome.results_hash.to_vec(),
            previous: Some(PreviousBlock {
                validators_hash: self.validators.hash(),
                proposer: header
                    .proposer_pro_tx_hash
                    .as_slice()
                    .try_into()
                    .map_err(|_| ConsensusError::UnknownProposer)?,
                round,
            }),
            is_seed_due: outcome.is_seed_due,
        })
    }

    /// Checks a verified block against what the application computed for it, and returns the
    /// state the next block continues.
    pub fn apply(
        &self,
        bls: &dyn SignatureScheme,
        verified: &VerifiedBlock,
        response: &ResponseProcessProposal,
    ) -> Result<Self, ConsensusError> {
        let VerifiedBlock { block, commit } = verified;
        if response.status() != ProposalStatus::Accept {
            return Err(ConsensusError::Rejected);
        }
        check_response(&response.app_hash, response.tx_results.len(), block)?;
        let outcome = self.outcome(bls, response.into())?;
        self.validate_outcome(block, &outcome)?;
        self.next(block, commit.round, outcome)
    }

    /// The proTxHash of the validator that proposes in a round of the next height.
    pub fn proposer(&self, round: i32) -> Result<[u8; 32], ConsensusError> {
        Ok(self.validators.validators[self.proposer_index(round)?].pro_tx_hash)
    }

    /// The position of the validator that proposes in a round of the next height.
    pub fn proposer_index(&self, round: i32) -> Result<usize, ConsensusError> {
        proposer(
            &self.validators,
            &self.params,
            self.previous.as_ref(),
            round,
        )
    }
}

/// Checks the form of the application's answer to a proposal it accepts.
pub(crate) fn check_response(
    app_hash: &[u8],
    tx_results: usize,
    block: &Block,
) -> Result<(), ConsensusError> {
    if app_hash.len() != 32 {
        return Err(ConsensusError::Application(
            "the application hash is not 32 bytes".to_string(),
        ));
    }
    if tx_results != block.transactions.len() {
        return Err(ConsensusError::Application(
            "the number of transaction results differs".to_string(),
        ));
    }
    Ok(())
}

fn check(matches: bool, what: &'static str) -> Result<(), ConsensusError> {
    if matches {
        Ok(())
    } else {
        Err(ConsensusError::Mismatch(what))
    }
}
