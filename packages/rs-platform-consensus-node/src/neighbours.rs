//! Which validators connect to each other, as DIP-6 has it: each to those 1, 2, 4 and so on
//! places further in a ring that the quorum orders.

use platform_consensus::ValidatorSet;
use platform_consensus_p2p::NodeAddress;
use sha2::{Digest, Sha256};

/// Below this, every validator connects to every other.
const SMALLEST_RING: usize = 5;

/// The members that `own` connects to. Those that only vote are often away, so the ring is made of
/// the others, and each of them stands in it only for itself and those next to it.
fn neighbour_indices(validators: &ValidatorSet, own: &[u8; 32]) -> Vec<usize> {
    let proposers = validators.proposers();
    let Some(index) = validators.index_of(own) else {
        return Vec::new();
    };
    let with = |guest: usize| {
        let mut members = proposers.clone();
        members.push(guest);
        members
    };
    if validators.validators[index].only_votes {
        return ring_neighbours(validators, with(index), index);
    }
    let mut neighbours = ring_neighbours(validators, proposers.clone(), index);
    let guests = (0..validators.validators.len()).filter(|one| !proposers.contains(one));
    neighbours.extend(
        guests.filter(|one| ring_neighbours(validators, with(*one), *one).contains(&index)),
    );
    neighbours.sort_unstable();
    neighbours
}

/// The places ahead of and behind a member in the ring of some.
fn ring_neighbours(validators: &ValidatorSet, mut ring: Vec<usize>, own: usize) -> Vec<usize> {
    let count = ring.len();
    ring.sort_by_cached_key(|index| {
        let member = &validators.validators[*index];
        let mut hash = Sha256::new();
        hash.update(member.pro_tx_hash);
        hash.update(validators.quorum_hash);
        <[u8; 32]>::from(hash.finalize())
    });
    let Some(place) = ring.iter().position(|index| *index == own) else {
        return Vec::new();
    };
    if count < SMALLEST_RING {
        ring.remove(place);
        return ring;
    }
    let steps = (count - 1).ilog2();
    let mut neighbours: Vec<usize> = (0..steps)
        .map(|power| 1 << power)
        .flat_map(|step| [(place + step) % count, (place + count - step) % count])
        .map(|place| ring[place])
        .collect();
    neighbours.sort_unstable();
    neighbours.dedup();
    neighbours
}

/// The addresses of the validators this one keeps connections with.
pub(crate) fn neighbours(validators: &ValidatorSet, own: &[u8; 32]) -> Vec<NodeAddress> {
    neighbour_indices(validators, own)
        .into_iter()
        .filter_map(|index| validators.validators[index].node_address.parse().ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use platform_consensus::{Validator, VALIDATOR_POWER};

    use super::*;

    fn validators(count: usize, voters: &[usize]) -> ValidatorSet {
        let member = |index: usize| Validator {
            pro_tx_hash: [index as u8; 32],
            public_key: None,
            voting_power: VALIDATOR_POWER,
            node_address: String::new(),
            only_votes: voters.contains(&index),
        };
        ValidatorSet {
            validators: (0..count).map(member).collect(),
            threshold_public_key: vec![1; 48],
            quorum_hash: [2; 32],
            quorum_type: 100,
            voting_power_threshold: 0,
            has_public_keys: false,
        }
    }

    #[test]
    fn should_keep_every_proposer_connected_when_those_that_only_vote_are_away() {
        let voters = [3, 9, 17];
        let (all, without) = (validators(20, &voters), validators(20, &[]));
        let of = |set: &ValidatorSet, index: usize| neighbour_indices(set, &[index as u8; 32]);
        for index in 0..20 {
            let neighbours = of(&all, index);
            assert!(!neighbours.contains(&index));
            // Both ends want each connection.
            assert!(neighbours
                .iter()
                .all(|other| of(&all, *other).contains(&index)));
            let proposers = neighbours.iter().filter(|other| !voters.contains(other));
            assert!(proposers.count() >= of(&without, index).len() - 1);
        }
        assert!(neighbour_indices(&all, &[99; 32]).is_empty());
    }
}
