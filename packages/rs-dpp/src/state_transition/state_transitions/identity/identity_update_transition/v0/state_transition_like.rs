use base64::prelude::BASE64_STANDARD;
use base64::Engine;
use platform_value::BinaryData;

use crate::prelude::UserFeeIncrease;
use crate::state_transition::StateTransitionHasUserFeeIncrease;
use crate::{
    prelude::Identifier,
    state_transition::{StateTransitionLike, StateTransitionOwned, StateTransitionType},
};

use crate::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
use crate::state_transition::identity_update_transition::IdentityUpdateTransition;

use crate::state_transition::StateTransitionType::IdentityUpdate;
use crate::state_transition::{StateTransition, StateTransitionSingleSigned};
use crate::version::FeatureVersion;

impl From<IdentityUpdateTransitionV0> for StateTransition {
    fn from(value: IdentityUpdateTransitionV0) -> Self {
        let identity_update_transition: IdentityUpdateTransition = value.into();
        identity_update_transition.into()
    }
}

impl StateTransitionLike for IdentityUpdateTransitionV0 {
    fn state_transition_protocol_version(&self) -> FeatureVersion {
        0
    }

    /// returns the type of State Transition
    fn state_transition_type(&self) -> StateTransitionType {
        IdentityUpdate
    }

    /// Returns ID of the created contract
    fn modified_data_ids(&self) -> Vec<Identifier> {
        vec![self.identity_id]
    }

    /// Deduplicates concurrent updates for the same identity and target revision so at most one
    /// update per `(identity_id, revision)` can sit in the mempool even across distinct nonces.
    /// Uses a `-rev-` tag so it cannot collide with nonce-keyed transitions of other kinds.
    fn unique_identifiers(&self) -> Vec<String> {
        vec![format!(
            "{}-rev-{:x}",
            BASE64_STANDARD.encode(self.identity_id),
            self.revision
        )]
    }
}

impl StateTransitionHasUserFeeIncrease for IdentityUpdateTransitionV0 {
    fn user_fee_increase(&self) -> UserFeeIncrease {
        self.user_fee_increase
    }

    fn set_user_fee_increase(&mut self, user_fee_increase: UserFeeIncrease) {
        self.user_fee_increase = user_fee_increase
    }
}

impl StateTransitionSingleSigned for IdentityUpdateTransitionV0 {
    /// returns the signature as a byte-array
    fn signature(&self) -> &BinaryData {
        &self.signature
    }
    /// set a new signature
    fn set_signature(&mut self, signature: BinaryData) {
        self.signature = signature
    }

    fn set_signature_bytes(&mut self, signature: Vec<u8>) {
        self.signature = BinaryData::new(signature)
    }
}

impl StateTransitionOwned for IdentityUpdateTransitionV0 {
    /// Get owner ID
    fn owner_id(&self) -> Identifier {
        self.identity_id
    }
}
