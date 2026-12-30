use crate::data_contract::config::fee_shares::ContractFeeShareOffer;
use crate::state_transition::batch_transition::share_base_transition::share_base_transition_accessors::ShareBaseTransitionAccessors;
use crate::state_transition::batch_transition::share_base_transition::ShareBaseTransition;
use crate::state_transition::batch_transition::share_set_price_transition::v0::v0_methods::ShareSetPriceTransitionV0Methods;
use crate::state_transition::batch_transition::share_set_price_transition::ShareSetPriceTransition;

impl ShareBaseTransitionAccessors for ShareSetPriceTransition {
    fn base(&self) -> &ShareBaseTransition {
        match self {
            ShareSetPriceTransition::V0(v0) => &v0.base,
        }
    }

    fn base_mut(&mut self) -> &mut ShareBaseTransition {
        match self {
            ShareSetPriceTransition::V0(v0) => &mut v0.base,
        }
    }

    fn set_base(&mut self, base: ShareBaseTransition) {
        match self {
            ShareSetPriceTransition::V0(v0) => v0.base = base,
        }
    }
}

impl ShareSetPriceTransitionV0Methods for ShareSetPriceTransition {
    fn offer(&self) -> Option<ContractFeeShareOffer> {
        match self {
            ShareSetPriceTransition::V0(v0) => v0.offer,
        }
    }

    fn set_offer(&mut self, offer: Option<ContractFeeShareOffer>) {
        match self {
            ShareSetPriceTransition::V0(v0) => v0.offer = offer,
        }
    }
}
