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

/// Token purchase paid from the credit pool, version 0.
///
/// Tokens bought at the token's direct purchase price and minted straight into the token's shielded pool, paid out of the credit shielded pool: an outputs-only Orchard bundle in the token pool (value balance minus `token_count`) and a spend bundle in the credit pool whose value balance is the price plus the fee. The price goes to the contract owner; no identity signs.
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
pub struct TokenPurchaseFromShieldedPoolTransitionV0 {
    /// The contract defining the token.
    pub data_contract_id: Identifier,
    /// The token's position in the contract.
    pub token_contract_position: TokenContractPosition,
    /// The token id, `calculate_token_id(data_contract_id, token_contract_position)`.
    pub token_id: Identifier,
    /// Tokens bought and minted into the pool; the token bundle's value balance is its negation.
    pub token_count: TokenAmount,
    /// The credits the buyer agrees to pay for `token_count`, paid out of the credit bundle to the contract owner; `credit_amount` minus this is the fee.
    pub total_agreed_price: Credits,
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

impl TokenPurchaseFromShieldedPoolTransitionV0 {
    /// Whether `token_count` is a count this transition's structure validation accepts: from 1
    /// to [`MAX_DISTRIBUTION_PARAM`]. A wallet asks it before reserving notes for a purchase.
    pub fn is_valid_token_count(token_count: TokenAmount) -> bool {
        token_count != 0 && token_count <= MAX_DISTRIBUTION_PARAM
    }
}
