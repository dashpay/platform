mod v0;

use crate::prelude::IdentityNonce;
use crate::smart_contract::action::SmartContractAction;
use crate::state_transition::smart_contract_transition::SmartContractTransition;
use platform_value::Identifier;
pub use v0::*;

impl SmartContractTransitionAccessorsV0 for SmartContractTransition {
    fn set_owner_id(&mut self, id: Identifier) {
        match self {
            SmartContractTransition::V0(transition) => transition.set_owner_id(id),
        }
    }

    fn set_data_contract_id(&mut self, id: Identifier) {
        match self {
            SmartContractTransition::V0(transition) => transition.set_data_contract_id(id),
        }
    }

    fn data_contract_id(&self) -> Identifier {
        match self {
            SmartContractTransition::V0(transition) => transition.data_contract_id(),
        }
    }

    fn set_identity_contract_nonce(&mut self, nonce: IdentityNonce) {
        match self {
            SmartContractTransition::V0(transition) => {
                transition.set_identity_contract_nonce(nonce)
            }
        }
    }

    fn identity_contract_nonce(&self) -> IdentityNonce {
        match self {
            SmartContractTransition::V0(transition) => transition.identity_contract_nonce(),
        }
    }

    fn set_action(&mut self, action: SmartContractAction) {
        match self {
            SmartContractTransition::V0(transition) => transition.set_action(action),
        }
    }

    fn action(&self) -> &SmartContractAction {
        match self {
            SmartContractTransition::V0(transition) => transition.action(),
        }
    }
}
