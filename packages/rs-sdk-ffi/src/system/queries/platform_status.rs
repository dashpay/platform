//! Platform status query

use crate::types::SDKHandle;
use crate::{DashSDKError, DashSDKErrorCode, DashSDKResult, DashSDKResultDataType};
use dash_sdk::dpp::block::extended_epoch_info::v0::ExtendedEpochInfoV0Getters;
use dash_sdk::dpp::block::extended_epoch_info::ExtendedEpochInfo;
use dash_sdk::platform::fetch_current_no_parameters::FetchCurrent;
#[cfg(test)]
use std::ffi::CStr;
use std::ffi::CString;
#[cfg(test)]
use std::os::raw::c_char;
use std::os::raw::c_void;

/// Get the Platform status as a JSON object:
/// `{"version","network","blockHeight","coreHeight"}`.
///
/// `version` is the protocol version of the current epoch. `blockHeight` is the height of the
/// Platform block the answering node proved the epoch at, its latest one, and `coreHeight` the
/// chain-locked Core height of that block. Both are signed by the block's quorum with the
/// proof. When no current epoch can be proved the call fails: no height is made up.
///
/// # Safety
/// - `sdk_handle` must be a valid pointer to an initialized SDKHandle.
/// - The returned C string pointer (on success) must be freed by the caller using the SDK's free routine.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_get_platform_status(
    sdk_handle: *const SDKHandle,
) -> DashSDKResult {
    match get_platform_status(sdk_handle) {
        Ok(json) => {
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

fn get_platform_status(sdk_handle: *const SDKHandle) -> Result<String, String> {
    if sdk_handle.is_null() {
        return Err("SDK handle is null".to_string());
    }

    let rt = crate::runtime::BigStackRuntime::new_isolated()
        .map_err(|e| format!("Failed to create Tokio runtime: {}", e))?;

    let wrapper = unsafe { &*(sdk_handle as *const crate::sdk::SDKWrapper) };
    let sdk = wrapper.sdk.clone();

    let network_str = sdk.network.to_string();

    rt.block_on(async move {
        match ExtendedEpochInfo::fetch_current_with_metadata(&sdk).await {
            Ok((epoch, metadata)) => {
                let json = format!(
                    r#"{{"version":{},"network":"{}","blockHeight":{},"coreHeight":{}}}"#,
                    // The current epoch's protocol version, straight off the
                    // verified proof — not a hard-coded guess.
                    epoch.protocol_version(),
                    network_str,
                    metadata.height,
                    metadata.core_chain_locked_height
                );
                Ok(json)
            }
            Err(e) => Err(format!("Failed to fetch platform status: {}", e)),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sdk::SDKWrapper;
    use crate::test_utils::test_utils::{create_mock_sdk_handle, destroy_mock_sdk_handle};
    use crate::types::SDKHandle;
    use dash_sdk::dpp::block::extended_epoch_info::v0::ExtendedEpochInfoV0;
    use dash_sdk::platform::types::epoch::EpochQuery;
    use dash_sdk::platform::LimitQuery;
    use dash_sdk::query_types::ExtendedEpochInfos;

    const MOCK_EPOCH_BLOCK_HEIGHT: u64 = 1234;
    const MOCK_EPOCH_CORE_HEIGHT: u32 = 567;
    const MOCK_CURRENT_BLOCK_HEIGHT: u64 = 9876;
    const MOCK_CURRENT_CORE_HEIGHT: u32 = 890;

    /// Mock SDK handle that can answer `ExtendedEpochInfo::fetch_current`.
    ///
    /// `fetch_current` issues two proved queries — a genesis probe, then a
    /// two-epoch ascending confirmation from the epoch the mock reports in
    /// response metadata (0) — so both have to be registered or the call fails
    /// with an unmatched-expectation error.
    fn create_mock_sdk_handle_with_current_epoch() -> *mut SDKHandle {
        create_mock_sdk_handle_answering(None)
    }

    /// The same, with `confirmed` as the answer of the second query when given.
    fn create_mock_sdk_handle_answering(confirmed: Option<ExtendedEpochInfos>) -> *mut SDKHandle {
        let mut wrapper = Box::new(SDKWrapper::new_mock());

        let epoch = ExtendedEpochInfo::from(ExtendedEpochInfoV0 {
            index: 0,
            first_block_time: 0,
            first_block_height: MOCK_EPOCH_BLOCK_HEIGHT,
            first_core_block_height: MOCK_EPOCH_CORE_HEIGHT,
            fee_multiplier_permille: 0,
            protocol_version: dash_sdk::dpp::version::LATEST_VERSION,
        });

        // Registering expectations is async, and the FFI entry point below spins
        // up its own runtime and blocks on it, so this runtime must be gone by
        // the time it runs.
        let setup_runtime = tokio::runtime::Runtime::new().expect("create setup runtime");
        setup_runtime.block_on(async {
            wrapper
                .sdk
                .mock()
                // Only the second query, which proves the current epoch, is answered at the
                // current height
                .set_response_height(MOCK_CURRENT_BLOCK_HEIGHT - 1)
                .set_response_height_for_many::<_, ExtendedEpochInfo, _, ExtendedEpochInfos>(
                    LimitQuery {
                        query: EpochQuery::ascending_from(0),
                        limit: Some(2),
                        start_info: None,
                    },
                    MOCK_CURRENT_BLOCK_HEIGHT,
                )
                .set_response_core_chain_locked_height(MOCK_CURRENT_CORE_HEIGHT);
            wrapper
                .sdk
                .mock()
                .expect_fetch::<ExtendedEpochInfo, _>(
                    LimitQuery {
                        query: EpochQuery::genesis(),
                        limit: Some(1),
                        start_info: None,
                    },
                    Some(epoch.clone()),
                )
                .await
                .expect("register epoch probe expectation");
            wrapper
                .sdk
                .mock()
                .expect_fetch_many::<_, ExtendedEpochInfo, _, ExtendedEpochInfos>(
                    LimitQuery {
                        query: EpochQuery::ascending_from(0),
                        limit: Some(2),
                        start_info: None,
                    },
                    Some(
                        confirmed
                            .unwrap_or_else(|| ExtendedEpochInfos::from_iter([(0, Some(epoch))])),
                    ),
                )
                .await
                .expect("register epoch confirmation expectation");
        });
        drop(setup_runtime);

        Box::into_raw(wrapper) as *mut SDKHandle
    }

    #[test]
    fn test_get_platform_status_null_handle() {
        unsafe {
            let result = dash_sdk_get_platform_status(std::ptr::null());
            assert!(!result.error.is_null());
        }
    }

    /// With both `fetch_current` queries answered, the FFI entry point must
    /// report the fetched epoch's protocol version and the heights of the block that
    /// answered, not those of the epoch's first block.
    #[test]
    fn test_get_platform_status() {
        let handle = create_mock_sdk_handle_with_current_epoch();
        unsafe {
            let result = dash_sdk_get_platform_status(handle);

            assert!(result.error.is_null(), "platform status must succeed");
            assert_eq!(result.data_type, DashSDKResultDataType::String);
            assert!(!result.data.is_null());

            let json = CStr::from_ptr(result.data as *const c_char)
                .to_str()
                .expect("utf-8 json")
                .to_string();
            assert!(
                json.contains(&format!(r#""blockHeight":{}"#, MOCK_CURRENT_BLOCK_HEIGHT)),
                "unexpected json: {json}"
            );
            assert!(
                json.contains(&format!(r#""coreHeight":{}"#, MOCK_CURRENT_CORE_HEIGHT)),
                "unexpected json: {json}"
            );
            assert!(
                json.contains(&format!(
                    r#""version":{}"#,
                    dash_sdk::dpp::version::LATEST_VERSION
                )),
                "the reported version must come from the fetched epoch: {json}"
            );

            let _ = CString::from_raw(result.data as *mut c_char);
            destroy_mock_sdk_handle(handle);
        }
    }

    /// Without expectations the mock cannot answer the epoch queries, so the
    /// call must surface an error.
    #[test]
    fn test_get_platform_status_without_epoch_expectations_errors() {
        let handle = create_mock_sdk_handle();
        unsafe {
            let result = dash_sdk_get_platform_status(handle);
            assert!(!result.error.is_null());
            assert_eq!(result.data_type, DashSDKResultDataType::NoData);
            destroy_mock_sdk_handle(handle);
        }
    }

    /// A node whose hinted epoch is not proved as started leaves the current epoch unknown.
    #[test]
    fn should_fail_instead_of_reporting_zero_heights_when_no_current_epoch_is_proved() {
        let handle = create_mock_sdk_handle_answering(Some(ExtendedEpochInfos::from_iter([])));
        unsafe {
            let result = dash_sdk_get_platform_status(handle);
            assert!(!result.error.is_null());
            assert_eq!(result.data_type, DashSDKResultDataType::NoData);
            destroy_mock_sdk_handle(handle);
        }
    }
}
