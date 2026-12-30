use crate::state_transition_action::batch::batched_transition::share_transition::share_set_price_transition_action::ShareSetPriceTransitionActionV0;
use dpp::state_transition::batch_transition::share_base_transition::share_base_transition_accessors::ShareBaseTransitionAccessors;
use dpp::state_transition::batch_transition::share_base_transition::v0::v0_methods::ShareBaseTransitionV0Methods;
use dpp::state_transition::batch_transition::share_set_price_transition::v0::v0_methods::ShareSetPriceTransitionV0Methods;
use dpp::state_transition::batch_transition::ShareSetPriceTransition;

impl ShareSetPriceTransitionActionV0 {
    /// The action of `transition`, judged against the state or not.
    pub(in crate::state_transition_action::batch::batched_transition::share_transition::share_set_price_transition_action) fn from_borrowed_transition(
        transition: &ShareSetPriceTransition,
        judged_against_state: bool,
    ) -> Self {
        Self {
            data_contract_id: transition.base().data_contract_id(),
            identity_contract_nonce: transition.base().identity_contract_nonce(),
            offer: transition.offer(),
            judged_against_state,
        }
    }
}
