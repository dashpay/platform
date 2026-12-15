use crate::execution::validation::state_transition::authorization::{
    AddressWitnessAuthorization, AssetLockSignatureAuthorization, BatchShieldedBundleAuthorization,
    IdentitySignatureAuthorization, ProofOfPossessionAuthorization, ShieldedBundleAuthorization,
};
use dpp::state_transition::StateTransition;

/// The authorization step of a state transition: every check that reads its witness.
///
/// Each check answers valid or a refusal without a fee, and execution returns that refusal
/// with no action, so an unauthorized transition never reaches a block with a paid error. The
/// one exception is a shielded bundle that does not verify in a batch, a shield from asset lock or a
/// shield from identity, which execution turns into the paid failure of their legacy form
/// ([`ShieldedBundleAuthorization`]). Each kind of witness has its own supertrait: the identity
/// signature, the asset lock signature, the witnesses of the address inputs, the proofs of
/// possession of added keys, standalone bundles and batch member bundles.
pub trait StateTransitionAuthorization:
    IdentitySignatureAuthorization
    + AssetLockSignatureAuthorization
    + AddressWitnessAuthorization
    + ProofOfPossessionAuthorization
    + ShieldedBundleAuthorization
    + BatchShieldedBundleAuthorization
{
}

/// A transition in the legacy form carries its witness and authorizes itself.
impl StateTransitionAuthorization for StateTransition {}
