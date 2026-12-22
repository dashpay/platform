mod identity_signed;
mod state_transition_like;
mod types;
pub(super) mod v0_methods;
mod version;

#[cfg(feature = "json-conversion")]
use crate::serialization::json_safe_fields;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::PlatformSignable;
use platform_value::BinaryData;
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};

use crate::identity::KeyID;
use crate::prelude::{Identifier, IdentityNonce, UserFeeIncrease};
use crate::smart_contract::action::SmartContractAction;
use crate::ProtocolError;

/// One action of an identity on the code of a data contract.
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Encode, Decode, PlatformSignable, Debug, Clone, PartialEq, DecodeUntrusted)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(rename_all = "camelCase")
)]
pub struct SmartContractTransitionV0 {
    /// The identity that signs, and pays.
    pub owner_id: Identifier,

    /// The contract acted on.
    pub data_contract_id: Identifier,

    /// The signer's nonce for this contract, to prevent replay attacks.
    pub identity_contract_nonce: IdentityNonce,

    /// What is asked for.
    pub action: SmartContractAction,

    /// The fee multiplier
    pub user_fee_increase: UserFeeIncrease,

    /// The ID of the public key used to sign the State Transition
    #[platform_signable(exclude_from_sig_hash)]
    pub signature_public_key_id: KeyID,
    /// Cryptographic signature of the State Transition
    #[platform_signable(exclude_from_sig_hash)]
    pub signature: BinaryData,
}
