//! What a node can be asked about contracts with code.

use super::required_json;
use crate::decision_proposal::{
    json_result, required_identifier, required_str, sdk_wrapper, string_result,
};
use crate::types::SDKHandle;
use crate::{DashSDKResult, FFIError};
use dash_sdk::dpp::platform_value::string_encoding::Encoding;
use dash_sdk::platform::smart_contracts::{
    token_holder_id, SmartContractQuery, SmartContractQueryResult,
};
use dash_sdk::platform::Fetch;
use serde_json::Value as JsonValue;
use std::ffi::c_char;

/// Asks a node about contracts with code. The answer is proved.
///
/// # Parameters
/// * `sdk_handle` - Handle to the SDK instance.
/// * `query_json` - The question, an object tagged by its `$type`:
///
/// | `$type` | members beside it | answer |
/// |---|---|---|
/// | `state` | `contractId` | the versions that run and wait, and whether the code may run |
/// | `versions` | `contractId`, `startAfter`?, `limit`? | versions by number |
/// | `modules` | `contractId`, `codeHashes` | modules by hash |
/// | `credits` | `contractId`, `buckets` | credits by bucket |
/// | `buckets` | `contractId`, `startAfter`?, `limit`? | names of buckets |
/// | `receipts` | `contractId`, `receiptIds` | receipts by id |
/// | `jobs` | `contractId`, `startAfter`?, `limit`? | scheduled calls by id |
/// | `job` | `contractId`, `jobId` | one scheduled call |
/// | `polls` | `pollIds` | polls by id |
/// | `openPolls` | `kind`, `startAfter`?, `limit`? | `[{"inFavour", "pollId"}]` |
/// | `pollVotes` | `pollId`, `startAfter`?, `limit`? | votes by evonode |
/// | `pollVote` | `pollId`, `proTxHash` | the vote of one evonode |
///
/// `limit` is 100 when it is missing. `kind` is `versionReady` or `networkAction`.
///
/// # Returns
/// The answer as JSON. No data for a `state`, `job` or `pollVote` that does not exist; a
/// `null` under its key for a module, receipt or poll that does not. Free the string with
/// `dash_sdk_string_free`.
///
/// # Safety
/// - `sdk_handle` must be a valid pointer to an initialized `SDKHandle`.
/// - `query_json` must be a valid pointer to a NUL-terminated string for the duration of the
///   call.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_smart_contract_query(
    sdk_handle: *const SDKHandle,
    query_json: *const c_char,
) -> DashSDKResult {
    json_result(query_inner(sdk_handle, query_json))
}

unsafe fn query_inner(
    sdk_handle: *const SDKHandle,
    query_json: *const c_char,
) -> Result<Option<JsonValue>, FFIError> {
    let wrapper = sdk_wrapper(sdk_handle)?;
    let query: SmartContractQuery = required_json(query_json, "query_json")?;
    let answer = wrapper
        .runtime
        .block_on(SmartContractQueryResult::fetch(&wrapper.sdk, query))?;
    let json = serde_json::to_value(answer)?;
    Ok((!json.is_null()).then_some(json))
}

/// The id the tokens of a contract's bucket are held under, base58: what the token balance
/// functions take in place of an identity's id. The tokens of the main bucket are held under
/// the contract's own id.
///
/// # Returns
/// The id. Free the string with `dash_sdk_string_free`.
///
/// # Safety
/// `contract_id` (base58) and `bucket` must be valid pointers to NUL-terminated strings for the
/// duration of the call.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_smart_contract_token_holder_id(
    contract_id: *const c_char,
    bucket: *const c_char,
) -> DashSDKResult {
    string_result((|| {
        let contract_id = required_identifier(contract_id, "contract_id")?;
        let bucket = required_str(bucket, "bucket")?;
        Ok(Some(
            token_holder_id(contract_id, bucket).to_string(Encoding::Base58),
        ))
    })())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_utils::test_utils::{
        create_mock_sdk_handle, create_mock_sdk_handle_at_latest_version, destroy_mock_sdk_handle,
    };
    use crate::{dash_sdk_error_free, dash_sdk_string_free, DashSDKErrorCode};
    use dash_sdk::dpp::prelude::Identifier;
    use dash_sdk::dpp::smart_contract::state::ContractExecutionStateV0;
    use std::ffi::{CStr, CString};

    unsafe fn json_of(result: DashSDKResult) -> Option<JsonValue> {
        assert!(result.error.is_null());
        if result.data.is_null() {
            return None;
        }
        let text = result.data as *mut c_char;
        let json = serde_json::from_slice(CStr::from_ptr(text).to_bytes()).expect("JSON");
        dash_sdk_string_free(text);
        Some(json)
    }

    #[test]
    fn should_answer_a_question_and_return_no_data_for_what_does_not_exist() {
        let handle = create_mock_sdk_handle_at_latest_version();
        let wrapper = unsafe { &mut *(handle as *mut crate::sdk::SDKWrapper) };
        let id = |byte| Identifier::new([byte; 32]);
        let active = ContractExecutionStateV0 {
            active_version: Some(1),
            ..Default::default()
        };
        for (contract_id, state) in [(id(1), None), (id(2), Some(active.into()))] {
            let query = SmartContractQuery::State { contract_id };
            let answer = SmartContractQueryResult::State(state);
            wrapper
                .runtime
                .block_on(async {
                    wrapper
                        .sdk
                        .mock()
                        .expect_fetch(query, Some(answer))
                        .await
                        .map(|_| ())
                })
                .expect("expects the query");
            let query = CString::new(format!(
                r#"{{"$type":"state","contractId":"{}"}}"#,
                contract_id.to_string(Encoding::Base58)
            ))
            .expect("no NUL");
            let json = unsafe { json_of(dash_sdk_smart_contract_query(handle, query.as_ptr())) };
            let active_version = json.map(|state| state["activeVersion"].clone());
            assert_eq!(active_version, (contract_id == id(2)).then(|| 1.into()));
        }
        destroy_mock_sdk_handle(handle);
    }

    #[test]
    fn should_refuse_missing_or_malformed_arguments_before_any_request() {
        let handle = create_mock_sdk_handle();
        let query = CString::new(r#"{"$type":"polls","pollIds":[]}"#).expect("no NUL");
        let unknown = CString::new(r#"{"$type":"everything"}"#).expect("no NUL");
        unsafe {
            for result in [
                dash_sdk_smart_contract_query(std::ptr::null(), query.as_ptr()),
                dash_sdk_smart_contract_query(handle, std::ptr::null()),
                dash_sdk_smart_contract_query(handle, unknown.as_ptr()),
                dash_sdk_smart_contract_token_holder_id(std::ptr::null(), query.as_ptr()),
                dash_sdk_smart_contract_token_holder_id(query.as_ptr(), query.as_ptr()),
            ] {
                assert!(result.data.is_null());
                assert_eq!((*result.error).code, DashSDKErrorCode::InvalidParameter);
                dash_sdk_error_free(result.error);
            }
            destroy_mock_sdk_handle(handle);
        }
    }
}
