use derive_more::From;
use dpp::data_contract::config::fee_shares::FeeSharePurchaseSettlement;
use dpp::fee::Credits;
use dpp::identifier::Identifier;
use dpp::prelude::IdentityNonce;

/// transformer module
pub mod transformer;
/// v0
pub mod v0;

pub use v0::*;

/// The action of a purchase of fee shares: the signer of the batch buys shares of a
/// contract's fee shares from the offer of another identity.
#[derive(Debug, Clone, From)]
pub enum SharePurchaseTransitionAction {
    /// v0
    V0(SharePurchaseTransitionActionV0),
}

impl SharePurchaseTransitionActionAccessorsV0 for SharePurchaseTransitionAction {
    fn data_contract_id(&self) -> Identifier {
        match self {
            SharePurchaseTransitionAction::V0(v0) => v0.data_contract_id,
        }
    }

    fn identity_contract_nonce(&self) -> IdentityNonce {
        match self {
            SharePurchaseTransitionAction::V0(v0) => v0.identity_contract_nonce,
        }
    }

    fn seller_id(&self) -> Identifier {
        match self {
            SharePurchaseTransitionAction::V0(v0) => v0.seller_id,
        }
    }

    fn shares(&self) -> u32 {
        match self {
            SharePurchaseTransitionAction::V0(v0) => v0.shares,
        }
    }

    fn price(&self) -> Credits {
        match self {
            // One value settles the purchase and moves the credits: the settlement's, once
            // there is one.
            SharePurchaseTransitionAction::V0(v0) => v0
                .settlement
                .as_ref()
                .map_or(v0.price, |settlement| settlement.price),
        }
    }

    fn settlement(&self) -> Option<&FeeSharePurchaseSettlement> {
        match self {
            SharePurchaseTransitionAction::V0(v0) => v0.settlement.as_ref(),
        }
    }
}
