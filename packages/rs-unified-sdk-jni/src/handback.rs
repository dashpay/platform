//! JNI bridge for a failure Kotlin detects in the output of a paid call that
//! `platform-wallet-ffi` reported as succeeded (`HandbackNative`).
//!
//! The class of such a failure is the wallet's (`handback_failure`:
//! `MaybeSent`, not retryable); this module throws it so Kotlin reports the
//! same class as a handback failure detected in Rust and never picks one.

use crate::support::{guard, throw_handback_failure};
use jni::objects::{JClass, JString};
use jni::JNIEnv;
use platform_wallet_ffi::error::PlatformWalletFFIResultCode;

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
