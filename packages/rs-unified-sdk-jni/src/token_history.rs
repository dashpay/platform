//! JNI bridge for a token's event history: the four reads of
//! `platform-wallet-ffi`'s `tokens/history.rs` and the two questions about
//! which kinds the token history contract indexes.
//!
//! Every rule (which (kind, role) pairs exist, the order of a page, the
//! protocol version the reads need) is the wallet's. This module reads the
//! JVM arguments, narrows each number to the width the FFI takes (refusing
//! one that does not fit), calls the entry point and returns its JSON page
//! unchanged.
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.TokenHistoryNative`,
//! driven by `org.dashfoundation.dashsdk.tokens.TokenHistory.kt`.

#![allow(clippy::missing_safety_doc)]

use crate::dpns_marketplace::{new_jstring, read_id32};
use crate::narrow::{jint_u32, jint_u8};
use crate::support::{guard, take_pwffi_error, throw_sdk_exception};
use jni::objects::{JByteArray, JClass};
use jni::sys::{jboolean, jint, jlong, jstring, JNI_FALSE, JNI_TRUE};
use jni::JNIEnv;
use platform_wallet_ffi::handle::Handle;
use platform_wallet_ffi::platform_wallet_free_string;
use platform_wallet_ffi::tokens::history::{
    platform_wallet_token_config_update_history, platform_wallet_token_emergency_action_history,
    platform_wallet_token_history_by_date, platform_wallet_token_history_by_identity,
    platform_wallet_token_history_kind_is_indexed_by_date,
    platform_wallet_token_history_kind_is_indexed_by_identity,
};
use platform_wallet_ffi::PlatformWalletFFIResult;
use std::ffi::CStr;
use std::os::raw::c_char;
use std::ptr;

/// The optional `startAfter` document id: `Ok(None)` for a JVM null.
fn read_start_after(env: &mut JNIEnv, arr: &JByteArray) -> Result<Option<[u8; 32]>, ()> {
    if arr.is_null() {
        return Ok(None);
    }
    read_id32(env, arr, "startAfter").map(Some).ok_or(())
}

/// Copy the page JSON a read wrote into a Java `String` and free it. A
/// successful read always writes one; none is reported as an error rather
/// than as an empty page.
fn take_page(env: &mut JNIEnv, result: PlatformWalletFFIResult, json: *mut c_char) -> jstring {
    if take_pwffi_error(env, result) {
        return ptr::null_mut();
    }
    if json.is_null() {
        throw_sdk_exception(env, 1, "the token history read returned no page");
        return ptr::null_mut();
    }
    let text = unsafe { CStr::from_ptr(json) }
        .to_string_lossy()
        .into_owned();
    unsafe { platform_wallet_free_string(json) };
    new_jstring(env, text)
}

/// `TokenHistoryNative.byDate(walletHandle, tokenId, kind, startAfter,
/// limit): String`, over `platform_wallet_token_history_by_date`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TokenHistoryNative_byDate(
    mut env: JNIEnv,
    _class: JClass,
    wallet: jlong,
    token_id: JByteArray,
    kind: jint,
    start_after: JByteArray,
    limit: jint,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(token) = read_id32(env, &token_id, "tokenId") else {
            return ptr::null_mut();
        };
        let Some(kind) = jint_u8(env, kind, "kind") else {
            return ptr::null_mut();
        };
        let Ok(start) = read_start_after(env, &start_after) else {
            return ptr::null_mut();
        };
        let Some(limit) = jint_u32(env, limit, "limit") else {
            return ptr::null_mut();
        };
        let mut json: *mut c_char = ptr::null_mut();
        let result = unsafe {
            platform_wallet_token_history_by_date(
                wallet as Handle,
                token.as_ptr(),
                kind,
                start.as_ref().map_or(ptr::null(), |s| s.as_ptr()),
                limit,
                &mut json,
            )
        };
        take_page(env, result, json)
    })
}

/// `TokenHistoryNative.byIdentity(walletHandle, tokenId, kind, role,
/// identityId, startAfter, limit): String`, over
/// `platform_wallet_token_history_by_identity`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TokenHistoryNative_byIdentity(
    mut env: JNIEnv,
    _class: JClass,
    wallet: jlong,
    token_id: JByteArray,
    kind: jint,
    role: jint,
    identity_id: JByteArray,
    start_after: JByteArray,
    limit: jint,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(token) = read_id32(env, &token_id, "tokenId") else {
            return ptr::null_mut();
        };
        let Some(kind) = jint_u8(env, kind, "kind") else {
            return ptr::null_mut();
        };
        let Some(role) = jint_u8(env, role, "role") else {
            return ptr::null_mut();
        };
        let Some(identity) = read_id32(env, &identity_id, "identityId") else {
            return ptr::null_mut();
        };
        let Ok(start) = read_start_after(env, &start_after) else {
            return ptr::null_mut();
        };
        let Some(limit) = jint_u32(env, limit, "limit") else {
            return ptr::null_mut();
        };
        let mut json: *mut c_char = ptr::null_mut();
        let result = unsafe {
            platform_wallet_token_history_by_identity(
                wallet as Handle,
                token.as_ptr(),
                kind,
                role,
                identity.as_ptr(),
                start.as_ref().map_or(ptr::null(), |s| s.as_ptr()),
                limit,
                &mut json,
            )
        };
        take_page(env, result, json)
    })
}

/// `TokenHistoryNative.emergencyActions(walletHandle, tokenId, action,
/// startAfter, limit): String`, over
/// `platform_wallet_token_emergency_action_history`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TokenHistoryNative_emergencyActions(
    mut env: JNIEnv,
    _class: JClass,
    wallet: jlong,
    token_id: JByteArray,
    action: jint,
    start_after: JByteArray,
    limit: jint,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(token) = read_id32(env, &token_id, "tokenId") else {
            return ptr::null_mut();
        };
        let Some(action) = jint_u8(env, action, "action") else {
            return ptr::null_mut();
        };
        let Ok(start) = read_start_after(env, &start_after) else {
            return ptr::null_mut();
        };
        let Some(limit) = jint_u32(env, limit, "limit") else {
            return ptr::null_mut();
        };
        let mut json: *mut c_char = ptr::null_mut();
        let result = unsafe {
            platform_wallet_token_emergency_action_history(
                wallet as Handle,
                token.as_ptr(),
                action,
                start.as_ref().map_or(ptr::null(), |s| s.as_ptr()),
                limit,
                &mut json,
            )
        };
        take_page(env, result, json)
    })
}

/// `TokenHistoryNative.configUpdates(walletHandle, tokenId,
/// changeItemType, startAfter, limit): String`, over
/// `platform_wallet_token_config_update_history`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TokenHistoryNative_configUpdates(
    mut env: JNIEnv,
    _class: JClass,
    wallet: jlong,
    token_id: JByteArray,
    change_item_type: jint,
    start_after: JByteArray,
    limit: jint,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(token) = read_id32(env, &token_id, "tokenId") else {
            return ptr::null_mut();
        };
        let Some(item) = jint_u8(env, change_item_type, "changeItemType") else {
            return ptr::null_mut();
        };
        let Ok(start) = read_start_after(env, &start_after) else {
            return ptr::null_mut();
        };
        let Some(limit) = jint_u32(env, limit, "limit") else {
            return ptr::null_mut();
        };
        let mut json: *mut c_char = ptr::null_mut();
        let result = unsafe {
            platform_wallet_token_config_update_history(
                wallet as Handle,
                token.as_ptr(),
                item,
                start.as_ref().map_or(ptr::null(), |s| s.as_ptr()),
                limit,
                &mut json,
            )
        };
        take_page(env, result, json)
    })
}

/// `TokenHistoryNative.kindIsIndexedByDate(kind): Boolean`, over
/// `platform_wallet_token_history_kind_is_indexed_by_date`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TokenHistoryNative_kindIsIndexedByDate(
    mut env: JNIEnv,
    _class: JClass,
    kind: jint,
) -> jboolean {
    guard(&mut env, JNI_FALSE, |env| {
        let Some(kind) = jint_u8(env, kind, "kind") else {
            return JNI_FALSE;
        };
        let mut indexed = false;
        let result =
            unsafe { platform_wallet_token_history_kind_is_indexed_by_date(kind, &mut indexed) };
        if take_pwffi_error(env, result) || !indexed {
            JNI_FALSE
        } else {
            JNI_TRUE
        }
    })
}

/// `TokenHistoryNative.kindIsIndexedByIdentity(kind, role): Boolean`, over
/// `platform_wallet_token_history_kind_is_indexed_by_identity`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TokenHistoryNative_kindIsIndexedByIdentity(
    mut env: JNIEnv,
    _class: JClass,
    kind: jint,
    role: jint,
) -> jboolean {
    guard(&mut env, JNI_FALSE, |env| {
        let Some(kind) = jint_u8(env, kind, "kind") else {
            return JNI_FALSE;
        };
        let Some(role) = jint_u8(env, role, "role") else {
            return JNI_FALSE;
        };
        let mut indexed = false;
        let result = unsafe {
            platform_wallet_token_history_kind_is_indexed_by_identity(kind, role, &mut indexed)
        };
        if take_pwffi_error(env, result) || !indexed {
            JNI_FALSE
        } else {
            JNI_TRUE
        }
    })
}
