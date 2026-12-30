use crate::state_transition_action::batch::batched_transition::share_transition::share_transfer_transition_action::ShareTransferTransitionActionV0;
use dpp::data_contract::config::fee_shares::{FeeShareOfferChange, FeeShareTransferSettlement};
use dpp::state_transition::batch_transition::share_base_transition::share_base_transition_accessors::ShareBaseTransitionAccessors;
use dpp::state_transition::batch_transition::share_base_transition::v0::v0_methods::ShareBaseTransitionV0Methods;
use dpp::state_transition::batch_transition::share_transfer_transition::v0::v0_methods::ShareTransferTransitionV0Methods;
use dpp::state_transition::batch_transition::ShareTransferTransition;

impl ShareTransferTransitionActionV0 {
    /// The action of `transition`, carrying the holdings it leaves and what it does to the
    /// signer's offer when the state was read.
    pub(in crate::state_transition_action::batch::batched_transition::share_transition::share_transfer_transition_action) fn from_borrowed_transition(
        transition: &ShareTransferTransition,
        settlement: Option<FeeShareTransferSettlement>,
        sender_offer_change: Option<FeeShareOfferChange>,
    ) -> Self {
        Self {
            data_contract_id: transition.base().data_contract_id(),
            identity_contract_nonce: transition.base().identity_contract_nonce(),
            recipient_id: transition.recipient_id(),
            shares: transition.shares(),
            settlement,
            sender_offer_change,
        }
    }
}
