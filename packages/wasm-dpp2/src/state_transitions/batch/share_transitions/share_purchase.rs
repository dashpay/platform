//! The purchase of fee shares of a contract from an identity that offers them for sale.

use crate::error::WasmDppResult;
use crate::identifier::{IdentifierLikeJs, IdentifierWasm};
use crate::impl_try_from_js_value;
use crate::impl_wasm_conversions_inner;
use crate::impl_wasm_type_info;
use crate::state_transitions::batch::share_base_transition::ShareBaseTransitionWasm;
use crate::utils::{try_from_options, try_from_options_with, try_to_u32, try_to_u64};
use dpp::fee::Credits;
use dpp::state_transition::batch_transition::SharePurchaseTransition;
use dpp::state_transition::batch_transition::share_base_transition::share_base_transition_accessors::ShareBaseTransitionAccessors;
use dpp::state_transition::batch_transition::share_purchase_transition::SharePurchaseTransitionV0;
use dpp::state_transition::batch_transition::share_purchase_transition::v0::v0_methods::SharePurchaseTransitionV0Methods;
use wasm_bindgen::prelude::wasm_bindgen;

#[wasm_bindgen(typescript_custom_section)]
const SHARE_PURCHASE_TRANSITION_TS: &str = r#"
export interface SharePurchaseTransitionOptions {
    base: ShareBaseTransition;
    /** The identity whose offer the signer buys from. */
    sellerId: IdentifierLike;
    /** How many of the offered shares the signer buys. Any part of an offer may be bought. */
    shares: number;
    /**
     * The most credits the signer agrees to pay for the shares, in all. The seller's price is
     * charged when it comes to less, and the purchase is refused when it comes to more.
     */
    totalAgreedPrice: bigint;
}

/** SharePurchaseTransition serialized as a plain object. */
export interface SharePurchaseTransitionObject {
    $formatVersion: string;
    $baseFormatVersion: string;
    "$identity-contract-nonce": bigint;
    $dataContractId: Uint8Array;
    sellerId: Uint8Array;
    shares: number;
    totalAgreedPrice: bigint;
}

/** SharePurchaseTransition serialized as JSON. */
export interface SharePurchaseTransitionJSON {
    $formatVersion: string;
    $baseFormatVersion: string;
    "$identity-contract-nonce": number | string;
    $dataContractId: string;
    sellerId: string;
    shares: number;
    /** A number up to `Number.MAX_SAFE_INTEGER`, a decimal string above it. */
    totalAgreedPrice: number | string;
}
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "SharePurchaseTransitionOptions")]
    pub type SharePurchaseTransitionOptionsJs;

    #[wasm_bindgen(typescript_type = "SharePurchaseTransitionObject")]
    pub type SharePurchaseTransitionObjectJs;

    #[wasm_bindgen(typescript_type = "SharePurchaseTransitionJSON")]
    pub type SharePurchaseTransitionJSONJs;
}

/// The purchase of fee shares of a contract from the offer of another identity (protocol
/// version 16), for no more than a total the buyer names.
#[derive(Debug, Clone, PartialEq)]
#[wasm_bindgen(js_name = "SharePurchaseTransition")]
pub struct SharePurchaseTransitionWasm(SharePurchaseTransition);

impl From<SharePurchaseTransition> for SharePurchaseTransitionWasm {
    fn from(transition: SharePurchaseTransition) -> Self {
        Self(transition)
    }
}

impl From<SharePurchaseTransitionWasm> for SharePurchaseTransition {
    fn from(transition: SharePurchaseTransitionWasm) -> Self {
        transition.0
    }
}

#[wasm_bindgen(js_class = SharePurchaseTransition)]
impl SharePurchaseTransitionWasm {
    #[wasm_bindgen(constructor)]
    pub fn constructor(
        options: SharePurchaseTransitionOptionsJs,
    ) -> WasmDppResult<SharePurchaseTransitionWasm> {
        let base: ShareBaseTransitionWasm = try_from_options(&options, "base")?;
        let seller_id: IdentifierWasm = try_from_options(&options, "sellerId")?;
        let shares = try_from_options_with(&options, "shares", |v| try_to_u32(v, "shares"))?;
        let total_agreed_price: Credits =
            try_from_options_with(&options, "totalAgreedPrice", |v| {
                try_to_u64(v, "totalAgreedPrice")
            })?;

        Ok(SharePurchaseTransitionWasm(SharePurchaseTransition::V0(
            SharePurchaseTransitionV0 {
                base: base.into(),
                seller_id: seller_id.into(),
                shares,
                total_agreed_price,
            },
        )))
    }

    #[wasm_bindgen(getter = "base")]
    pub fn base(&self) -> ShareBaseTransitionWasm {
        self.0.base().clone().into()
    }

    #[wasm_bindgen(getter = "sellerId")]
    pub fn seller_id(&self) -> IdentifierWasm {
        self.0.seller_id().into()
    }

    #[wasm_bindgen(getter = "shares")]
    pub fn shares(&self) -> u32 {
        self.0.shares()
    }

    #[wasm_bindgen(getter = "totalAgreedPrice")]
    pub fn total_agreed_price(&self) -> Credits {
        self.0.total_agreed_price()
    }

    /// Sets the base to a copy of `base`, which stays usable: one base may be given to
    /// several transitions.
    #[wasm_bindgen(setter = "base")]
    pub fn set_base(&mut self, base: &ShareBaseTransitionWasm) {
        self.0.set_base(base.clone().into())
    }

    #[wasm_bindgen(setter = "sellerId")]
    pub fn set_seller_id(
        &mut self,
        #[wasm_bindgen(js_name = "sellerId")] seller_id: IdentifierLikeJs,
    ) -> WasmDppResult<()> {
        self.0.set_seller_id(seller_id.try_into()?);
        Ok(())
    }

    /// Sets the number of shares. The value is read as it was written: one that is no whole
    /// number of 32 bits is refused, and the number is left as it was.
    #[wasm_bindgen(setter = "shares")]
    pub fn set_shares(&mut self, shares: &js_sys::Number) -> WasmDppResult<()> {
        self.0.set_shares(try_to_u32(shares, "shares")?);
        Ok(())
    }

    /// Sets the total the signer agrees to. The value is read as it was written: one that is
    /// no whole number of 64 bits is refused, and the total is left as it was.
    #[wasm_bindgen(setter = "totalAgreedPrice")]
    pub fn set_total_agreed_price(
        &mut self,
        #[wasm_bindgen(js_name = "totalAgreedPrice")] total_agreed_price: &js_sys::BigInt,
    ) -> WasmDppResult<()> {
        self.0
            .set_total_agreed_price(try_to_u64(total_agreed_price, "totalAgreedPrice")?);
        Ok(())
    }
}

impl_wasm_conversions_inner!(
    SharePurchaseTransitionWasm,
    SharePurchaseTransition,
    SharePurchaseTransition,
    SharePurchaseTransitionObjectJs,
    SharePurchaseTransitionJSONJs
);
impl_try_from_js_value!(SharePurchaseTransitionWasm, "SharePurchaseTransition");
impl_wasm_type_info!(SharePurchaseTransitionWasm, SharePurchaseTransition);
