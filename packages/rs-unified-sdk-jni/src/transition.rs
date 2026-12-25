//! Pass opaque byte arrays through the SDK C interface.
use crate::results::{take_error, unwrap_string};
use crate::support::{guard, paid_jstring, throw_handback_failure, throw_sdk_exception};
use jni::objects::{JByteArray, JObject, JString};
use jni::sys::{jlong, jstring};
use jni::JNIEnv;
use platform_wallet_ffi::PlatformWalletFFIResultCode;
use rs_sdk_ffi::{
    dash_sdk_string_free, dash_sdk_transition_broadcast, dash_sdk_transition_pair,
    dash_sdk_verified_transition_receipt, SDKHandle,
};
use std::ffi::CStr;
use std::ptr;

fn pair(
    env: &mut JNIEnv,
    transaction: JByteArray,
    witness: JByteArray,
    call: impl FnOnce(&mut JNIEnv, *const u8, usize, *const u8, usize) -> jstring,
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
        call(env, tx.as_ptr(), tx.len(), witness.as_ptr(), witness.len())
    })
}

#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TransitionNative_pair(
    mut env: JNIEnv,
    _this: JObject,
    transaction: JByteArray,
    witness: JByteArray,
) -> jstring {
    pair(
        &mut env,
        transaction,
        witness,
        |env, tx, len, w, n| unsafe {
            let result = dash_sdk_transition_pair(tx, len, w, n);
            unwrap_string(env, result).map_or(ptr::null_mut(), JString::into_raw)
        },
    )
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
    pair(&mut env, transaction, witness, |env, tx, len, w, n| {
        let result = dash_sdk_transition_broadcast(sdk as *mut SDKHandle, tx, len, w, n);
        if take_error(env, &result) {
            return ptr::null_mut();
        }
        if result.data.is_null() {
            throw_handback_failure(
                env,
                PlatformWalletFFIResultCode::ErrorNullPointer,
                "Transition broadcast succeeded but returned no pair. Check inclusion before retrying.",
            );
            return ptr::null_mut();
        }
        // Release the native buffer before the JVM allocation can fail.
        let json = CStr::from_ptr(result.data.cast())
            .to_string_lossy()
            .into_owned();
        dash_sdk_string_free(result.data.cast());
        paid_jstring(env, &json)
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
    pair(&mut env, transaction, witness, |env, tx, len, w, n| {
        let result = dash_sdk_verified_transition_receipt(sdk as *mut SDKHandle, tx, len, w, n);
        unwrap_string(env, result).map_or(ptr::null_mut(), JString::into_raw)
    })
}
