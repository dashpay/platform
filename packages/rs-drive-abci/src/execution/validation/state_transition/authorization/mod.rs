//! Authorization of a state transition, separated from its execution.
//!
//! Authorization is a predicate over the transaction, its witness and the state: it answers
//! that the transition is authorized, or refuses it without a fee, and nothing else. Execution
//! is everything else, including the state reads authorization shares with it (the signing
//! identity and its key, the output of an asset lock) and every fee operation. Its input,
//! [`ExecutionInput`], holds no witness bytes, so what a node executes, charges and stores
//! cannot depend on a witness: a node that executes a transition without its witness reaches
//! the same result as one that verified it.
//!
//! Execution asks the authorization step to verify each signature at the point where it has
//! read the key the signature is checked against, the point where a generation that reads the
//! signature itself verified it. A transition in the legacy form carries its witness, so it
//! authorizes itself: [`StateTransition`](dpp::state_transition::StateTransition) and the kinds
//! that carry an asset lock signature implement the authorization traits by verifying the
//! signature they hold.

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
