use crate::state_transition_action::batch::batched_transition::share_transition::share_transfer_transition_action::{
    ShareTransferTransitionAction, ShareTransferTransitionActionV0,
};
use dpp::data_contract::config::fee_shares::{FeeShareOfferChange, FeeShareTransferSettlement};
use dpp::state_transition::batch_transition::ShareTransferTransition;

impl ShareTransferTransitionAction {
    /// The action of a transfer whose two holdings were read and settled: `settlement` is what
    /// the transfer leaves of them, which Drive writes as given. `sender_offer_change` is what
    /// the transfer does to the signer's offer of shares for sale, `None` where it has none or
    /// the offer still fits the shares the signer is left with.
    pub fn from_borrowed_transition_with_settlement(
        transition: &ShareTransferTransition,
        settlement: FeeShareTransferSettlement,
        sender_offer_change: Option<FeeShareOfferChange>,
    ) -> Self {
        ShareTransferTransitionActionV0::from_borrowed_transition(
            transition,
            Some(settlement),
            sender_offer_change,
        )
        .into()
    }

    /// The action of a transfer built without reading the state, as the mempool builds it to
    /// estimate what the transfer costs. Its operations can be estimated and never applied.
    pub fn from_borrowed_transition_for_estimation(transition: &ShareTransferTransition) -> Self {
        ShareTransferTransitionActionV0::from_borrowed_transition(transition, None, None).into()
    }
}
