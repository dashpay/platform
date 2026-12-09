use crate::identity::{KeyID, Purpose, SecurityLevel};
use crate::prelude::{IdentityNonce, UserFeeIncrease};
use crate::state_transition::identity_credit_withdrawal_transition::fields::{
    IDENTITY_ID, POLICY_COMMITMENT, SIGNATURE, SIGNATURE_PUBLIC_KEY_ID,
};
use crate::state_transition::identity_credit_withdrawal_transition::IdentityCreditWithdrawalTransition;
use crate::state_transition::{
    FeatureVersioned, StateTransition, StateTransitionFieldTypes,
    StateTransitionHasUserFeeIncrease, StateTransitionIdentitySigned, StateTransitionLike,
    StateTransitionOwned, StateTransitionSingleSigned, StateTransitionType,
};
use crate::version::FeatureVersion;
use crate::ProtocolError;
use base64::{prelude::BASE64_STANDARD, Engine};
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::PlatformSignable;
use platform_value::{BinaryData, Identifier};
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};

/// Owner-authorized withdrawal to the registered policy whose commitment is signed.
#[cfg_attr(feature = "json-conversion", crate::serialization::json_safe_fields)]
#[derive(Debug, Clone, Default, Encode, Decode, PlatformSignable, PartialEq, DecodeUntrusted)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(rename_all = "camelCase")
)]
pub struct IdentityCreditWithdrawalTransitionV2 {
    pub identity_id: Identifier,
    pub nonce: IdentityNonce,
    pub amount: u64,
    pub policy_commitment: [u8; 32],
    pub core_fee_per_byte: u32,
    pub user_fee_increase: UserFeeIncrease,
    #[platform_signable(exclude_from_sig_hash)]
    pub signature_public_key_id: KeyID,
    #[platform_signable(exclude_from_sig_hash)]
    pub signature: BinaryData,
}

impl From<IdentityCreditWithdrawalTransitionV2> for StateTransition {
    fn from(value: IdentityCreditWithdrawalTransitionV2) -> Self {
        IdentityCreditWithdrawalTransition::V2(value).into()
    }
}

impl StateTransitionLike for IdentityCreditWithdrawalTransitionV2 {
    fn state_transition_protocol_version(&self) -> FeatureVersion {
        0
    }

    fn state_transition_type(&self) -> StateTransitionType {
        StateTransitionType::IdentityCreditWithdrawal
    }

    fn modified_data_ids(&self) -> Vec<Identifier> {
        vec![self.identity_id]
    }

    fn unique_identifiers(&self) -> Vec<String> {
        vec![format!(
            "{}-{:x}",
            BASE64_STANDARD.encode(self.identity_id),
            self.nonce
        )]
    }
}

impl StateTransitionHasUserFeeIncrease for IdentityCreditWithdrawalTransitionV2 {
    fn user_fee_increase(&self) -> UserFeeIncrease {
        self.user_fee_increase
    }

    fn set_user_fee_increase(&mut self, user_fee_increase: UserFeeIncrease) {
        self.user_fee_increase = user_fee_increase;
    }
}

impl StateTransitionSingleSigned for IdentityCreditWithdrawalTransitionV2 {
    fn signature(&self) -> &BinaryData {
        &self.signature
    }

    fn set_signature(&mut self, signature: BinaryData) {
        self.signature = signature;
    }

    fn set_signature_bytes(&mut self, signature: Vec<u8>) {
        self.signature = BinaryData::new(signature);
    }
}

impl StateTransitionOwned for IdentityCreditWithdrawalTransitionV2 {
    fn owner_id(&self) -> Identifier {
        self.identity_id
    }
}

impl StateTransitionIdentitySigned for IdentityCreditWithdrawalTransitionV2 {
    fn signature_public_key_id(&self) -> KeyID {
        self.signature_public_key_id
    }

    fn set_signature_public_key_id(&mut self, key_id: KeyID) {
        self.signature_public_key_id = key_id;
    }

    fn security_level_requirement(&self, _purpose: Purpose) -> Vec<SecurityLevel> {
        vec![SecurityLevel::CRITICAL]
    }

    fn purpose_requirement(&self) -> Vec<Purpose> {
        vec![Purpose::OWNER]
    }
}

impl FeatureVersioned for IdentityCreditWithdrawalTransitionV2 {
    fn feature_version(&self) -> FeatureVersion {
        2
    }
}

impl StateTransitionFieldTypes for IdentityCreditWithdrawalTransitionV2 {
    fn signature_property_paths() -> Vec<&'static str> {
        vec![SIGNATURE, SIGNATURE_PUBLIC_KEY_ID]
    }

    fn identifiers_property_paths() -> Vec<&'static str> {
        vec![IDENTITY_ID]
    }

    fn binary_property_paths() -> Vec<&'static str> {
        vec![SIGNATURE, POLICY_COMMITMENT]
    }
}
