pub mod v0_methods;

use crate::balances::credits::TokenAmount;
use crate::shielded::SerializedAction;
use crate::shielded::SerializedActionSplitContent;
use crate::state_transition::batch_transition::token_base_transition::TokenBaseTransition;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::PlatformSplitContent;
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};
use std::fmt;

/// The Identifier fields in [`TokenShieldTransition`]
pub use super::super::document_base_transition::IDENTIFIER_FIELDS;

#[derive(Debug, Clone, Encode, Decode, PartialEq, DecodeUntrusted)]
// Auto-injects `json_safe_u64` on `amount` and `serde_bytes` on the fixed byte arrays /
// `serde_bytes_var` on `proof` (base64 strings in JSON, raw bytes in Value).
#[cfg_attr(feature = "json-conversion", crate::serialization::json_safe_fields)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(rename_all = "camelCase")
)]
#[derive(PlatformSplitContent)]
pub struct TokenShieldTransitionV0 {
    /// Token base transition (nonce, contract, token position, token id).
    #[cfg_attr(feature = "serde-conversion", serde(flatten))]
    pub base: TokenBaseTransition,
    /// Tokens leaving the owner's identity balance and entering the token's shielded pool.
    /// Must equal the absolute value of the bundle's value balance.
    pub amount: TokenAmount,
    /// Orchard actions (spend-output pairs; spends disabled).
    #[platform_split(into = "Vec<SerializedActionSplitContent>")]
    pub actions: Vec<SerializedAction>,
    /// Sinsemilla root of the token pool's note commitment tree (Orchard anchor).
    pub anchor: [u8; 32],
    /// Halo 2 proof bytes.
    #[platform_split(witness)]
    pub proof: Vec<u8>,
    /// RedPallas binding signature.
    #[cfg_attr(
        all(feature = "serde-conversion", not(feature = "json-conversion")),
        serde(with = "crate::serialization::serde_bytes")
    )]
    #[platform_split(witness)]
    pub binding_signature: [u8; 64],
}

impl Default for TokenShieldTransitionV0 {
    fn default() -> Self {
        Self {
            base: TokenBaseTransition::default(),
            amount: 0,
            actions: vec![],
            anchor: [0u8; 32],
            proof: vec![],
            binding_signature: [0u8; 64],
        }
    }
}

impl fmt::Display for TokenShieldTransitionV0 {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(
            f,
            "Token Shield, base: {}, amount: {}, actions: {}",
            self.base,
            self.amount,
            self.actions.len()
        )
    }
}
