use crate::prelude::IdentityNonce;
use crate::state_transition::batch_transition::share_base_transition::v0::v0_methods::ShareBaseTransitionV0Methods;
use crate::state_transition::batch_transition::share_base_transition::ShareBaseTransition;
use platform_value::Identifier;

impl ShareBaseTransitionV0Methods for ShareBaseTransition {
    fn data_contract_id(&self) -> Identifier {
        match self {
            ShareBaseTransition::V0(v0) => v0.data_contract_id(),
        }
    }

    fn data_contract_id_ref(&self) -> &Identifier {
        match self {
            ShareBaseTransition::V0(v0) => v0.data_contract_id_ref(),
        }
    }

    fn set_data_contract_id(&mut self, data_contract_id: Identifier) {
        match self {
            ShareBaseTransition::V0(v0) => v0.set_data_contract_id(data_contract_id),
        }
    }

    fn identity_contract_nonce(&self) -> IdentityNonce {
        match self {
            ShareBaseTransition::V0(v0) => v0.identity_contract_nonce(),
        }
    }

    fn set_identity_contract_nonce(&mut self, identity_contract_nonce: IdentityNonce) {
        match self {
            ShareBaseTransition::V0(v0) => v0.set_identity_contract_nonce(identity_contract_nonce),
        }
    }
}
