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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Validator, VALIDATOR_POWER};

    /// Validators 1 to 6, of which 1, 4 and 6 only vote.
    fn validators() -> ValidatorSet {
        let member = |number: u8| Validator {
            pro_tx_hash: [number; 32],
            public_key: None,
            voting_power: VALIDATOR_POWER,
            node_address: String::new(),
            only_votes: [1, 4, 6].contains(&number),
        };
        ValidatorSet {
            validators: (1..=6).map(member).collect(),
            threshold_public_key: vec![1; 48],
            quorum_hash: [2; 32],
            quorum_type: 100,
            voting_power_threshold: 0,
            has_public_keys: false,
        }
    }

    #[test]
    fn should_choose_the_next_that_proposes_after_one_that_does_not() {
        let validators = validators();
        let after = |number: u8, round| {
            let previous = PreviousBlock {
                proposer: [number; 32],
                round: 7,
                validators_hash: validators.hash(),
            };
            let index = next_proposer(&validators, Some(&previous), round);
            validators.validators[index.expect("a proposer")].pro_tx_hash[0]
        };
        // The round of the last block does not count: a block can have commits of two rounds.
        assert_eq!(
            [1, 2, 3, 4, 5, 6].map(|last| after(last, 0)),
            [2, 3, 5, 5, 2, 2]
        );
        assert_eq!([0, 1, 2, 3].map(|round| after(3, round)), [5, 2, 3, 5]);
        assert_eq!(next_proposer(&validators, None, 0).ok(), Some(1));
    }

    #[test]
    fn should_let_others_complete_a_block_after_the_proposer_of_its_order() {
        let validators = validators();
        let of_round = |round| completer(&validators, &[3; 32], round).ok();
        assert_eq!(
            [0, 1, 2, 3].map(of_round),
            [Some(2), Some(4), Some(1), Some(2)]
        );
        assert!(completer(&validators, &[4; 32], 0).is_err());
    }
}
