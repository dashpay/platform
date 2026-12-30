//! The offer of fee shares of a contract for sale at a price the signer sets, or its
//! withdrawal.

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
pub enum ShareSetPriceTransition {
    #[display("V0({})", "_0")]
    #[cfg_attr(feature = "serde-conversion", serde(rename = "0"))]
    V0(ShareSetPriceTransitionV0),
}

#[cfg(all(feature = "json-conversion", feature = "serde-conversion"))]
impl JsonConvertible for ShareSetPriceTransition {}

#[cfg(all(feature = "value-conversion", feature = "serde-conversion"))]
impl ValueConvertible for ShareSetPriceTransition {}

#[cfg(all(
    test,
    feature = "json-conversion",
    feature = "value-conversion",
    feature = "serde-conversion"
))]
pub(crate) mod json_convertible_tests {
    use super::*;
    use crate::data_contract::config::fee_shares::ContractFeeShareOffer;
    use crate::state_transition::batch_transition::share_base_transition::v0::ShareBaseTransitionV0;
    use crate::state_transition::batch_transition::share_base_transition::ShareBaseTransition;
    use platform_value::{platform_value, Identifier, Value};
    use serde_json::json;

    /// No field holds its default, so a field dropped or zeroed on the way shows. The price is
    /// above what JavaScript holds exactly, so it travels as a string in JSON.
    pub(crate) fn fixture() -> ShareSetPriceTransition {
        ShareSetPriceTransition::V0(ShareSetPriceTransitionV0 {
            base: ShareBaseTransition::V0(ShareBaseTransitionV0 {
                identity_contract_nonce: 15,
                data_contract_id: Identifier::new([0xa1; 32]),
            }),
            offer: Some(ContractFeeShareOffer {
                shares: 250_000,
                price_per_share: 9_007_199_254_740_993,
            }),
        })
    }

    /// The withdrawal of an offer.
    pub(crate) fn withdrawal() -> ShareSetPriceTransition {
        ShareSetPriceTransition::V0(ShareSetPriceTransitionV0 {
            base: ShareBaseTransition::V0(ShareBaseTransitionV0 {
                identity_contract_nonce: 15,
                data_contract_id: Identifier::new([0xa1; 32]),
            }),
            offer: None,
        })
    }

    #[test]
    fn should_round_trip_a_share_set_price_through_json_with_its_full_wire_shape() {
        let original = fixture();
        let json = original.to_json().expect("to_json");
        assert_eq!(
            json,
            json!({
                "$formatVersion": "0",
                "$baseFormatVersion": "0",
                "$identity-contract-nonce": 15,
                "$dataContractId": Identifier::new([0xa1; 32]),
                "offer": {
                    "shares": 250_000,
                    "pricePerShare": "9007199254740993",
                },
            })
        );
        assert_eq!(
            ShareSetPriceTransition::from_json(json).expect("from_json"),
            original
        );
    }

    #[test]
    fn should_round_trip_the_withdrawal_of_an_offer_through_json_and_a_value() {
        let original = withdrawal();
        let json = original.to_json().expect("to_json");
        assert_eq!(
            json,
            json!({
                "$formatVersion": "0",
                "$baseFormatVersion": "0",
                "$identity-contract-nonce": 15,
                "$dataContractId": Identifier::new([0xa1; 32]),
                "offer": null,
            })
        );
        assert_eq!(
            ShareSetPriceTransition::from_json(json).expect("from_json"),
            original
        );
        let value = original.to_object().expect("to_object");
        assert_eq!(
            value,
            platform_value!({
                "$formatVersion": "0",
                "$baseFormatVersion": "0",
                "$identity-contract-nonce": 15u64,
                "$dataContractId": Identifier::new([0xa1; 32]),
                "offer": Value::Null,
            })
        );
        assert_eq!(
            ShareSetPriceTransition::from_object(value).expect("from_object"),
            original
        );
    }

    #[test]
    fn should_round_trip_a_share_set_price_through_a_value_with_its_full_wire_shape() {
        let original = fixture();
        let value = original.to_object().expect("to_object");
        assert_eq!(
            value,
            platform_value!({
                "$formatVersion": "0",
                "$baseFormatVersion": "0",
                "$identity-contract-nonce": 15u64,
                "$dataContractId": Identifier::new([0xa1; 32]),
                "offer": {
                    "shares": 250_000u32,
                    "pricePerShare": 9_007_199_254_740_993u64,
                },
            })
        );
        assert_eq!(
            ShareSetPriceTransition::from_object(value).expect("from_object"),
            original
        );
    }
}
