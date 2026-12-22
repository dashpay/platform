use crate::{ConsensusError, ConsensusParams, ValidatorSet};

/// The block before the one a proposer is chosen for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviousBlock {
    /// The hash of the validator set that decided it.
    pub validators_hash: [u8; 32],
    /// The proposer its header names.
    pub proposer: [u8; 32],
    /// The round it was decided in.
    pub round: i32,
}

/// The index of the validator that proposes in a round of a height, from the block before it.
/// The first height of a chain has no block before it.
pub fn proposer(
    validators: &ValidatorSet,
    params: &ConsensusParams,
    previous: Option<&PreviousBlock>,
    round: i32,
) -> Result<usize, ConsensusError> {
    let members = validators.validators.len() as i64;
    let round = i64::from(round);
    let by_height_only = match params.consensus_version {
        0 => true,
        1 | 2 => false,
        _ => return Err(ConsensusError::Mismatch("consensus version")),
    };
    let index = match previous {
        // Both versions start the first height from the first member.
        None => round,
        Some(previous) if previous.validators_hash == validators.hash() => {
            let last = validators
                .index_of(&previous.proposer)
                .ok_or(ConsensusError::UnknownProposer)? as i64;
            let rounds_taken = if by_height_only {
                i64::from(previous.round)
            } else {
                0
            };
            last + 1 - rounds_taken + round
        }
        // Version 0 passes over the first member of a new quorum, and must go on doing so. It has
        // no proposer in a new quorum of one.
        Some(_) if by_height_only && members == 1 => return Err(ConsensusError::UnknownProposer),
        Some(_) if by_height_only => 1 + round,
        Some(_) => round,
    };
    Ok(index.rem_euclid(members) as usize)
}
