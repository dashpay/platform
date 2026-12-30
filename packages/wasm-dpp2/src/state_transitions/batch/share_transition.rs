//! A fee share transition: the third kind of item a batch carries, beside the document and
//! the token transitions.

use crate::error::{WasmDppError, WasmDppResult};
use crate::identifier::{IdentifierLikeJs, IdentifierWasm};
use crate::impl_from_for_extern_type;
use crate::impl_try_from_js_value;
use crate::impl_wasm_conversions_inner;
use crate::impl_wasm_type_info;
use crate::state_transitions::batch::share_transitions::share_purchase::SharePurchaseTransitionWasm;
use crate::state_transitions::batch::share_transitions::share_set_price::ShareSetPriceTransitionWasm;
use crate::state_transitions::batch::share_transitions::share_transfer::ShareTransferTransitionWasm;
use crate::utils::{get_class_type, try_to_u64};
use dpp::prelude::{Identifier, IdentityNonce};
use dpp::state_transition::batch_transition::batched_transition::share_transition::ShareTransitionV0Methods;
use dpp::state_transition::batch_transition::{
    SharePurchaseTransition, ShareSetPriceTransition, ShareTransferTransition, ShareTransition,
};
use wasm_bindgen::JsValue;
use wasm_bindgen::prelude::wasm_bindgen;

#[wasm_bindgen(typescript_custom_section)]
const SHARE_TRANSITION_TYPES_TS: &str = r#"
export type ShareTransitionLike = ShareTransferTransition | ShareSetPriceTransition | SharePurchaseTransition;

/** The action of a fee share transition, as its `$action` tag spells it. */
export type ShareTransitionAction = 'transfer' | 'setPrice' | 'purchase';

/** ShareTransition serialized as a plain object: the action's own object, tagged with `$action`. */
export type ShareTransitionObject =
    | ({ $action: 'transfer' } & ShareTransferTransitionObject)
    | ({ $action: 'setPrice' } & ShareSetPriceTransitionObject)
    | ({ $action: 'purchase' } & SharePurchaseTransitionObject);

/** ShareTransition serialized as JSON: the action's own JSON, tagged with `$action`. */
export type ShareTransitionJSON =
    | ({ $action: 'transfer' } & ShareTransferTransitionJSON)
    | ({ $action: 'setPrice' } & ShareSetPriceTransitionJSON)
    | ({ $action: 'purchase' } & SharePurchaseTransitionJSON);
"#;

#[wasm_bindgen]
extern "C" {
    /// Extern type for flexible ShareTransition input
    #[wasm_bindgen(typescript_type = "ShareTransitionLike")]
    pub type ShareTransitionLikeJs;

    #[wasm_bindgen(typescript_type = "ShareTransitionObject")]
    pub type ShareTransitionObjectJs;

    #[wasm_bindgen(typescript_type = "ShareTransitionJSON")]
    pub type ShareTransitionJSONJs;
}

impl_from_for_extern_type!(
    ShareTransitionLikeJs,
    ShareTransferTransitionWasm,
    ShareSetPriceTransitionWasm,
    SharePurchaseTransitionWasm,
);

/// A fee share transition (protocol version 16): a transfer of fee shares of a contract, the
/// setting of a price for some of them, or a purchase from another identity's offer, in the
/// name of the identity that signs the batch.
#[derive(Debug, Clone, PartialEq)]
#[wasm_bindgen(js_name = "ShareTransition")]
pub struct ShareTransitionWasm(ShareTransition);

impl From<ShareTransition> for ShareTransitionWasm {
    fn from(transition: ShareTransition) -> Self {
        Self(transition)
    }
}

impl From<ShareTransitionWasm> for ShareTransition {
    fn from(transition: ShareTransitionWasm) -> Self {
        transition.0
    }
}

#[wasm_bindgen(js_class = ShareTransition)]
impl ShareTransitionWasm {
    #[wasm_bindgen(constructor)]
    pub fn constructor(transition: ShareTransitionLikeJs) -> WasmDppResult<ShareTransitionWasm> {
        let transition: JsValue = transition.into();
        if !transition.is_object() {
            return Err(WasmDppError::invalid_argument("Bad share transition input"));
        }

        let transition = match get_class_type(&transition)?.as_str() {
            "ShareTransferTransition" => ShareTransition::from(ShareTransferTransition::from(
                ShareTransferTransitionWasm::try_from(&transition)?,
            )),
            "ShareSetPriceTransition" => ShareTransition::from(ShareSetPriceTransition::from(
                ShareSetPriceTransitionWasm::try_from(&transition)?,
            )),
            "SharePurchaseTransition" => ShareTransition::from(SharePurchaseTransition::from(
                SharePurchaseTransitionWasm::try_from(&transition)?,
            )),
            _ => {
                return Err(WasmDppError::invalid_argument("Bad share transition input"));
            }
        };

        Ok(ShareTransitionWasm(transition))
    }

    /// The transfer, the setting of a price or the purchase this transition is.
    #[wasm_bindgen(getter = "transition")]
    pub fn transition(&self) -> ShareTransitionLikeJs {
        match self.0.clone() {
            ShareTransition::Transfer(transfer) => {
                ShareTransferTransitionWasm::from(transfer).into()
            }
            ShareTransition::SetPrice(set_price) => {
                ShareSetPriceTransitionWasm::from(set_price).into()
            }
            ShareTransition::Purchase(purchase) => {
                SharePurchaseTransitionWasm::from(purchase).into()
            }
        }
    }

    /// The name of the action, as the `$action` tag of the transition spells it.
    #[wasm_bindgen(getter = "action", unchecked_return_type = "ShareTransitionAction")]
    pub fn action(&self) -> String {
        self.0.action_name().to_string()
    }

    #[wasm_bindgen(getter = "identityContractNonce")]
    pub fn identity_contract_nonce(&self) -> IdentityNonce {
        self.0.identity_contract_nonce()
    }

    #[wasm_bindgen(getter = "dataContractId")]
    pub fn data_contract_id(&self) -> IdentifierWasm {
        self.0.data_contract_id().into()
    }

    #[wasm_bindgen(setter = "identityContractNonce")]
    pub fn set_identity_contract_nonce(&mut self, nonce: &js_sys::BigInt) -> WasmDppResult<()> {
        self.0
            .set_identity_contract_nonce(try_to_u64(nonce, "identityContractNonce")?);
        Ok(())
    }

    #[wasm_bindgen(setter = "dataContractId")]
    pub fn set_data_contract_id(
        &mut self,
        #[wasm_bindgen(js_name = "dataContractId")] data_contract_id: IdentifierLikeJs,
    ) -> WasmDppResult<()> {
        let data_contract_id: Identifier = data_contract_id.try_into()?;
        self.0.set_data_contract_id(data_contract_id);
        Ok(())
    }
}

impl_wasm_conversions_inner!(
    ShareTransitionWasm,
    ShareTransition,
    ShareTransition,
    ShareTransitionObjectJs,
    ShareTransitionJSONJs
);
impl_try_from_js_value!(ShareTransitionWasm, "ShareTransition");
impl_wasm_type_info!(ShareTransitionWasm, ShareTransition);
