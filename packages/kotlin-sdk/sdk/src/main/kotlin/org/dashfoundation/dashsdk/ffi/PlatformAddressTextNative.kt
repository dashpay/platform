package org.dashfoundation.dashsdk.ffi

/**
 * Raw JNI surface for the text form of a Platform address: mirrors
 * `rs-unified-sdk-jni/src/platform_address_text.rs`, which wraps
 * `dash_sdk_decode_platform_address`. The public API is
 * [org.dashfoundation.dashsdk.queries.PlatformAddressText]. No network call.
 */
internal object PlatformAddressTextNative {

    /**
     * `dash_sdk_decode_platform_address`. JNI descriptor `(Ljava/lang/String;)[B`.
     *
     * @param address a bech32m Platform address (`dash1…` or `tdash1…`) of any type.
     * @return its storage bytes: the storage type byte then the hash, 21 or 33 bytes.
     * @throws DashSDKException code 1 for a null or unreadable string, and with Rust's reason
     *   for a string that is not a Platform address.
     */
    external fun storageBytes(address: String): ByteArray
}
