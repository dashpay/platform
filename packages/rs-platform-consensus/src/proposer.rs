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
    if params.fixes_validators() {
        return next_proposer(validators, previous, round);
    }
    let members = validators.validators.len() as i64;
    if members == 0 {
        return Err(ConsensusError::UnknownProposer);
    }
    let round = i64::from(round);
    let by_height_only = match params.consensus_version {
        0 => true,
        1..=4 => false,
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
        // Version 0 passes over the first member of a new quorum that has others, and must go on
        // doing so.
        Some(_) if by_height_only => 1 + round,
        Some(_) => round,
    };
    Ok(index.rem_euclid(members) as usize)
}

/// From consensus version 5 on, some members only vote. The one after the last proposer is the next
/// that proposes in the order of the proTxHashes, whether the last one still does or not. A new
/// quorum starts from its first.
fn next_proposer(
    validators: &ValidatorSet,
    previous: Option<&PreviousBlock>,
    round: i32,
) -> Result<usize, ConsensusError> {
    let proposers = validators.proposers();
    let next = match previous {
        Some(previous) if previous.validators_hash == validators.hash() => {
            let after = |index: &usize| {
                let member = &validators.validators[*index];
                member.pro_tx_hash > previous.proposer
            };
            proposers.iter().position(after).unwrap_or(0)
        }
        _ => 0,
    };
    let places = next + round.max(0) as usize;
    match proposers.len() {
        0 => Err(ConsensusError::UnknownProposer),
        count => Ok(proposers[places % count]),
    }
}

/// The index of the validator that proposes in a round of the completion of a block, which follows
/// from the proposer of its order alone.
pub fn completer(
    validators: &ValidatorSet,
    ordered_by: &[u8; 32],
    round: i32,
) -> Result<usize, ConsensusError> {
    let proposers = validators.proposers();
    let place = proposers
        .iter()
        .position(|index| validators.validators[*index].pro_tx_hash == *ordered_by)
        .ok_or(ConsensusError::UnknownProposer)?;
    Ok(proposers[(place + round.max(0) as usize) % proposers.len()])
}
