use crate::data_contract::DataContractWasm;
use crate::error::{WasmDppError, WasmDppResult};
use crate::impl_wasm_conversions_inner;
use crate::impl_wasm_type_info;
use crate::state_transitions::StateTransitionWasm;
use crate::version::{PlatformVersionLikeJs, PlatformVersionWasm};
use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::platform_value::string_encoding::Encoding::{Base64, Hex};
use dpp::platform_value::string_encoding::{decode, encode};
use dpp::prelude::{DataContract, IdentityNonce};
use dpp::serialization::{PlatformDeserializableUntrusted, PlatformSerializable};
use dpp::state_transition::StateTransition;
use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransition;
use dpp::state_transition::data_contract_update_transition::accessors::DataContractUpdateTransitionAccessorsV0;
use dpp::validation::operations::ProtocolValidationOperation;
use dpp::version::{FeatureVersion, ProtocolVersion, TryFromPlatformVersioned};
use wasm_bindgen::prelude::wasm_bindgen;

#[wasm_bindgen(typescript_custom_section)]
const TS_TYPES: &str = r#"
/**
 * DataContractUpdateTransition serialized as a plain object. The identity contract nonce is
 * written and read under `$identity-contract-nonce`, and `signature` is always written, empty
 * on a transition not yet signed.
 */
export interface DataContractUpdateTransitionObject {
    $formatVersion: "0";
    dataContract: CarriedDataContractObject;
    "$identity-contract-nonce": bigint;
    userFeeIncrease: number;
    signaturePublicKeyId: number;
    signature: Uint8Array;
}

/**
 * What `DataContractUpdateTransition.fromObject()` reads: a `DataContractUpdateTransitionObject` whose carried contract may leave out
 * what its reader defaults or takes as absent (`CarriedDataContractObjectInput`).
 */
export type DataContractUpdateTransitionObjectInput = Omit<DataContractUpdateTransitionObject, "dataContract"> & {
    dataContract: CarriedDataContractObjectInput;
};

/**
 * DataContractUpdateTransition serialized as JSON. The nonce is a number, or a string when it
 * is past what a JavaScript number holds exactly.
 */
export interface DataContractUpdateTransitionJSON {
    $formatVersion: "0";
    dataContract: CarriedDataContractJSON;
    "$identity-contract-nonce": number | string;
    userFeeIncrease: number;
    signaturePublicKeyId: number;
    signature: string;
}
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "DataContractUpdateTransitionObject")]
    pub type DataContractUpdateTransitionObjectJs;

    #[wasm_bindgen(typescript_type = "DataContractUpdateTransitionJSON")]
    pub type DataContractUpdateTransitionJSONJs;

    #[wasm_bindgen(typescript_type = "DataContractUpdateTransitionObjectInput")]
    pub type DataContractUpdateTransitionObjectInputJs;
}

#[wasm_bindgen(js_name = "DataContractUpdateTransition")]
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct DataContractUpdateTransitionWasm(DataContractUpdateTransition);

#[wasm_bindgen(js_class = DataContractUpdateTransition)]
impl DataContractUpdateTransitionWasm {
    #[wasm_bindgen(constructor)]
    pub fn constructor(
        #[wasm_bindgen(js_name = "dataContract")] data_contract: &DataContractWasm,
        #[wasm_bindgen(js_name = "identityNonce")] identity_nonce: IdentityNonce,
        #[wasm_bindgen(js_name = "platformVersion")] platform_version: PlatformVersionLikeJs,
    ) -> WasmDppResult<DataContractUpdateTransitionWasm> {
        let platform_version = PlatformVersionWasm::try_from(platform_version)?;

        let rs_data_contract_update_transition =
            DataContractUpdateTransition::try_from_platform_versioned(
                (DataContract::from(data_contract.clone()), identity_nonce),
                &platform_version.into(),
            )?;

        Ok(DataContractUpdateTransitionWasm(
            rs_data_contract_update_transition,
        ))
    }

    #[wasm_bindgen(js_name = "fromBytes")]
    pub fn from_bytes(bytes: Vec<u8>) -> WasmDppResult<DataContractUpdateTransitionWasm> {
        let rs_data_contract_update_transition: DataContractUpdateTransition =
            DataContractUpdateTransition::deserialize_from_bytes_untrusted(bytes.as_slice())?;

        Ok(DataContractUpdateTransitionWasm(
            rs_data_contract_update_transition,
        ))
    }

    #[wasm_bindgen(js_name = "fromHex")]
    pub fn from_hex(hex: String) -> WasmDppResult<DataContractUpdateTransitionWasm> {
        let bytes = decode(hex.as_str(), Hex)
            .map_err(|err| WasmDppError::serialization(err.to_string()))?;

        DataContractUpdateTransitionWasm::from_bytes(bytes)
    }

    #[wasm_bindgen(js_name = "fromBase64")]
    pub fn from_base64(base64: String) -> WasmDppResult<DataContractUpdateTransitionWasm> {
        let bytes = decode(base64.as_str(), Base64)
            .map_err(|err| WasmDppError::serialization(err.to_string()))?;

        DataContractUpdateTransitionWasm::from_bytes(bytes)
    }

    #[wasm_bindgen(js_name = "toBytes")]
    pub fn to_bytes(&self) -> WasmDppResult<Vec<u8>> {
        self.0.serialize_to_bytes().map_err(Into::into)
    }

    #[wasm_bindgen(js_name = "toHex")]
    pub fn to_hex(&self) -> WasmDppResult<String> {
        Ok(encode(self.to_bytes()?.as_slice(), Hex))
    }

    #[wasm_bindgen(js_name = "toBase64")]
    pub fn to_base64(&self) -> WasmDppResult<String> {
        Ok(encode(self.to_bytes()?.as_slice(), Base64))
    }

    #[wasm_bindgen(getter = "featureVersion")]
    pub fn feature_version(&self) -> FeatureVersion {
        self.0.feature_version()
    }

    #[wasm_bindgen(js_name = "verifyProtocolVersion")]
    pub fn verify_protocol_version(
        &self,
        #[wasm_bindgen(js_name = "protocolVersion")] protocol_version: ProtocolVersion,
    ) -> WasmDppResult<bool> {
        // The transition's own generation, refusing an unknown protocol version, and the
        // format of the contract it carries, which changes at protocol version 16
        Ok(self.0.verify_protocol_version(protocol_version)?
            && self
                .0
                .data_contract()
                .is_carried_by_a_transition_at(protocol_version))
    }

    #[wasm_bindgen(js_name = "setDataContract")]
    pub fn set_data_contract(
        &mut self,
        #[wasm_bindgen(js_name = "dataContract")] data_contract: &DataContractWasm,
        #[wasm_bindgen(js_name = "platformVersion")] platform_version: PlatformVersionLikeJs,
    ) -> WasmDppResult<()> {
        let platform_version = PlatformVersionWasm::try_from(platform_version)?;

        // The format a transition carries at this version
        let data_contract_serialization_format =
            DataContractInSerializationFormat::try_from_data_contract_for_transition(
                &DataContract::from(data_contract.clone()),
                &platform_version.into(),
            )?;

        self.0.set_data_contract(data_contract_serialization_format);

        Ok(())
    }

    #[wasm_bindgen(getter = "identityContractNonce")]
    pub fn identity_contract_nonce(&self) -> IdentityNonce {
        self.0.identity_contract_nonce()
    }

    #[wasm_bindgen(js_name = "getDataContract")]
    pub fn get_data_contract(
        &self,
        #[wasm_bindgen(js_name = "fullValidation")] full_validation: Option<bool>,
        #[wasm_bindgen(js_name = "platformVersion")] platform_version: PlatformVersionLikeJs,
    ) -> WasmDppResult<DataContractWasm> {
        let platform_version = PlatformVersionWasm::try_from(platform_version)?;

        let data_contract_serialization_format = self.0.data_contract();

        let mut validation_operations: Vec<ProtocolValidationOperation> = Vec::new();

        let rs_data_contract = DataContract::try_from_platform_versioned(
            data_contract_serialization_format.clone(),
            full_validation.unwrap_or(false),
            &mut validation_operations,
            &platform_version.into(),
        )?;

        Ok(DataContractWasm::from(rs_data_contract))
    }

    #[wasm_bindgen(js_name = "toStateTransition")]
    pub fn to_state_transition(&self) -> StateTransitionWasm {
        let rs_state_transition = StateTransition::from(self.0.clone());

        StateTransitionWasm::from(rs_state_transition)
    }

    #[wasm_bindgen(js_name = "fromStateTransition")]
    pub fn from_state_transition(
        #[wasm_bindgen(js_name = "stateTransition")] state_transition: &StateTransitionWasm,
    ) -> WasmDppResult<DataContractUpdateTransitionWasm> {
        let rs_transition = StateTransition::from(state_transition.clone());

        match rs_transition {
            StateTransition::DataContractUpdate(state_transition) => {
                Ok(DataContractUpdateTransitionWasm(state_transition))
            }
            _ => Err(WasmDppError::invalid_argument("Incorrect transition type")),
        }
    }
}

impl_wasm_conversions_inner!(
    DataContractUpdateTransitionWasm,
    DataContractUpdateTransition,
    DataContractUpdateTransition,
    DataContractUpdateTransitionObjectJs,
    DataContractUpdateTransitionJSONJs,
    DataContractUpdateTransitionObjectInputJs
);
impl_wasm_type_info!(
    DataContractUpdateTransitionWasm,
    DataContractUpdateTransition
);
