//! `VerifiedSmartContractAction` proof-result wrapper.

use super::helpers::js_obj;
use crate::IdentifierWasm;
use crate::error::WasmDppResult;
use crate::impl_wasm_type_info;
use crate::serialization::conversions::{to_json, to_object};
use crate::smart_contract::values::contract_output_to_js;
use dpp::smart_contract::outcome::SmartContractActionOutcome;
use wasm_bindgen::JsValue;
use wasm_bindgen::prelude::*;

/// What an action on a contract with code left, as Platform proved it.
#[wasm_bindgen(js_name = "VerifiedSmartContractAction")]
#[derive(Clone)]
pub struct VerifiedSmartContractActionWasm {
    #[wasm_bindgen(getter_with_clone, js_name = "contractId")]
    pub contract_id: IdentifierWasm,
    outcome: SmartContractActionOutcome,
}

impl VerifiedSmartContractActionWasm {
    pub(super) fn new(contract_id: IdentifierWasm, outcome: SmartContractActionOutcome) -> Self {
        Self {
            contract_id,
            outcome,
        }
    }
}

#[wasm_bindgen(js_class = VerifiedSmartContractAction)]
impl VerifiedSmartContractActionWasm {
    /// What the action left. The receipt of a call tells what it returned.
    #[wasm_bindgen(getter, unchecked_return_type = "SmartContractActionOutcome")]
    pub fn outcome(&self) -> WasmDppResult<JsValue> {
        contract_output_to_js(&self.outcome)
    }

    #[wasm_bindgen(js_name = toObject)]
    pub fn to_object(&self) -> WasmDppResult<JsValue> {
        Ok(js_obj(&[
            ("contractId", self.contract_id.into()),
            ("outcome", to_object(&self.outcome)?),
        ]))
    }

    #[wasm_bindgen(js_name = toJSON)]
    pub fn to_json(&self) -> WasmDppResult<JsValue> {
        Ok(js_obj(&[
            (
                "contractId",
                JsValue::from_str(&self.contract_id.to_base58()),
            ),
            ("outcome", to_json(&self.outcome)?),
        ]))
    }
}

impl_wasm_type_info!(VerifiedSmartContractActionWasm, VerifiedSmartContractAction);
