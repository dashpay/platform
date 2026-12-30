use crate::fee::Credits;
use crate::state_transition::batch_transition::share_base_transition::share_base_transition_accessors::ShareBaseTransitionAccessors;
use crate::state_transition::batch_transition::share_base_transition::ShareBaseTransition;
use crate::state_transition::batch_transition::share_purchase_transition::SharePurchaseTransitionV0;
use platform_value::Identifier;

impl ShareBaseTransitionAccessors for SharePurchaseTransitionV0 {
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

/// Getters and setters of a purchase of fee shares.
pub trait SharePurchaseTransitionV0Methods: ShareBaseTransitionAccessors {
    /// The identity whose offer the signer buys from.
    fn seller_id(&self) -> Identifier;
    /// Sets the identity whose offer the signer buys from.
    fn set_seller_id(&mut self, seller_id: Identifier);
    /// How many of the offered shares the signer buys.
    fn shares(&self) -> u32;
    /// Sets how many of the offered shares the signer buys.
    fn set_shares(&mut self, shares: u32);
    /// The most credits the signer agrees to pay for the shares.
    fn total_agreed_price(&self) -> Credits;
    /// Sets the most credits the signer agrees to pay for the shares.
    fn set_total_agreed_price(&mut self, total_agreed_price: Credits);
}

impl SharePurchaseTransitionV0Methods for SharePurchaseTransitionV0 {
    fn seller_id(&self) -> Identifier {
        self.seller_id
    }

    fn set_seller_id(&mut self, seller_id: Identifier) {
        self.seller_id = seller_id;
    }

    fn shares(&self) -> u32 {
        self.shares
    }

    fn set_shares(&mut self, shares: u32) {
        self.shares = shares;
    }

    fn total_agreed_price(&self) -> Credits {
        self.total_agreed_price
    }

    fn set_total_agreed_price(&mut self, total_agreed_price: Credits) {
        self.total_agreed_price = total_agreed_price;
    }
}
