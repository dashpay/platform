//! Proofs of Tenderdash blocks: what `getBlocks` and `getOwnerTransactionsInBlock` return
//! when asked to prove, and what `subscribeToEvents` sends with every block it
//! names ([`check_state_transition_match`], [`check_checkpoint`]). Two of its checkpoints
//! name no block it can prove and come without a proof: one at height 0, and the first
//! checkpoint of a stream opened at a height when the node holds no block there (it pruned
//! it, say). They are places to start from, not evidence that a block exists at their height.
//!
//! Tenderdash already commits to a block's contents. The transactions and their execution
//! results are Merkle trees whose roots are in the block header, the header hashes to the
//! block id, and the validator quorum signs a vote for that block id. A proof carries the
//! header, the block id and the signature, and for single transactions the Merkle paths
//! to the two roots.
//!
//! A state proof is signed by the same vote, which names the block by the hash of its block
//! id ([`block_id_hash`]). That is what ties a block proved here to the state proofs of a
//! wait ([`check_block_of_state_proofs`]).
//!
//! This module is the one definition of every hash on that chain. DAPI builds its proofs
//! with it and checks them before they leave ([`check_header`], [`check_block_contents`],
//! [`check_block_fields`], [`MerkleTree`]), and a client verifies them with it ([`verify_block_proof`],
//! [`verify_transaction_proof`]), so a node cannot hand out a proof that clients refuse.

mod block;
mod error;
#[cfg(any(test, feature = "mocks"))]
pub mod fixtures;
mod header;
mod merkle;
mod subscription;
mod transaction;

pub use block::{
    check_block_fields, check_block_of_state_proof, check_block_of_state_proofs, proof_parts,
    verify_block_proof,
};
pub use error::BlockProofError;
pub use header::{block_id_hash, check_header, header_hash, header_time_ms, state_id_hash};
pub use merkle::{merkle_root, root_from_path, MerkleTree};
pub use subscription::{check_block_facts, check_checkpoint, check_state_transition_match};
pub use transaction::{
    check_block_contents, result_leaf, transaction_hash, verify_transaction_proof,
};
