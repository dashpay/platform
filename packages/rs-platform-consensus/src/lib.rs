//! An exploratory Rust implementation of the Tenderdash consensus protocol.
//!
//! The parity target is Tenderdash v3.0.0-dev.1, whose messages this crate generates from its own copy of
//! the protobuf files: the ones `rs-tenderdash-abci` has follow Tenderdash's development branch.
//! [`ChainState`] follows a chain: it checks each block and its commit as a Tenderdash node does
//! before applying them. [`machine::Machine`] takes part in deciding blocks. Nothing in a released
//! node uses this crate.

mod address;
mod bits;
mod block;
mod block_seed;
mod chain;
mod crypto;
pub mod digest;
mod error;
mod evidence;
mod light;
pub mod machine;
pub mod merkle;
mod message;
mod params;
mod part_set;
mod proposal;
mod proposer;
mod round_skip;
mod sign;
mod time;
mod validator_set;
mod vote;
mod vote_set;
mod wire;
mod witness;

pub use bits::BitArray;
pub use block::{Block, BlockId, Commit, PartSetHeader, BLOCK_PART_SIZE};
pub use block_seed::{BlockSeed, SeedShare};
pub use chain::{ChainState, Changes, Outcome, VerifiedBlock};
pub use crypto::{
    recover_threshold_signature, verify_signature, Bls, QuorumKey, Remembering, SignatureScheme,
};
pub use error::ConsensusError;
pub use evidence::{duplicate_vote, duplicate_vote_evidence, verify_duplicate_vote};
pub use light::{KnownQuorum, LightBlock};
pub use machine::abci_misbehavior;
pub use message::Message;
pub use params::ConsensusParams;
pub use part_set::{Part, PartSet};
pub use proposal::Proposal;
pub use proposer::{completer, proposer, PreviousBlock, ROUNDS_TO_EMPTY};
pub use round_skip::{ProposerHeartbeat, RoundSkipCertificate, RoundSkipVote};
pub use sign::{
    block_seed_sign_item, is_order_chain, order_chain_id, twin_chain_id, SignItem,
    MAX_VOTE_EXTENSIONS, ORDER_CHAIN_SUFFIX,
};
pub use time::{Time, MILLISECOND, SECOND};
pub use validator_set::{quorum_params, Validator, ValidatorSet, VALIDATOR_POWER};
pub use vote::{Vote, VoteType};
pub use vote_set::{Electorate, HeightVoteSet, VoteError, VoteSet};
pub use wire::{decode, decode_from_peer};
pub use witness::{check_witness, is_envelope, witness_size, Witnesses};

/// Tenderdash v3.0.0-dev.1's messages, generated from the files in `proto/`.
#[allow(missing_docs, clippy::all, rustdoc::all)]
pub mod proto {
    mod generated {
        include!(concat!(env!("OUT_DIR"), "/tenderdash.rs"));
    }
    pub use generated::tendermint::*;
}
