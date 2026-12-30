use crate::prelude::IdentityNonce;
use crate::state_transition::batch_transition::share_base_transition::v0::ShareBaseTransitionV0;
use platform_value::Identifier;

/// Getters and setters of a fee share transition's base.
pub trait ShareBaseTransitionV0Methods {
    /// The contract whose fee shares the transition acts on.
    fn data_contract_id(&self) -> Identifier;
    /// The contract whose fee shares the transition acts on, by reference.
    fn data_contract_id_ref(&self) -> &Identifier;
    /// Sets the contract.
    fn set_data_contract_id(&mut self, data_contract_id: Identifier);
    /// The signer's nonce for the contract.
    fn identity_contract_nonce(&self) -> IdentityNonce;
    /// Sets the signer's nonce for the contract.
    fn set_identity_contract_nonce(&mut self, identity_contract_nonce: IdentityNonce);
}

impl ShareBaseTransitionV0Methods for ShareBaseTransitionV0 {
    fn data_contract_id(&self) -> Identifier {
        self.data_contract_id
    }

    fn data_contract_id_ref(&self) -> &Identifier {
        &self.data_contract_id
    }

    fn set_data_contract_id(&mut self, data_contract_id: Identifier) {
        self.data_contract_id = data_contract_id;
    }

    fn identity_contract_nonce(&self) -> IdentityNonce {
        self.identity_contract_nonce
    }

    fn set_identity_contract_nonce(&mut self, identity_contract_nonce: IdentityNonce) {
        self.identity_contract_nonce = identity_contract_nonce;
    }
}
