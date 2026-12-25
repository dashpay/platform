pub mod v0;
mod v0_methods;
pub mod v1;
pub mod validate_structure;

use crate::balances::credits::TokenAmount;
use bincode::{Decode, DecodeUntrusted, Encode};
use derive_more::{Display, From};
use platform_serialization_derive::PlatformSplitContent;
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};
pub use v0::TokenClaimToPoolTransitionV0;
pub use v1::TokenClaimToPoolTransitionV1;
use v1::TokenClaimToPoolTransitionV1SplitContent;

/// Claims a distribution straight into the token's shielded pool.
///
/// Consensus computes the claimable amount exactly as `TokenClaim` does and requires the
/// outputs-only bundle's value balance to equal it. A perpetual claim names the moment it claims
/// up to (`claim_up_to`, in the distribution's own unit: block height, time in milliseconds or
/// epoch index) so the client can predict the amount it proves; it must be cycle aligned and not
/// after the current interval.
#[derive(Debug, Clone, Encode, Decode, PartialEq, Display, From, DecodeUntrusted)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(tag = "$formatVersion")
)]
#[derive(PlatformSplitContent)]
#[platform_split(embedded)]
pub enum TokenClaimToPoolTransition {
    #[display("V0({})", "_0")]
    #[cfg_attr(feature = "serde-conversion", serde(rename = "0"))]
    #[platform_split(legacy_only)]
    V0(TokenClaimToPoolTransitionV0),
    #[display("V1({})", "_0")]
    #[cfg_attr(feature = "serde-conversion", serde(rename = "1"))]
    V1(TokenClaimToPoolTransitionV1),
}

impl TokenClaimToPoolTransition {
    /// Builds a version 0 claim for `None` or a version 1 claim signing `amount` for `Some(amount)`.
    pub fn new(claim: TokenClaimToPoolTransitionV0, amount: Option<TokenAmount>) -> Self {
        match amount {
            None => Self::V0(claim),
            Some(amount) => Self::V1(TokenClaimToPoolTransitionV1 {
                base: claim.base,
                distribution_type: claim.distribution_type,
                claim_up_to: claim.claim_up_to,
                amount,
                actions: claim.actions,
                anchor: claim.anchor,
                proof: claim.proof,
                binding_signature: claim.binding_signature,
                public_note: claim.public_note,
            }),
        }
    }

    /// The amount signed by the claimant. Version 0 only commits to it in the bundle.
    pub fn amount(&self) -> Option<TokenAmount> {
        match self {
            Self::V0(_) => None,
            Self::V1(claim) => Some(claim.amount),
        }
    }
}

#[cfg(all(feature = "json-conversion", feature = "serde-conversion"))]
impl crate::serialization::JsonConvertible for TokenClaimToPoolTransition {}

#[cfg(all(feature = "value-conversion", feature = "serde-conversion"))]
impl crate::serialization::ValueConvertible for TokenClaimToPoolTransition {}

impl Default for TokenClaimToPoolTransition {
    fn default() -> Self {
        TokenClaimToPoolTransition::V0(TokenClaimToPoolTransitionV0::default())
    }
}

#[cfg(all(
    test,
    feature = "json-conversion",
    feature = "value-conversion",
    feature = "serde-conversion"
))]
pub(crate) mod json_convertible_tests {
    use super::*;
    use crate::data_contract::associated_token::token_distribution_key::TokenDistributionType;
    use crate::shielded::SerializedAction;
    use crate::state_transition::batch_transition::batched_transition::token_base_transition::v0::TokenBaseTransitionV0;
    use crate::state_transition::batch_transition::batched_transition::token_base_transition::TokenBaseTransition;
    use platform_value::Identifier;

    pub(crate) fn fixture() -> TokenClaimToPoolTransition {
        TokenClaimToPoolTransition::V0(TokenClaimToPoolTransitionV0 {
            base: TokenBaseTransition::V0(TokenBaseTransitionV0 {
                identity_contract_nonce: 15,
                token_contract_position: 1,
                data_contract_id: Identifier::new([0xa1; 32]),
                token_id: Identifier::new([0xb2; 32]),
                using_group_info: None,
            }),
            distribution_type: TokenDistributionType::PreProgrammed,
            claim_up_to: Some(1_000),
            actions: vec![SerializedAction {
                nullifier: [0x11; 32],
                rk: [0x22; 32],
                cmx: [0x33; 32],
                encrypted_note: vec![0x44; 216],
                cv_net: [0x55; 32],
                spend_auth_sig: [0x66; 64],
            }],
            anchor: [0x77; 32],
            proof: vec![0x88; 8],
            binding_signature: [0x99; 64],
            public_note: Some("note".to_string()),
        })
    }

    #[test]
    fn json_round_trip_keeps_envelope_and_bundle() {
        use crate::serialization::JsonConvertible;
        let original = fixture();
        let json = original.to_json().expect("to_json");
        assert_eq!(json["$formatVersion"], "0");
        assert_eq!(json["$baseFormatVersion"], "0");
        assert_eq!(json["$tokenContractPosition"], 1);
        assert!(json["actions"].is_array());
        assert!(json["anchor"].is_string(), "byte fields are base64 in JSON");
        let recovered = TokenClaimToPoolTransition::from_json(json).expect("from_json");
        assert_eq!(original, recovered);
    }

    #[test]
    fn should_round_trip_a_claim_to_pool_v1_amount_in_json_and_value() {
        use crate::serialization::{JsonConvertible, ValueConvertible};
        let TokenClaimToPoolTransition::V0(claim) = fixture() else {
            panic!("expected version 0")
        };
        let original = TokenClaimToPoolTransition::new(claim, Some(i64::MAX as u64));
        let json = original.to_json().unwrap();
        assert_eq!(json["$formatVersion"], "1");
        assert_eq!(json["amount"], i64::MAX.to_string());
        assert_eq!(
            TokenClaimToPoolTransition::from_json(json).unwrap(),
            original
        );
        assert_eq!(
            TokenClaimToPoolTransition::from_object(original.to_object().unwrap()).unwrap(),
            original
        );
    }

    #[test]
    fn value_round_trip() {
        use crate::serialization::ValueConvertible;
        let original = fixture();
        let value = original.to_object().expect("to_object");
        let recovered = TokenClaimToPoolTransition::from_object(value).expect("from_object");
        assert_eq!(original, recovered);
    }
}
