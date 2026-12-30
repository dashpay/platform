use crate::data_contract::config::fee_shares::ContractFeeShareOffer;
use crate::state_transition::batch_transition::share_base_transition::share_base_transition_accessors::ShareBaseTransitionAccessors;
use crate::state_transition::batch_transition::share_base_transition::ShareBaseTransition;
use crate::state_transition::batch_transition::share_set_price_transition::ShareSetPriceTransitionV0;

impl ShareBaseTransitionAccessors for ShareSetPriceTransitionV0 {
    fn base(&self) -> &ShareBaseTransition {
        &self.base
    }

    fn base_mut(&mut self) -> &mut ShareBaseTransition {
        &mut self.base
    }

    fn set_base(&mut self, base: ShareBaseTransition) {
        self.base = base;
    }
}

/// Getters and setters of the offer of fee shares for sale.
pub trait ShareSetPriceTransitionV0Methods: ShareBaseTransitionAccessors {
    /// The signer's offer from now on, `None` to withdraw the one it has.
    fn offer(&self) -> Option<ContractFeeShareOffer>;
    /// Sets the signer's offer from now on, `None` to withdraw the one it has.
    fn set_offer(&mut self, offer: Option<ContractFeeShareOffer>);
}

impl ShareSetPriceTransitionV0Methods for ShareSetPriceTransitionV0 {
    fn offer(&self) -> Option<ContractFeeShareOffer> {
        self.offer
    }

    fn set_offer(&mut self, offer: Option<ContractFeeShareOffer>) {
        self.offer = offer;
    }
}
