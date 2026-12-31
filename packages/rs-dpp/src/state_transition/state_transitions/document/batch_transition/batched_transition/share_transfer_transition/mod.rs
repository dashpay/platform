//! The transfer of fee shares of a contract from the signer to another identity.

pub mod v0;
pub mod v0_methods;
pub mod validate_structure;

#[cfg(all(feature = "json-conversion", feature = "serde-conversion"))]
use crate::serialization::JsonConvertible;
#[cfg(all(feature = "value-conversion", feature = "serde-conversion"))]
use crate::serialization::ValueConvertible;
use bincode::{Decode, DecodeUntrusted, Encode};
use derive_more::{Display, From};
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};
pub use v0::*;

#[derive(Debug, Clone, Encode, Decode, PartialEq, Display, From, DecodeUntrusted)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(tag = "$formatVersion")
)]
pub enum ShareTransferTransition {
    #[display("V0({})", "_0")]
    #[cfg_attr(feature = "serde-conversion", serde(rename = "0"))]
    V0(ShareTransferTransitionV0),
}

#[cfg(all(feature = "json-conversion", feature = "serde-conversion"))]
impl JsonConvertible for ShareTransferTransition {}

#[cfg(all(feature = "value-conversion", feature = "serde-conversion"))]
impl ValueConvertible for ShareTransferTransition {}

#[cfg(all(
    test,
    feature = "json-conversion",
    feature = "value-conversion",
    feature = "serde-conversion"
))]
pub(crate) mod json_convertible_tests {
    use super::*;
    use crate::state_transition::batch_transition::share_base_transition::v0::ShareBaseTransitionV0;
    use crate::state_transition::batch_transition::share_base_transition::ShareBaseTransition;
    use platform_value::{platform_value, Identifier};
    use serde_json::json;

    /// No field holds its default, so a field dropped or zeroed on the way shows.
    pub(crate) fn fixture() -> ShareTransferTransition {
        ShareTransferTransition::V0(ShareTransferTransitionV0 {
            base: ShareBaseTransition::V0(ShareBaseTransitionV0 {
                identity_contract_nonce: 14,
                data_contract_id: Identifier::new([0xa1; 32]),
            }),
            recipient_id: Identifier::new([0xc3; 32]),
            shares: 250_000,
        })
    }

    #[test]
    fn should_round_trip_a_share_transfer_through_json_with_its_full_wire_shape() {
        let original = fixture();
        let json = original.to_json().expect("to_json");
        assert_eq!(
            json,
            json!({
                "$formatVersion": "0",
                "$baseFormatVersion": "0",
                "$identity-contract-nonce": 14,
                "$dataContractId": Identifier::new([0xa1; 32]),
                "recipientId": Identifier::new([0xc3; 32]),
                "shares": 250_000,
            })
        );
        assert_eq!(
            ShareTransferTransition::from_json(json).expect("from_json"),
            original
        );
    }

    #[test]
    fn should_round_trip_a_share_transfer_through_a_value_with_its_full_wire_shape() {
        let original = fixture();
        let value = original.to_object().expect("to_object");
        assert_eq!(
            value,
            platform_value!({
                "$formatVersion": "0",
                "$baseFormatVersion": "0",
                "$identity-contract-nonce": 14u64,
                "$dataContractId": Identifier::new([0xa1; 32]),
                "recipientId": Identifier::new([0xc3; 32]),
                "shares": 250_000u32,
            })
        );
        assert_eq!(
            ShareTransferTransition::from_object(value).expect("from_object"),
            original
        );
    }
}
