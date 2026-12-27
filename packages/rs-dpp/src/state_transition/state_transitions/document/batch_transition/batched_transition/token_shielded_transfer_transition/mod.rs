pub mod v0;
mod v0_methods;
pub mod validate_structure;

use bincode::{Decode, DecodeUntrusted, Encode};
use derive_more::{Display, From};
use platform_serialization_derive::PlatformSplitContent;
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};
pub use v0::TokenShieldedTransferTransitionV0;
use v0::TokenShieldedTransferTransitionV0SplitContent;

/// A transfer inside a token's shielded pool: notes are spent and new notes created, with a
/// value balance of zero, so no token leaves or enters the pool and nothing about the parties
/// or the amount is public.
///
/// The batch owner pays the credits fee for proof verification and note storage; the note
/// owner's spend authorization binds the token and the batch owner through the sighash extra
/// data (`token_shielded_transfer_extra_sighash_data`).
#[derive(Debug, Clone, Encode, Decode, PartialEq, Display, From, DecodeUntrusted)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(tag = "$formatVersion")
)]
#[derive(PlatformSplitContent)]
#[platform_split(embedded)]
pub enum TokenShieldedTransferTransition {
    #[display("V0({})", "_0")]
    #[cfg_attr(feature = "serde-conversion", serde(rename = "0"))]
    V0(TokenShieldedTransferTransitionV0),
}

#[cfg(all(feature = "json-conversion", feature = "serde-conversion"))]
impl crate::serialization::JsonConvertible for TokenShieldedTransferTransition {}

#[cfg(all(feature = "value-conversion", feature = "serde-conversion"))]
impl crate::serialization::ValueConvertible for TokenShieldedTransferTransition {}

impl Default for TokenShieldedTransferTransition {
    fn default() -> Self {
        TokenShieldedTransferTransition::V0(TokenShieldedTransferTransitionV0::default())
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
    use crate::shielded::SerializedAction;
    use crate::state_transition::batch_transition::batched_transition::token_base_transition::v0::TokenBaseTransitionV0;
    use crate::state_transition::batch_transition::batched_transition::token_base_transition::TokenBaseTransition;
    use platform_value::Identifier;

    pub(crate) fn fixture() -> TokenShieldedTransferTransition {
        TokenShieldedTransferTransition::V0(TokenShieldedTransferTransitionV0 {
            base: TokenBaseTransition::V0(TokenBaseTransitionV0 {
                identity_contract_nonce: 17,
                token_contract_position: 1,
                data_contract_id: Identifier::new([0xa1; 32]),
                token_id: Identifier::new([0xb2; 32]),
                using_group_info: None,
            }),
            actions: vec![
                SerializedAction {
                    nullifier: [0x11; 32],
                    rk: [0x22; 32],
                    cmx: [0x33; 32],
                    encrypted_note: vec![0x44; 216],
                    cv_net: [0x55; 32],
                    spend_auth_sig: [0x66; 64],
                },
                SerializedAction {
                    nullifier: [0x12; 32],
                    rk: [0x23; 32],
                    cmx: [0x34; 32],
                    encrypted_note: vec![0x45; 216],
                    cv_net: [0x56; 32],
                    spend_auth_sig: [0x67; 64],
                },
            ],
            anchor: [0x77; 32],
            proof: vec![0x88; 8],
            binding_signature: [0x99; 64],
        })
    }

    #[test]
    fn json_round_trip_keeps_envelope_and_bundle() {
        use crate::serialization::JsonConvertible;
        let original = fixture();
        let json = original.to_json().expect("to_json");
        assert_eq!(json["$formatVersion"], "0");
        assert_eq!(json["$baseFormatVersion"], "0");
        assert_eq!(json["actions"].as_array().map(|a| a.len()), Some(2));
        assert!(
            json.get("amount").is_none(),
            "a shielded transfer has no public amount"
        );
        let recovered = TokenShieldedTransferTransition::from_json(json).expect("from_json");
        assert_eq!(original, recovered);
    }

    #[test]
    fn value_round_trip() {
        use crate::serialization::ValueConvertible;
        let original = fixture();
        let value = original.to_object().expect("to_object");
        let recovered = TokenShieldedTransferTransition::from_object(value).expect("from_object");
        assert_eq!(original, recovered);
    }
}
