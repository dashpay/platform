use std::convert::TryFrom;

use dpp::data_contract::created_data_contract::CreatedDataContract;

use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::data_contract::{DataContract, DataContractFacade};
use dpp::identifier::Identifier;
use dpp::serialization::ValueConvertible;

use crate::data_contract::state_transition::DataContractCreateTransitionWasm;
use crate::data_contract::state_transition::DataContractUpdateTransitionWasm;
use crate::data_contract::DataContractWasm;
use crate::errors::protocol_error::from_protocol_error;
use crate::utils::{
    get_bool_from_options, ToSerdeJSONExt, WithJsError, SKIP_VALIDATION_PROPERTY_NAME,
};

use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use std::sync::Arc;

use dpp::prelude::IdentityNonce;
use wasm_bindgen::prelude::*;

#[wasm_bindgen(js_name=DataContractFacade)]
#[derive(Clone)]
pub struct DataContractFacadeWasm {
    facade: Arc<DataContractFacade>,
    /// The protocol version the facade builds and reads contracts at, which every contract
    /// it gives records: rs-dpp's facade keeps it to itself.
    platform_version: &'static PlatformVersion,
}

impl DataContractFacadeWasm {
    pub fn new(protocol_version: u32) -> Result<Self, JsValue> {
        let facade = DataContractFacade::new(protocol_version).with_js_error()?;
        let platform_version = PlatformVersion::get(protocol_version)
            .map_err(ProtocolError::PlatformVersionError)
            .with_js_error()?;

        Ok(Self {
            facade: Arc::new(facade),
            platform_version,
        })
    }
}

#[wasm_bindgen(js_class=DataContractFacade)]
impl DataContractFacadeWasm {
    /// Create Data Contract
    #[wasm_bindgen]
    pub fn create(
        &self,
        owner_id: Vec<u8>,
        identity_nonce: IdentityNonce,
        documents: JsValue,
        definitions: Option<js_sys::Object>,
    ) -> Result<DataContractWasm, JsValue> {
        let id = Identifier::from_bytes(&owner_id)
            .map_err(ProtocolError::ValueError)
            .with_js_error()?;

        //todo: contract config
        self.facade
            .create(
                id,
                identity_nonce,
                serde_wasm_bindgen::from_value(documents)?,
                None,
                definitions
                    .map(|definitions| serde_wasm_bindgen::from_value(definitions.into()))
                    .transpose()?,
            )
            .map(|created_data_contract| {
                DataContractWasm::from_created_data_contract(
                    created_data_contract,
                    self.platform_version,
                )
            })
            .map_err(from_protocol_error)
    }

    /// Create Data Contract from plain object
    #[wasm_bindgen(js_name=createFromObject)]
    pub async fn create_from_object(
        &self,
        js_raw_data_contract: JsValue,
        options: Option<js_sys::Object>,
    ) -> Result<DataContractWasm, JsValue> {
        let skip_validation = if let Some(options) = options {
            get_bool_from_options(options.into(), SKIP_VALIDATION_PROPERTY_NAME, false)?
        } else {
            false
        };

        // Built here at the facade's version, validated unless `skipValidation` is set, rather
        // than through rs-dpp's factory, which reads `skip_validation` as `full_validation`
        // and, without validation, parses at the process's current version. The object is
        // read in the format it names (`toObject` writes format version 1 at every protocol
        // version), which `DataContract::from_value` does not take at protocol versions 1 to 8
        let serialization_format = DataContractInSerializationFormat::from_object(
            js_raw_data_contract.with_serde_to_platform_value()?,
        )
        .map_err(from_protocol_error)?;

        DataContract::try_from_platform_versioned(
            serialization_format,
            !skip_validation,
            &mut vec![],
            self.platform_version,
        )
        .map(|data_contract| {
            DataContractWasm::from_data_contract(data_contract, self.platform_version)
        })
        .map_err(from_protocol_error)
    }

    /// Create Data Contract from buffer
    #[wasm_bindgen(js_name=createFromBuffer)]
    pub async fn create_from_buffer(
        &self,
        buffer: Vec<u8>,
        options: Option<js_sys::Object>,
    ) -> Result<DataContractWasm, JsValue> {
        let skip_validation = if let Some(options) = options {
            get_bool_from_options(options.into(), SKIP_VALIDATION_PROPERTY_NAME, false)?
        } else {
            false
        };
        self.facade
            .create_from_buffer(buffer, skip_validation)
            .map(|data_contract| {
                DataContractWasm::from_data_contract(data_contract, self.platform_version)
            })
            .map_err(from_protocol_error)
    }

    /// Create Data Contract Create State Transition
    #[wasm_bindgen(js_name=createDataContractCreateTransition)]
    pub fn create_data_contract_create_transition(
        &self,
        data_contract: &DataContractWasm,
    ) -> Result<DataContractCreateTransitionWasm, JsValue> {
        self.facade
            .create_data_contract_create_transition(
                CreatedDataContract::try_from(data_contract).with_js_error()?,
            )
            .map(DataContractCreateTransitionWasm::from)
            .with_js_error()
    }

    /// Create Data Contract Update State Transition
    #[wasm_bindgen(js_name=createDataContractUpdateTransition)]
    pub fn create_data_contract_update_transition(
        &self,
        data_contract: &DataContractWasm,
        identity_contract_nonce: IdentityNonce,
    ) -> Result<DataContractUpdateTransitionWasm, JsValue> {
        self.facade
            .create_data_contract_update_transition(
                data_contract.to_owned().into(),
                identity_contract_nonce,
            )
            .map(Into::into)
            .map_err(from_protocol_error)
    }
}
