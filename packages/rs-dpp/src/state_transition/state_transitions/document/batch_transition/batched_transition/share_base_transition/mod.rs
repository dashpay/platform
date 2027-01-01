//! What every fee share transition carries: the contract whose fee shares it acts on and the
//! signer's nonce for that contract.

pub mod share_base_transition_accessors;
pub mod v0;
mod v0_methods;

#[cfg(all(feature = "json-conversion", feature = "serde-conversion"))]
use crate::serialization::JsonConvertible;
#[cfg(all(feature = "value-conversion", feature = "serde-conversion"))]
use crate::serialization::ValueConvertible;
use crate::state_transition::batch_transition::share_base_transition::v0::ShareBaseTransitionV0;
use bincode::{Decode, DecodeUntrusted, Encode};
use derive_more::{Display, From};
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};

// Tagged with `$baseFormatVersion`, as the token base is: the base is flattened into each fee
// share transition, whose own tag is `$formatVersion`, so the two need different keys at the
// same level.
#[derive(Debug, Clone, Encode, Decode, PartialEq, Display, From, DecodeUntrusted)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(tag = "$baseFormatVersion")
)]
pub enum ShareBaseTransition {
    #[display("V0({})", "_0")]
    #[cfg_attr(feature = "serde-conversion", serde(rename = "0"))]
    V0(ShareBaseTransitionV0),
}

#[cfg(all(feature = "json-conversion", feature = "serde-conversion"))]
impl JsonConvertible for ShareBaseTransition {}

#[cfg(all(feature = "value-conversion", feature = "serde-conversion"))]
impl ValueConvertible for ShareBaseTransition {}

impl Default for ShareBaseTransition {
    fn default() -> Self {
        ShareBaseTransition::V0(ShareBaseTransitionV0::default())
    }
}

#[cfg(all(
    test,
    feature = "json-conversion",
    feature = "value-conversion",
    feature = "serde-conversion"
))]
mod json_convertible_tests {
    use super::*;
    use platform_value::{platform_value, Identifier};
    use serde_json::json;

    fn fixture() -> ShareBaseTransition {
        ShareBaseTransition::V0(ShareBaseTransitionV0 {
            identity_contract_nonce: 13,
            data_contract_id: Identifier::new([0xa1; 32]),
        })
    }

    #[test]
    fn should_round_trip_a_share_base_through_json_with_its_full_wire_shape() {
        let original = fixture();
        let json = original.to_json().expect("to_json");
        assert_eq!(
            json,
            json!({
                "$baseFormatVersion": "0",
                "$identity-contract-nonce": 13,
                "$dataContractId": Identifier::new([0xa1; 32]),
            })
        );
        assert_eq!(
            ShareBaseTransition::from_json(json).expect("from_json"),
            original
        );
    }

    #[test]
    fn should_round_trip_a_share_base_through_a_value_with_its_full_wire_shape() {
        let original = fixture();
        let value = original.to_object().expect("to_object");
        assert_eq!(
            value,
            platform_value!({
                "$baseFormatVersion": "0",
                "$identity-contract-nonce": 13u64,
                "$dataContractId": Identifier::new([0xa1; 32]),
            })
        );
        assert_eq!(
            ShareBaseTransition::from_object(value).expect("from_object"),
            original
        );
    }
}
