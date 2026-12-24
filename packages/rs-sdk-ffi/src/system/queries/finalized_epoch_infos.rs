//! `dash_sdk_system_get_finalized_epoch_infos`: the finalized epochs, read with a proof from
//! Platform's own finalized epoch query.
//!
//! `dash_sdk_system_get_epochs_info` reads another record, the one written when an epoch
//! starts: it lists the running epoch too, and has no block count, fee totals or proposers.

use super::blocks::{json_result, sdk_wrapper};
use crate::types::SDKHandle;
use crate::{DashSDKResult, FFIError};
use dash_sdk::dpp::block::epoch::EpochIndex;
use dash_sdk::dpp::block::finalized_epoch_info::v0::getters::FinalizedEpochInfoGettersV0;
use dash_sdk::dpp::block::finalized_epoch_info::v1::getters::FinalizedEpochInfoGettersV1;
use dash_sdk::dpp::block::finalized_epoch_info::FinalizedEpochInfo;
use dash_sdk::dpp::fee::epoch::GENESIS_EPOCH_INDEX;
use dash_sdk::platform::types::finalized_epoch::{FinalizedEpochInfos, FinalizedEpochQuery};
use dash_sdk::platform::{FetchMany, DEFAULT_EPOCH_QUERY_LIMIT};
use serde_json::{json, Value as JsonValue};
use std::ffi::{c_char, CStr};

/// Fetches the finalized epochs among `count` consecutive epochs.
///
/// An epoch is finalized once it has ended and Platform has recorded what it paid out, so the
/// running epoch is never in the answer, and an epoch of the range that is not finalized is
/// left out: the answer can hold fewer epochs than `count`.
///
/// # Parameters
/// * `sdk_handle` - Handle to the SDK instance
/// * `start_epoch` - Index of the first epoch in decimal. Null starts at epoch 0 when
///   `ascending`, and is refused otherwise: take the index from
///   `dash_sdk_system_get_current_epoch`
/// * `count` - How many consecutive epochs to look at; 0 asks for the SDK's default of 100,
///   the most the node accepts
/// * `ascending` - Whether the range runs up from `start_epoch`, oldest first, or down from it,
///   newest first
///
/// # Returns
/// A JSON array, `[]` when no epoch of the range is finalized, free it with
/// `dash_sdk_string_free`:
///
/// ```json
/// [{"index": 1, "first_block_time": 1700000000000, "first_block_height": 41,
///   "first_core_block_height": 4997, "fee_multiplier_permille": 1000,
///   "protocol_version": 16, "total_blocks_in_epoch": 120,
///   "next_epoch_start_core_block_height": 5100, "total_processing_fees": 1,
///   "total_distributed_storage_fees": 2, "total_created_storage_fees": 3,
///   "core_block_rewards": 4, "total_distributed_archive_fees": 5,
///   "total_created_archive_fees": 6,
///   "block_proposers": [{"pro_tx_hash": "<hex>", "count": 7}]}]
/// ```
///
/// The first six keys are those of `dash_sdk_system_get_epochs_info`. Fees and rewards are
/// credits. The archive fees are 0 for an epoch finalized before protocol version 16.
///
/// # Safety
/// - `sdk_handle` must be a valid pointer to an initialized `SDKHandle`.
/// - `start_epoch` may be null; when non-null it must be a valid pointer to a NUL-terminated
///   string for the duration of the call.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_system_get_finalized_epoch_infos(
    sdk_handle: *const SDKHandle,
    start_epoch: *const c_char,
    count: u32,
    ascending: bool,
) -> DashSDKResult {
    json_result(get_finalized_epoch_infos(
        sdk_handle,
        start_epoch,
        count,
        ascending,
    ))
}

unsafe fn get_finalized_epoch_infos(
    sdk_handle: *const SDKHandle,
    start_epoch: *const c_char,
    count: u32,
    ascending: bool,
) -> Result<JsonValue, FFIError> {
    let wrapper = sdk_wrapper(sdk_handle)?;
    let query = finalized_epochs_query(read_start_epoch(start_epoch)?, count, ascending)?;
    let epochs = wrapper
        .runtime
        .try_block_on(FinalizedEpochInfo::fetch_many(&wrapper.sdk, query))??;
    Ok(finalized_epochs_json(epochs, ascending))
}

/// # Safety
/// `start_epoch` must be null or point to a NUL-terminated string.
unsafe fn read_start_epoch(start_epoch: *const c_char) -> Result<Option<EpochIndex>, FFIError> {
    if start_epoch.is_null() {
        return Ok(None);
    }
    CStr::from_ptr(start_epoch)
        .to_str()
        .ok()
        .and_then(|text| text.parse().ok())
        .map(Some)
        .ok_or_else(|| {
            FFIError::InvalidParameter(format!(
                "start_epoch must be an epoch index in 0..={}",
                EpochIndex::MAX
            ))
        })
}

/// The query for `count` epochs from `start`. A `count` of 0 means no count was given.
fn finalized_epochs_query(
    start: Option<EpochIndex>,
    count: u32,
    ascending: bool,
) -> Result<FinalizedEpochQuery, FFIError> {
    let start = match start {
        Some(start) => start,
        None if ascending => GENESIS_EPOCH_INDEX,
        None => {
            return Err(FFIError::InvalidParameter(
                "start_epoch is required to read finalized epochs newest first".to_string(),
            ))
        }
    };
    let count = if count == 0 {
        DEFAULT_EPOCH_QUERY_LIMIT
    } else {
        count
    };
    Ok(FinalizedEpochQuery::page(start, count, ascending))
}

fn finalized_epochs_json(epochs: FinalizedEpochInfos, ascending: bool) -> JsonValue {
    let mut epochs: Vec<_> = epochs
        .into_iter()
        .filter_map(|(index, info)| info.map(|info| (index, info)))
        .collect();
    epochs.sort_by_key(|(index, _)| *index);
    if !ascending {
        epochs.reverse();
    }
    epochs
        .iter()
        .map(|(index, info)| finalized_epoch_json(*index, info))
        .collect()
}

fn finalized_epoch_json(index: EpochIndex, info: &FinalizedEpochInfo) -> JsonValue {
    json!({
        "index": index,
        "first_block_time": info.first_block_time(),
        "first_block_height": info.first_block_height(),
        "first_core_block_height": info.first_core_block_height(),
        "fee_multiplier_permille": info.fee_multiplier_permille(),
        "protocol_version": info.protocol_version(),
        "total_blocks_in_epoch": info.total_blocks_in_epoch(),
        "next_epoch_start_core_block_height": info.next_epoch_start_core_block_height(),
        "total_processing_fees": info.total_processing_fees(),
        "total_distributed_storage_fees": info.total_distributed_storage_fees(),
        "total_created_storage_fees": info.total_created_storage_fees(),
        "core_block_rewards": info.core_block_rewards(),
        "total_distributed_archive_fees": info.total_distributed_archive_fees(),
        "total_created_archive_fees": info.total_created_archive_fees(),
        "block_proposers": info
            .block_proposers()
            .iter()
            .map(|(pro_tx_hash, count)| {
                json!({"pro_tx_hash": hex::encode(pro_tx_hash), "count": count})
            })
            .collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sdk::SDKWrapper;
    use crate::test_utils::test_utils::{create_mock_sdk_handle, destroy_mock_sdk_handle};
    use crate::types::{dash_sdk_string_free, DashSDKResultDataType};
    use crate::{dash_sdk_error_free, DashSDKErrorCode};
    use dash_sdk::dpp::block::finalized_epoch_info::v1::FinalizedEpochInfoV1;
    use dash_sdk::dpp::prelude::Identifier;
    use std::collections::BTreeMap;
    use std::ffi::CString;

    fn finalized(first_block_height: u64) -> FinalizedEpochInfo {
        FinalizedEpochInfo::V1(FinalizedEpochInfoV1 {
            first_block_time: 1_700_000_000_000,
            first_block_height,
            total_blocks_in_epoch: 40,
            first_core_block_height: 4243,
            next_epoch_start_core_block_height: 4274,
            total_processing_fees: 1,
            total_distributed_storage_fees: 2,
            total_created_storage_fees: 3,
            core_block_rewards: u64::MAX,
            block_proposers: BTreeMap::from([(Identifier::new([0xab; 32]), 7)]),
            fee_multiplier_permille: 1000,
            protocol_version: 16,
            total_distributed_archive_fees: 5,
            total_created_archive_fees: 6,
        })
    }

    /// What the FFI answers for epochs 0 and 1 finalized and epoch 2 running.
    fn answered(start: Option<&str>, count: u32, ascending: bool) -> JsonValue {
        let mut wrapper = Box::new(SDKWrapper::new_mock());
        let query = finalized_epochs_query(
            start.map(|start| start.parse().expect("an epoch index")),
            count,
            ascending,
        )
        .expect("a valid query");
        tokio::runtime::Runtime::new()
            .expect("create setup runtime")
            .block_on(async {
                wrapper
                    .sdk
                    .mock()
                    .expect_fetch_many::<_, FinalizedEpochInfo, _, FinalizedEpochInfos>(
                        query,
                        Some(FinalizedEpochInfos::from_iter([
                            (0, Some(finalized(1))),
                            (1, Some(finalized(41))),
                        ])),
                    )
                    .await
                    .expect("register the finalized epochs");
            });
        let handle = Box::into_raw(wrapper) as *mut SDKHandle;
        let start = start.map(|start| CString::new(start).expect("no NUL"));
        unsafe {
            let result = dash_sdk_system_get_finalized_epoch_infos(
                handle,
                start.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
                count,
                ascending,
            );
            destroy_mock_sdk_handle(handle);
            assert!(result.error.is_null());
            assert_eq!(result.data_type, DashSDKResultDataType::String);
            let text = result.data as *mut c_char;
            let json = serde_json::from_slice(CStr::from_ptr(text).to_bytes()).expect("JSON");
            dash_sdk_string_free(text);
            json
        }
    }

    fn indexes(epochs: &JsonValue) -> Vec<u64> {
        epochs
            .as_array()
            .expect("an array")
            .iter()
            .map(|epoch| epoch["index"].as_u64().expect("an index"))
            .collect()
    }

    #[test]
    fn should_write_every_field_of_a_finalized_epoch() {
        let epochs = answered(None, 0, true);
        assert_eq!(indexes(&epochs), [0, 1]);
        assert_eq!(
            epochs[1],
            json!({
                "index": 1,
                "first_block_time": 1_700_000_000_000u64,
                "first_block_height": 41,
                "first_core_block_height": 4243,
                "fee_multiplier_permille": 1000,
                "protocol_version": 16,
                "total_blocks_in_epoch": 40,
                "next_epoch_start_core_block_height": 4274,
                "total_processing_fees": 1,
                "total_distributed_storage_fees": 2,
                "total_created_storage_fees": 3,
                "core_block_rewards": u64::MAX,
                "total_distributed_archive_fees": 5,
                "total_created_archive_fees": 6,
                "block_proposers": [{"pro_tx_hash": "ab".repeat(32), "count": 7}],
            })
        );
    }

    #[test]
    fn should_list_the_newest_epoch_first_when_descending() {
        assert_eq!(indexes(&answered(Some("2"), 3, false)), [1, 0]);
    }

    /// The error code and message of a call that must be refused.
    fn refused(
        handle: *const SDKHandle,
        start: Option<&str>,
        ascending: bool,
    ) -> (DashSDKErrorCode, String) {
        let start = start.map(|start| CString::new(start).expect("no NUL"));
        unsafe {
            let result = dash_sdk_system_get_finalized_epoch_infos(
                handle,
                start.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
                1,
                ascending,
            );
            assert!(!result.error.is_null());
            let message = CStr::from_ptr((*result.error).message)
                .to_str()
                .expect("UTF-8")
                .to_string();
            let code = (*result.error).code;
            dash_sdk_error_free(result.error);
            (code, message)
        }
    }

    #[test]
    fn should_refuse_what_names_no_epoch() {
        let handle = create_mock_sdk_handle();
        for (start, ascending, reason) in [
            (None, false, "newest first"),
            (Some("-1"), true, "epoch index"),
            (Some("65536"), true, "epoch index"),
            (Some("latest"), true, "epoch index"),
        ] {
            let (code, message) = refused(handle, start, ascending);
            assert_eq!(code, DashSDKErrorCode::InvalidParameter);
            assert!(message.contains(reason), "{message}");
        }
        destroy_mock_sdk_handle(handle);
    }

    #[test]
    fn should_refuse_a_null_sdk_handle() {
        let (code, _) = refused(std::ptr::null(), None, true);
        assert_eq!(code, DashSDKErrorCode::InvalidParameter);
    }
}
