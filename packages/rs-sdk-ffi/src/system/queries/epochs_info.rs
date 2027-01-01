use crate::types::SDKHandle;
use crate::{DashSDKError, DashSDKErrorCode, DashSDKResult, DashSDKResultDataType};
use dash_sdk::dpp::block::extended_epoch_info::v0::ExtendedEpochInfoV0Getters;
use dash_sdk::dpp::block::extended_epoch_info::ExtendedEpochInfo;
use dash_sdk::platform::types::epoch::EpochQuery;
use dash_sdk::platform::{FetchMany, LimitQuery};
use std::ffi::{c_char, c_void, CStr, CString};

/// Fetches information about multiple epochs
///
/// # Parameters
/// * `sdk_handle` - Handle to the SDK instance
/// * `start_epoch` - Starting epoch index (optional, null for default)
/// * `count` - Number of epochs to retrieve; 0 asks for the SDK's default page of 100 entries,
///   as in the other FFI reads
/// * `ascending` - Whether to read up from `start_epoch`, oldest first, or down from it, newest
///   first. While the SDK verifies with a protocol version below 16, the epochs read down are
///   listed oldest first too
///
/// # Returns
/// * JSON array of epoch information or null if not found
/// * Error message if operation fails
///
/// # Safety
/// - `sdk_handle` must be a valid, non-null pointer to an initialized `SDKHandle`.
/// - `start_epoch` may be null (no explicit start); when non-null it must be a valid pointer to a NUL-terminated C string.
/// - On success, returns a heap-allocated C string pointer; caller must free it using SDK routines.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_system_get_epochs_info(
    sdk_handle: *const SDKHandle,
    start_epoch: *const c_char,
    count: u32,
    ascending: bool,
) -> DashSDKResult {
    match get_epochs_info(sdk_handle, start_epoch, count, ascending) {
        Ok(Some(json)) => {
            let c_str = match CString::new(json) {
                Ok(s) => s,
                Err(e) => {
                    return DashSDKResult {
                        data_type: DashSDKResultDataType::NoData,
                        data: std::ptr::null_mut(),
                        error: Box::into_raw(Box::new(DashSDKError::new(
                            DashSDKErrorCode::InternalError,
                            format!("Failed to create CString: {}", e),
                        ))),
                    }
                }
            };
            DashSDKResult {
                data_type: DashSDKResultDataType::String,
                data: c_str.into_raw() as *mut c_void,
                error: std::ptr::null_mut(),
            }
        }
        Ok(None) => DashSDKResult {
            data_type: DashSDKResultDataType::NoData,
            data: std::ptr::null_mut(),
            error: std::ptr::null_mut(),
        },
        Err(e) => DashSDKResult {
            data_type: DashSDKResultDataType::NoData,
            data: std::ptr::null_mut(),
            error: Box::into_raw(Box::new(DashSDKError::new(
                DashSDKErrorCode::InternalError,
                e,
            ))),
        },
    }
}

fn get_epochs_info(
    sdk_handle: *const SDKHandle,
    start_epoch: *const c_char,
    count: u32,
    ascending: bool,
) -> Result<Option<String>, String> {
    if sdk_handle.is_null() {
        return Err("SDK handle is null".to_string());
    }

    let rt = crate::runtime::BigStackRuntime::new_isolated()
        .map_err(|e| format!("Failed to create Tokio runtime: {}", e))?;

    let wrapper = unsafe { &*(sdk_handle as *const crate::sdk::SDKWrapper) };
    let sdk = wrapper.sdk.clone();

    rt.block_on(async move {
        let start = if start_epoch.is_null() {
            None
        } else {
            let start_str = unsafe {
                CStr::from_ptr(start_epoch)
                    .to_str()
                    .map_err(|e| format!("Invalid UTF-8 in start epoch: {}", e))?
            };
            Some(
                start_str
                    .parse::<u16>()
                    .map_err(|e| format!("Failed to parse start epoch: {}", e))?,
            )
        };

        let query = epochs_query(start, count, ascending);

        match ExtendedEpochInfo::fetch_many(&sdk, query).await {
            Ok(epochs) => {
                if epochs.is_empty() {
                    return Ok(None);
                }

                let epochs_json: Vec<String> = epochs
                    .values()
                    .filter_map(|epoch_opt| {
                        epoch_opt.as_ref().map(|epoch| {
                            format!(
                                r#"{{"index":{},"first_block_time":{},"first_block_height":{},"first_core_block_height":{},"fee_multiplier_permille":{},"protocol_version":{}}}"#,
                                epoch.index(),
                                epoch.first_block_time(),
                                epoch.first_block_height(),
                                epoch.first_core_block_height(),
                                epoch.fee_multiplier_permille(),
                                epoch.protocol_version()
                            )
                        })
                    })
                    .collect();

                Ok(Some(format!("[{}]", epochs_json.join(","))))
            }
            Err(e) => Err(format!("Failed to fetch epochs info: {}", e)),
        }
    })
}

/// The SDK query for `count` epochs from `start`. A `count` of 0 means no count was given,
/// so the SDK sends its default page: the node refuses an explicit count of 0.
fn epochs_query(start: Option<u16>, count: u32, ascending: bool) -> LimitQuery<EpochQuery> {
    LimitQuery {
        query: EpochQuery { start, ascending },
        limit: if count == 0 { None } else { Some(count) },
        start_info: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_utils::test_utils::create_mock_sdk_handle;
    use dash_sdk::dapi_grpc::platform::v0::get_epochs_info_request::Version;
    use dash_sdk::dapi_grpc::platform::v0::GetEpochsInfoRequest;
    use dash_sdk::dpp::version::PlatformVersion;
    use dash_sdk::platform::query::DEFAULT_EPOCH_QUERY_LIMIT;
    use dash_sdk::platform::{Query, QuerySettings};

    /// The count the gRPC request built from `count` carries.
    fn requested_count(count: u32) -> u32 {
        let request_settings = Default::default();
        let settings = QuerySettings {
            request_settings: &request_settings,
            protocol_version: PlatformVersion::latest(),
            verified_protocol_version: 0,
            prove: true,
        };
        let request: GetEpochsInfoRequest = epochs_query(None, count, true)
            .query(&settings)
            .expect("encode the epochs info request");
        match request.version {
            Some(Version::V0(v0)) => v0.count,
            None => panic!("the epochs info request has no version"),
        }
    }

    #[test]
    fn should_request_the_sdk_default_page_when_count_is_zero() {
        assert_eq!(requested_count(0), DEFAULT_EPOCH_QUERY_LIMIT);
    }

    #[test]
    fn should_request_a_nonzero_count_unchanged() {
        assert_eq!(requested_count(7), 7);
    }

    #[test]
    fn test_get_epochs_info_null_handle() {
        unsafe {
            let result =
                dash_sdk_system_get_epochs_info(std::ptr::null(), std::ptr::null(), 10, true);
            assert!(!result.error.is_null());
        }
    }

    #[test]
    fn test_get_epochs_info_with_start() {
        let handle = create_mock_sdk_handle();
        unsafe {
            let _result = dash_sdk_system_get_epochs_info(
                handle,
                CString::new("100").unwrap().as_ptr(),
                10,
                true,
            );
            // Result depends on mock implementation
            crate::test_utils::test_utils::destroy_mock_sdk_handle(handle);
        }
    }
}
