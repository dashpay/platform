//! Follows recorded history, comparing each step with what Tenderdash computed.

use platform_consensus::proto::abci::ResponseProcessProposal;
use platform_consensus::proto::types as pb;
use platform_consensus::{
    commit_sign_hash, digest, vote_extension_sign_hash, Block, BlockId, Bls, ChainState, Commit,
    ConsensusError, ConsensusParams, ValidatorSet, VerifiedBlock,
};
use prost::Message;
use prost_types::Timestamp;

use crate::corpus::Record;

/// Why a height does not count as verified identically.
#[derive(Debug, thiserror::Error)]
pub enum Difference {
    #[error("the engine refuses the block: {0}")]
    Refused(#[from] ConsensusError),
    #[error("the {0} differs from Tenderdash's")]
    Digest(&'static str),
    #[error("the record cannot be decoded: {0}")]
    Record(#[from] prost::DecodeError),
}

/// A chain before its first block, with the validators and parameters its first record holds.
///
/// The genesis time is the first block's: Tenderdash requires that they are equal.
pub fn genesis(first: &Record) -> Result<ChainState, Difference> {
    let block = pb::Block::decode(first.block.as_slice())?;
    let header = block.header.unwrap_or_default();
    let validators = ValidatorSet::from_proto(
        &Bls,
        &pb::ValidatorSet::decode(first.validator_set.as_slice())?,
    )?;
    let params =
        ConsensusParams::from_proto(&pb::ConsensusParams::decode(first.params.as_slice())?)?;
    Ok(ChainState {
        chain_id: header.chain_id,
        initial_height: header.height,
        last_height: 0,
        last_block_id: BlockId::default(),
        last_block_time: header.time.unwrap_or_else(Timestamp::default),
        // The genesis document's height, or the one the first block's chain lock follows.
        last_core_chain_locked_height: match block.core_chain_lock {
            Some(lock) => lock.core_block_height.saturating_sub(1),
            None => header.core_chain_locked_height,
        },
        last_validators: validators.clone(),
        validators,
        params,
        last_app_hash: Vec::new(),
        last_results_hash: Vec::new(),
        previous: None,
    })
}

/// The state after the first height of a later file, whose block is taken as committed: only from
/// there on are the previous quorum, block time and proposer known.
pub fn resume(first: &Record) -> Result<ChainState, Difference> {
    let mut state = genesis(first)?;
    let verified = VerifiedBlock {
        block: Block::decode(&first.block)?,
        commit: Commit::decode(&first.commit)?,
    };
    state.initial_height = 1;
    state.last_height = verified.block.height() - 1;
    let response = ResponseProcessProposal::decode(first.response.as_slice())?;
    Ok(state.apply(&Bls, &verified, &response)?)
}

/// Verifies one height and applies it, without comparing digests.
pub fn follow(state: &ChainState, record: &Record) -> Result<ChainState, Difference> {
    let response = ResponseProcessProposal::decode(record.response.as_slice())?;
    let verified = state.verify(&Bls, &record.block, &record.commit)?;
    Ok(state.apply(&Bls, &verified, &response)?)
}

/// Verifies one height and applies it, or says how the engine differs from Tenderdash.
pub fn advance(state: &ChainState, record: &Record) -> Result<ChainState, Difference> {
    let response = ResponseProcessProposal::decode(record.response.as_slice())?;
    let verified = state.verify(&Bls, &record.block, &record.commit)?;
    let next = state.apply(&Bls, &verified, &response)?;
    compare(
        state,
        &next,
        &verified.block,
        &verified.commit,
        &response,
        record,
    )?;
    Ok(next)
}

fn compare(
    state: &ChainState,
    next: &ChainState,
    block: &Block,
    commit: &Commit,
    response: &ResponseProcessProposal,
    record: &Record,
) -> Result<(), Difference> {
    let quorum_type = state.validators.quorum_type;
    let mut part_set_header = block.id.part_set_header.total.to_le_bytes().to_vec();
    part_set_header.extend(&block.id.part_set_header.hash);
    let mut extension_sign_hashes = Vec::new();
    for extension in &commit.threshold_vote_extensions {
        extension_sign_hashes.extend(
            vote_extension_sign_hash(
                &state.chain_id,
                quorum_type,
                &commit.quorum_hash,
                commit.height,
                commit.round,
                extension,
            )?
            .unwrap_or_default(),
        );
    }
    let digests: [(&'static str, &[u8], &[u8]); 14] = [
        ("header hash", &block.id.hash, &record.header_hash),
        ("part set header", &part_set_header, &record.part_set_header),
        ("state ID", &block.id.state_id, &record.state_id),
        (
            "data hash",
            &digest::data_hash(&block.transactions),
            &record.data_hash,
        ),
        (
            "last commit hash",
            &digest::commit_hash(&block.last_commit.threshold_block_signature),
            &record.last_commit_hash,
        ),
        (
            "evidence hash",
            &block.header.evidence_hash,
            &record.evidence_hash,
        ),
        (
            "validators hash",
            &state.validators.hash(),
            &record.validators_hash,
        ),
        (
            "next validators hash",
            &next.validators.hash(),
            &record.next_validators_hash,
        ),
        (
            "consensus params hash",
            &state.params.hash(),
            &record.params_hash,
        ),
        (
            "next consensus params hash",
            &next.params.hash(),
            &record.next_params_hash,
        ),
        (
            "results hash",
            &digest::results_hash(&response.tx_results),
            &record.results_hash,
        ),
        (
            "block sign hash",
            &commit_sign_hash(&state.chain_id, quorum_type, commit),
            &record.block_sign_hash,
        ),
        (
            "vote extension sign hashes",
            &extension_sign_hashes,
            &record.extension_sign_hashes,
        ),
        ("proposer", &state.proposer(commit.round)?, &record.proposer),
    ];
    match digests.iter().find(|(_, ours, theirs)| ours != theirs) {
        None => Ok(()),
        Some((what, ..)) => Err(Difference::Digest(what)),
    }
}
