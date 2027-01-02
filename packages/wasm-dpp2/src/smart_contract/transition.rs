use crate::error::{WasmDppError, WasmDppResult};
use crate::identifier::{IdentifierLikeJs, IdentifierWasm};
use crate::impl_wasm_conversions_inner;
use crate::impl_wasm_type_info;
use crate::smart_contract::values::{contract_input_from_js, contract_output_to_js};
use crate::state_transitions::StateTransitionWasm;
use crate::utils::{
    try_from_options, try_from_options_optional_with, try_from_options_with, try_to_u16,
    try_to_u32, try_to_u64,
};
use dpp::platform_value::string_encoding::Encoding::{Base64, Hex};
use dpp::platform_value::string_encoding::{decode, encode};
use dpp::serialization::{PlatformDeserializableUntrusted, PlatformSerializable};
use dpp::state_transition::smart_contract_transition::SmartContractTransition;
use dpp::state_transition::smart_contract_transition::accessors::SmartContractTransitionAccessorsV0;
use dpp::state_transition::smart_contract_transition::v0::SmartContractTransitionV0;
use dpp::state_transition::{
    StateTransition, StateTransitionHasUserFeeIncrease, StateTransitionIdentitySigned,
    StateTransitionOwned, StateTransitionSingleSigned,
};
use wasm_bindgen::JsValue;
use wasm_bindgen::prelude::wasm_bindgen;

#[wasm_bindgen(typescript_custom_section)]
const SMART_CONTRACT_TRANSITION_TS: &str = r#"
/**
 * Acts on a contract with code (protocol version 17): calls it, gives it something, stores its
 * code, deploys and manages its versions, cancels its jobs, or proposes that the network acts
 * against it. Signed under the signer's contract-scoped nonce with a CRITICAL authentication
 * key; a HIGH one may sign a call that hands the contract nothing.
 */
export interface SmartContractTransitionOptions {
    /** The identity that signs and pays */
    ownerId: IdentifierLike;
    /** The contract acted on */
    dataContractId: IdentifierLike;
    /** The signer's nonce for the contract */
    identityContractNonce: bigint;
    action: SmartContractAction;
    userFeeIncrease?: number;
}

/** SmartContractTransition in the form `F`. */
export interface SmartContractTransitionForm<F extends ContractForm> {
    $formatVersion: string;
    ownerId: F["id"];
    dataContractId: F["id"];
    identityContractNonce: F["long"];
    action: SmartContractAction<F>;
    userFeeIncrease: number;
    signature: F["bytes"];
    signaturePublicKeyId: number;
}
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "SmartContractTransitionOptions")]
    pub type SmartContractTransitionOptionsJs;

    #[wasm_bindgen(typescript_type = "SmartContractAction")]
    pub type SmartContractActionJs;

    #[wasm_bindgen(typescript_type = "SmartContractTransitionForm<ContractObject>")]
    pub type SmartContractTransitionObjectJs;

    #[wasm_bindgen(typescript_type = "SmartContractTransitionForm<ContractJSON>")]
    pub type SmartContractTransitionJSONJs;
}

#[wasm_bindgen(js_name = "SmartContractTransition")]
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct SmartContractTransitionWasm(SmartContractTransition);

impl From<SmartContractTransition> for SmartContractTransitionWasm {
    fn from(transition: SmartContractTransition) -> Self {
        SmartContractTransitionWasm(transition)
    }
}

impl From<SmartContractTransitionWasm> for SmartContractTransition {
    fn from(transition: SmartContractTransitionWasm) -> Self {
        transition.0
    }
}

#[wasm_bindgen(js_class = SmartContractTransition)]
impl SmartContractTransitionWasm {
    #[wasm_bindgen(constructor)]
    pub fn constructor(
        options: SmartContractTransitionOptionsJs,
    ) -> WasmDppResult<SmartContractTransitionWasm> {
        let owner_id: IdentifierWasm = try_from_options(&options, "ownerId")?;
        let data_contract_id: IdentifierWasm = try_from_options(&options, "dataContractId")?;
        let identity_contract_nonce =
            try_from_options_with(&options, "identityContractNonce", |nonce| {
                try_to_u64(nonce, "identityContractNonce")
            })?;
        let action = try_from_options_with(&options, "action", contract_input_from_js)?;
        let user_fee_increase =
            try_from_options_optional_with(&options, "userFeeIncrease", |increase| {
                try_to_u16(increase, "userFeeIncrease")
            })?;

        Ok(SmartContractTransitionWasm(SmartContractTransition::V0(
            SmartContractTransitionV0 {
                owner_id: owner_id.into(),
                data_contract_id: data_contract_id.into(),
                identity_contract_nonce,
                action,
                user_fee_increase: user_fee_increase.unwrap_or_default(),
                signature_public_key_id: 0,
                signature: Default::default(),
            },
        )))
    }

    #[wasm_bindgen(js_name = "toBytes")]
    pub fn to_bytes(&self) -> WasmDppResult<Vec<u8>> {
        Ok(self.0.serialize_to_bytes()?)
    }

    #[wasm_bindgen(js_name = "toHex")]
    pub fn to_hex(&self) -> WasmDppResult<String> {
        Ok(encode(&self.to_bytes()?, Hex))
    }

    #[wasm_bindgen(js_name = "toBase64")]
    pub fn to_base64(&self) -> WasmDppResult<String> {
        Ok(encode(&self.to_bytes()?, Base64))
    }

    #[wasm_bindgen(js_name = "fromBytes")]
    pub fn from_bytes(bytes: Vec<u8>) -> WasmDppResult<SmartContractTransitionWasm> {
        let transition = SmartContractTransition::deserialize_from_bytes_untrusted(&bytes)?;
        Ok(SmartContractTransitionWasm(transition))
    }

    #[wasm_bindgen(js_name = "fromHex")]
    pub fn from_hex(hex: String) -> WasmDppResult<SmartContractTransitionWasm> {
        let bytes = decode(&hex, Hex).map_err(|e| WasmDppError::serialization(e.to_string()))?;
        SmartContractTransitionWasm::from_bytes(bytes)
    }

    #[wasm_bindgen(js_name = "fromBase64")]
    pub fn from_base64(base64: String) -> WasmDppResult<SmartContractTransitionWasm> {
        let bytes =
            decode(&base64, Base64).map_err(|e| WasmDppError::serialization(e.to_string()))?;
        SmartContractTransitionWasm::from_bytes(bytes)
    }

    #[wasm_bindgen(getter = "ownerId")]
    pub fn owner_id(&self) -> IdentifierWasm {
        self.0.owner_id().into()
    }

    #[wasm_bindgen(setter = "ownerId")]
    pub fn set_owner_id(&mut self, owner_id: IdentifierLikeJs) -> WasmDppResult<()> {
        self.0.set_owner_id(owner_id.try_into()?);
        Ok(())
    }

    #[wasm_bindgen(getter = "dataContractId")]
    pub fn data_contract_id(&self) -> IdentifierWasm {
        self.0.data_contract_id().into()
    }

    #[wasm_bindgen(setter = "dataContractId")]
    pub fn set_data_contract_id(&mut self, id: IdentifierLikeJs) -> WasmDppResult<()> {
        self.0.set_data_contract_id(id.try_into()?);
        Ok(())
    }

    #[wasm_bindgen(getter = "identityContractNonce")]
    pub fn identity_contract_nonce(&self) -> u64 {
        self.0.identity_contract_nonce()
    }

    #[wasm_bindgen(setter = "identityContractNonce")]
    pub fn set_identity_contract_nonce(&mut self, nonce: &js_sys::BigInt) -> WasmDppResult<()> {
        self.0
            .set_identity_contract_nonce(try_to_u64(nonce, "identityContractNonce")?);
        Ok(())
    }

    /// What is asked of the contract
    #[wasm_bindgen(
        getter = "action",
        unchecked_return_type = "SmartContractAction<ContractOutput>"
    )]
    pub fn action(&self) -> WasmDppResult<JsValue> {
        contract_output_to_js(self.0.action())
    }

    #[wasm_bindgen(setter = "action")]
    pub fn set_action(&mut self, action: SmartContractActionJs) -> WasmDppResult<()> {
        self.0.set_action(contract_input_from_js(&action.into())?);
        Ok(())
    }

    #[wasm_bindgen(getter = "userFeeIncrease")]
    pub fn user_fee_increase(&self) -> u16 {
        self.0.user_fee_increase()
    }

    #[wasm_bindgen(setter = "userFeeIncrease")]
    pub fn set_user_fee_increase(&mut self, amount: &js_sys::Number) -> WasmDppResult<()> {
        self.0
            .set_user_fee_increase(try_to_u16(amount, "userFeeIncrease")?);
        Ok(())
    }

    #[wasm_bindgen(getter = "signature")]
    pub fn signature(&self) -> Vec<u8> {
        self.0.signature().to_vec()
    }

    #[wasm_bindgen(setter = "signature")]
    pub fn set_signature(&mut self, signature: Vec<u8>) {
        self.0.set_signature_bytes(signature)
    }

    #[wasm_bindgen(getter = "signaturePublicKeyId")]
    pub fn signature_public_key_id(&self) -> u32 {
        self.0.signature_public_key_id()
    }

    #[wasm_bindgen(setter = "signaturePublicKeyId")]
    pub fn set_signature_public_key_id(
        &mut self,
        #[wasm_bindgen(js_name = "publicKeyId")] public_key_id: &js_sys::Number,
    ) -> WasmDppResult<()> {
        self.0
            .set_signature_public_key_id(try_to_u32(public_key_id, "signaturePublicKeyId")?);
        Ok(())
    }

    #[wasm_bindgen(js_name = "toStateTransition")]
    pub fn to_state_transition(&self) -> StateTransitionWasm {
        StateTransitionWasm::from(StateTransition::from(self.0.clone()))
    }

    #[wasm_bindgen(js_name = "fromStateTransition")]
    pub fn from_state_transition(
        st: &StateTransitionWasm,
    ) -> WasmDppResult<SmartContractTransitionWasm> {
        match st.clone().into() {
            StateTransition::SmartContract(st) => Ok(SmartContractTransitionWasm(st)),
            _ => Err(WasmDppError::invalid_argument(
                "Invalid state transition type",
            )),
        }
    }
}

impl_wasm_conversions_inner!(
    SmartContractTransitionWasm,
    SmartContractTransition,
    SmartContractTransition,
    SmartContractTransitionObjectJs,
    SmartContractTransitionJSONJs
);

impl_wasm_type_info!(SmartContractTransitionWasm, SmartContractTransition);
