//! JNI exports for read-only Platform queries: identities, DPNS names,
//! data contracts, documents. All payloads are JSON strings produced by
//! `rs-sdk-ffi`; parsing happens on the Kotlin side. The two
//! `propertyConstraints` exports and the property type shorthand expansion
//! read a contract the caller already holds and make no network call.
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.QueriesNative`.

use crate::decision_proposals::{read_optional_cstring, to_unsigned};
use crate::destinations::{decode_rows, parse_address_rows};
use crate::narrow::{jint_u16, jint_u32, jint_u8};
use crate::results::{
    throw_sdk_error, unwrap_address_info, unwrap_address_info_map, unwrap_handle,
    unwrap_identity_balance_map, unwrap_string,
};
use crate::support::{guard, read_jcstring, throw_sdk_exception, JCStringError};
use jni::objects::{JByteArray, JClass, JObject, JObjectArray, JString};
use jni::sys::{jboolean, jint, jlong, jobjectArray, jstring};
use jni::JNIEnv;
use rs_sdk_ffi::{
    dash_sdk_add_known_contracts, dash_sdk_address_fetch_info, dash_sdk_addresses_fetch_infos,
    dash_sdk_calculate_token_id, dash_sdk_contested_resource_get_identity_votes,
    dash_sdk_contested_resource_get_resources, dash_sdk_contested_resource_get_vote_state,
    dash_sdk_contested_resource_get_voters_for_identity, dash_sdk_contract_group_get_info,
    dash_sdk_data_contract_check_property_constraints, dash_sdk_data_contract_destroy,
    dash_sdk_data_contract_fetch, dash_sdk_data_contract_fetch_json,
    dash_sdk_data_contract_fetch_result_free, dash_sdk_data_contract_fetch_with_serialization,
    dash_sdk_data_contract_get_property_constraints,
    dash_sdk_data_contract_json_expand_property_type_shorthands,
    dash_sdk_data_contracts_fetch_by_range, dash_sdk_document_action_fee_quote,
    dash_sdk_document_average, dash_sdk_document_count, dash_sdk_document_fetch_history,
    dash_sdk_document_search, dash_sdk_document_sum, dash_sdk_dpns_check_availability,
    dash_sdk_dpns_get_usernames, dash_sdk_dpns_normalize_username, dash_sdk_dpns_resolve,
    dash_sdk_dpns_search, dash_sdk_evonode_get_proposed_epoch_blocks_by_ids,
    dash_sdk_evonode_get_proposed_epoch_blocks_by_range, dash_sdk_group_get_action_signers,
    dash_sdk_group_get_actions, dash_sdk_group_get_info, dash_sdk_identities_fetch_balances,
    dash_sdk_identities_fetch_contract_keys, dash_sdk_identity_fetch,
    dash_sdk_identity_fetch_balance, dash_sdk_identity_fetch_balance_and_revision,
    dash_sdk_identity_fetch_by_non_unique_public_key_hash,
    dash_sdk_identity_fetch_by_public_key_hash, dash_sdk_identity_fetch_contract_nonce,
    dash_sdk_identity_fetch_keys_remaining_budgets, dash_sdk_identity_fetch_nonce,
    dash_sdk_identity_fetch_public_keys, dash_sdk_identity_fetch_token_balances,
    dash_sdk_protocol_version_get_upgrade_state, dash_sdk_protocol_version_get_upgrade_vote_status,
    dash_sdk_refresh_protocol_version, dash_sdk_system_get_current_epoch,
    dash_sdk_system_get_current_quorums_info, dash_sdk_system_get_epochs_info,
    dash_sdk_system_get_path_elements, dash_sdk_system_get_prefunded_specialized_balance,
    dash_sdk_system_get_total_credits_in_platform, dash_sdk_token_get_contract_info,
    dash_sdk_token_get_direct_purchase_prices,
    dash_sdk_token_get_perpetual_distribution_last_claim,
    dash_sdk_token_get_pre_programmed_distributions, dash_sdk_token_get_statuses,
    dash_sdk_token_get_total_supply, dash_sdk_voting_get_vote_polls_by_end_date,
    DashSDKDocumentHistoryFilter, DashSDKDocumentSearchParams, DataContractHandle, SDKHandle,
};
use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::ptr;

/// Convert a nullable JString into an owned CString: `Ok(None)` for JVM
/// null. An unreadable or malformed string, or one with an interior NUL,
/// throws and returns `Err(())`, so a filter or cursor is never dropped or
/// rewritten silently.
pub(crate) fn opt_c_string(
    env: &mut JNIEnv,
    value: &JString,
    field: &str,
) -> Result<Option<CString>, ()> {
    if value.is_null() {
        return Ok(None);
    }
    match read_jcstring(env, value) {
        Ok(c) => Ok(Some(c)),
        Err(JCStringError::InteriorNul) => {
            throw_sdk_exception(env, 1, &format!("{field} contained an interior NUL"));
            Err(())
        }
        Err(e) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, &format!("{field} {e}"));
            Err(())
        }
    }
}

fn c_ptr(opt: &Option<CString>) -> *const c_char {
    opt.as_ref().map_or(ptr::null(), |s| s.as_ptr())
}

/// Copy a required Java `byte[]` into an owned buffer that outlives the FFI
/// call; throws + returns None for a null or unreadable array.
fn read_bytes(env: &mut JNIEnv, arr: &JByteArray, field: &str) -> Option<Vec<u8>> {
    if arr.is_null() {
        throw_sdk_exception(env, 1, &format!("{field} was null"));
        return None;
    }
    match env.convert_byte_array(arr) {
        Ok(bytes) => Some(bytes),
        Err(_) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, &format!("{field} byte[] was invalid"));
            None
        }
    }
}

/// Read a required 32-byte id from a Java `byte[]`; throws + returns None
/// on the wrong length or a JNI error.
fn read_id32(env: &mut JNIEnv, arr: &JByteArray, field: &str) -> Option<[u8; 32]> {
    let bytes = read_bytes(env, arr, field)?;
    match <[u8; 32]>::try_from(bytes.as_slice()) {
        Ok(id) => Some(id),
        Err(_) => {
            throw_sdk_exception(
                env,
                1,
                &format!("{field} must be 32 bytes, got {}", bytes.len()),
            );
            None
        }
    }
}

/// Shorthand for the guard + required-string preamble every query shares.
macro_rules! require_cstr {
    ($env:expr, $val:expr, $field:expr) => {
        match opt_c_string($env, &$val, $field) {
            Ok(Some(s)) => s,
            Err(()) => return ptr::null_mut(),
            Ok(None) => {
                throw_sdk_exception($env, 1, &format!("{} was null", $field));
                return ptr::null_mut();
            }
        }
    };
}

/// Fetch an identity as JSON. Returns null if the identity does not exist.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_identityFetch(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    identity_id: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let id = require_cstr!(env, identity_id, "identityId");
        let result = unsafe { dash_sdk_identity_fetch(sdk as *const SDKHandle, id.as_ptr()) };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Fetch an identity's balance in credits, as a decimal string. Null if the
/// identity does not exist.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_identityFetchBalance(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    identity_id: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let id = require_cstr!(env, identity_id, "identityId");
        let result =
            unsafe { dash_sdk_identity_fetch_balance(sdk as *const SDKHandle, id.as_ptr()) };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// What is left of the budgets of the given keys of an identity (protocol version
/// 14), as a JSON object keyed by key id: `{"5": "1000", "6": null}`. A budgeted key
/// maps to the credits left, as a decimal string; a key without a budget, or that the
/// identity does not have, maps to null. `keyIds` is a JVM `int[]` of at least one id,
/// each the bit pattern of a `u32` key id.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_identityFetchKeysRemainingBudgets(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    identity_id: JString,
    key_ids: jni::objects::JIntArray,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let id = require_cstr!(env, identity_id, "identityId");
        let key_ids: Vec<u32> = match env.get_array_length(&key_ids) {
            Ok(len) if len > 0 => {
                let mut buf = vec![0i32; len as usize];
                if env.get_int_array_region(&key_ids, 0, &mut buf).is_err() {
                    let _ = env.exception_clear();
                    throw_sdk_exception(env, 1, "keyIds could not be read");
                    return ptr::null_mut();
                }
                // Each id is the `u32` key id's bit pattern, as Room stores it, so an id past
                // `i32::MAX` arrives negative and is read back as the same `u32`.
                buf.into_iter().map(|i| i as u32).collect()
            }
            _ => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 1, "keyIds must hold at least one key id");
                return ptr::null_mut();
            }
        };
        let result = unsafe {
            dash_sdk_identity_fetch_keys_remaining_budgets(
                sdk as *const SDKHandle,
                id.as_ptr(),
                key_ids.as_ptr(),
                key_ids.len(),
            )
        };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Resolve a DPNS name to its identity record (JSON), or null if unregistered.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_dpnsResolve(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    name: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let name = require_cstr!(env, name, "name");
        let result = unsafe { dash_sdk_dpns_resolve(sdk as *const SDKHandle, name.as_ptr()) };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Check DPNS label availability; returns a JSON availability object.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_dpnsCheckAvailability(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    label: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let label = require_cstr!(env, label, "label");
        let result =
            unsafe { dash_sdk_dpns_check_availability(sdk as *const SDKHandle, label.as_ptr()) };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Homograph-normalize a DPNS label (`oxford` -> `0xf0rd`), the form
/// Platform indexes names and contests under. No SDK handle, no network.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_dpnsNormalizeUsername(
    mut env: JNIEnv,
    _class: JClass,
    name: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let name = require_cstr!(env, name, "name");
        let result = unsafe { dash_sdk_dpns_normalize_username(name.as_ptr()) };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// DPNS usernames owned by an identity (JSON array).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_dpnsGetUsernames(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    identity_id: JString,
    limit: jint,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let id = require_cstr!(env, identity_id, "identityId");
        let result = unsafe {
            dash_sdk_dpns_get_usernames(sdk as *const SDKHandle, id.as_ptr(), limit.max(0) as u32)
        };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Search DPNS names by prefix (JSON array).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_dpnsSearch(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    prefix: JString,
    limit: jint,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let prefix = require_cstr!(env, prefix, "prefix");
        let result = unsafe {
            dash_sdk_dpns_search(
                sdk as *const SDKHandle,
                prefix.as_ptr(),
                limit.max(0) as u32,
            )
        };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Fetch a data contract as JSON. Null if the contract does not exist.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_dataContractFetchJson(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    contract_id: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let id = require_cstr!(env, contract_id, "contractId");
        let result =
            unsafe { dash_sdk_data_contract_fetch_json(sdk as *const SDKHandle, id.as_ptr()) };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Fetch a data contract and return an opaque handle for document queries.
/// Must be released with [`Java_org_dashfoundation_dashsdk_ffi_QueriesNative_dataContractDestroy`].
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_dataContractFetch(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    contract_id: JString,
) -> jlong {
    guard(&mut env, 0, |env| {
        let id = match opt_c_string(env, &contract_id, "contractId") {
            Ok(Some(s)) => s,
            Err(()) => return 0,
            Ok(None) => {
                throw_sdk_exception(env, 1, "contractId was null");
                return 0;
            }
        };
        let result = unsafe { dash_sdk_data_contract_fetch(sdk as *const SDKHandle, id.as_ptr()) };
        unsafe { unwrap_handle(env, result) }
    })
}

/// Release a data contract handle from `dataContractFetch`. Safe on 0.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_dataContractDestroy(
    mut env: JNIEnv,
    _class: JClass,
    handle: jlong,
) {
    guard(&mut env, (), |_| unsafe {
        dash_sdk_data_contract_destroy(handle as *mut DataContractHandle)
    });
}

/// One page of every data contract, in ascending contract id order, as a JSON
/// array of `{"id", "dataContract"}` objects. `startAfter`/`startAt` (base58
/// contract id) may be null and are mutually exclusive; `limit` 0 means the
/// default page size. With `idsOnly` every `dataContract` field is null.
/// Returns JSON, or null.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_dataContractsFetchByRange(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    limit: jint,
    start_after: JString,
    start_at: JString,
    ids_only: jboolean,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Ok(after) = opt_c_string(env, &start_after, "startAfter") else {
            return ptr::null_mut();
        };
        let Ok(at) = opt_c_string(env, &start_at, "startAt") else {
            return ptr::null_mut();
        };
        let result = unsafe {
            dash_sdk_data_contracts_fetch_by_range(
                sdk as *const SDKHandle,
                limit.max(0) as u32,
                c_ptr(&after),
                c_ptr(&at),
                ids_only != 0,
            )
        };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Search documents of a type; returns the JSON object
/// `{"documents":[…],"total_count":n}`.
/// `whereJson`/`orderByJson`/`startAfter` may be null. `startAfter` is the
/// base58 id of the last document of the previous page.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_documentSearch(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    contract_handle: jlong,
    document_type: JString,
    where_json: JString,
    order_by_json: JString,
    limit: jint,
    start_at: jint,
    start_after: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let doc_type = require_cstr!(env, document_type, "documentType");
        let Ok(where_c) = opt_c_string(env, &where_json, "whereJson") else {
            return ptr::null_mut();
        };
        let Ok(order_c) = opt_c_string(env, &order_by_json, "orderByJson") else {
            return ptr::null_mut();
        };
        let Ok(start_after_c) = opt_c_string(env, &start_after, "startAfter") else {
            return ptr::null_mut();
        };
        let params = DashSDKDocumentSearchParams {
            data_contract_handle: contract_handle as *const DataContractHandle,
            document_type: doc_type.as_ptr(),
            where_json: c_ptr(&where_c),
            order_by_json: c_ptr(&order_c),
            limit: limit.max(0) as u32,
            start_at: start_at.max(0) as u32,
            start_after: c_ptr(&start_after_c),
        };
        let result = unsafe { dash_sdk_document_search(sdk as *const SDKHandle, &params) };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Count documents (optionally grouped); returns a JSON result object.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_documentCount(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    contract_handle: jlong,
    document_type: JString,
    where_json: JString,
    order_by_json: JString,
    group_by_json: JString,
    limit: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let doc_type = require_cstr!(env, document_type, "documentType");
        let Ok(where_c) = opt_c_string(env, &where_json, "whereJson") else {
            return ptr::null_mut();
        };
        let Ok(order_c) = opt_c_string(env, &order_by_json, "orderByJson") else {
            return ptr::null_mut();
        };
        let Ok(group_c) = opt_c_string(env, &group_by_json, "groupByJson") else {
            return ptr::null_mut();
        };
        let result = unsafe {
            dash_sdk_document_count(
                sdk as *const SDKHandle,
                contract_handle as *const DataContractHandle,
                doc_type.as_ptr(),
                c_ptr(&where_c),
                c_ptr(&order_c),
                c_ptr(&group_c),
                limit,
            )
        };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Read a page of a keep-history document's revision history with its
/// lifecycle block; returns the JSON object `dash_sdk_document_fetch_history`
/// produces. `filter` is the `DashSDKDocumentHistoryFilter` discriminant
/// (0 start-at time, 1 start-after cursor, 2 start-at revision, 3 single
/// revision); `time_ms` and `revision` are read according to it, and `limit`
/// zero takes the server default. Negative numbers are rejected before the
/// unsigned conversion.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_documentHistory(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    contract_id: JString,
    document_type: JString,
    document_id: JString,
    filter: jint,
    time_ms: jlong,
    revision: jlong,
    limit: jint,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let filter = match filter {
            0 => DashSDKDocumentHistoryFilter::HistoryStartAtTime,
            1 => DashSDKDocumentHistoryFilter::HistoryStartAfter,
            2 => DashSDKDocumentHistoryFilter::HistoryStartAtRevision,
            3 => DashSDKDocumentHistoryFilter::HistoryRevision,
            _ => {
                throw_sdk_exception(env, 1, "unknown document history filter");
                return ptr::null_mut();
            }
        };
        if time_ms < 0 || revision < 0 || limit < 0 {
            throw_sdk_exception(
                env,
                1,
                "history time, revision and limit must be non-negative",
            );
            return ptr::null_mut();
        }
        let contract_c = require_cstr!(env, contract_id, "contractId");
        let doc_type = require_cstr!(env, document_type, "documentType");
        let doc_id = require_cstr!(env, document_id, "documentId");
        let result = unsafe {
            dash_sdk_document_fetch_history(
                sdk as *const SDKHandle,
                contract_c.as_ptr(),
                doc_type.as_ptr(),
                doc_id.as_ptr(),
                filter as u32,
                time_ms as u64,
                revision as u64,
                limit as u32,
            )
        };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Sum a numeric document property; returns a JSON result object.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_documentSum(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    contract_handle: jlong,
    document_type: JString,
    sum_property: JString,
    where_json: JString,
    order_by_json: JString,
    group_by_json: JString,
    limit: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let doc_type = require_cstr!(env, document_type, "documentType");
        let property = require_cstr!(env, sum_property, "sumProperty");
        let Ok(where_c) = opt_c_string(env, &where_json, "whereJson") else {
            return ptr::null_mut();
        };
        let Ok(order_c) = opt_c_string(env, &order_by_json, "orderByJson") else {
            return ptr::null_mut();
        };
        let Ok(group_c) = opt_c_string(env, &group_by_json, "groupByJson") else {
            return ptr::null_mut();
        };
        let result = unsafe {
            dash_sdk_document_sum(
                sdk as *const SDKHandle,
                contract_handle as *const DataContractHandle,
                doc_type.as_ptr(),
                property.as_ptr(),
                c_ptr(&where_c),
                c_ptr(&order_c),
                c_ptr(&group_c),
                limit,
            )
        };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Average a numeric document property; returns a JSON result object.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_documentAverage(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    contract_handle: jlong,
    document_type: JString,
    sum_property: JString,
    where_json: JString,
    order_by_json: JString,
    group_by_json: JString,
    limit: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let doc_type = require_cstr!(env, document_type, "documentType");
        let property = require_cstr!(env, sum_property, "sumProperty");
        let Ok(where_c) = opt_c_string(env, &where_json, "whereJson") else {
            return ptr::null_mut();
        };
        let Ok(order_c) = opt_c_string(env, &order_by_json, "orderByJson") else {
            return ptr::null_mut();
        };
        let Ok(group_c) = opt_c_string(env, &group_by_json, "groupByJson") else {
            return ptr::null_mut();
        };
        let result = unsafe {
            dash_sdk_document_average(
                sdk as *const SDKHandle,
                contract_handle as *const DataContractHandle,
                doc_type.as_ptr(),
                property.as_ptr(),
                c_ptr(&where_c),
                c_ptr(&order_c),
                c_ptr(&group_c),
                limit,
            )
        };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Compute the canonical base58 token id for a data-contract id + token
/// position. Pure computation — no SDK handle, no network. Returns the
/// base58 token-id string, or null after throwing on a malformed contract
/// id. Backs the proven-balance row keying (`ProvenBalances`) and the
/// token-action permission screen's live-balance lookups.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_calculateTokenId(
    mut env: JNIEnv,
    _class: JClass,
    contract_id: JString,
    position: jint,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let contract = require_cstr!(env, contract_id, "contractId");
        let Some(pos) = jint_u16(env, position, "position") else {
            return ptr::null_mut();
        };
        let result = unsafe { dash_sdk_calculate_token_id(contract.as_ptr(), pos) };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Fetch an identity's balances for the given `token_ids` (a
/// comma-separated list of base58 token ids). Returns a JSON object
/// `{"<base58_tokenId>": <u64_balance>, ...}`, or null after throwing.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_identityFetchTokenBalances(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    identity_id: JString,
    token_ids: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let id = require_cstr!(env, identity_id, "identityId");
        let ids = require_cstr!(env, token_ids, "tokenIds");
        let result = unsafe {
            dash_sdk_identity_fetch_token_balances(
                sdk as *const SDKHandle,
                id.as_ptr(),
                ids.as_ptr(),
            )
        };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Fetch on-chain status flags for the given `token_ids` (comma-separated
/// base58). Returns a JSON object `{"<base58_tokenId>": {"paused": bool},
/// ...}`, or null after throwing. Backs the pause-flag reconciliation in
/// the token-action permission screen.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_tokenGetStatuses(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    token_ids: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let ids = require_cstr!(env, token_ids, "tokenIds");
        let result = unsafe { dash_sdk_token_get_statuses(sdk as *const SDKHandle, ids.as_ptr()) };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Fetch the data-contract locator for a single base58 `token_id`.
/// Returns a JSON object `{"contract_id": "<base58>",
/// "token_contract_position": <u16>}`, null if the token is unknown, or
/// null after throwing on error. Backs the token contract-info fallback in
/// the tokens list.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_tokenGetContractInfo(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    token_id: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let id = require_cstr!(env, token_id, "tokenId");
        let result =
            unsafe { dash_sdk_token_get_contract_info(sdk as *const SDKHandle, id.as_ptr()) };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

// ── Identity: keys, revision, nonce, by-pubkey-hash, batch balances ──────

/// Fetch an identity's public keys as a JSON object keyed by key id; `{}` for
/// an identity Platform does not hold.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_identityFetchPublicKeys(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    identity_id: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let id = require_cstr!(env, identity_id, "identityId");
        let result =
            unsafe { dash_sdk_identity_fetch_public_keys(sdk as *const SDKHandle, id.as_ptr()) };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Fetch an identity's balance + revision as a JSON object. Null if absent.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_identityFetchBalanceAndRevision(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    identity_id: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let id = require_cstr!(env, identity_id, "identityId");
        let result = unsafe {
            dash_sdk_identity_fetch_balance_and_revision(sdk as *const SDKHandle, id.as_ptr())
        };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Fetch the identity that owns a unique public-key hash (hex). JSON, or
/// null if none.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_identityFetchByPublicKeyHash(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    public_key_hash: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let hash = require_cstr!(env, public_key_hash, "publicKeyHash");
        let result = unsafe {
            dash_sdk_identity_fetch_by_public_key_hash(sdk as *const SDKHandle, hash.as_ptr())
        };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Fetch identities sharing a non-unique public-key hash (hex). Returns a
/// JSON array; `startAfter` (base58 identity id) may be null for the first
/// page.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_identityFetchByNonUniquePublicKeyHash(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    public_key_hash: JString,
    start_after: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let hash = require_cstr!(env, public_key_hash, "publicKeyHash");
        let Ok(start) = opt_c_string(env, &start_after, "startAfter") else {
            return ptr::null_mut();
        };
        let result = unsafe {
            dash_sdk_identity_fetch_by_non_unique_public_key_hash(
                sdk as *const SDKHandle,
                hash.as_ptr(),
                c_ptr(&start),
            )
        };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Fetch balances for many identities. `identityIds` is a flat `byte[]` of
/// `n * 32` bytes (each 32-byte id concatenated); Kotlin decodes base58 ids
/// to raw bytes. Returns a JSON array
/// `[{"identityIdHex":..,"balance":..,"found":..}]`, or null after throwing.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_identitiesFetchBalances(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    identity_ids: JByteArray,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let bytes = match env.convert_byte_array(&identity_ids) {
            Ok(b) => b,
            Err(_) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 1, "identityIds byte[] was null/invalid");
                return ptr::null_mut();
            }
        };
        if bytes.len() % 32 != 0 {
            throw_sdk_exception(
                env,
                1,
                &format!(
                    "identityIds length must be a multiple of 32, got {}",
                    bytes.len()
                ),
            );
            return ptr::null_mut();
        }
        let count = bytes.len() / 32;
        // SAFETY: `bytes` is `count * 32` bytes; reinterpreting as `count`
        // contiguous `[u8; 32]` is layout-compatible and the pointer stays
        // valid for the synchronous FFI call (the Vec outlives it).
        let ids_ptr = bytes.as_ptr() as *const [u8; 32];
        let result =
            unsafe { dash_sdk_identities_fetch_balances(sdk as *const SDKHandle, ids_ptr, count) };
        unsafe { unwrap_identity_balance_map(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

// ── Addresses ────────────────────────────────────────────────────────────

/// Fetch a single Platform address's balance + nonce. `address` is the
/// address in storage form (type byte then the hash: 21 bytes for P2PKH or
/// P2SH, 33 for P2PQKH or P2PQSH), passed whole; Rust decodes it and refuses
/// a malformed one. Returns a JSON object
/// `{"addressHex":..,"nonce":..,"balance":..,"found":..}`, or null after
/// throwing.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_addressFetchInfo(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    address: JByteArray,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let bytes = match env.convert_byte_array(&address) {
            Ok(b) => b,
            Err(_) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 1, "address byte[] was null/invalid");
                return ptr::null_mut();
            }
        };
        // SAFETY: `bytes` outlives the synchronous FFI call.
        let result = unsafe {
            dash_sdk_address_fetch_info(sdk as *const SDKHandle, bytes.as_ptr(), bytes.len())
        };
        unsafe { unwrap_address_info(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Fetch balance + nonce for many Platform addresses. Returns a JSON array of
/// per-address objects in input order, or null after throwing: code 1 for a
/// null or malformed `addresses` BLOB, the rs-sdk-ffi code for a refused
/// address or a failed query.
///
/// `addresses` layout (big-endian): `u32 rowCount` then per row
/// `u8 addressLen, u8[addressLen] address`, each address in storage form
/// (21 or 33 bytes, types may be mixed), as the typed destination rows frame
/// them. The frame reads no type byte; Rust decodes each address and refuses
/// a malformed one.
///
/// Renamed from `addressesFetchInfos` when its `addressLen` argument was
/// dropped: a JNI short symbol does not encode the arguments, so the new name
/// makes a stale native library fail with `UnsatisfiedLinkError` instead of
/// receiving mismatched arguments.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_addressesFetchInfosRows(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    addresses: JByteArray,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(rows) = decode_rows(env, &addresses, "addresses", parse_address_rows) else {
            return ptr::null_mut();
        };
        let ptrs: Vec<*const u8> = rows.iter().map(|row| row.as_ptr()).collect();
        let lengths: Vec<usize> = rows.iter().map(Vec::len).collect();
        // SAFETY: `rows`, `ptrs`, and `lengths` all outlive the call.
        let result = unsafe {
            dash_sdk_addresses_fetch_infos(
                sdk as *const SDKHandle,
                ptrs.as_ptr(),
                lengths.as_ptr(),
                rows.len(),
            )
        };
        unsafe { unwrap_address_info_map(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

// ── Contested resources / voting (read-only) ─────────────────────────────

/// Contested resources for a contract/document-type/index. `resultType` is
/// the rs-sdk-ffi u8 enum discriminant; the index-value JSON bounds and
/// `orderAscending` mirror the iOS query catalog. Returns JSON, or null.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_contestedResourcesGet(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    contract_id: JString,
    document_type_name: JString,
    index_name: JString,
    start_index_values_json: JString,
    end_index_values_json: JString,
    count: jint,
    order_ascending: jboolean,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let contract = require_cstr!(env, contract_id, "contractId");
        let doc_type = require_cstr!(env, document_type_name, "documentTypeName");
        let index = require_cstr!(env, index_name, "indexName");
        let Ok(start) = opt_c_string(env, &start_index_values_json, "startIndexValuesJson") else {
            return ptr::null_mut();
        };
        let Ok(end) = opt_c_string(env, &end_index_values_json, "endIndexValuesJson") else {
            return ptr::null_mut();
        };
        let result = unsafe {
            dash_sdk_contested_resource_get_resources(
                sdk as *const SDKHandle,
                contract.as_ptr(),
                doc_type.as_ptr(),
                index.as_ptr(),
                c_ptr(&start),
                c_ptr(&end),
                count.max(0) as u32,
                order_ascending != 0,
            )
        };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Vote state (contenders + tallies) for a contested resource. `indexValues`
/// is a JSON array of the index path values; `resultType` is the u8 enum
/// discriminant. Returns JSON, or null.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_contestedResourceVoteState(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    contract_id: JString,
    document_type_name: JString,
    index_name: JString,
    index_values_json: JString,
    result_type: jint,
    allow_include_locked_and_abstaining: jboolean,
    count: jint,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let contract = require_cstr!(env, contract_id, "contractId");
        let doc_type = require_cstr!(env, document_type_name, "documentTypeName");
        let index = require_cstr!(env, index_name, "indexName");
        let values = require_cstr!(env, index_values_json, "indexValuesJson");
        let result = unsafe {
            dash_sdk_contested_resource_get_vote_state(
                sdk as *const SDKHandle,
                contract.as_ptr(),
                doc_type.as_ptr(),
                index.as_ptr(),
                values.as_ptr(),
                result_type.clamp(0, u8::MAX as jint) as u8,
                allow_include_locked_and_abstaining != 0,
                count.max(0) as u32,
            )
        };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Voters who voted for a specific contestant on a contested resource.
/// Returns JSON, or null.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_contestedResourceVotersForIdentity(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    contract_id: JString,
    document_type_name: JString,
    index_name: JString,
    index_values_json: JString,
    contestant_id: JString,
    count: jint,
    order_ascending: jboolean,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let contract = require_cstr!(env, contract_id, "contractId");
        let doc_type = require_cstr!(env, document_type_name, "documentTypeName");
        let index = require_cstr!(env, index_name, "indexName");
        let values = require_cstr!(env, index_values_json, "indexValuesJson");
        let contestant = require_cstr!(env, contestant_id, "contestantId");
        let result = unsafe {
            dash_sdk_contested_resource_get_voters_for_identity(
                sdk as *const SDKHandle,
                contract.as_ptr(),
                doc_type.as_ptr(),
                index.as_ptr(),
                values.as_ptr(),
                contestant.as_ptr(),
                count.max(0) as u32,
                order_ascending != 0,
            )
        };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// One page of the contested-resource votes cast by an identity, starting after the vote poll
/// `startAfter` (base58, null for the first page). Returns JSON, or null.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_contestedResourceIdentityVotes(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    identity_id: JString,
    limit: jint,
    start_after: JString,
    order_ascending: jboolean,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let id = require_cstr!(env, identity_id, "identityId");
        let Some(start_after) = read_optional_cstring(env, &start_after, "startAfter") else {
            return ptr::null_mut();
        };
        let result = unsafe {
            dash_sdk_contested_resource_get_identity_votes(
                sdk as *const SDKHandle,
                id.as_ptr(),
                limit.max(0) as u32,
                c_ptr(&start_after),
                order_ascending != 0,
            )
        };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Vote polls whose end date falls in `[startTimeMs, endTimeMs]`. Bounds are
/// inclusive per the `*Included` flags. Returns JSON, or null.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_votingVotePollsByEndDate(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    start_time_ms: jlong,
    start_time_included: jboolean,
    end_time_ms: jlong,
    end_time_included: jboolean,
    limit: jint,
    ascending: jboolean,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let result = unsafe {
            dash_sdk_voting_get_vote_polls_by_end_date(
                sdk as *const SDKHandle,
                start_time_ms.max(0) as u64,
                start_time_included != 0,
                end_time_ms.max(0) as u64,
                end_time_included != 0,
                limit.max(0) as u32,
                ascending != 0,
            )
        };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

// ── Evonode ──────────────────────────────────────────────────────────────

/// Evonode proposed-block counts for an epoch, by pro-tx-hash list.
/// `idsJson` is a JSON array of pro-tx-hash strings. Returns JSON, or null.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_evonodeProposedEpochBlocksByIds(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    epoch: jint,
    ids_json: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let ids = require_cstr!(env, ids_json, "idsJson");
        let Some(epoch) = jint_u32(env, epoch, "epoch") else {
            return ptr::null_mut();
        };
        let result = unsafe {
            dash_sdk_evonode_get_proposed_epoch_blocks_by_ids(
                sdk as *const SDKHandle,
                epoch,
                ids.as_ptr(),
            )
        };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Evonode proposed-block counts for an epoch, paginated by range.
/// `startAfter`/`startAt` (pro-tx-hash) may be null. Returns JSON, or null.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_evonodeProposedEpochBlocksByRange(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    epoch: jint,
    limit: jint,
    start_after: JString,
    start_at: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Ok(after) = opt_c_string(env, &start_after, "startAfter") else {
            return ptr::null_mut();
        };
        let Ok(at) = opt_c_string(env, &start_at, "startAt") else {
            return ptr::null_mut();
        };
        let Some(epoch) = jint_u32(env, epoch, "epoch") else {
            return ptr::null_mut();
        };
        let Some(limit) = jint_u32(env, limit, "limit") else {
            return ptr::null_mut();
        };
        let result = unsafe {
            dash_sdk_evonode_get_proposed_epoch_blocks_by_range(
                sdk as *const SDKHandle,
                epoch,
                limit,
                c_ptr(&after),
                c_ptr(&at),
            )
        };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

// ── Protocol version ─────────────────────────────────────────────────────

/// Refresh the SDK's protocol version from the network (proven
/// `getEpochsInfo` ratchet — see `dash_sdk_refresh_protocol_version`) and
/// return the resulting version as a decimal string, or null after
/// throwing. Backs the protocol-version-gated shielded denomination picker
/// (Kotlin port of iOS `SDK.refreshProtocolVersion`).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_refreshProtocolVersion(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let result = unsafe { dash_sdk_refresh_protocol_version(sdk as *const SDKHandle) };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Protocol-version upgrade state (per-version vote counts) as JSON, or null.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_protocolVersionUpgradeState(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let result =
            unsafe { dash_sdk_protocol_version_get_upgrade_state(sdk as *const SDKHandle) };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Protocol-version upgrade vote status by evonode. `startProTxHash` may be
/// null. Returns JSON, or null.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_protocolVersionUpgradeVoteStatus(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    start_pro_tx_hash: JString,
    count: jint,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Ok(start) = opt_c_string(env, &start_pro_tx_hash, "startProTxHash") else {
            return ptr::null_mut();
        };
        let result = unsafe {
            dash_sdk_protocol_version_get_upgrade_vote_status(
                sdk as *const SDKHandle,
                c_ptr(&start),
                count.max(0) as u32,
            )
        };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

// ── System ───────────────────────────────────────────────────────────────

/// GroveDB path-elements query. `pathJson` is a JSON array of the path
/// segments and `keysJson` a JSON array of keys, which the native call
/// refuses to go without. Returns a JSON array of elements, or null after
/// throwing. Backs `GroveDBPathElementsView`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_systemGetPathElements(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    path_json: JString,
    keys_json: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let path = require_cstr!(env, path_json, "pathJson");
        let Ok(keys) = opt_c_string(env, &keys_json, "keysJson") else {
            return ptr::null_mut();
        };
        let result = unsafe {
            dash_sdk_system_get_path_elements(sdk as *const SDKHandle, path.as_ptr(), c_ptr(&keys))
        };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Prefunded specialized balance for a base58 id, as JSON. Null if absent.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_systemGetPrefundedSpecializedBalance(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    id: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let id = require_cstr!(env, id, "id");
        let result = unsafe {
            dash_sdk_system_get_prefunded_specialized_balance(sdk as *const SDKHandle, id.as_ptr())
        };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Total credits currently in Platform, as a decimal string. Null on error.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_systemGetTotalCreditsInPlatform(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let result =
            unsafe { dash_sdk_system_get_total_credits_in_platform(sdk as *const SDKHandle) };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Current quorums info as a JSON array, or null on error.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_systemGetCurrentQuorumsInfo(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let result = unsafe { dash_sdk_system_get_current_quorums_info(sdk as *const SDKHandle) };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Epochs info as a JSON array. `startEpoch` (decimal string) may be null,
/// which starts from epoch 0 when ascending (not from the current epoch: use
/// `systemGetCurrentEpoch`). Returns JSON, or null.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_systemGetEpochsInfo(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    start_epoch: JString,
    count: jint,
    ascending: jboolean,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Ok(start) = opt_c_string(env, &start_epoch, "startEpoch") else {
            return ptr::null_mut();
        };
        let result = unsafe {
            dash_sdk_system_get_epochs_info(
                sdk as *const SDKHandle,
                c_ptr(&start),
                count.max(0) as u32,
                ascending != 0,
            )
        };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// The current (newest started) epoch as one JSON object with the keys
/// `systemGetEpochsInfo` writes per epoch (`index`, `first_block_time`,
/// `first_block_height`, `first_core_block_height`, `fee_multiplier_permille`,
/// `protocol_version`), read with proofs through
/// `dash_sdk_system_get_current_epoch`. Null without an exception when
/// Platform has no epoch yet; a failed read throws.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_systemGetCurrentEpoch(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let result = unsafe { dash_sdk_system_get_current_epoch(sdk as *const SDKHandle) };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

// ── Group ────────────────────────────────────────────────────────────────

/// Group info (required power + members) at a contract position, as JSON.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_groupGetInfo(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    contract_id: JString,
    group_contract_position: jint,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let contract = require_cstr!(env, contract_id, "contractId");
        let Some(position) = jint_u16(env, group_contract_position, "groupContractPosition") else {
            return ptr::null_mut();
        };
        let result = unsafe {
            dash_sdk_group_get_info(sdk as *const SDKHandle, contract.as_ptr(), position)
        };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// A contract group's owner, admins, name and description, proved, as JSON
/// (`{"ownerId","adminIds":[...],"name"?,"description"?}`, ids base58). Null
/// without an exception when the proof shows no such group; a malformed id or
/// a failed fetch throws.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_contractGroupGetInfo(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    contract_group_id: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let group = require_cstr!(env, contract_group_id, "contractGroupId");
        let result =
            unsafe { dash_sdk_contract_group_get_info(sdk as *const SDKHandle, group.as_ptr()) };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Group actions at a contract position, filtered by `status` (u8 enum
/// discriminant). `startAtActionId` may be null; `startActionIdIncluded`
/// says whether that action belongs to the page. A position, status or limit
/// that does not fit the FFI's width is refused (code 1), never clamped.
/// Returns JSON, or null.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_groupGetActions(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    contract_id: JString,
    group_contract_position: jint,
    status: jint,
    start_at_action_id: JString,
    start_action_id_included: jboolean,
    limit: jint,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let contract = require_cstr!(env, contract_id, "contractId");
        let Ok(start) = opt_c_string(env, &start_at_action_id, "startAtActionId") else {
            return ptr::null_mut();
        };
        let Some(position) = jint_u16(env, group_contract_position, "groupContractPosition") else {
            return ptr::null_mut();
        };
        let Some(status) = jint_u8(env, status, "status") else {
            return ptr::null_mut();
        };
        let Some(limit) = jint_u16(env, limit, "limit") else {
            return ptr::null_mut();
        };
        let result = unsafe {
            dash_sdk_group_get_actions(
                sdk as *const SDKHandle,
                contract.as_ptr(),
                position,
                status,
                c_ptr(&start),
                start_action_id_included != 0,
                limit,
            )
        };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Signers of a specific group action, as JSON. `status` is the u8 enum
/// discriminant. Returns JSON, or null.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_groupGetActionSigners(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    contract_id: JString,
    group_contract_position: jint,
    status: jint,
    action_id: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let contract = require_cstr!(env, contract_id, "contractId");
        let action = require_cstr!(env, action_id, "actionId");
        let Some(position) = jint_u16(env, group_contract_position, "groupContractPosition") else {
            return ptr::null_mut();
        };
        let Some(status) = jint_u8(env, status, "status") else {
            return ptr::null_mut();
        };
        let result = unsafe {
            dash_sdk_group_get_action_signers(
                sdk as *const SDKHandle,
                contract.as_ptr(),
                position,
                status,
                action.as_ptr(),
            )
        };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

// ── Tokens (additional read queries) ─────────────────────────────────────

/// A token's total supply as a decimal string, or null.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_tokenGetTotalSupply(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    token_id: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let id = require_cstr!(env, token_id, "tokenId");
        let result =
            unsafe { dash_sdk_token_get_total_supply(sdk as *const SDKHandle, id.as_ptr()) };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// An identity's last perpetual-distribution claim for a token, as JSON,
/// or null.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_tokenGetPerpetualDistributionLastClaim(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    token_id: JString,
    identity_id: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let token = require_cstr!(env, token_id, "tokenId");
        let identity = require_cstr!(env, identity_id, "identityId");
        let result = unsafe {
            dash_sdk_token_get_perpetual_distribution_last_claim(
                sdk as *const SDKHandle,
                token.as_ptr(),
                identity.as_ptr(),
            )
        };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Direct-purchase prices for a comma-separated base58 token-id list, as
/// JSON, or null.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_tokenGetDirectPurchasePrices(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    token_ids: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let ids = require_cstr!(env, token_ids, "tokenIds");
        let result = unsafe {
            dash_sdk_token_get_direct_purchase_prices(sdk as *const SDKHandle, ids.as_ptr())
        };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Pre-programmed distributions for a token, paginated. `startTimeMs` is the
/// raw bits of a `u64` (Kotlin passes a `ULong`), so every start time up to
/// 2^64 - 1 reaches the FFI. `startRecipient` (base58) may be null. A
/// negative `limit` is refused (code 1). Returns JSON, or null.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_tokenGetPreProgrammedDistributions(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    token_id: JString,
    start_time_ms: jlong,
    start_recipient: JString,
    start_recipient_included: jboolean,
    limit: jint,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let token = require_cstr!(env, token_id, "tokenId");
        let Ok(recipient) = opt_c_string(env, &start_recipient, "startRecipient") else {
            return ptr::null_mut();
        };
        let Some(limit) = jint_u32(env, limit, "limit") else {
            return ptr::null_mut();
        };
        let result = unsafe {
            dash_sdk_token_get_pre_programmed_distributions(
                sdk as *const SDKHandle,
                token.as_ptr(),
                start_time_ms as u64,
                c_ptr(&recipient),
                start_recipient_included != 0,
                limit,
            )
        };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

// ── Identity nonces & multi-identity contract keys (Wave-2C) ─────────────

/// An identity's current nonce as a decimal string, or null.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_identityFetchNonce(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    identity_id: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let id = require_cstr!(env, identity_id, "identityId");
        let result = unsafe { dash_sdk_identity_fetch_nonce(sdk as *const SDKHandle, id.as_ptr()) };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// An identity's nonce for a specific contract as a decimal string, or null.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_identityFetchContractNonce(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    identity_id: JString,
    contract_id: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let identity = require_cstr!(env, identity_id, "identityId");
        let contract = require_cstr!(env, contract_id, "contractId");
        let result = unsafe {
            dash_sdk_identity_fetch_contract_nonce(
                sdk as *const SDKHandle,
                identity.as_ptr(),
                contract.as_ptr(),
            )
        };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Contract keys for many identities as a JSON object keyed by base58 id, or
/// null. `identity_ids` and `purposes` are comma-separated lists;
/// `document_type_name` may be null.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_identitiesFetchContractKeys(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    identity_ids: JString,
    contract_id: JString,
    document_type_name: JString,
    purposes: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let ids = require_cstr!(env, identity_ids, "identityIds");
        let contract = require_cstr!(env, contract_id, "contractId");
        let purposes = require_cstr!(env, purposes, "purposes");
        let Ok(document_type) = opt_c_string(env, &document_type_name, "documentTypeName") else {
            return ptr::null_mut();
        };
        let result = unsafe {
            dash_sdk_identities_fetch_contract_keys(
                sdk as *const SDKHandle,
                ids.as_ptr(),
                contract.as_ptr(),
                c_ptr(&document_type),
                purposes.as_ptr(),
            )
        };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Fetch a data contract by base58 id, returning both its JSON form and its
/// canonical serialized bytes in a single round-trip. The result is a
/// two-element `Object[]` — `[String json, byte[] serialization]` — so the
/// Kotlin `Contracts.fetchWithSerialization` wrapper can hydrate its
/// `ContractWithSerialization` without coupling this symbol to an app class
/// name. Either element may be null; returns null (no array) after throwing.
///
/// The FFI returns [`DashSDKDataContractFetchResult`] by value (never a
/// `DashSDKResult`), so its inner buffers are reclaimed here via
/// `dash_sdk_data_contract_fetch_result_free` before returning. The contract
/// handle carried by the result is freed too — this query surfaces the
/// contract as data, not as a document-query handle (callers wanting a handle
/// use `dataContractFetch`).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_dataContractFetchWithSerialization(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    contract_id: JString,
) -> jobjectArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let id = require_cstr!(env, contract_id, "contractId");
        let mut result = unsafe {
            dash_sdk_data_contract_fetch_with_serialization(
                sdk as *const SDKHandle,
                id.as_ptr(),
                true,
                true,
            )
        };

        // Error path: throw, free inner buffers, bail with null.
        if !result.error.is_null() {
            // SAFETY: non-null error is a valid CString-backed DashSDKError.
            unsafe { throw_sdk_error(env, &*result.error) };
            unsafe { dash_sdk_data_contract_fetch_result_free(&mut result) };
            return ptr::null_mut();
        }

        // Copy the JSON string and serialized bytes out of the FFI-owned
        // buffers into JVM-owned values before freeing them.
        let json_obj: JObject = if result.json_string.is_null() {
            JObject::null()
        } else {
            let json = unsafe { CStr::from_ptr(result.json_string) }
                .to_string_lossy()
                .into_owned();
            match env.new_string(json) {
                Ok(s) => s.into(),
                Err(_) => {
                    unsafe { dash_sdk_data_contract_fetch_result_free(&mut result) };
                    return ptr::null_mut();
                }
            }
        };

        let bytes_obj: JObject =
            if result.serialized_data.is_null() || result.serialized_data_len == 0 {
                JObject::null()
            } else {
                let slice = unsafe {
                    std::slice::from_raw_parts(result.serialized_data, result.serialized_data_len)
                };
                match env.byte_array_from_slice(slice) {
                    Ok(arr) => arr.into(),
                    Err(_) => {
                        unsafe { dash_sdk_data_contract_fetch_result_free(&mut result) };
                        return ptr::null_mut();
                    }
                }
            };

        // Every inner buffer/handle is now copied out; reclaim FFI memory.
        unsafe { dash_sdk_data_contract_fetch_result_free(&mut result) };

        // Assemble the [json, serialization] Object[] payload.
        let object_class = match env.find_class("java/lang/Object") {
            Ok(c) => c,
            Err(_) => return ptr::null_mut(),
        };
        let array = match env.new_object_array(2, &object_class, JObject::null()) {
            Ok(a) => a,
            Err(_) => return ptr::null_mut(),
        };
        if env.set_object_array_element(&array, 0, &json_obj).is_err()
            || env.set_object_array_element(&array, 1, &bytes_obj).is_err()
        {
            return ptr::null_mut();
        }
        array.into_raw()
    })
}

/// Pre-load locally-stored data contracts into the SDK's context provider so
/// proof verification resolves them without a network fetch —
/// the JNI bridge over `dash_sdk_add_known_contracts` (Swift
/// `SDK.loadKnownContracts`). A host calls it when the SDK starts, before the
/// SDK has learned its network's protocol version, and may call it again after:
/// a contract the SDK's version cannot read is read at the first later version
/// that can, and a held contract of a higher contract version is kept.
///
/// * `contract_ids` — a comma-separated list of base58 contract ids.
/// * `serialized_contracts` — a `byte[][]` of each contract's **versioned
///   binary serialization** (the bytes `DataContract::versioned_deserialize`
///   expects — i.e. `DataContractEntity.binarySerialization`, NOT the JSON),
///   in the SAME order as `contract_ids`.
///
/// Provider config keyed off the SDK handle (like
/// `dataContractFetchWithSerialization`), not a per-query fetch. The FFI
/// splits the ids CSV itself and rejects an id/contract count mismatch, so
/// this must pass exactly one `byte[]` per id. Returns nothing on success and
/// throws a `DashSDKException` on error. When contracts cannot be read, the
/// others are registered all the same and the exception (`SerializationError`)
/// names each one that was not. For any other error, such as a count mismatch,
/// nothing is registered. A provider that keeps no contracts ignores them.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_addKnownContracts(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    contract_ids: JString,
    serialized_contracts: JObjectArray,
) {
    guard(&mut env, (), |env| {
        let ids = match opt_c_string(env, &contract_ids, "contractIds") {
            Ok(Some(s)) => s,
            Err(()) => return,
            Ok(None) => {
                throw_sdk_exception(env, 1, "contractIds was null");
                return;
            }
        };

        if serialized_contracts.is_null() {
            throw_sdk_exception(env, 1, "serializedContracts was null");
            return;
        }

        let count = match env.get_array_length(&serialized_contracts) {
            Ok(len) if len >= 0 => len as usize,
            _ => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 1, "serializedContracts length was invalid");
                return;
            }
        };

        // Empty input is a legitimate no-op (nothing stored to preload).
        if count == 0 {
            return;
        }

        // Copy every contract's bytes into owned buffers that outlive the FFI
        // call (the FFI borrows each pointer for the call duration).
        let mut buffers: Vec<Vec<u8>> = Vec::with_capacity(count);
        for i in 0..count {
            let bytes = match env.get_object_array_element(&serialized_contracts, i as i32) {
                Ok(obj) => {
                    let arr: JByteArray = obj.into();
                    if arr.is_null() {
                        throw_sdk_exception(env, 1, &format!("serializedContracts[{i}] was null"));
                        return;
                    }
                    match env.convert_byte_array(&arr) {
                        Ok(b) => b,
                        Err(_) => {
                            let _ = env.exception_clear();
                            throw_sdk_exception(
                                env,
                                1,
                                &format!("serializedContracts[{i}] byte[] was invalid"),
                            );
                            return;
                        }
                    }
                }
                Err(_) => {
                    let _ = env.exception_clear();
                    throw_sdk_exception(
                        env,
                        1,
                        &format!("serializedContracts[{i}] could not be read"),
                    );
                    return;
                }
            };
            buffers.push(bytes);
        }

        // Build the pointer + length arrays the FFI expects. Both `buffers`
        // and these two Vecs outlive the synchronous FFI call.
        let ptrs: Vec<*const u8> = buffers.iter().map(|b| b.as_ptr()).collect();
        let lengths: Vec<usize> = buffers.iter().map(|b| b.len()).collect();

        let result = unsafe {
            dash_sdk_add_known_contracts(
                sdk as *const SDKHandle,
                ids.as_ptr(),
                ptrs.as_ptr(),
                lengths.as_ptr(),
                count,
            )
        };
        // Success carries no payload; take_error throws + frees on error.
        unsafe { crate::results::take_error(env, &result) };
    })
}

/// The `propertyConstraints` rules (protocol version 14) of `documentType`,
/// as the JSON array `dash_sdk_data_contract_get_property_constraints`
/// returns: every rule in name order (the order consensus checks them in),
/// each as `{"name", "rule", "reads": [{"path", "kind"}], "readsOwner"}`.
/// `[]` for a type declaring none, and for every type while the SDK's
/// protocol version is below 14.
///
/// * `serialized_contract` is the contract's platform serialization, the
///   bytes `dataContractFetchWithSerialization` returns and
///   `DataContractEntity.binarySerialization` keeps; Rust reads it at the
///   SDK's protocol version. No network call.
///
/// Returns the JSON, or null after throwing: `NotFound` for a document type
/// the contract does not declare, `SerializationError` for bytes that are not
/// a contract, `InvalidParameter` for a null or empty argument.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_dataContractGetPropertyConstraints(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    serialized_contract: JByteArray,
    document_type: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(contract) = read_bytes(env, &serialized_contract, "serializedContract") else {
            return ptr::null_mut();
        };
        let document_type = require_cstr!(env, document_type, "documentType");
        // `contract` and `document_type` outlive the synchronous call.
        let result = unsafe {
            dash_sdk_data_contract_get_property_constraints(
                sdk as *const SDKHandle,
                contract.as_ptr(),
                contract.len(),
                document_type.as_ptr(),
            )
        };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// What `documentType` charges for `action` in action fees (protocol version 14), with the
/// agreement to pay it, as the JSON `dash_sdk_document_action_fee_quote` returns:
/// `{"charged": {"owner", "moderators"}, "agreement": {"owner", "moderators", "fee_multiplier"}}`,
/// or the JSON text `null` when the type charges nothing for it. The agreement is the JSON the
/// document writes and the batch items take.
///
/// * `serialized_contract` is as for `dataContractGetPropertyConstraints`: the contract the user
///   was shown. No network call.
/// * `action` is `"create"`, `"replace"`, `"delete"`, `"transfer"`, `"update_price"` or
///   `"purchase"`.
/// * `known_permille` is the fee multiplier the fee shown is priced with, and
///   `increase_tolerance_percent` how far above it the executing epoch's may be.
///
/// Returns the JSON, or null after throwing: `NotFound` for a document type the contract does
/// not declare, `SerializationError` for bytes that are not a contract, `InvalidParameter` for a
/// null or empty argument, an unknown action or a number out of range.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_documentActionFeeQuote(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    serialized_contract: JByteArray,
    document_type: JString,
    action: JString,
    known_permille: jlong,
    increase_tolerance_percent: jint,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(contract) = read_bytes(env, &serialized_contract, "serializedContract") else {
            return ptr::null_mut();
        };
        let document_type = require_cstr!(env, document_type, "documentType");
        let action = require_cstr!(env, action, "action");
        let Some(known_permille) = to_unsigned::<u64>(env, known_permille, "knownPermille") else {
            return ptr::null_mut();
        };
        let Some(increase_tolerance_percent) =
            jint_u16(env, increase_tolerance_percent, "increaseTolerancePercent")
        else {
            return ptr::null_mut();
        };
        // `contract`, `document_type` and `action` outlive the synchronous call.
        let result = unsafe {
            dash_sdk_document_action_fee_quote(
                sdk as *const SDKHandle,
                contract.as_ptr(),
                contract.len(),
                document_type.as_ptr(),
                action.as_ptr(),
                known_permille,
                increase_tolerance_percent,
            )
        };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// The first `propertyConstraints` rule a document to create would break, as
/// the JSON `dash_sdk_data_contract_check_property_constraints` returns:
/// `{"rule", "violation", "message"}`, or the JSON text `null` when it meets
/// every rule (always so while the SDK's protocol version is below 14). Rust
/// builds the document the create path builds and judges it with the check
/// consensus runs; nothing but the rules is checked.
///
/// * `serialized_contract` is as for `dataContractGetPropertyConstraints`.
/// * `properties_json` is the properties JSON the document would be created
///   with (what `documentTransactions.create` takes).
/// * `owner_id` is the 32-byte identity that would own it, which `$ownerId`
///   reads.
///
/// Returns the JSON, or null after throwing: `NotFound` for a document type
/// the contract does not declare, `SerializationError` for bytes that are not
/// a contract, `InvalidParameter` for a null or empty argument, an owner id
/// that is not 32 bytes, or properties that are not a JSON object.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_dataContractCheckPropertyConstraints(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    serialized_contract: JByteArray,
    document_type: JString,
    properties_json: JString,
    owner_id: JByteArray,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(contract) = read_bytes(env, &serialized_contract, "serializedContract") else {
            return ptr::null_mut();
        };
        let document_type = require_cstr!(env, document_type, "documentType");
        let properties = require_cstr!(env, properties_json, "propertiesJson");
        // The FFI reads exactly 32 bytes behind the owner pointer.
        let Some(owner) = read_id32(env, &owner_id, "ownerId") else {
            return ptr::null_mut();
        };
        // Every buffer outlives the synchronous call.
        let result = unsafe {
            dash_sdk_data_contract_check_property_constraints(
                sdk as *const SDKHandle,
                contract.as_ptr(),
                contract.len(),
                document_type.as_ptr(),
                properties.as_ptr(),
                owner.as_ptr(),
            )
        };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// A data contract's JSON with its property type shorthands (protocol version
/// 14) written in full, as
/// `dash_sdk_data_contract_json_expand_property_type_shorthands` returns it:
/// `"type": "identifier"` and `"type": "bytes", "size": n` become the byte
/// array they stand for, in every document type schema and in `schemaDefs`.
/// Everything else comes back as given. A view for reading the schemas: the
/// contract kept on disk stays as sent.
///
/// * `contract_json` is the contract JSON `dataContractFetchJson` and
///   `dataContractFetchWithSerialization` return. No SDK handle and no
///   network call.
///
/// Returns the JSON, or null after throwing: `InvalidParameter` for a null
/// argument or text that is not a JSON object.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_QueriesNative_dataContractJsonExpandPropertyTypeShorthands(
    mut env: JNIEnv,
    _class: JClass,
    contract_json: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let contract_json = require_cstr!(env, contract_json, "contractJson");
        // `contract_json` outlives the synchronous call.
        let result = unsafe {
            dash_sdk_data_contract_json_expand_property_type_shorthands(contract_json.as_ptr())
        };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

#[cfg(test)]
mod tests {
    use crate::decision_proposals::tests::kotlin_signature_in;

    const QUERIES_NATIVE_KT: &str = include_str!(
        "../../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/QueriesNative.kt"
    );

    /// JNI binds an export by its name alone: a Kotlin declaration whose parameters drifted
    /// from the export's would hand it the wrong JVM values at run time.
    #[test]
    fn should_declare_the_vote_queries_as_the_exports_take_them() {
        assert_eq!(
            kotlin_signature_in(QUERIES_NATIVE_KT, "contestedResourceIdentityVotes"),
            (
                ["Long", "String", "Int", "String?", "Boolean"]
                    .map(String::from)
                    .to_vec(),
                "String?".to_string()
            )
        );
        assert_eq!(
            kotlin_signature_in(QUERIES_NATIVE_KT, "votingVotePollsByEndDate"),
            (
                ["Long", "Long", "Boolean", "Long", "Boolean", "Int", "Boolean"]
                    .map(String::from)
                    .to_vec(),
                "String?".to_string()
            )
        );
    }
}
