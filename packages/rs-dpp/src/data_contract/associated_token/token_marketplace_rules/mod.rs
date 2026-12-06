#[cfg(feature = "json-conversion")]
use crate::serialization::JsonConvertible;
#[cfg(feature = "value-conversion")]
use crate::serialization::ValueConvertible;
use bincode::{Decode, DecodeUntrusted, Encode};
use derive_more::From;
use serde::{Deserialize, Serialize};

pub mod accessors;
pub mod v0;

#[cfg_attr(feature = "json-conversion", derive(JsonConvertible))]
#[cfg_attr(feature = "value-conversion", derive(ValueConvertible))]
#[derive(
    Serialize, Deserialize, Encode, Decode, Debug, Clone, PartialEq, Eq, From, DecodeUntrusted,
)]
#[serde(tag = "$formatVersion")]
pub enum TokenMarketplaceRules {
    #[serde(rename = "0")]
    V0(TokenMarketplaceRulesV0),
}

use crate::data_contract::associated_token::token_marketplace_rules::v0::TokenMarketplaceRulesV0;
use std::fmt;

impl fmt::Display for TokenMarketplaceRules {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TokenMarketplaceRules::V0(v0) => {
                write!(f, "{}", v0) //just pass through
            }
        }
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
    use crate::data_contract::associated_token::token_marketplace_rules::v0::{
        TokenMarketplaceRulesV0, TokenTradeMode,
    };
    use crate::data_contract::change_control_rules::authorized_action_takers::AuthorizedActionTakers;
    use crate::data_contract::change_control_rules::v0::ChangeControlRulesV0;
    use crate::data_contract::change_control_rules::ChangeControlRules;
    use platform_value::platform_value;
    use serde_json::json;

    /// Non-default values per inner field (non-NoOne action takers + flipped
    /// bool flags) so the wire-shape assertion catches silent zero-out / flip.
    fn fixture() -> TokenMarketplaceRules {
        TokenMarketplaceRules::V0(TokenMarketplaceRulesV0 {
            trade_mode: TokenTradeMode::NotTradeable,
            trade_mode_change_rules: ChangeControlRules::V0(ChangeControlRulesV0 {
                authorized_to_make_change: AuthorizedActionTakers::ContractOwner,
                admin_action_takers: AuthorizedActionTakers::MainGroup,
                changing_authorized_action_takers_to_no_one_allowed: true,
                changing_admin_action_takers_to_no_one_allowed: false,
                self_changing_admin_action_takers_allowed: true,
            }),
        })
    }

    #[test]
    fn json_round_trip_with_full_wire_shape() {
        use crate::serialization::JsonConvertible;
        let original = fixture();
        let json = original.to_json().expect("to_json");
        // `TokenTradeMode` is an externally-tagged enum of unit variants
        // (`NotTradeable`, `Tradeable`) that serialize as bare strings.
        // `ChangeControlRules` is a versioned enum with `tag = "$formatVersion"`,
        // and `AuthorizedActionTakers` unit variants serialize as bare strings.
        // No sized integers in this fixture — only Text + Bool.
        assert_eq!(
            json,
            json!({
                "$formatVersion": "0",
                "tradeMode": "NotTradeable",
                "tradeModeChangeRules": {
                    "$formatVersion": "0",
                    "authorizedToMakeChange": {"$type": "contractOwner"},
                    "adminActionTakers": {"$type": "mainGroup"},
                    "changingAuthorizedActionTakersToNoOneAllowed": true,
                    "changingAdminActionTakersToNoOneAllowed": false,
                    "selfChangingAdminActionTakersAllowed": true,
                },
            })
        );
        let recovered = TokenMarketplaceRules::from_json(json).expect("from_json");
        assert_eq!(original, recovered);
    }

    #[test]
    fn value_round_trip_with_full_wire_shape() {
        use crate::serialization::ValueConvertible;
        let original = fixture();
        let value = original.to_object().expect("to_object");
        // No sized integers here — Text + Bool only. Both wire formats agree.
        assert_eq!(
            value,
            platform_value!({
                "$formatVersion": "0",
                "tradeMode": "NotTradeable",
                "tradeModeChangeRules": {
                    "$formatVersion": "0",
                    "authorizedToMakeChange": {"$type": "contractOwner"},
                    "adminActionTakers": {"$type": "mainGroup"},
                    "changingAuthorizedActionTakersToNoOneAllowed": true,
                    "changingAdminActionTakersToNoOneAllowed": false,
                    "selfChangingAdminActionTakersAllowed": true,
                },
            })
        );
        let recovered = TokenMarketplaceRules::from_object(value).expect("from_object");
        assert_eq!(original, recovered);
    }

    #[test]
    fn should_serialize_tradeable_with_its_minimum_fill_on_both_wire_formats() {
        use crate::serialization::{JsonConvertible, ValueConvertible};
        for min_fill in [1000, u64::MAX] {
            let mut original = fixture();
            let TokenMarketplaceRules::V0(v0) = &mut original;
            v0.trade_mode = TokenTradeMode::Tradeable { min_fill };

            let json = original.to_json().expect("to_json");
            // Past JavaScript's safe integers, JSON carries it as a string
            let written = if min_fill > 9_007_199_254_740_991 {
                json!(min_fill.to_string())
            } else {
                json!(min_fill)
            };
            assert_eq!(
                json["tradeMode"],
                json!({ "Tradeable": { "minFill": written } })
            );
            assert_eq!(
                TokenMarketplaceRules::from_json(json).expect("from_json"),
                original
            );

            let value = original.to_object().expect("to_object");
            assert_eq!(
                TokenMarketplaceRules::from_object(value).expect("from_object"),
                original
            );
        }
    }

    /// `TokenTradeMode` is bincode-encoded positionally inside every stored token configuration
    /// and every `MarketplaceTradeMode` configuration update, so its variants keep their tags: a
    /// new mode goes after `Tradeable`.
    #[test]
    fn should_keep_the_bincode_tags_of_the_trade_modes() {
        let tag_of = |mode: TokenTradeMode| {
            bincode::encode_to_vec(mode, bincode::config::standard())
                .expect("expected to encode the trade mode")
        };
        assert_eq!(tag_of(TokenTradeMode::NotTradeable), vec![0]);
        // The fieldless form keeps the tag protocol versions 15 and 16 (5.1 and 5.2) decode
        // `Tradeable` at.
        assert_eq!(tag_of(TokenTradeMode::TradeableWithoutMinFill), vec![1]);
        assert_eq!(
            tag_of(TokenTradeMode::Tradeable { min_fill: 5 }),
            vec![2, 5]
        );
    }

    /// The bytes 5.1 writes for its fieldless `Tradeable` decode as the fieldless form, and the
    /// bytes of `Tradeable { min_fill: 1 }` start with a tag 5.1 has no variant for, so a 5.1
    /// decoder fails on them rather than reading the minimum fill as the next field.
    #[test]
    fn should_decode_the_fieldless_tradeable_of_protocol_version_15_at_its_tag() {
        let (decoded, _): (TokenTradeMode, usize) =
            bincode::decode_from_slice(&[1], bincode::config::standard())
                .expect("expected the fieldless tradeable mode to decode");
        assert_eq!(decoded, TokenTradeMode::TradeableWithoutMinFill);
        let bytes = bincode::encode_to_vec(
            TokenTradeMode::Tradeable { min_fill: 1 },
            bincode::config::standard(),
        )
        .expect("expected to encode the trade mode");
        assert_eq!(bytes, vec![2, 1]);
    }
}
