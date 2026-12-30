use dpp::data_contract::config::fee_shares::ContractFeeShareOffer;
use dpp::identifier::Identifier;
use dpp::prelude::IdentityNonce;

mod transformer;

/// The action of a `setPrice` of fee shares, version 0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareSetPriceTransitionActionV0 {
    /// The contract whose fee shares are offered
    pub data_contract_id: Identifier,
    /// The signer's nonce for the contract
    pub identity_contract_nonce: IdentityNonce,
    /// The signer's offer from now on, which replaces the one it has; `None` removes the one
    /// it has
    pub offer: Option<ContractFeeShareOffer>,
    /// Whether whoever built the action judged it against the state: that the signer may
    /// offer the shares, or has the offer it withdraws. `false` for an action the mempool
    /// builds to estimate what the transition costs: such an action is never applied.
    pub judged_against_state: bool,
}

/// Accessors of a `setPrice` of fee shares
pub trait ShareSetPriceTransitionActionAccessorsV0 {
    /// The contract whose fee shares are offered
    fn data_contract_id(&self) -> Identifier;
    /// The signer's nonce for the contract
    fn identity_contract_nonce(&self) -> IdentityNonce;
    /// The signer's offer from now on, `None` to remove the one it has
    fn offer(&self) -> Option<ContractFeeShareOffer>;
    /// Whether the action was judged against the state, which an action that is applied was
    fn judged_against_state(&self) -> bool;
}
