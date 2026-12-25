package org.dashfoundation.dashsdk.ffi

/**
 * Raw JNI surface for the public keys Platform addresses have stored: mirrors
 * `rs-unified-sdk-jni/src/address_public_keys.rs`, which wraps
 * `dash_sdk_addresses_fetch_public_keys`. The public API and the codec are
 * [org.dashfoundation.dashsdk.queries.Addresses.fetchPublicKeys] and
 * `queries/AddressPublicKeys.kt`. Blocks for a network round trip; call it off
 * the main thread.
 *
 * Errors throw [DashSDKException]: code 1 for a null or malformed BLOB, the
 * rs-sdk-ffi code for a refused address or a failed query.
 */
internal object AddressPublicKeysNative {

    /**
     * `dash_sdk_addresses_fetch_public_keys`. JNI descriptor `(J[B)[B`.
     *
     * @param addresses `u32 rowCount` then per row `u8 addressLen, u8[addressLen] address`
     *   (big-endian), each address in storage form.
     * @return `u32 entryCount`, per entry `bytes address, u8 hasPublicKey, u8 keyType,
     *   bytes publicKey`, where `bytes` is a `u32` length and that many bytes.
     */
    external fun fetchPublicKeys(sdk: Long, addresses: ByteArray): ByteArray
}
