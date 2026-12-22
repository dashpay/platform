//! An exploratory Rust implementation of the Tenderdash consensus protocol.
//!
//! The parity target is Tenderdash v2.0.0, whose messages this crate generates from its own copy of
//! the protobuf files: the ones `rs-tenderdash-abci` has follow Tenderdash's development branch. [`ChainState`] follows a chain: it checks each block
//! and its commit as a Tenderdash node does before applying them. Nothing in a released node
//! uses this crate.

mod address;
mod block;
mod chain;
mod crypto;
pub mod digest;
mod error;
mod evidence;
pub mod merkle;
mod params;
mod proposer;
mod sign;
mod validator_set;

pub use block::{Block, BlockId, Commit, PartSetHeader, BLOCK_PART_SIZE};
pub use chain::{ChainState, VerifiedBlock};
pub use crypto::{recover_threshold_signature, verify_signature, QuorumKey};
pub use error::ConsensusError;
pub use params::ConsensusParams;
pub use proposer::{proposer, PreviousBlock};
pub use sign::{commit_sign_hash, vote_extension_sign_hash, MAX_VOTE_EXTENSIONS};
pub use validator_set::{quorum_params, Validator, ValidatorSet, VALIDATOR_POWER};

/// Tenderdash v2.0.0's messages, generated from the files in `proto/`.
#[allow(missing_docs, clippy::all, rustdoc::all)]
pub mod proto {
    mod generated {
        include!(concat!(env!("OUT_DIR"), "/tenderdash.rs"));
    }
    pub use generated::tendermint::*;
}
