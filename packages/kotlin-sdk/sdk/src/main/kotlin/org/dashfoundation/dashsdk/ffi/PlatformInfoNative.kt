package org.dashfoundation.dashsdk.ffi

/**
 * Thin JNI surface over `rs-sdk-ffi`'s Platform information calls,
 * implemented in `rs-unified-sdk-jni/src/platform_info.rs`. Both return the
 * JSON text the C function writes. The descriptors there are checked only at
 * runtime: change both sides together and keep
 * `FfiSmokeTest.shouldBindThePlatformInfoSymbols` passing.
 */
internal object PlatformInfoNative {
    init { NativeLoader.ensureLoaded() }

    /** `dash_sdk_get_protocol_version_info`: the SDK's cached protocol version observation. */
    external fun protocolVersionInfo(sdk: Long): String

    /** `dash_sdk_get_platform_status`: the Platform status of the newest epoch. */
    external fun platformStatus(sdk: Long): String
}
