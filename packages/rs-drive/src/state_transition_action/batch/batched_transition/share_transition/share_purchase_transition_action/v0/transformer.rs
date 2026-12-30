use crate::state_transition_action::batch::batched_transition::share_transition::share_purchase_transition_action::SharePurchaseTransitionActionV0;
use dpp::data_contract::config::fee_shares::FeeSharePurchaseSettlement;
use dpp::fee::Credits;
use dpp::state_transition::batch_transition::share_base_transition::share_base_transition_accessors::ShareBaseTransitionAccessors;
use dpp::state_transition::batch_transition::share_base_transition::v0::v0_methods::ShareBaseTransitionV0Methods;
use dpp::state_transition::batch_transition::share_purchase_transition::v0::v0_methods::SharePurchaseTransitionV0Methods;
use dpp::state_transition::batch_transition::SharePurchaseTransition;

impl SharePurchaseTransitionActionV0 {
    /// The action of `transition` buying at `price`, the shares at the seller's price: with
    /// `settlement`, what the purchase leaves; without, nothing to write.
    pub(in crate::state_transition_action::batch::batched_transition::share_transition::share_purchase_transition_action) fn from_borrowed_transition(
        transition: &SharePurchaseTransition,
        price: Credits,
        settlement: Option<FeeSharePurchaseSettlement>,
    ) -> Self {
        Self {
            data_contract_id: transition.base().data_contract_id(),
            identity_contract_nonce: transition.base().identity_contract_nonce(),
            seller_id: transition.seller_id(),
            shares: transition.shares(),
            price,
            settlement,
        }
    }
}
