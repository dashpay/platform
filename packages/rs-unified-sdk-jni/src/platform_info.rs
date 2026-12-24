//! JNI bridge for the Platform information calls the Swift SDK has and the
//! Kotlin SDK lacked (dashpay/platform#7236):
//!
//! * `protocolVersionInfo` -> `dash_sdk_get_protocol_version_info`
//!   (Swift `SDK.protocolVersionInfo()`): the cached version observation, no
//!   network request.
//! * `platformStatus` -> `dash_sdk_get_platform_status`
//!   (Swift `SDK.getStatus() async -> [String: Any]`): the Platform status of
//!   the newest epoch, read with proofs.
//!
//! Both return the JSON text the C function writes, unchanged. Kotlin
//! counterpart: `org.dashfoundation.dashsdk.ffi.PlatformInfoNative`.

use crate::results::unwrap_string;
use crate::support::guard;
use jni::objects::JClass;
use jni::sys::{jlong, jstring};
use jni::JNIEnv;
use rs_sdk_ffi::{dash_sdk_get_platform_status, dash_sdk_get_protocol_version_info, SDKHandle};
use std::ptr;

/// The SDK's protocol version observation as JSON:
/// `{"verifiedVersion":n|null,"effectiveVersion":n,"maximumSupportedVersion":n,
/// "newerProtocolAvailable":bool}`. Null after throwing.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_PlatformInfoNative_protocolVersionInfo(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let result = unsafe { dash_sdk_get_protocol_version_info(sdk as *const SDKHandle) };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// The Platform status as JSON:
/// `{"version":n,"network":text,"blockHeight":n,"coreHeight":n}`. Null after
/// throwing.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_PlatformInfoNative_platformStatus(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let result = unsafe { dash_sdk_get_platform_status(sdk as *const SDKHandle) };
        unsafe { unwrap_string(env, result) }
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

#[cfg(test)]
mod tests {
    use crate::decision_proposals::tests::kotlin_signature_in;

    const PLATFORM_INFO_NATIVE_KT: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/PlatformInfoNative.kt"
    ));

    #[test]
    fn should_declare_the_exports_as_they_take_their_arguments() {
        for name in ["protocolVersionInfo", "platformStatus"] {
            assert_eq!(
                kotlin_signature_in(PLATFORM_INFO_NATIVE_KT, name),
                (vec!["Long".to_string()], "String".to_string())
            );
        }
    }
}
