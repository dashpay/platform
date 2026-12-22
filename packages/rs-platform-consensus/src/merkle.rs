//! RFC 6962 Merkle trees, as Tenderdash's `crypto/merkle` builds them.

use sha2::{Digest, Sha256};

/// The root of the tree over `leaves`; that of no leaves is the hash of nothing.
pub fn root<T: AsRef<[u8]>>(leaves: &[T]) -> [u8; 32] {
    match leaves {
        [] => Sha256::digest([]).into(),
        [leaf] => leaf_hash(leaf.as_ref()),
        _ => {
            let (left, right) = leaves.split_at(split_point(leaves.len()));
            inner_hash(&root(left), &root(right))
        }
    }
}

/// The largest power of two below `length`, which must be more than one.
fn split_point(length: usize) -> usize {
    length.next_power_of_two() / 2
}

fn leaf_hash(leaf: &[u8]) -> [u8; 32] {
    Sha256::new()
        .chain_update([0])
        .chain_update(leaf)
        .finalize()
        .into()
}

fn inner_hash(left: &[u8; 32], right: &[u8; 32]) -> [u8; 32] {
    Sha256::new()
        .chain_update([1])
        .chain_update(left)
        .chain_update(right)
        .finalize()
        .into()
}
