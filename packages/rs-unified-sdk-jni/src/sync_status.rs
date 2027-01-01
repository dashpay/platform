//! JNI bridge for the sync status reads the Swift SDK has and the manager's
//! own JNI surface did not: the last shielded sync pass
//! (`platform_wallet_manager_shielded_sync_last_sync_unix_seconds`).
//!
//! A read only: the value is Rust's, copied out unchanged. A value Kotlin's
//! `Long` can not hold is refused with an error instead of clamped.

#![allow(clippy::missing_safety_doc)]

#[cfg(feature = "shielded")]
use crate::support::{guard, take_pwffi_error, throw_sdk_exception};
#[cfg(feature = "shielded")]
use jni::objects::JClass;
#[cfg(feature = "shielded")]
use jni::sys::jlong;
#[cfg(feature = "shielded")]
use jni::JNIEnv;
#[cfg(feature = "shielded")]
use platform_wallet_ffi::handle::Handle;

/// `SyncStatusNative.lastShieldedSyncUnixSeconds(managerHandle): Long`:
/// unix seconds of the last completed shielded sync pass, `0` when none has
/// completed on this manager.
#[cfg(feature = "shielded")]
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_SyncStatusNative_lastShieldedSyncUnixSeconds(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
) -> jlong {
    guard(&mut env, 0, |env| {
        let mut last_sync: u64 = 0;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_shielded_sync_last_sync_unix_seconds(
                manager_handle as Handle,
                &mut last_sync,
            )
        };
        if take_pwffi_error(env, result) {
            return 0;
        }
        match jlong::try_from(last_sync) {
            Ok(seconds) => seconds,
            Err(_) => {
                throw_sdk_exception(
                    env,
                    1,
                    "the last shielded sync time does not fit in a signed 64-bit value",
                );
                0
            }
        }
    })
}
