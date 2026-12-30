use crate::state_transition_action::batch::batched_transition::share_transition::share_set_price_transition_action::{
    ShareSetPriceTransitionAction, ShareSetPriceTransitionActionV0,
};
use dpp::state_transition::batch_transition::ShareSetPriceTransition;

impl ShareSetPriceTransitionAction {
    /// The action of a `setPrice` whose state rules were judged: Drive writes the offer, or
    /// removes the one the signer was read to have.
    pub fn from_borrowed_transition_judged_against_state(
        transition: &ShareSetPriceTransition,
    ) -> Self {
        ShareSetPriceTransitionActionV0::from_borrowed_transition(transition, true).into()
    }

    /// The action of a `setPrice` built without reading the state, as the mempool builds it
    /// to estimate what the transition costs. Its operations can be estimated and never
    /// applied.
    pub fn from_borrowed_transition_for_estimation(transition: &ShareSetPriceTransition) -> Self {
        ShareSetPriceTransitionActionV0::from_borrowed_transition(transition, false).into()
    }
}
