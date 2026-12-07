//! JNI bridge for a failure Kotlin detects in the output of a paid call that
//! `platform-wallet-ffi` reported as succeeded (`HandbackNative`).
//!
//! The class of such a failure is the wallet's (`handback_failure`:
//! `MaybeSent`, not retryable); this module throws it so Kotlin reports the
//! same class as a handback failure detected in Rust and never picks one.
//! It also hands `NativeLoader` the exceptions prepared at load, so Kotlin
//! falls back to Rust's classed failure when the heap cannot hold its own.

use crate::support::{
    guard, prepared_fallbacks, prepared_handback_failure, throw_handback_failure,
};
use jni::objects::{JClass, JObject, JString};
use jni::sys::{jobject, jobjectArray};
use jni::JNIEnv;
use platform_wallet_ffi::error::PlatformWalletFFIResultCode;
use std::ptr;

/// Throw the handback failure, under `ErrorDeserialization` with `message`,
/// for an output Kotlin cannot read after a reported success.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_HandbackNative_throwFailure(
    mut env: JNIEnv,
    _class: JClass,
    message: JString,
) {
    guard(&mut env, (), |env| {
        let message: String = env.get_string(&message).map(Into::into).unwrap_or_default();
        throw_handback_failure(
            env,
            PlatformWalletFFIResultCode::ErrorDeserialization,
            &message,
        );
    })
}

/// The prepared handback failure, for `NativeLoader` to map once at load;
/// `null` when the JVM cannot build it.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_NativeLoader_preparedHandbackFailure(
    mut env: JNIEnv,
    _this: JObject,
) -> jobject {
    guard(&mut env, ptr::null_mut(), |env| {
        prepared_handback_failure(env).map_or(ptr::null_mut(), JObject::into_raw)
    })
}

/// The prepared exception each payment-delivery class falls back to under
/// heap pressure, indexed by the class's discriminant, for `NativeLoader` to
/// map once at load; `null` when the JVM cannot build the table.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_NativeLoader_preparedFallbacks(
    mut env: JNIEnv,
    _this: JObject,
) -> jobjectArray {
    guard(&mut env, ptr::null_mut(), |env| {
        prepared_fallbacks(env).map_or(ptr::null_mut(), |table| table.into_raw())
    })
}
