use crate::identity::{KeyID, Purpose, SecurityLevel};
use crate::state_transition::smart_contract_transition::v0::SmartContractTransitionV0;
use crate::state_transition::StateTransitionIdentitySigned;

impl StateTransitionIdentitySigned for SmartContractTransitionV0 {
    fn signature_public_key_id(&self) -> KeyID {
        self.signature_public_key_id
    }

    fn set_signature_public_key_id(&mut self, key_id: KeyID) {
        self.signature_public_key_id = key_id
    }

    fn security_level_requirement(&self, _purpose: Purpose) -> Vec<SecurityLevel> {
        self.action.signing_security_levels().to_vec()
    }
}
