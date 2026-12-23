//! RFC 6962 Merkle trees, as Tenderdash's `crypto/merkle` builds them.

use sha2::{Digest, Sha256};

use crate::proto::crypto::Proof;
use crate::ConsensusError;

const MAX_AUNTS: usize = 100;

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

/// The root of the tree over `leaves`, and the proof of each leaf.
pub fn proofs<T: AsRef<[u8]>>(leaves: &[T]) -> ([u8; 32], Vec<Proof>) {
    let (root, aunts) = trails(leaves);
    let proofs = leaves
        .iter()
        .zip(aunts)
        .enumerate()
        .map(|(index, (leaf, aunts))| Proof {
            total: leaves.len() as i64,
            index: index as i64,
            leaf_hash: leaf_hash(leaf.as_ref()).to_vec(),
            aunts,
        })
        .collect();
    (root, proofs)
}

fn trails<T: AsRef<[u8]>>(leaves: &[T]) -> ([u8; 32], Vec<Vec<Vec<u8>>>) {
    if leaves.len() < 2 {
        return (root(leaves), vec![Vec::new(); leaves.len()]);
    }
    let (left, right) = leaves.split_at(split_point(leaves.len()));
    let (left_root, mut aunts) = trails(left);
    let (right_root, mut right_aunts) = trails(right);
    for trail in &mut aunts {
        trail.push(right_root.to_vec());
    }
    for trail in &mut right_aunts {
        trail.push(left_root.to_vec());
    }
    aunts.append(&mut right_aunts);
    (inner_hash(&left_root, &right_root), aunts)
}

/// Checks the form of a proof a peer sent.
pub(crate) fn check_proof(proof: &Proof) -> Result<(), ConsensusError> {
    if proof.total < 0
        || proof.index < 0
        || proof.leaf_hash.len() != 32
        || proof.aunts.len() > MAX_AUNTS
        || proof.aunts.iter().any(|aunt| aunt.len() != 32)
    {
        return Err(ConsensusError::malformed("Merkle proof", "a wrong size"));
    }
    Ok(())
}

/// Whether a proof shows that `leaf` is in the tree with this root.
pub(crate) fn verify_proof(proof: &Proof, root: &[u8], leaf: &[u8]) -> bool {
    proof.leaf_hash == leaf_hash(leaf)
        && root_from_aunts(proof.index, proof.total, &proof.leaf_hash, &proof.aunts)
            .is_some_and(|computed| computed == root)
}

fn root_from_aunts(index: i64, total: i64, leaf: &[u8], aunts: &[Vec<u8>]) -> Option<Vec<u8>> {
    if index < 0 || index >= total {
        return None;
    }
    if total == 1 {
        return aunts.is_empty().then(|| leaf.to_vec());
    }
    let (aunt, aunts) = aunts.split_last()?;
    let left = split_point(usize::try_from(total).ok()?) as i64;
    let hash = |left: &[u8], right: &[u8]| {
        Sha256::new()
            .chain_update([1])
            .chain_update(left)
            .chain_update(right)
            .finalize()
            .to_vec()
    };
    Some(if index < left {
        hash(&root_from_aunts(index, left, leaf, aunts)?, aunt)
    } else {
        hash(
            aunt,
            &root_from_aunts(index - left, total - left, leaf, aunts)?,
        )
    })
}
