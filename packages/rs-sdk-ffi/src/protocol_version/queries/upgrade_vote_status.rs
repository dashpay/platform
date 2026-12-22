use crate::types::SDKHandle;
use crate::{DashSDKError, DashSDKErrorCode, DashSDKResult, DashSDKResultDataType, FFIError};
use dash_sdk::dpp::dashcore::ProTxHash;
use dash_sdk::platform::{FetchMany, LimitQuery};
use dash_sdk::query_types::MasternodeProtocolVote;
use std::ffi::{c_char, c_void, CStr, CString};

/// Fetches protocol version upgrade vote status
///
/// # Parameters
/// * `sdk_handle` - Handle to the SDK instance
/// * `start_pro_tx_hash` - Starting masternode pro_tx_hash (hex-encoded, optional)
/// * `count` - Number of vote entries to retrieve; 0 asks for the SDK's default page of
///   100 entries, as in the other FFI reads
///
/// # Returns
/// * JSON array of masternode protocol version votes or null if not found
/// * Error message if operation fails
///
/// # Safety
/// - `sdk_handle` must be a valid, non-null pointer to an initialized `SDKHandle`.
/// - `start_pro_tx_hash` may be null (meaning no start); when non-null it must be a valid pointer to a
///   NUL-terminated C string containing a hex-encoded 32-byte hash and remain valid for the duration of the call.
/// - `count` is passed by value; no references are retained.
/// - On success, the returned `DashSDKResult` may contain a heap-allocated C string which the caller must free
///   using the SDK's free routine. It may also contain no data (null pointer).
/// - All pointers must reference readable memory; invalid pointers result in undefined behavior.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_protocol_version_get_upgrade_vote_status(
    sdk_handle: *const SDKHandle,
    start_pro_tx_hash: *const c_char,
    count: u32,
) -> DashSDKResult {
    match get_protocol_version_upgrade_vote_status(sdk_handle, start_pro_tx_hash, count) {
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
        // Preserve the typed `dash_sdk::Error` classification (network /
        // timeout / etc.) instead of flattening everything to InternalError.
        // A transient DAPI transport failure (e.g. an evonode serving an
        // expired TLS certificate) is a NetworkError, not an internal bug, and
        // the UI should label it as such rather than "Internal Error".
        Err(e) => DashSDKResult {
            data_type: DashSDKResultDataType::NoData,
            data: std::ptr::null_mut(),
            error: Box::into_raw(Box::new(DashSDKError::from(e))),
        },
    }
}

fn get_protocol_version_upgrade_vote_status(
    sdk_handle: *const SDKHandle,
    start_pro_tx_hash: *const c_char,
    count: u32,
) -> Result<Option<String>, FFIError> {
    // Check for null pointer
    if sdk_handle.is_null() {
        return Err(FFIError::InvalidState("SDK handle is null".to_string()));
    }

    let rt = crate::runtime::BigStackRuntime::new_isolated()
        .map_err(|e| FFIError::InternalError(format!("Failed to create Tokio runtime: {}", e)))?;

    let wrapper = unsafe { &*(sdk_handle as *const crate::sdk::SDKWrapper) };
    let sdk = wrapper.sdk.clone();

    rt.block_on(async move {
        let start_hash = if start_pro_tx_hash.is_null() {
            None
        } else {
            let start_hash_str = unsafe {
                CStr::from_ptr(start_pro_tx_hash).to_str().map_err(|e| {
                    FFIError::InvalidParameter(format!("Invalid UTF-8 in start pro_tx_hash: {}", e))
                })?
            };
            let bytes = hex::decode(start_hash_str).map_err(|e| {
                FFIError::InvalidParameter(format!("Failed to decode start pro_tx_hash: {}", e))
            })?;
            let hash_bytes: [u8; 32] = bytes.try_into().map_err(|_| {
                FFIError::InvalidParameter("start_pro_tx_hash must be exactly 32 bytes".to_string())
            })?;
            Some(ProTxHash::from(hash_bytes))
        };

        let query = vote_status_query(start_hash, count);

        // Propagate the `dash_sdk::Error` unchanged via `?` so the FFI error
        // converter classifies it (NetworkError, Timeout, ...). Returning a
        // pre-formatted String here would erase that classification.
        let votes = MasternodeProtocolVote::fetch_many(&sdk, query).await?;

        if votes.is_empty() {
            return Ok(None);
        }

        let votes_json: Vec<String> = votes
            .iter()
            .filter_map(|(pro_tx_hash, vote_opt)| {
                vote_opt.as_ref().map(|vote| {
                    format!(
                        r#"{{"pro_tx_hash":"{}","version":{}}}"#,
                        hex::encode(pro_tx_hash),
                        vote.voted_version
                    )
                })
            })
            .collect();

        Ok(Some(format!("[{}]", votes_json.join(","))))
    })
}

/// The SDK query for `count` vote entries from `start`. A `count` of 0 means no count was
/// given, so the SDK sends its default page: the node refuses an explicit count of 0.
fn vote_status_query(start: Option<ProTxHash>, count: u32) -> LimitQuery<Option<ProTxHash>> {
    LimitQuery {
        query: start,
        limit: if count == 0 { None } else { Some(count) },
        start_info: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_utils::test_utils::create_mock_sdk_handle;
    use dash_sdk::dapi_grpc::platform::v0::get_protocol_version_upgrade_vote_status_request::Version;
    use dash_sdk::dapi_grpc::platform::v0::GetProtocolVersionUpgradeVoteStatusRequest;
    use dash_sdk::dpp::version::PlatformVersion;
    use dash_sdk::platform::query::DEFAULT_NODES_VOTING_LIMIT;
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
        let request: GetProtocolVersionUpgradeVoteStatusRequest = vote_status_query(None, count)
            .query(&settings)
            .expect("encode the vote status request");
        match request.version {
            Some(Version::V0(v0)) => v0.count,
            None => panic!("the vote status request has no version"),
        }
    }

    #[test]
    fn should_request_the_sdk_default_page_when_count_is_zero() {
        assert_eq!(requested_count(0), DEFAULT_NODES_VOTING_LIMIT);
    }

    #[test]
    fn should_request_a_nonzero_count_unchanged() {
        assert_eq!(requested_count(7), 7);
    }

    #[test]
    fn test_get_protocol_version_upgrade_vote_status_null_handle() {
        unsafe {
            let result = dash_sdk_protocol_version_get_upgrade_vote_status(
                std::ptr::null(),
                std::ptr::null(),
                10,
            );
            assert!(!result.error.is_null());
        }
    }

    #[test]
    fn test_get_protocol_version_upgrade_vote_status() {
        let handle = create_mock_sdk_handle();
        unsafe {
            let _result =
                dash_sdk_protocol_version_get_upgrade_vote_status(handle, std::ptr::null(), 10);
            // Result depends on mock implementation
            crate::test_utils::test_utils::destroy_mock_sdk_handle(handle);
        }
    }
}
