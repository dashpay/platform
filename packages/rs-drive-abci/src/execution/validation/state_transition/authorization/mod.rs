//! Authorization of a state transition, separated from its execution.
//!
//! Authorization is a predicate over the transaction, its witness and the state: it answers
//! that the transition is authorized, or refuses it without a fee, and nothing else. Execution
//! is everything else, including the state reads authorization shares with it (the signing
//! identity and its key, the output of an asset lock) and every fee operation.
//!
//! Two signatures are authorization's: the identity signature of an identity-signed transition,
//! and the signature made with the key of the asset lock that funds an identity create, an
//! identity top up or an address funding from asset lock. The execution input,
//! [`ExecutionInput`], holds neither, so what execution reads, charges and stores cannot depend
//! on them. The address witnesses, the proofs of possession of added keys, the asset lock
//! signature of a shield from asset lock and the shielded bundles are in it, read by the
//! execution checks that verify them.
//!
//! Execution asks the authorization step to verify each of the two signatures at the point
//! where it has read the key the signature is checked against, the point where a generation
//! that reads the signature itself verified it, and over the bytes of the transition it reads.
//! A transition in the legacy form carries its witness, so it authorizes itself:
//! [`StateTransition`](dpp::state_transition::StateTransition) and the kinds that carry an
//! asset lock signature implement the authorization traits with the signature they hold.

mod asset_lock_signature;
mod execution_input;
mod identity_signature;
mod state_transition_authorization;

#[cfg(test)]
mod tests;

pub use asset_lock_signature::AssetLockSignatureAuthorization;
pub(crate) use execution_input::ExecutionInput;
pub use identity_signature::IdentitySignatureAuthorization;
pub use state_transition_authorization::StateTransitionAuthorization;
