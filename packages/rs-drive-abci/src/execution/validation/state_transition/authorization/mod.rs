//! Authorization of a state transition, separated from its execution.
//!
//! Authorization is a predicate over the transaction, its witness and the state: it answers
//! that the transition is authorized, or refuses it without a fee, and nothing else. Execution
//! is everything else, including the state reads authorization shares with it (the signing
//! identity and its key, the output of an asset lock, the public keys stored for addresses)
//! and every fee operation.
//!
//! Four kinds of witness are authorization's: the identity signature of an identity-signed
//! transition; the signature made with the key of the asset lock that funds an identity create,
//! an identity top up or an address funding from asset lock; the witnesses of the address
//! inputs of a transition that spends from addresses; and the proofs of possession of the keys
//! an identity create, an identity update or an identity create from addresses adds. The
//! execution input, [`ExecutionInput`], holds none of them, so what execution reads, charges and
//! stores cannot depend on them. For each address input it holds what the input declares about
//! its witness instead ([`AddressInputDeclaration`]), which is what execution charges the
//! verification by. The asset lock signature of a shield from asset lock and the shielded
//! bundles are in it, read by the execution checks that verify them.
//!
//! Execution asks the authorization step to verify each witness at the point where it has read
//! and charged what the witness is checked against, the point where a generation that reads the
//! witness itself verified it, and over the bytes of the transition it reads. A transition in
//! the legacy form carries its witness, so it authorizes itself:
//! [`StateTransition`](dpp::state_transition::StateTransition) and the kinds that carry an
//! asset lock signature implement the authorization traits with the witness they hold.

mod address_input_declaration;
mod address_witness;
mod asset_lock_signature;
mod execution_input;
mod identity_signature;
mod proof_of_possession;
mod state_transition_authorization;

#[cfg(test)]
mod address_witness_and_proof_tests;
#[cfg(test)]
mod tests;

pub(crate) use address_input_declaration::declared_verification_operations;
pub use address_input_declaration::AddressInputDeclaration;
pub use address_witness::AddressWitnessAuthorization;
pub use asset_lock_signature::AssetLockSignatureAuthorization;
pub(crate) use execution_input::ExecutionInput;
pub use identity_signature::IdentitySignatureAuthorization;
pub use proof_of_possession::ProofOfPossessionAuthorization;
pub use state_transition_authorization::StateTransitionAuthorization;
