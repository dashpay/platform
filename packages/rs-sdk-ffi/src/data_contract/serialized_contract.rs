//! Reading the contract a caller holds as its platform serialization (the bytes a client keeps
//! beside a fetched contract), for the calls that answer from it without the network.

use std::ffi::CString;

use dash_sdk::dpp::data_contract::accessors::v0::DataContractV0Getters;
use dash_sdk::dpp::data_contract::document_type::DocumentTypeRef;
use dash_sdk::dpp::prelude::DataContract;
use dash_sdk::dpp::serialization::PlatformDeserializableWithPotentialValidationFromVersionedStructureUntrusted;
use dash_sdk::dpp::version::PlatformVersion;

use crate::{DashSDKError, DashSDKErrorCode, DashSDKResult, FFIError};

/// Read the contract a caller holds as its platform serialization, at
/// `platform_version` (the SDK's) and without re-validating it: the way the
/// token transitions read one.
///
/// # Safety
/// - `serialized_contract` must be non-null and point to `serialized_contract_len` readable bytes.
pub(crate) unsafe fn deserialize_contract(
    serialized_contract: *const u8,
    serialized_contract_len: usize,
    platform_version: &PlatformVersion,
) -> Result<DataContract, DashSDKError> {
    if serialized_contract_len == 0 {
        return Err(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "Serialized contract is empty".to_string(),
        ));
    }
    // SAFETY: the caller guarantees `serialized_contract_len` readable bytes
    let bytes = std::slice::from_raw_parts(serialized_contract, serialized_contract_len);
    DataContract::versioned_deserialize_untrusted(bytes, false, platform_version).map_err(|e| {
        DashSDKError::new(
            DashSDKErrorCode::SerializationError,
            format!("Failed to deserialize contract: {}", e),
        )
    })
}

/// The document type `contract` declares under `name`.
pub(crate) fn document_type_named<'a>(
    contract: &'a DataContract,
    name: &str,
) -> Result<DocumentTypeRef<'a>, DashSDKError> {
    contract
        .document_type_optional_for_name(name)
        .ok_or_else(|| {
            DashSDKError::new(
                DashSDKErrorCode::NotFound,
                format!("Document type '{}' not found in the data contract", name),
            )
        })
}

/// `value` as a C string result the caller frees with `dash_sdk_string_free`.
pub(crate) fn json_value_result(value: Result<serde_json::Value, DashSDKError>) -> DashSDKResult {
    let value = match value {
        Ok(value) => value,
        Err(error) => return DashSDKResult::error(error),
    };
    // JSON escapes every control character, so the text holds no NUL byte
    match CString::new(value.to_string()) {
        Ok(text) => DashSDKResult::success_string(text.into_raw()),
        Err(e) => DashSDKResult::error(FFIError::from(e).into()),
    }
}
