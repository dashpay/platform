//! JNI exports for signing and broadcasting a state transition an app built
//! (App Connect `dashpay://sign`). Each export marshals ONE C function of
//! `platform-wallet-ffi`, the ones Swift's `ManagedPlatformWallet` calls in
//! `AppTransition.swift`, and copies its result into a big-endian `byte[]`.
//! Rust decides everything.
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.AppTransitionNative`,
//! decoded by `org.dashfoundation.dashsdk.identity.AppTransitionCodec`.
//!
//! ## BLOB layouts (keep in sync with `AppTransitionCodec`)
//!
//! `str` is `u32 byteLen` then that many UTF-8 bytes.
//!
//! ```text
//! review:  u8 status (APP_TRANSITION_STATUS_*)
//!   0:     u8[32] owner_id, u8[32] transition_hash, u32 key_id, u8 purpose,
//!          u8 security_level, u8 key_type, then the parsed transition as
//!          `parse_state_transition.rs` lays it out, to the end
//!   other: a refusal: str message, u8[32] owner_id, u32 current_key_id
//! signed:  u8 status
//!   0:     u8[32] transaction_id, u32 len, u8[len] signed_bytes
//!   other: a refusal, as above
//! outcome: u8 outcome (APP_TRANSITION_OUTCOME_*), str message (empty for none)
//! ```

use crate::parse_state_transition::encode_parsed_state_transition;
use crate::support::{
    guard, paid_byte_array, take_pwffi_error, throw_handback_failure, throw_sdk_exception,
};
use jni::objects::{JByteArray, JClass};
use jni::sys::{jboolean, jbyteArray, jint, jlong};
use jni::JNIEnv;
use platform_wallet_ffi::app_transition::{
    platform_wallet_app_transition_outcome_free, platform_wallet_app_transition_review_free,
    platform_wallet_review_app_transition, platform_wallet_sign_app_transition,
    platform_wallet_signed_app_transition_free, platform_wallet_submit_app_transition,
    AppTransitionOutcomeFFI, AppTransitionRefusalFFI, AppTransitionReviewFFI,
    SignedAppTransitionFFI, APP_TRANSITION_STATUS_OK,
};
use platform_wallet_ffi::error::PlatformWalletFFIResultCode;
use platform_wallet_ffi::handle::Handle;
use rs_sdk_ffi::SignerHandle;
use std::ffi::CStr;
use std::os::raw::c_char;
use std::ptr;

/// The code Kotlin's blob decoders use for a result that could not be marshaled.
const MARSHALING_ERROR_CODE: i32 = 99;

/// # Safety
/// `message` must be null or a valid NUL-terminated C string.
unsafe fn push_message(blob: &mut Vec<u8>, message: *const c_char) -> Result<(), String> {
    let bytes = if message.is_null() {
        &[]
    } else {
        CStr::from_ptr(message).to_bytes()
    };
    push_bytes(blob, bytes)
}

fn push_bytes(blob: &mut Vec<u8>, bytes: &[u8]) -> Result<(), String> {
    let len = u32::try_from(bytes.len()).map_err(|_| "a field exceeds u32 length".to_string())?;
    blob.extend_from_slice(&len.to_be_bytes());
    blob.extend_from_slice(bytes);
    Ok(())
}

/// # Safety
/// `refusal` must belong to a result that is not freed yet.
unsafe fn encode_refusal(refusal: &AppTransitionRefusalFFI) -> Result<Vec<u8>, String> {
    let mut blob = vec![refusal.status];
    push_message(&mut blob, refusal.message)?;
    blob.extend_from_slice(&refusal.owner_id);
    blob.extend_from_slice(&refusal.current_key_id.to_be_bytes());
    Ok(blob)
}

/// # Safety
/// `review` must be written by `platform_wallet_review_app_transition` and not freed yet.
unsafe fn encode_review(review: &AppTransitionReviewFFI) -> Result<Vec<u8>, String> {
    if review.refusal.status != APP_TRANSITION_STATUS_OK {
        return encode_refusal(&review.refusal);
    }
    let mut blob = vec![APP_TRANSITION_STATUS_OK];
    blob.extend_from_slice(&review.owner_id);
    blob.extend_from_slice(&review.transition_hash);
    blob.extend_from_slice(&review.key_id.to_be_bytes());
    blob.extend_from_slice(&[
        review.key_purpose,
        review.key_security_level,
        review.key_type,
    ]);
    blob.extend_from_slice(&encode_parsed_state_transition(&review.summary)?);
    Ok(blob)
}

/// # Safety
/// `signed` must be written by `platform_wallet_sign_app_transition` and not freed yet.
unsafe fn encode_signed(signed: &SignedAppTransitionFFI) -> Result<Vec<u8>, String> {
    if signed.refusal.status != APP_TRANSITION_STATUS_OK {
        return encode_refusal(&signed.refusal);
    }
    if signed.signed_bytes.is_null() {
        return Err("signed bytes pointer is null".to_string());
    }
    let mut blob = vec![APP_TRANSITION_STATUS_OK];
    blob.extend_from_slice(&signed.transaction_id);
    push_bytes(
        &mut blob,
        std::slice::from_raw_parts(signed.signed_bytes, signed.signed_bytes_len),
    )?;
    Ok(blob)
}

/// # Safety
/// `outcome` must be written by `platform_wallet_submit_app_transition` and not freed yet.
unsafe fn encode_outcome(outcome: &AppTransitionOutcomeFFI) -> Result<Vec<u8>, String> {
    let mut blob = vec![outcome.outcome];
    push_message(&mut blob, outcome.message)?;
    Ok(blob)
}

/// The BLOB of a review or a signature, which sent nothing, or null after throwing.
fn hand_back(env: &mut JNIEnv, blob: Result<Vec<u8>, String>) -> jbyteArray {
    let array = blob.and_then(|blob| {
        env.byte_array_from_slice(&blob)
            .map_err(|error| format!("the result could not be handed to Kotlin: {error}"))
    });
    match array {
        Ok(array) => array.into_raw(),
        Err(message) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, MARSHALING_ERROR_CODE, &message);
            ptr::null_mut()
        }
    }
}

/// The BLOB of a submission that already ran, or null after throwing the handback failure
/// (`MaybeSent`), which Kotlin reads as pending: never as a submission that sent nothing.
fn hand_back_outcome(env: &mut JNIEnv, blob: Result<Vec<u8>, String>) -> jbyteArray {
    match blob {
        Ok(blob) => paid_byte_array(env, &blob),
        Err(message) => {
            throw_handback_failure(
                env,
                PlatformWalletFFIResultCode::ErrorSerialization,
                &message,
            );
            ptr::null_mut()
        }
    }
}

/// The bytes of `array`, or `None` after throwing code 1.
fn read_bytes(env: &mut JNIEnv, array: &JByteArray, name: &str) -> Option<Vec<u8>> {
    match env.convert_byte_array(array) {
        Ok(bytes) => Some(bytes),
        Err(_) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, &format!("{name} byte[] was null/invalid"));
            None
        }
    }
}

/// `platform_wallet_review_app_transition` as the review BLOB; null after throwing.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_AppTransitionNative_review(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    transition: JByteArray,
    signer_handle: jlong,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(bytes) = read_bytes(env, &transition, "transition") else {
            return ptr::null_mut();
        };
        let mut review = AppTransitionReviewFFI::default();
        let result = unsafe {
            platform_wallet_review_app_transition(
                wallet_handle as Handle,
                bytes.as_ptr(),
                bytes.len(),
                signer_handle as *mut SignerHandle,
                &mut review,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        let blob = unsafe { encode_review(&review) };
        unsafe { platform_wallet_app_transition_review_free(&mut review) };
        hand_back(env, blob)
    })
}

/// `platform_wallet_sign_app_transition` as the signed BLOB; null after throwing.
/// `reviewed_key_id` crosses as the `u32` bit pattern.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_AppTransitionNative_sign(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    transition: JByteArray,
    reviewed_key_id: jint,
    reviewed_hash: JByteArray,
    signer_handle: jlong,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(bytes) = read_bytes(env, &transition, "transition") else {
            return ptr::null_mut();
        };
        let Some(hash) = read_bytes(env, &reviewed_hash, "reviewedHash") else {
            return ptr::null_mut();
        };
        let mut signed = SignedAppTransitionFFI::default();
        let result = unsafe {
            platform_wallet_sign_app_transition(
                wallet_handle as Handle,
                bytes.as_ptr(),
                bytes.len(),
                reviewed_key_id as u32,
                hash.as_ptr(),
                hash.len(),
                signer_handle as *mut SignerHandle,
                &mut signed,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        let blob = unsafe { encode_signed(&signed) };
        unsafe { platform_wallet_signed_app_transition_free(&mut signed) };
        hand_back(env, blob)
    })
}

/// `platform_wallet_submit_app_transition` as the outcome BLOB; null after throwing.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_AppTransitionNative_submit(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    signed_bytes: JByteArray,
    may_have_been_sent: jboolean,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(bytes) = read_bytes(env, &signed_bytes, "signedBytes") else {
            return ptr::null_mut();
        };
        let mut outcome = AppTransitionOutcomeFFI::default();
        let result = unsafe {
            platform_wallet_submit_app_transition(
                wallet_handle as Handle,
                bytes.as_ptr(),
                bytes.len(),
                may_have_been_sent != 0,
                &mut outcome,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        let blob = unsafe { encode_outcome(&outcome) };
        unsafe { platform_wallet_app_transition_outcome_free(&mut outcome) };
        hand_back_outcome(env, blob)
    })
}

#[cfg(test)]
mod tests;
