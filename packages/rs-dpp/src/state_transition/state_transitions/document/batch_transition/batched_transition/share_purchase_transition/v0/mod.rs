pub mod v0_methods;

use crate::fee::Credits;
use crate::state_transition::batch_transition::share_base_transition::ShareBaseTransition;
use bincode::{Decode, DecodeUntrusted, Encode};
use derive_more::Display;
use platform_value::Identifier;
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Encode, Decode, PartialEq, Display, DecodeUntrusted)]
#[cfg_attr(feature = "json-conversion", crate::serialization::json_safe_fields)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(rename_all = "camelCase")
)]
#[display(
    "Base: {}, Seller: {}, Shares: {}, Total agreed price: {}",
    "base",
    "seller_id",
    "shares",
    "total_agreed_price"
)]
pub struct SharePurchaseTransitionV0 {
    /// The contract and the signer's nonce for it.
    #[cfg_attr(feature = "serde-conversion", serde(flatten))]
    pub base: ShareBaseTransition,
    /// The identity whose offer the signer buys from.
    pub seller_id: Identifier,
    /// How many of the offered shares the signer buys. Any part of an offer may be bought.
    pub shares: u32,
    /// The most credits the signer agrees to pay for them. The seller's price is charged when
    /// it is lower, and a higher one is refused.
    pub total_agreed_price: Credits,
}
