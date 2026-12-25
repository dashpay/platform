//! JNI exports for the DPNS contest reads of `rs-sdk-ffi`: the fund a
//! registration pays to join a name's contest, the contested labels, a
//! contest's vote state and a contestant's voters. Each export reads its JVM
//! arguments, calls one `rs-sdk-ffi` function and hands its JSON back
//! unchanged; Rust decides what is contested, how the name is normalized and
//! how the reads are paged.
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.DpnsContestsNative`,
//! driven by `org.dashfoundation.dashsdk.queries.Dpns`. Swift calls the same
//! functions (`SDK+DPNSContests.swift`, `PlatformQueryExtensions.swift`).

use crate::dpns_marketplace::read_cstring;
use crate::results::unwrap_string;
use crate::support::{guard, read_jcstring, throw_sdk_exception, JCStringError};
use jni::objects::{JClass, JString};
use jni::sys::{jint, jlong, jstring};
use jni::JNIEnv;
use rs_sdk_ffi::{
    dash_sdk_dpns_get_all_contested_usernames, dash_sdk_dpns_get_contest_fund_to_join,
    dash_sdk_dpns_get_contested_vote_state, dash_sdk_dpns_get_contested_voters_for_identity,
    DashSDKResult, SDKHandle,
};
use std::ffi::CString;
use std::ptr;

/// A count the FFI takes as `u32`, from a JVM `int`. A negative value is
/// refused with an exception rather than wrapped into a large count.
fn read_u32(env: &mut JNIEnv, value: jint, field: &str) -> Option<u32> {
    match u32::try_from(value) {
        Ok(value) => Some(value),
        Err(_) => {
            throw_sdk_exception(
                env,
                1,
                &format!("{field} must be non-negative, got {value}"),
            );
            None
        }
    }
}

/// An optional text argument: `Ok(None)` for JVM null. A value holding a
/// NUL, or one that cannot be read, throws, so a cursor is never cut short.
fn read_optional_cstring(
    env: &mut JNIEnv,
    value: &JString,
    field: &str,
) -> Result<Option<CString>, ()> {
    if value.is_null() {
        return Ok(None);
    }
    match read_jcstring(env, value) {
        Ok(value) => Ok(Some(value)),
        Err(JCStringError::InteriorNul) => {
            throw_sdk_exception(env, 1, &format!("{field} must not contain NUL"));
            Err(())
        }
        Err(e) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, &format!("{field} {e}"));
            Err(())
        }
    }
}

/// The JSON text of a string result, or a thrown exception (and null) for
/// an error. A success without data is reported as an error: every function
/// here writes a JSON value on success.
///
/// # Safety
/// `result` must have been returned by an `rs-sdk-ffi` function whose success
/// payload is a C string.
unsafe fn json_or_throw(env: &mut JNIEnv, result: DashSDKResult, what: &str) -> jstring {
    // `unwrap_string` returns None both after throwing and for no data; only
    // the second has no exception pending.
    match unwrap_string(env, result) {
        Some(json) => json.into_raw(),
        None => {
            if !env.exception_check().unwrap_or(true) {
                throw_sdk_exception(env, 99, &format!("{what} returned no data"));
            }
            ptr::null_mut()
        }
    }
}

/// `DpnsContestsNative.contestFundToJoin(sdk, name): String`, over
/// `dash_sdk_dpns_get_contest_fund_to_join`: `{"contestFund": credits}`, or
/// `{"contestFund": null}` for a name that joins no contest.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DpnsContestsNative_contestFundToJoin(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    name: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(name) = read_cstring(env, &name, "name") else {
            return ptr::null_mut();
        };
        let result = unsafe {
            dash_sdk_dpns_get_contest_fund_to_join(sdk as *const SDKHandle, name.as_ptr())
        };
        unsafe { json_or_throw(env, result, "DPNS contest fund read") }
    })
}

/// `DpnsContestsNative.allContestedUsernames(sdk, limit, startAfter): String`,
/// over `dash_sdk_dpns_get_all_contested_usernames`: a JSON array of
/// normalized labels in ascending order. `limit` 0 reads every label; a null
/// `startAfter` starts from the first.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DpnsContestsNative_allContestedUsernames(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    limit: jint,
    start_after: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(limit) = read_u32(env, limit, "limit") else {
            return ptr::null_mut();
        };
        let Ok(start_after) = read_optional_cstring(env, &start_after, "startAfter") else {
            return ptr::null_mut();
        };
        let result = unsafe {
            dash_sdk_dpns_get_all_contested_usernames(
                sdk as *const SDKHandle,
                limit,
                start_after
                    .as_ref()
                    .map_or(ptr::null(), |value| value.as_ptr()),
            )
        };
        unsafe { json_or_throw(env, result, "DPNS contested usernames read") }
    })
}

/// `DpnsContestsNative.contestedVoteState(sdk, name, limit): String`, over
/// `dash_sdk_dpns_get_contested_vote_state`: the JSON object Rust writes
/// (`winner`, `blockInfo`, `contenders`, `abstainVotes`, `lockVotes`).
/// `limit` 0 returns every contender.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DpnsContestsNative_contestedVoteState(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    name: JString,
    limit: jint,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(name) = read_cstring(env, &name, "name") else {
            return ptr::null_mut();
        };
        let Some(limit) = read_u32(env, limit, "limit") else {
            return ptr::null_mut();
        };
        let result = unsafe {
            dash_sdk_dpns_get_contested_vote_state(sdk as *const SDKHandle, name.as_ptr(), limit)
        };
        unsafe { json_or_throw(env, result, "DPNS contest vote state read") }
    })
}

/// `DpnsContestsNative.contestedVotersForIdentity(sdk, name, contestantId,
/// limit): String`, over `dash_sdk_dpns_get_contested_voters_for_identity`: a
/// JSON array `[{"voter_id": base58}]`. `limit` 0 returns every voter. A
/// contest that has ended is Rust's error, never an empty list.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DpnsContestsNative_contestedVotersForIdentity(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    name: JString,
    contestant_id: JString,
    limit: jint,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(name) = read_cstring(env, &name, "name") else {
            return ptr::null_mut();
        };
        let Some(contestant) = read_cstring(env, &contestant_id, "contestantId") else {
            return ptr::null_mut();
        };
        let Some(limit) = read_u32(env, limit, "limit") else {
            return ptr::null_mut();
        };
        let result = unsafe {
            dash_sdk_dpns_get_contested_voters_for_identity(
                sdk as *const SDKHandle,
                name.as_ptr(),
                contestant.as_ptr(),
                limit,
            )
        };
        unsafe { json_or_throw(env, result, "DPNS contested voters read") }
    })
}
