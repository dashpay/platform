use crate::error::{DashSDKError, DashSDKErrorCode, FFIError};
use crate::sdk::SDKWrapper;
use crate::types::{DashSDKResult, SDKHandle};
use dash_sdk::dpp::platform_value::string_encoding::Encoding;
use dash_sdk::platform::{DataContract, Fetch, Identifier};
use std::ffi::{CStr, CString};
use std::os::raw::c_char;

/// Fetch a data contract by ID and return as JSON
///
/// Returns no data and no error (a null string) when Platform proves the
/// contract absent, as `dash_sdk_identity_fetch` answers for an absent
/// identity.
///
/// # Safety
/// - `sdk_handle` and `contract_id` must be valid, non-null pointers.
/// - `contract_id` must point to a NUL-terminated C string that remains valid for the duration of the call.
/// - On success, returns a heap-allocated C string pointer inside `DashSDKResult`; caller must free it using SDK routines.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_data_contract_fetch_json(
    sdk_handle: *const SDKHandle,
    contract_id: *const c_char,
) -> DashSDKResult {
    if sdk_handle.is_null() || contract_id.is_null() {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "SDK handle or contract ID is null".to_string(),
        ));
    }

    let wrapper = &*(sdk_handle as *const SDKWrapper);

    let id_str = match CStr::from_ptr(contract_id).to_str() {
        Ok(s) => s,
        Err(e) => return DashSDKResult::error(FFIError::from(e).into()),
    };

    let id = match Identifier::from_string(id_str, Encoding::Base58) {
        Ok(id) => id,
        Err(e) => {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                format!("Invalid contract ID: {}", e),
            ))
        }
    };

    let result = wrapper.runtime.block_on(async {
        DataContract::fetch(&wrapper.sdk, id)
            .await
            .map_err(FFIError::from)
    });

    match result {
        Ok(Some(contract)) => {
            // Convert to JSON via canonical serde (manual Serialize on the
            // outer DataContract enum threads the active platform version).
            match serde_json::to_value(&contract) {
                Ok(json_value) => match serde_json::to_string(&json_value) {
                    Ok(json_string) => match CString::new(json_string) {
                        Ok(c_str) => DashSDKResult::success_string(c_str.into_raw()),
                        Err(e) => DashSDKResult::error(FFIError::from(e).into()),
                    },
                    Err(e) => DashSDKResult::error(FFIError::from(e).into()),
                },
                Err(e) => DashSDKResult::error(DashSDKError::new(
                    DashSDKErrorCode::SerializationError,
                    format!("Failed to convert contract to JSON: {}", e),
                )),
            }
        }
        // A proved absence is an answer, not an error.
        Ok(None) => DashSDKResult::success_string(std::ptr::null_mut()),
        Err(e) => DashSDKResult::error(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_utils::test_utils::destroy_mock_sdk_handle;
    use crate::{dash_sdk_error_free, DashSDKResultDataType};

    /// A mock SDK handle that answers a fetch of the contract `id` with `contract`.
    fn mock_handle_answering(id: Identifier, contract: Option<DataContract>) -> *mut SDKHandle {
        let mut wrapper = Box::new(SDKWrapper::new_mock());
        // The FFI entry point blocks on its own runtime, so this one must be gone first.
        let setup_runtime = tokio::runtime::Runtime::new().expect("create setup runtime");
        setup_runtime.block_on(async {
            wrapper
                .sdk
                .mock()
                .expect_fetch::<DataContract, _>(id, contract)
                .await
                .expect("register the contract answer");
        });
        drop(setup_runtime);
        Box::into_raw(wrapper) as *mut SDKHandle
    }

    #[test]
    fn should_return_no_data_and_no_error_for_an_absent_contract() {
        let id = Identifier::new([5u8; 32]);
        let handle = mock_handle_answering(id, None);
        let id_str = CString::new(id.to_string(Encoding::Base58)).expect("no NUL");

        let result = unsafe { dash_sdk_data_contract_fetch_json(handle, id_str.as_ptr()) };

        if !result.error.is_null() {
            let message = unsafe { CStr::from_ptr((*result.error).message) }
                .to_string_lossy()
                .into_owned();
            unsafe { dash_sdk_error_free(result.error) };
            panic!("an absent contract must not be an error, got: {message}");
        }
        assert_eq!(result.data_type, DashSDKResultDataType::String);
        assert!(result.data.is_null(), "an absent contract has no data");
        destroy_mock_sdk_handle(handle);
    }
}
