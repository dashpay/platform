pub mod v0_methods;

use crate::balances::credits::TokenAmount;
use crate::fee::Credits;
use crate::state_transition::batch_transition::token_base_transition::TokenBaseTransition;
use bincode::{Decode, DecodeUntrusted, Encode};
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};
use std::fmt;

/// The Identifier fields in [`TokenPlaceBidTransitionV0`]
pub use super::super::document_base_transition::IDENTIFIER_FIELDS;

/// Offers to buy `amount` of a tradeable token at `price` credits per whole token. What the whole
/// amount costs at that price moves from the buyer's balance into escrow, where it stays until
/// the offer is filled or cancelled. The escrow is worked out at the token's decimals as the
/// token has them when the offer is placed, so the buyer bounds it with `max_total_price`.
#[derive(Debug, Clone, Default, Encode, Decode, PartialEq, DecodeUntrusted)]
// Auto-injects `json_safe_u64` on the u64 fields.
#[cfg_attr(feature = "json-conversion", crate::serialization::json_safe_fields)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(rename_all = "camelCase")
)]
pub struct TokenPlaceBidTransitionV0 {
    /// Document Base Transition
    #[cfg_attr(feature = "serde-conversion", serde(flatten))]
    pub base: TokenBaseTransition,
    /// The token amount wanted, in base units.
    pub amount: TokenAmount,
    /// The credits offered per whole token: 10 to the power of the token's decimals base units,
    /// as the token has them when the offer is placed. The offer records them, and its escrow and
    /// every sale into it are priced at them; the token's minimum fill
    /// (`TokenTradeMode::Tradeable`) bounds how little a sale takes.
    pub price: Credits,
    /// The most credits the offer may hold in escrow, which is the most the buyer pays for the
    /// whole amount. The placement is refused (`TokenOrderPriceLimitError`) when the escrow, at
    /// the token's decimals when it executes, is more: a conventions update between signing and
    /// execution can raise what the price costs, never past this.
    pub max_total_price: Credits,
}

impl fmt::Display for TokenPlaceBidTransitionV0 {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(
            f,
            "Token PlaceBid, base: {}, amount: {}, price: {}, max total price: {}",
            self.base, self.amount, self.price, self.max_total_price
        )
    }
}
