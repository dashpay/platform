//! The offer of fee shares of a contract for sale at a price the signer sets, or its
//! withdrawal.

use crate::data_contract::{ContractFeeShareOfferJs, fee_share_offer_from_js, fee_share_offer_to_js};
use crate::error::{WasmDppError, WasmDppResult};
use crate::impl_try_from_js_value;
use crate::impl_wasm_conversions_inner;
use crate::impl_wasm_type_info;
use crate::state_transitions::batch::share_base_transition::ShareBaseTransitionWasm;
use crate::utils::{JsValueExt, try_from_options};
use dpp::data_contract::config::fee_shares::ContractFeeShareOffer;
use dpp::state_transition::batch_transition::ShareSetPriceTransition;
use dpp::state_transition::batch_transition::share_base_transition::share_base_transition_accessors::ShareBaseTransitionAccessors;
use dpp::state_transition::batch_transition::share_set_price_transition::ShareSetPriceTransitionV0;
use dpp::state_transition::batch_transition::share_set_price_transition::v0::v0_methods::ShareSetPriceTransitionV0Methods;
use js_sys::Reflect;
use wasm_bindgen::JsValue;
use wasm_bindgen::prelude::wasm_bindgen;

#[wasm_bindgen(typescript_custom_section)]
const SHARE_SET_PRICE_TRANSITION_TS: &str = r#"
export interface ShareSetPriceTransitionOptions {
    base: ShareBaseTransition;
    /**
     * The signer's offer from now on, in place of the one it has, or `null` to withdraw the one
     * it has. The key is required, so that leaving it out withdraws nothing.
     */
    offer: ContractFeeShareOffer | null;
}

/** ShareSetPriceTransition serialized as a plain object. */
export interface ShareSetPriceTransitionObject {
    $formatVersion: string;
    $baseFormatVersion: string;
    "$identity-contract-nonce": bigint;
    $dataContractId: Uint8Array;
    /**
     * `undefined` for the withdrawal of an offer. `fromObject` reads `null` as one too, and
     * an object without the key as the protocol reads it: as a withdrawal.
     */
    offer: ContractFeeShareOffer | null | undefined;
}

/** ShareSetPriceTransition serialized as JSON. */
export interface ShareSetPriceTransitionJSON {
    $formatVersion: string;
    $baseFormatVersion: string;
    "$identity-contract-nonce": number | string;
    $dataContractId: string;
    /** `null` for the withdrawal of an offer. */
    offer: ContractFeeShareOfferJSON | null;
}
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "ShareSetPriceTransitionOptions")]
    pub type ShareSetPriceTransitionOptionsJs;

    #[wasm_bindgen(typescript_type = "ShareSetPriceTransitionObject")]
    pub type ShareSetPriceTransitionObjectJs;

    #[wasm_bindgen(typescript_type = "ShareSetPriceTransitionJSON")]
    pub type ShareSetPriceTransitionJSONJs;
}

/// The setting of the signer's offer of fee shares of a contract for sale (protocol version
/// 16): an offer in place of the one it has, or the withdrawal of that one. The offered
/// shares stay in the signer's holding and keep earning.
#[derive(Debug, Clone, PartialEq)]
#[wasm_bindgen(js_name = "ShareSetPriceTransition")]
pub struct ShareSetPriceTransitionWasm(ShareSetPriceTransition);

impl From<ShareSetPriceTransition> for ShareSetPriceTransitionWasm {
    fn from(transition: ShareSetPriceTransition) -> Self {
        Self(transition)
    }
}

impl From<ShareSetPriceTransitionWasm> for ShareSetPriceTransition {
    fn from(transition: ShareSetPriceTransitionWasm) -> Self {
        transition.0
    }
}

/// The offer a caller wrote, `None` for `null`: the withdrawal of the offer the signer has.
/// `undefined` is neither. An offer of the signer's is only withdrawn by a caller that says
/// so, never by a value that was left out or by a lookup that found nothing.
fn offer_or_withdrawal(offer: &JsValue) -> WasmDppResult<Option<ContractFeeShareOffer>> {
    if offer.is_undefined() {
        Err(WasmDppError::invalid_argument(
            "'offer' is required: an offer, or null to withdraw the one the signer has",
        ))
    } else if offer.is_null() {
        Ok(None)
    } else {
        fee_share_offer_from_js(offer).map(Some)
    }
}

#[wasm_bindgen(js_class = ShareSetPriceTransition)]
impl ShareSetPriceTransitionWasm {
    #[wasm_bindgen(constructor)]
    pub fn constructor(
        options: ShareSetPriceTransitionOptionsJs,
    ) -> WasmDppResult<ShareSetPriceTransitionWasm> {
        let base: ShareBaseTransitionWasm = try_from_options(&options, "base")?;
        let offer = Reflect::get(&options, &JsValue::from_str("offer")).map_err(|error| {
            WasmDppError::generic(format!(
                "failed to read 'offer' from options: {}",
                error.error_message()
            ))
        })?;

        Ok(ShareSetPriceTransitionWasm(ShareSetPriceTransition::V0(
            ShareSetPriceTransitionV0 {
                base: base.into(),
                offer: offer_or_withdrawal(&offer)?,
            },
        )))
    }

    #[wasm_bindgen(getter = "base")]
    pub fn base(&self) -> ShareBaseTransitionWasm {
        self.0.base().clone().into()
    }

    /// The signer's offer from now on; undefined for the withdrawal of the one it has.
    #[wasm_bindgen(getter = "offer")]
    pub fn offer(&self) -> WasmDppResult<Option<ContractFeeShareOfferJs>> {
        self.0
            .offer()
            .map(|offer| fee_share_offer_to_js(&offer))
            .transpose()
    }

    /// Sets the base to a copy of `base`, which stays usable: one base may be given to
    /// several transitions.
    #[wasm_bindgen(setter = "base")]
    pub fn set_base(&mut self, base: &ShareBaseTransitionWasm) {
        self.0.set_base(base.clone().into())
    }

    /// Sets the signer's offer from now on. `null` makes the transition the withdrawal of
    /// the offer the signer has. `undefined` is refused, as the constructor refuses it, and
    /// the transition is left as it was.
    #[wasm_bindgen(setter = "offer")]
    pub fn set_offer(
        &mut self,
        #[wasm_bindgen(unchecked_param_type = "ContractFeeShareOffer | null")] offer: &JsValue,
    ) -> WasmDppResult<()> {
        self.0.set_offer(offer_or_withdrawal(offer)?);
        Ok(())
    }
}

impl_wasm_conversions_inner!(
    ShareSetPriceTransitionWasm,
    ShareSetPriceTransition,
    ShareSetPriceTransition,
    ShareSetPriceTransitionObjectJs,
    ShareSetPriceTransitionJSONJs
);
impl_try_from_js_value!(ShareSetPriceTransitionWasm, "ShareSetPriceTransition");
impl_wasm_type_info!(ShareSetPriceTransitionWasm, ShareSetPriceTransition);
