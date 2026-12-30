use crate::state_transition_action::batch::batched_transition::share_transition::share_purchase_transition_action::{
    SharePurchaseTransitionAction, SharePurchaseTransitionActionV0,
};
use dpp::data_contract::config::fee_shares::FeeSharePurchaseSettlement;
use dpp::fee::Credits;
use dpp::state_transition::batch_transition::SharePurchaseTransition;

impl SharePurchaseTransitionAction {
    /// The action of a purchase whose offer and two holdings were read and settled:
    /// `settlement` is what the purchase leaves of them, which Drive writes as given, and the
    /// credits the buyer pays the seller.
    pub fn from_borrowed_transition_with_settlement(
        transition: &SharePurchaseTransition,
        settlement: FeeSharePurchaseSettlement,
    ) -> Self {
        SharePurchaseTransitionActionV0::from_borrowed_transition(
            transition,
            settlement.price,
            Some(settlement),
        )
        .into()
    }

    /// The action of a purchase whose offer was read and whose holdings were not, as the
    /// mempool builds it to estimate what the purchase costs: `price` is the shares at the
    /// price of the offer it read, which the signer has to hold as it holds the price of a
    /// token direct purchase. Its operations can be estimated and never applied.
    pub fn from_borrowed_transition_for_estimation(
        transition: &SharePurchaseTransition,
        price: Credits,
    ) -> Self {
        SharePurchaseTransitionActionV0::from_borrowed_transition(transition, price, None).into()
    }
}
