use crate::prelude::{Identifier, IdentityNonce};
use crate::smart_contract::action::SmartContractAction;

pub trait SmartContractTransitionAccessorsV0 {
    fn set_owner_id(&mut self, id: Identifier);
    fn set_data_contract_id(&mut self, id: Identifier);
    /// The contract acted on
    fn data_contract_id(&self) -> Identifier;
    fn set_identity_contract_nonce(&mut self, nonce: IdentityNonce);
    /// The signer's nonce for the contract
    fn identity_contract_nonce(&self) -> IdentityNonce;
    fn set_action(&mut self, action: SmartContractAction);
    /// What is asked for
    fn action(&self) -> &SmartContractAction;
}
