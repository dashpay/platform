//! A waiting client's side of the proofs a node makes of a state transition's keys before and
//! after its block, for tests that run blocks through the ABCI handlers.

use crate::platform_types::platform::Platform;
use dapi_grpc::platform::v0::{Proof, ResponseMetadata};

/// A proof of a state transition's keys with the metadata of the block whose state it is of.
pub type ProofAtBlock = (Proof, ResponseMetadata);

/// Registers the state transition with this hash for the proofs of its keys around its block,
/// as a client that waits for it does through Drive's internal service.
pub fn register_state_transition_execution_proof<C>(
    platform: &Platform<C>,
    state_transition_hash: [u8; 32],
    lease: [u8; 16],
) {
    platform
        .state_transition_execution_proofs
        .register(state_transition_hash, lease)
        .expect("expected the registration to be taken");
}

/// The pair the node keeps of a state transition's keys around its block.
pub struct ProofsAroundBlock {
    /// The proof of the state the block before the transition's block left.
    pub before: ProofAtBlock,
    /// The proof of the state the transition's own block left.
    pub after: ProofAtBlock,
}

/// The pair the node keeps for the state transition with this hash.
pub fn state_transition_execution_proof<C>(
    platform: &Platform<C>,
    state_transition_hash: &[u8; 32],
) -> Option<ProofsAroundBlock> {
    platform
        .state_transition_execution_proofs
        .get(state_transition_hash)
        .map(|pair| ProofsAroundBlock {
            before: (pair.before.proof.clone(), pair.before.metadata.clone()),
            after: (pair.after.proof.clone(), pair.after.metadata.clone()),
        })
}
