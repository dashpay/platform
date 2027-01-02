use dpp::identity::contract_bounds::ContractBounds;
use dpp::identity::KeyID;

/// The contract bounds of the AUTHENTICATION key that signed a call of a contract.
///
/// Identity signature validation lets such a key sign a call and fills this in, and state
/// validation, which reads what the bounds ask about, refuses a call outside them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SigningKeyBounds {
    /// The id of the key that signed the state transition
    pub key_id: KeyID,
    /// What the key may act on
    pub bounds: ContractBounds,
}
