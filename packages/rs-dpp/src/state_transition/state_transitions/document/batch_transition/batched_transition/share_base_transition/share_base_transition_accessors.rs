use crate::state_transition::batch_transition::share_base_transition::ShareBaseTransition;

/// Access to the base of a fee share transition.
pub trait ShareBaseTransitionAccessors {
    /// The base: the contract and the signer's nonce for it.
    fn base(&self) -> &ShareBaseTransition;

    /// The base, to change it.
    fn base_mut(&mut self) -> &mut ShareBaseTransition;

    /// Replaces the base.
    fn set_base(&mut self, base: ShareBaseTransition);
}
