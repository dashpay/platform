//! Emergency switch reads: where every switch stands, and the evonodes' flips of one. Each
//! returns JSON written by [`super::json`].

use super::json::{SwitchFlipJson, SwitchSnapshotJson};
use super::required_switch;
use crate::decision_proposal::{json_result, sdk_wrapper};
use crate::types::SDKHandle;
use crate::voting::masternode_vote::pro_tx_hash_from_wire_order;
use crate::{DashSDKResult, FFIError};
use dash_sdk::platform::emergency_switches::{EmergencySwitchFlips, EmergencySwitchFlipsQuery};
use dash_sdk::platform::Fetch;
use std::ffi::c_char;

/// Where every emergency switch stands, as of the block that answered the read
/// (`Sdk::emergency_switch_snapshot`).
///
/// Lists every switch that exists at the protocol version of that block, in id order: the
/// block's version, not the one the SDK spoke when the read started, so the first read of an
/// SDK that has not learned the network's version yet lists every switch too. When the block's
/// version is newer than this SDK knows, it lists the switches of the newest version the SDK
/// knows, so a switch the network added later is not listed. A switch nobody has voted on is
/// listed with the default status (nothing flipped, not paused, not off). On a network below
/// protocol version 16 the read fails: the network refuses the query.
///
/// # Parameters
/// * `sdk_handle` - Handle to the SDK instance.
///
/// # Returns
/// A JSON object: the block that answered, and one object per switch:
///
/// ```json
/// {"protocolVersion": 16, "blockHeight": 1234, "blockTimeMs": 1800000000000,
///  "switches": [{"emergencySwitch": "stopTransfersToCore", "id": 0,
///    "flippedEvonodes": 120, "totalEvonodes": 450, "pauseTiersFired": 1,
///    "pausedUntilMs": 1800003600000, "paused": true, "offSinceMs": null, "off": false}]}
/// ```
///
/// `protocolVersion`, `blockHeight` and `blockTimeMs` describe the block whose statuses these
/// are, from the response metadata verified with the proof; `blockTimeMs` is milliseconds
/// since the Unix epoch. `emergencySwitch` is the switch's camelCase name, the name the other
/// emergency switch functions take. `flippedEvonodes` and `totalEvonodes` are the counts the
/// status was last advanced with. `pauseTiersFired` counts the pause tiers spent: fired, or
/// all of them once the switch turned off, which starts no pause. `pausedUntilMs` and
/// `offSinceMs` are milliseconds since the Unix epoch, null when the switch was never paused
/// or is not off; `pausedUntilMs` stays set after its pause has ended. `paused` and `off` say
/// what the switch does to its feature at `blockTimeMs`, as rs-dpp's
/// `EmergencySwitchStatus::effect_at` decides it, the time check tx decides a pause against:
/// `paused` means the feature resumes at `pausedUntilMs`, and is false once `off` is true. No
/// caller compares `pausedUntilMs` with its own clock. Free the string with
/// `dash_sdk_string_free`.
///
/// # Safety
/// - `sdk_handle` must be a valid pointer to an initialized `SDKHandle`.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_emergency_switches_get(
    sdk_handle: *const SDKHandle,
) -> DashSDKResult {
    json_result(switches_get_inner(sdk_handle).map(Some))
}

unsafe fn switches_get_inner(sdk_handle: *const SDKHandle) -> Result<SwitchSnapshotJson, FFIError> {
    let wrapper = sdk_wrapper(sdk_handle)?;
    let snapshot = wrapper
        .runtime
        .block_on(wrapper.sdk.emergency_switch_snapshot())?;
    Ok(SwitchSnapshotJson::new(&snapshot))
}

/// One page of the evonodes' flips of an emergency switch, in pro_tx_hash order. An evonode
/// that withdrew its flip is still listed, with `flipped` false.
///
/// # Parameters
/// * `sdk_handle` - Handle to the SDK instance.
/// * `switch_name` - The switch's camelCase name, as `dash_sdk_emergency_switches_get` writes
///   it (for example `"stopTransfersToCore"`).
/// * `start_after_pro_tx_hash` - Null for the first page, or a pointer to the 32-byte
///   pro_tx_hash of the last flip of the previous page, in wire order: the bytes the
///   `proTxHash` hex of that flip decodes to, the same orientation
///   `dash_sdk_emergency_switch_vote` takes. They are reversed here.
/// * `limit` - The most flips to return; 0 for the SDK's default (100).
///
/// # Returns
/// A JSON array, `[]` when nobody has flipped the switch:
///
/// ```json
/// [{"proTxHash": "<64 hex chars>", "flipped": true, "changes": 1}]
/// ```
///
/// `proTxHash` is the hex of the evonode's pro_tx_hash in wire order, the orientation every
/// pro_tx_hash argument of this FFI takes (NOT the hex Core displays, which is its reverse).
/// `changes` counts how many times the evonode changed its flip. A page shorter than the
/// limit is the last. Free the string with `dash_sdk_string_free`.
///
/// # Safety
/// - `sdk_handle` must be a valid pointer to an initialized `SDKHandle`.
/// - `switch_name` must be a valid pointer to a NUL-terminated string, and
///   `start_after_pro_tx_hash` null or a pointer to 32 readable bytes, for the duration of the
///   call.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_emergency_switch_flips_get(
    sdk_handle: *const SDKHandle,
    switch_name: *const c_char,
    start_after_pro_tx_hash: *const u8,
    limit: u16,
) -> DashSDKResult {
    json_result(flips_get_inner(sdk_handle, switch_name, start_after_pro_tx_hash, limit).map(Some))
}

unsafe fn flips_get_inner(
    sdk_handle: *const SDKHandle,
    switch_name: *const c_char,
    start_after_pro_tx_hash: *const u8,
    limit: u16,
) -> Result<Vec<SwitchFlipJson>, FFIError> {
    let wrapper = sdk_wrapper(sdk_handle)?;
    let switch = required_switch(switch_name)?;
    let mut query = EmergencySwitchFlipsQuery::new(switch);
    if !start_after_pro_tx_hash.is_null() {
        query = query.after(pro_tx_hash_from_wire_order(start_after_pro_tx_hash)?.to_buffer());
    }
    if limit > 0 {
        query = query.with_limit(limit);
    }
    let flips = wrapper
        .runtime
        .block_on(EmergencySwitchFlips::fetch(&wrapper.sdk, query))?
        .unwrap_or_default();
    Ok(flips
        .0
        .iter()
        .map(|(pro_tx_hash, flip)| SwitchFlipJson::new(pro_tx_hash, flip))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_utils::test_utils::{create_mock_sdk_handle, destroy_mock_sdk_handle};
    use crate::{dash_sdk_error_free, DashSDKErrorCode};
    use std::ffi::CString;

    /// `result` failed with `InvalidParameter`; its error is freed.
    unsafe fn assert_invalid_parameter(result: DashSDKResult) {
        assert!(result.data.is_null());
        assert!(!result.error.is_null());
        let code = (*result.error).code;
        dash_sdk_error_free(result.error);
        assert_eq!(code, DashSDKErrorCode::InvalidParameter);
    }

    /// Both reads refuse a null SDK handle, and the flips a null or unknown switch name,
    /// before anything reaches the network.
    #[test]
    fn should_refuse_missing_or_malformed_arguments_before_any_request() {
        let handle = create_mock_sdk_handle();
        let switch = CString::new("platformAddressSpends").expect("no NUL");
        let unknown = CString::new("stopEverything").expect("no NUL");
        let pro_tx_hash = [1u8; 32];
        unsafe {
            assert_invalid_parameter(dash_sdk_emergency_switches_get(std::ptr::null()));
            assert_invalid_parameter(dash_sdk_emergency_switch_flips_get(
                std::ptr::null(),
                switch.as_ptr(),
                std::ptr::null(),
                0,
            ));
            for switch_name in [std::ptr::null(), unknown.as_ptr()] {
                assert_invalid_parameter(dash_sdk_emergency_switch_flips_get(
                    handle,
                    switch_name,
                    pro_tx_hash.as_ptr(),
                    10,
                ));
            }
            destroy_mock_sdk_handle(handle);
        }
    }
}
