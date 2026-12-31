use crate::fee::Credits;
use crate::state_transition::batch_transition::share_base_transition::share_base_transition_accessors::ShareBaseTransitionAccessors;
use crate::state_transition::batch_transition::share_base_transition::ShareBaseTransition;
use crate::state_transition::batch_transition::share_purchase_transition::v0::v0_methods::SharePurchaseTransitionV0Methods;
use crate::state_transition::batch_transition::share_purchase_transition::SharePurchaseTransition;
use platform_value::Identifier;

impl ShareBaseTransitionAccessors for SharePurchaseTransition {
    fn base(&self) -> &ShareBaseTransition {
        match self {
            SharePurchaseTransition::V0(v0) => &v0.base,
        }
    }

    fn base_mut(&mut self) -> &mut ShareBaseTransition {
        match self {
            SharePurchaseTransition::V0(v0) => &mut v0.base,
        }
    }

    fn set_base(&mut self, base: ShareBaseTransition) {
        match self {
            SharePurchaseTransition::V0(v0) => v0.base = base,
        }
    }
}

impl SharePurchaseTransitionV0Methods for SharePurchaseTransition {
    fn seller_id(&self) -> Identifier {
        match self {
            SharePurchaseTransition::V0(v0) => v0.seller_id,
        }
    }

    fn set_seller_id(&mut self, seller_id: Identifier) {
        match self {
            SharePurchaseTransition::V0(v0) => v0.seller_id = seller_id,
        }
    }

    fn shares(&self) -> u32 {
        match self {
            SharePurchaseTransition::V0(v0) => v0.shares,
        }
    }

    fn set_shares(&mut self, shares: u32) {
        match self {
            SharePurchaseTransition::V0(v0) => v0.shares = shares,
        }
    }

    fn total_agreed_price(&self) -> Credits {
        match self {
            SharePurchaseTransition::V0(v0) => v0.total_agreed_price,
        }
    }

    fn set_total_agreed_price(&mut self, total_agreed_price: Credits) {
        match self {
            SharePurchaseTransition::V0(v0) => v0.total_agreed_price = total_agreed_price,
        }
    }
}
