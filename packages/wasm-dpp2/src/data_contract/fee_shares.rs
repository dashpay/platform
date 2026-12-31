//! The two values the state of a contract's fee shares is made of, as JavaScript reads them:
//! one identity's holding and one identity's offer of shares for sale. Both are plain objects
//! in the shape dpp serializes them in.

use crate::error::{WasmDppError, WasmDppResult};
use crate::serialization::conversions::to_object;
use crate::utils::{try_from_options_with, try_to_u32, try_to_u64};
use dpp::data_contract::config::fee_shares::{ContractFeeShareHolding, ContractFeeShareOffer};
use wasm_bindgen::JsValue;
use wasm_bindgen::prelude::wasm_bindgen;

#[wasm_bindgen(typescript_custom_section)]
const CONTRACT_FEE_SHARE_VALUES_TS: &str = r#"
/** What one identity holds of a contract's fee shares. */
export interface ContractFeeShareHolding {
  /** How many of the contract's shares the identity holds. */
  shares: number;
  /**
   * The credits one share had earned when the holding was last settled, up to 128 bits. 0 for a
   * holding that was never settled.
   */
  settledIndex: bigint;
  /** The credits the holding earned up to its last settle and has not claimed. */
  unclaimed: bigint;
}

/**
 * `ContractFeeShareHolding` as JSON: an amount is a number up to `Number.MAX_SAFE_INTEGER` and
 * a decimal string above it. `BigInt(value)` reads both.
 */
export interface ContractFeeShareHoldingJSON {
  shares: number;
  settledIndex: number | string;
  unclaimed: number | string;
}

/** An offer of fee shares for sale. A seller has at most one for a contract. */
export interface ContractFeeShareOffer {
  /** How many of the seller's shares are for sale. */
  shares: number;
  /** The credits a buyer pays for one share. */
  pricePerShare: bigint;
}

/**
 * `ContractFeeShareOffer` as JSON: the price is a number up to `Number.MAX_SAFE_INTEGER` and a
 * decimal string above it. `BigInt(value)` reads both.
 */
export interface ContractFeeShareOfferJSON {
  shares: number;
  pricePerShare: number | string;
}
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "ContractFeeShareHolding")]
    pub type ContractFeeShareHoldingJs;

    #[wasm_bindgen(typescript_type = "ContractFeeShareOffer")]
    pub type ContractFeeShareOfferJs;
}

/// A holding as the plain object `ContractFeeShareHolding` declares.
pub fn fee_share_holding_to_js(
    holding: &ContractFeeShareHolding,
) -> WasmDppResult<ContractFeeShareHoldingJs> {
    to_object(holding).map(Into::into)
}

/// An offer as the plain object `ContractFeeShareOffer` declares.
pub fn fee_share_offer_to_js(
    offer: &ContractFeeShareOffer,
) -> WasmDppResult<ContractFeeShareOfferJs> {
    to_object(offer).map(Into::into)
}

/// The offer a caller wrote as `{ shares, pricePerShare }`. Nothing about it is judged here:
/// dpp's rules are asked when the transition that carries it is validated.
pub fn fee_share_offer_from_js(offer: &JsValue) -> WasmDppResult<ContractFeeShareOffer> {
    if !offer.is_object() {
        return Err(WasmDppError::invalid_argument(
            "'offer' must be an object with 'shares' and 'pricePerShare'",
        ));
    }
    Ok(ContractFeeShareOffer {
        shares: try_from_options_with(offer, "shares", |v| try_to_u32(v, "shares"))?,
        price_per_share: try_from_options_with(offer, "pricePerShare", |v| {
            try_to_u64(v, "pricePerShare")
        })?,
    })
}
