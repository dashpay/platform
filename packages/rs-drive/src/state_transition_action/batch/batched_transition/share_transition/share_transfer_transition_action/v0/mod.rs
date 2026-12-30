use dpp::data_contract::config::fee_shares::FeeShareTransferSettlement;
use dpp::identifier::Identifier;
use dpp::prelude::IdentityNonce;

mod transformer;

/// The action of a transfer of fee shares, version 0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareTransferTransitionActionV0 {
    /// The contract whose fee shares move
    pub data_contract_id: Identifier,
    /// The signer's nonce for the contract
    pub identity_contract_nonce: IdentityNonce,
    /// The identity that receives the shares
    pub recipient_id: Identifier,
    /// How many of the signer's shares move
    pub shares: u32,
    /// The two holdings the transfer leaves, as whoever built the action read and settled
    /// them. `None` for an action built without reading the state, which the mempool builds
    /// to estimate what the transfer costs: such an action is never applied.
    pub settlement: Option<FeeShareTransferSettlement>,
}

/// Accessors of a transfer of fee shares
pub trait ShareTransferTransitionActionAccessorsV0 {
    /// The contract whose fee shares move
    fn data_contract_id(&self) -> Identifier;
    /// The signer's nonce for the contract
    fn identity_contract_nonce(&self) -> IdentityNonce;
    /// The identity that receives the shares
    fn recipient_id(&self) -> Identifier;
    /// How many of the signer's shares move
    fn shares(&self) -> u32;
    /// The two holdings the transfer leaves, `None` for an action built without reading the
    /// state
    fn settlement(&self) -> Option<&FeeShareTransferSettlement>;
}
