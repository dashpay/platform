use crate::execution::validation::state_transition::authorization::{
    AssetLockSignatureAuthorization, IdentitySignatureAuthorization,
};
use dpp::state_transition::StateTransition;

/// The authorization step of a state transition: every check that reads its witness.
///
/// Each check answers valid or a refusal without a fee, and execution returns that refusal
/// with no action, so an unauthorized transition never reaches a block with a paid error.
/// Each kind of witness has its own supertrait. The address witnesses and the proofs of
/// possession of added keys are not verified here: execution checks read them.
pub trait StateTransitionAuthorization:
    IdentitySignatureAuthorization + AssetLockSignatureAuthorization
{
}

/// A transition in the legacy form carries its witness and authorizes itself.
impl StateTransitionAuthorization for StateTransition {}
