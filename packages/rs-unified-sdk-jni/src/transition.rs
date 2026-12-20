//! Pass opaque byte arrays through the SDK C interface.
use crate::results::unwrap_string;
use crate::support::{guard, throw_sdk_exception};
use jni::objects::{JByteArray, JObject, JString};
use jni::sys::{jlong, jstring};
use jni::JNIEnv;
use rs_sdk_ffi::{
    dash_sdk_transition_broadcast, dash_sdk_transition_pair, dash_sdk_verified_transition_receipt,
    DashSDKResult, SDKHandle,
};
use std::ptr;

fn pair(
    env: &mut JNIEnv,
    transaction: JByteArray,
    witness: JByteArray,
    call: impl FnOnce(*const u8, usize, *const u8, usize) -> DashSDKResult,
) -> jstring {
    guard(env, ptr::null_mut(), |env| {
        let Ok(tx) = env.convert_byte_array(&transaction) else {
            throw_sdk_exception(env, 1, "Cannot read transaction bytes");
            return ptr::null_mut();
        };
        let witness = if witness.is_null() {
            Vec::new()
        } else if let Ok(bytes) = env.convert_byte_array(&witness) {
            bytes
        } else {
            throw_sdk_exception(env, 1, "Cannot read witness bytes");
            return ptr::null_mut();
        };
        let result = call(tx.as_ptr(), tx.len(), witness.as_ptr(), witness.len());
        // Each call returns a DashSDKResult owning a string or an error.
        unsafe { unwrap_string(env, result) }.map_or(ptr::null_mut(), JString::into_raw)
    })
}

#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TransitionNative_pair(
    mut env: JNIEnv,
    _this: JObject,
    transaction: JByteArray,
    witness: JByteArray,
) -> jstring {
    pair(&mut env, transaction, witness, |tx, len, w, n| unsafe {
        dash_sdk_transition_pair(tx, len, w, n)
    })
}

/// # Safety
/// The SDK handle must remain live until return.
#[no_mangle]
pub unsafe extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TransitionNative_broadcast(
    mut env: JNIEnv,
    _this: JObject,
    sdk: jlong,
    transaction: JByteArray,
    witness: JByteArray,
) -> jstring {
    pair(&mut env, transaction, witness, |tx, len, w, n| {
        dash_sdk_transition_broadcast(sdk as *mut SDKHandle, tx, len, w, n)
    })
}

/// # Safety
/// The SDK handle must remain live until return.
#[no_mangle]
pub unsafe extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TransitionNative_verifiedReceipt(
    mut env: JNIEnv,
    _this: JObject,
    sdk: jlong,
    transaction: JByteArray,
    witness: JByteArray,
) -> jstring {
    pair(&mut env, transaction, witness, |tx, len, w, n| {
        dash_sdk_verified_transition_receipt(sdk as *mut SDKHandle, tx, len, w, n)
    })
}
