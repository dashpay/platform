mod state_transition_like;
mod state_transition_validation;
mod types;
pub(super) mod v0_methods;
mod version;

use crate::balances::credits::TokenAmount;
use crate::data_contract::associated_token::token_perpetual_distribution::distribution_function::MAX_DISTRIBUTION_PARAM;
use crate::data_contract::TokenContractPosition;
use crate::fee::Credits;
use crate::prelude::Identifier;
use crate::shielded::{SerializedAction, SerializedActionSplitContent};
use crate::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize, PlatformSignable,
    PlatformSplitContent,
};
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};

/// Identity-less unshield, version 0.
///
/// Tokens leaving a token's shielded pool into an identity's token balance, with the fee paid out of the credit shielded pool: an Orchard spend bundle in the token pool (value balance `amount`) and one in the credit pool (value balance the fee). No identity signs; the recipient and amount are bound into the token bundle's sighash.
///
/// The token bundle binds the token id, the transition's transparent fields and, from protocol
/// version 15, the fee bundle's commitment into its sighash; the fee bundle binds the token id
/// and a digest of the token bundle's actions. From protocol version 15 neither bundle can be
/// paired with a bundle of different effects.
#[cfg_attr(feature = "json-conversion", crate::serialization::json_safe_fields)]
#[derive(
    Debug,
    Clone,
    Encode,
    Decode,
    PlatformSerialize,
    PlatformDeserializeTrusted,
    PlatformDeserializeUntrusted,
    PlatformSignable,
    PlatformSplitContent,
    PartialEq,
    DecodeUntrusted,
)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(rename_all = "camelCase")
)]
#[platform_serialize(unversioned)]
pub struct TokenUnshieldWithShieldedFeeTransitionV0 {
    /// The contract defining the token.
    pub data_contract_id: Identifier,
    /// The token's position in the contract.
    pub token_contract_position: TokenContractPosition,
    /// The token id, `calculate_token_id(data_contract_id, token_contract_position)`.
    pub token_id: Identifier,
    /// The identity whose token balance receives `amount`.
    pub recipient_id: Identifier,
    /// Tokens leaving the pool into `recipient_id`'s balance: the token bundle's value balance.
    pub amount: TokenAmount,
    /// Orchard actions of the bundle in the token's shielded pool.
    #[platform_split(into = "Vec<SerializedActionSplitContent>")]
    pub token_actions: Vec<SerializedAction>,
    /// Sinsemilla root of the token pool's note commitment tree the token bundle was built against.
    pub token_anchor: [u8; 32],
    /// Halo 2 proof of the token bundle.
    #[platform_split(witness)]
    pub token_proof: Vec<u8>,
    /// RedPallas binding signature of the token bundle.
    #[cfg_attr(
        all(feature = "serde-conversion", not(feature = "json-conversion")),
        serde(with = "crate::serialization::serde_bytes")
    )]
    #[platform_split(witness)]
    pub token_binding_signature: [u8; 64],
    /// Orchard actions of the spend bundle in the credit shielded pool that pays the fee.
    #[platform_split(into = "Vec<SerializedActionSplitContent>")]
    pub fee_actions: Vec<SerializedAction>,
    /// Sinsemilla root of the credit pool's note commitment tree the fee bundle was built against.
    pub fee_anchor: [u8; 32],
    /// Halo 2 proof of the fee bundle.
    #[platform_split(witness)]
    pub fee_proof: Vec<u8>,
    /// RedPallas binding signature of the fee bundle.
    #[cfg_attr(
        all(feature = "serde-conversion", not(feature = "json-conversion")),
        serde(with = "crate::serialization::serde_bytes")
    )]
    #[platform_split(witness)]
    pub fee_binding_signature: [u8; 64],
    /// Credits leaving the credit pool: the fee bundle's value balance.
    pub credit_amount: Credits,
}

impl TokenUnshieldWithShieldedFeeTransitionV0 {
    /// Whether `amount` is an amount this transition's structure validation accepts: from 1 to
    /// [`MAX_DISTRIBUTION_PARAM`], the most one transition moves out of a token pool. A wallet
    /// asks it before reserving notes for an unshield, and the builder before proving one.
    pub fn is_valid_amount(amount: TokenAmount) -> bool {
        amount != 0 && amount <= MAX_DISTRIBUTION_PARAM
    }
}
