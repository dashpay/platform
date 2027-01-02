//! Which validators connect to each other, as DIP-6 has it: each to those 1, 2, 4 and so on
//! places further in a ring that the quorum orders.

use platform_consensus::ValidatorSet;
use platform_consensus_p2p::NodeAddress;
use sha2::{Digest, Sha256};

/// Below this, every validator connects to every other.
const SMALLEST_RING: usize = 5;

/// The places ahead of and behind `own` in the ring, or none when it is not a validator.
fn neighbour_indices(validators: &ValidatorSet, own: &[u8; 32]) -> Vec<usize> {
    let count = validators.validators.len();
    let mut ring: Vec<usize> = (0..count).collect();
    ring.sort_by_cached_key(|index| {
        let member = &validators.validators[*index];
        let mut hash = Sha256::new();
        hash.update(member.pro_tx_hash);
        hash.update(validators.quorum_hash);
        <[u8; 32]>::from(hash.finalize())
    });
    let place = ring
        .iter()
        .position(|index| validators.validators[*index].pro_tx_hash == *own);
    let Some(place) = place else {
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
