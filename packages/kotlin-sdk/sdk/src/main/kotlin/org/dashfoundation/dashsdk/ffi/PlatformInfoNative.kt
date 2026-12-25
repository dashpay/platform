package org.dashfoundation.dashsdk.ffi

/**
 * Thin JNI surface over `rs-sdk-ffi`'s Platform information calls,
 * implemented in `rs-unified-sdk-jni/src/platform_info.rs`. All return the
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

    /**
     * `dash_sdk_system_get_finalized_epoch_infos`: a null [startEpoch] is epoch 0 when
     * [ascending], and a [count] of 0 is no count given.
     */
    external fun finalizedEpochInfos(sdk: Long, startEpoch: String?, count: Int, ascending: Boolean): String
}
