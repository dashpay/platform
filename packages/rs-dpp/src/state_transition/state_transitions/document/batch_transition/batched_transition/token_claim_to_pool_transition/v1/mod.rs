mod v0_methods;

use crate::balances::credits::TokenAmount;
use crate::consensus::basic::token::InvalidTokenAmountError;
use crate::data_contract::associated_token::token_distribution_key::TokenDistributionType;
use crate::shielded::SerializedAction;
use crate::shielded::SerializedActionSplitContent;
use crate::state_transition::batch_transition::token_base_transition::TokenBaseTransition;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::PlatformSplitContent;
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};
use std::fmt;

/// The identifier fields in a claim to the pool.
pub use super::super::document_base_transition::IDENTIFIER_FIELDS;

#[derive(Debug, Clone, Encode, Decode, PartialEq, DecodeUntrusted)]
// Auto-injects `json_safe_u64` on the u64 fields and `serde_bytes` on the fixed byte arrays /
// `serde_bytes_var` on `proof` (base64 strings in JSON, raw bytes in Value).
#[cfg_attr(feature = "json-conversion", crate::serialization::json_safe_fields)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(rename_all = "camelCase")
)]
#[derive(PlatformSplitContent)]
pub struct TokenClaimToPoolTransitionV1 {
    /// Token base transition (nonce, contract, token position, token id).
    #[cfg_attr(feature = "serde-conversion", serde(flatten))]
    pub base: TokenBaseTransition,
    /// Which distribution is claimed.
    pub distribution_type: TokenDistributionType,
    /// For a perpetual distribution, the cycle-aligned moment to claim up to. Ignored for pre-programmed distributions.
    pub claim_up_to: Option<u64>,
    /// The amount the claimant proved, checked against the distribution at execution.
    pub amount: TokenAmount,
    /// Orchard actions (spend-output pairs).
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
    /// Optional public note. Only a group action proposer may set one.
    pub public_note: Option<String>,
}

impl Default for TokenClaimToPoolTransitionV1 {
    fn default() -> Self {
        Self {
            base: TokenBaseTransition::default(),
            distribution_type: TokenDistributionType::default(),
            claim_up_to: None,
            amount: 0,
            actions: vec![],
            anchor: [0u8; 32],
            proof: vec![],
            binding_signature: [0u8; 64],
            public_note: None,
        }
    }
}

impl fmt::Display for TokenClaimToPoolTransitionV1 {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(
            f,
            "Token Claim To Pool, base: {}, distribution: {:?}, amount: {}, actions: {}",
            self.base,
            self.distribution_type,
            self.amount,
            self.actions.len()
        )
    }
}

/// An outputs-only claim creates notes with a strictly negative signed value balance.
pub fn claim_value_balance(amount: TokenAmount) -> Result<i64, InvalidTokenAmountError> {
    match i64::try_from(amount) {
        Ok(value) if value > 0 => Ok(-value),
        _ => Err(InvalidTokenAmountError::new(i64::MAX as u64, amount)),
    }
}
