//! Compares the `platform-consensus` crate with Tenderdash.

pub mod corpus;
pub mod history;
pub mod judge;
pub mod mutate;
pub mod steps;
pub mod world;

use platform_consensus::proto::abci::ResponseProcessProposal;
use platform_consensus::{Bls, ConsensusError};
use prost::Message;

/// The engine's decision on a case: the hashes of the next validators and parameters, or why it
/// refuses.
pub fn engine_decides(case: &mutate::Encoded) -> Result<Vec<u8>, ConsensusError> {
    let verified = case.state.verify(&Bls, &case.block, &case.commit)?;
    let response = ResponseProcessProposal::decode(case.response.as_slice())
        .map_err(|e| ConsensusError::Application(e.to_string()))?;
    let next = case.state.apply(&Bls, &verified, &response)?;
    Ok([next.validators.hash(), next.params.hash()].concat())
}
