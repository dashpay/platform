//! Authorization of a state transition, separated from its execution.
//!
//! Authorization is a predicate over the transaction, its witness and the state: it answers
//! that the transition is authorized, or refuses it without a fee, and nothing else. Execution
//! is everything else, including the state reads authorization shares with it (the signing
//! identity and its key, the output of an asset lock, the public keys stored for addresses)
//! and every fee operation.
//!
//! Five kinds of witness are authorization's: the identity signature of an identity-signed
//! transition; the signature made with the key of the asset lock that funds an identity create,
//! an identity top up, an address funding from asset lock or a shield from asset lock; the
//! witnesses of the address inputs of a transition that spends from addresses; the proofs of
//! possession of the keys an identity create, an identity update, an identity create from
//! addresses or an identity create from the shielded pool adds; and the proof, the binding
//! signature and the spend authorization signatures of each shielded bundle a transition
//! carries, including in a batch. [`ExecutionInput`] holds none of the witness bytes.
//! Two legacy cases retain hashes that depend on them. A shield from asset lock keeps
//! the hash of its signable bytes. Each group mint to a pool or burn from a pool keeps
//! the digest of its actions, including their spend authorization signatures, for the
//! group action ID and stored event. Execution charges each address input by its witness
//! declaration ([`AddressInputDeclaration`]) and retains the shape of each bundle witness.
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
mod batch_shielded_bundle;
mod check_tx;
mod execution_input;
mod identity_signature;
mod proof_of_possession;
mod shielded_bundle;
mod split_authorization;
mod split_shielded_bundle;
mod state_transition_authorization;
mod witness_omitted;

#[cfg(test)]
mod address_witness_and_proof_tests;
#[cfg(test)]
pub(in crate::execution::validation::state_transition) mod batch_shielded_bundle_tests;
#[cfg(test)]
mod shielded_bundle_tests;
#[cfg(test)]
pub(in crate::execution) mod split_authorization_tests;
#[cfg(test)]
mod split_shielded_bundle_tests;
#[cfg(test)]
pub(in crate::execution::validation::state_transition) mod tests;

pub(crate) use address_input_declaration::declared_verification_operations;
pub use address_input_declaration::AddressInputDeclaration;
pub use address_witness::AddressWitnessAuthorization;
pub use asset_lock_signature::{
    AssetLockSignatureAuthorization, AssetLockSigningMessage, AssetLockTransitionRef,
};
pub(crate) use batch_shielded_bundle::{batch_value_balance, BatchMemberAuthorization};
pub use batch_shielded_bundle::{BatchBundleToCheck, BatchShieldedBundleAuthorization};
pub(crate) use check_tx::{CheckTxAuthorization, ResolvedKeys};
pub(crate) use dpp::state_transition::split_form::StateTransitionForm as TransitionForm;
pub(crate) use execution_input::ExecutionInput;
pub use identity_signature::IdentitySignatureAuthorization;
pub use proof_of_possession::{ProofOfPossessionAuthorization, ProofOfPossessionMessage};
pub(crate) use shielded_bundle::shielded_bundle_sizes;
pub use shielded_bundle::ShieldedBundleAuthorization;
pub use split_authorization::SplitStateTransitionAuthorization;
pub use split_authorization::SplitStateTransitionAuthorization as SplitShieldedBundleAuthorization;
pub use split_shielded_bundle::SplitAuthorizationOutcome;
pub use state_transition_authorization::StateTransitionAuthorization;
pub(in crate::execution) use witness_omitted::WitnessOmitted;
