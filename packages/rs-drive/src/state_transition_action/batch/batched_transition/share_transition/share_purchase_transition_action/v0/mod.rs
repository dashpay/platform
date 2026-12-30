use dpp::data_contract::config::fee_shares::FeeSharePurchaseSettlement;
use dpp::fee::Credits;
use dpp::identifier::Identifier;
use dpp::prelude::IdentityNonce;

mod transformer;

/// The action of a purchase of fee shares, version 0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharePurchaseTransitionActionV0 {
    /// The contract whose fee shares are bought
    pub data_contract_id: Identifier,
    /// The signer's nonce for the contract
    pub identity_contract_nonce: IdentityNonce,
    /// The identity whose offer the signer buys from
    pub seller_id: Identifier,
    /// How many shares the signer buys
    pub shares: u32,
    /// The credits that leave the signer's balance for the seller's: the shares at the price
    /// of the seller's offer as whoever built the action read it, which is at most what the
    /// signer agreed to. Read it through `price()`, which answers from the settlement once
    /// there is one.
    pub price: Credits,
    /// The two holdings and the seller's offer as the purchase leaves them, as whoever built
    /// the action read and settled them. `None` for an action built without reading the
    /// state, which the mempool builds to estimate what the purchase costs: such an action is
    /// never applied.
    pub settlement: Option<FeeSharePurchaseSettlement>,
}

/// Accessors of a purchase of fee shares
pub trait SharePurchaseTransitionActionAccessorsV0 {
    /// The contract whose fee shares are bought
    fn data_contract_id(&self) -> Identifier;
    /// The signer's nonce for the contract
    fn identity_contract_nonce(&self) -> IdentityNonce;
    /// The identity whose offer the signer buys from
    fn seller_id(&self) -> Identifier;
    /// How many shares the signer buys
    fn shares(&self) -> u32;
    /// The credits that leave the signer's balance for the seller's: the shares at the
    /// seller's price
    fn price(&self) -> Credits;
    /// The two holdings and the seller's offer as the purchase leaves them, `None` for an
    /// action built without reading the state
    fn settlement(&self) -> Option<&FeeSharePurchaseSettlement>;
}
