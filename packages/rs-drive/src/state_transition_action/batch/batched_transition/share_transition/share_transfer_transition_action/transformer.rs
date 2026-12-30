use crate::state_transition_action::batch::batched_transition::share_transition::share_transfer_transition_action::{
    ShareTransferTransitionAction, ShareTransferTransitionActionV0,
};
use dpp::data_contract::config::fee_shares::FeeShareTransferSettlement;
use dpp::state_transition::batch_transition::ShareTransferTransition;

impl ShareTransferTransitionAction {
    /// The action of a transfer whose two holdings were read and settled: `settlement` is what
    /// the transfer leaves of them, which Drive writes as given.
    pub fn from_borrowed_transition_with_settlement(
        transition: &ShareTransferTransition,
        settlement: FeeShareTransferSettlement,
    ) -> Self {
        ShareTransferTransitionActionV0::from_borrowed_transition(transition, Some(settlement))
            .into()
    }

    /// The action of a transfer built without reading the state, as the mempool builds it to
    /// estimate what the transfer costs. Its operations can be estimated and never applied.
    pub fn from_borrowed_transition_for_estimation(transition: &ShareTransferTransition) -> Self {
        ShareTransferTransitionActionV0::from_borrowed_transition(transition, None).into()
    }
}
