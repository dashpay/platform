use crate::types::SDKHandle;
use crate::{DashSDKError, DashSDKErrorCode, DashSDKResult, DashSDKResultDataType};
use dash_sdk::dpp::block::epoch::EpochIndex;
use dash_sdk::dpp::dashcore::ProTxHash;
use dash_sdk::platform::{FetchMany, ProposerBlockCountByIdsQuery};
use dash_sdk::query_types::ProposerBlockCountById;
use std::ffi::{c_char, c_void, CStr, CString};

/// Fetches proposed epoch blocks by evonode IDs
///
/// # Parameters
/// * `sdk_handle` - Handle to the SDK instance
/// * `epoch` - Epoch index; 0 is the first epoch. There is no value for "the current epoch":
///   take its index from `dash_sdk_system_get_current_epoch`
/// * `ids_json` - JSON array of hex-encoded evonode pro_tx_hash IDs
///
/// # Returns
/// * JSON array of evonode proposed block counts or null if not found
/// * Error message if operation fails
///
/// # Safety
/// - `sdk_handle` and `ids_json` must be valid pointers; `ids_json` must point to a NUL-terminated C string with a JSON array of hex IDs.
/// - Pointers must remain valid for the duration of the call.
/// - On success, returns a C string pointer inside `DashSDKResult`; caller must free it using SDK routines.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_evonode_get_proposed_epoch_blocks_by_ids(
    sdk_handle: *const SDKHandle,
    epoch: u32,
    ids_json: *const c_char,
) -> DashSDKResult {
    match get_evonodes_proposed_epoch_blocks_by_ids(sdk_handle, epoch, ids_json) {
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

fn get_evonodes_proposed_epoch_blocks_by_ids(
    sdk_handle: *const SDKHandle,
    epoch: u32,
    ids_json: *const c_char,
) -> Result<Option<String>, String> {
    if sdk_handle.is_null() {
        return Err("SDK handle is null".to_string());
    }

    if ids_json.is_null() {
        return Err("IDs JSON is null".to_string());
    }

    let rt = crate::runtime::BigStackRuntime::new_isolated()
        .map_err(|e| format!("Failed to create Tokio runtime: {}", e))?;

    let ids_str = unsafe {
        CStr::from_ptr(ids_json)
            .to_str()
            .map_err(|e| format!("Invalid UTF-8 in IDs: {}", e))?
    };
    let wrapper = unsafe { &*(sdk_handle as *const crate::sdk::SDKWrapper) };
    let sdk = wrapper.sdk.clone();

    let epoch = EpochIndex::try_from(epoch)
        .map_err(|_| format!("Epoch must be in 0..={}, got {epoch}", EpochIndex::MAX))?;

    rt.block_on(async move {
        // Parse IDs JSON array
        let ids_array: Vec<String> = serde_json::from_str(ids_str)
            .map_err(|e| format!("Failed to parse IDs JSON: {}", e))?;

        let pro_tx_hashes: Result<Vec<ProTxHash>, String> = ids_array
            .into_iter()
            .map(|hex_str| {
                let bytes = hex::decode(&hex_str)
                    .map_err(|e| format!("Failed to decode pro_tx_hash: {}", e))?;
                let hash_bytes: [u8; 32] = bytes
                    .try_into()
                    .map_err(|_| "Pro_tx_hash must be exactly 32 bytes".to_string())?;
                Ok(ProTxHash::from(hash_bytes))
            })
            .collect();

        let pro_tx_hashes = pro_tx_hashes?;

        let query = ProposerBlockCountByIdsQuery {
            epoch: Some(epoch),
            pro_tx_hashes,
        };

        match ProposerBlockCountById::fetch_many(&sdk, query).await {
            Ok(block_counts) => {
                if block_counts.0.is_empty() {
                    return Ok(None);
                }

                let block_counts_json: Vec<String> = block_counts
                    .0
                    .iter()
                    .map(|(pro_tx_hash, count)| {
                        format!(
                            r#"{{"pro_tx_hash":"{}","count":{}}}"#,
                            hex::encode(pro_tx_hash),
                            count
                        )
                    })
                    .collect();

                Ok(Some(format!("[{}]", block_counts_json.join(","))))
            }
            Err(e) => Err(format!(
                "Failed to fetch evonodes proposed epoch blocks by IDs: {}",
                e
            )),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sdk::SDKWrapper;
    use crate::test_utils::test_utils::create_mock_sdk_handle;
    use dash_sdk::query_types::ProposerBlockCounts;

    #[test]
    fn test_get_evonodes_proposed_epoch_blocks_by_ids_null_handle() {
        unsafe {
            let result = dash_sdk_evonode_get_proposed_epoch_blocks_by_ids(
                std::ptr::null(),
                0,
                CString::new(
                    r#"["0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"]"#,
                )
                .unwrap()
                .as_ptr(),
            );
            assert!(!result.error.is_null());
        }
    }

    #[test]
    fn test_get_evonodes_proposed_epoch_blocks_by_ids_null_ids() {
        let handle = create_mock_sdk_handle();
        unsafe {
            let result =
                dash_sdk_evonode_get_proposed_epoch_blocks_by_ids(handle, 0, std::ptr::null());
            assert!(!result.error.is_null());
            crate::test_utils::test_utils::destroy_mock_sdk_handle(handle);
        }
    }

    #[test]
    fn should_ask_for_epoch_zero_as_the_first_epoch() {
        let node = ProTxHash::from([0xab; 32]);
        let mut wrapper = Box::new(SDKWrapper::new_mock());
        tokio::runtime::Runtime::new()
            .expect("create setup runtime")
            .block_on(async {
                wrapper
                    .sdk
                    .mock()
                    .expect_fetch_many::<_, ProposerBlockCountById, _, _>(
                        (0, vec![node]),
                        Some(ProposerBlockCounts::from_iter([(
                            node,
                            Some(ProposerBlockCountById(7)),
                        )])),
                    )
                    .await
                    .expect("register the counts of epoch 0");
            });
        let handle = Box::into_raw(wrapper) as *mut SDKHandle;
        let ids = CString::new(format!(r#"["{}"]"#, "ab".repeat(32))).expect("no NUL");
        let json = get_evonodes_proposed_epoch_blocks_by_ids(handle, 0, ids.as_ptr());
        crate::test_utils::test_utils::destroy_mock_sdk_handle(handle);
        assert_eq!(
            json.expect("answered").expect("some counts"),
            format!(r#"[{{"pro_tx_hash":"{}","count":7}}]"#, "ab".repeat(32))
        );
    }
}
