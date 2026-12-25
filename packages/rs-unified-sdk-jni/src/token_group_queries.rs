//! JNI exports for the token and group read queries the Swift SDK has and
//! `queries.rs` did not bridge: several identities' balances of one token,
//! an identity's token infos, several identities' infos of one token, and a
//! contract's groups.
//! Each is the `rs-sdk-ffi` function the Swift SDK calls, and returns that
//! function's JSON text unchanged (parsing is the Kotlin caller's).
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.TokenGroupQueriesNative`,
//! driven by `queries/TokenGroupQueries.kt`.

use crate::narrow::jint_u16;
use crate::results::unwrap_string;
use crate::support::{guard, read_jcstring, throw_sdk_exception, JCStringError};
use jni::objects::{JClass, JString};
use jni::sys::{jboolean, jint, jlong, jstring};
use jni::JNIEnv;
use rs_sdk_ffi::{
    dash_sdk_group_get_infos, dash_sdk_identities_fetch_token_balances,
    dash_sdk_identities_fetch_token_infos, dash_sdk_identity_fetch_token_infos, SDKHandle,
};
use std::ffi::CString;
use std::ptr;

/// A Java `String` as a C string; `Ok(None)` for a JVM null. A malformed
/// string or one with an interior NUL throws, so an id list is never cut
/// short or rewritten.
fn opt_c_string(env: &mut JNIEnv, value: &JString, field: &str) -> Result<Option<CString>, ()> {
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

/// [`opt_c_string`] of a required argument: a JVM null throws.
fn c_string(env: &mut JNIEnv, value: &JString, field: &str) -> Option<CString> {
    match opt_c_string(env, value, field) {
        Ok(Some(c)) => Some(c),
        Ok(None) => {
            throw_sdk_exception(env, 1, &format!("{field} was null"));
            None
        }
        Err(()) => None,
    }
}

/// `TokenGroupQueriesNative.identitiesTokenBalances(sdk, identityIds,
/// tokenId): String?`, over `dash_sdk_identities_fetch_token_balances`.
/// `identityIds` is the comma-separated base58 list the FFI reads.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TokenGroupQueriesNative_identitiesTokenBalances(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    identity_ids: JString,
    token_id: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(identities) = c_string(env, &identity_ids, "identityIds") else {
            return ptr::null_mut();
        };
        let Some(token) = c_string(env, &token_id, "tokenId") else {
            return ptr::null_mut();
        };
        let result = unsafe {
            dash_sdk_identities_fetch_token_balances(
                sdk as *const SDKHandle,
                identities.as_ptr(),
                token.as_ptr(),
            )
        };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// `TokenGroupQueriesNative.identityTokenInfos(sdk, identityId, tokenIds):
/// String?`, over `dash_sdk_identity_fetch_token_infos`. `tokenIds` is the
/// comma-separated base58 list the FFI reads; a JVM null crosses as a null
/// pointer, which the FFI refuses, as it does for the Swift SDK.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TokenGroupQueriesNative_identityTokenInfos(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    identity_id: JString,
    token_ids: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(identity) = c_string(env, &identity_id, "identityId") else {
            return ptr::null_mut();
        };
        let Ok(tokens) = opt_c_string(env, &token_ids, "tokenIds") else {
            return ptr::null_mut();
        };
        let result = unsafe {
            dash_sdk_identity_fetch_token_infos(
                sdk as *const SDKHandle,
                identity.as_ptr(),
                tokens.as_ref().map_or(ptr::null(), |t| t.as_ptr()),
            )
        };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// `TokenGroupQueriesNative.identitiesTokenInfos(sdk, identityIds,
/// tokenId): String?`, over `dash_sdk_identities_fetch_token_infos`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TokenGroupQueriesNative_identitiesTokenInfos(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    identity_ids: JString,
    token_id: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(identities) = c_string(env, &identity_ids, "identityIds") else {
            return ptr::null_mut();
        };
        let Some(token) = c_string(env, &token_id, "tokenId") else {
            return ptr::null_mut();
        };
        let result = unsafe {
            dash_sdk_identities_fetch_token_infos(
                sdk as *const SDKHandle,
                identities.as_ptr(),
                token.as_ptr(),
            )
        };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// `TokenGroupQueriesNative.groupInfos(sdk, contractId, hasStartPosition,
/// startGroupContractPosition, startGroupContractPositionIncluded, limit):
/// String?`, over `dash_sdk_group_get_infos`. The start position and its
/// flag are read only when `hasStartPosition`; `limit` 0 is Platform's
/// default. A position or limit outside `0..=65535` is refused (code 1).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TokenGroupQueriesNative_groupInfos(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    contract_id: JString,
    has_start_position: jboolean,
    start_group_contract_position: jint,
    start_group_contract_position_included: jboolean,
    limit: jint,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(contract) = c_string(env, &contract_id, "contractId") else {
            return ptr::null_mut();
        };
        let has_start = has_start_position != 0;
        let start = if has_start {
            let Some(start) = jint_u16(
                env,
                start_group_contract_position,
                "startGroupContractPosition",
            ) else {
                return ptr::null_mut();
            };
            start
        } else {
            0
        };
        let Some(limit) = jint_u16(env, limit, "limit") else {
            return ptr::null_mut();
        };
        let result = unsafe {
            dash_sdk_group_get_infos(
                sdk as *const SDKHandle,
                contract.as_ptr(),
                has_start,
                start,
                start_group_contract_position_included != 0,
                limit,
            )
        };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}
