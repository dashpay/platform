package org.dashfoundation.dashsdk.queries

import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.ffi.PlatformAddressTextNative

/**
 * The text form of a Platform address, read by Rust. Port of Swift's
 * `PlatformAddressText` (`Sources/SwiftDashSDK/Address/PlatformAddressText.swift`).
 */
object PlatformAddressText {

    /**
     * The storage bytes of the Platform address [bech32m] spells (DIP-18), of any type: the
     * storage type byte then the hash, 21 bytes for P2PKH or P2SH and 33 for P2PQKH or
     * P2PQSH, as [Addresses.fetchInfo], [Addresses.fetchInfos] and [Addresses.fetchPublicKeys]
     * take them. Bridges `dash_sdk_decode_platform_address`, which parses with rs-dpp's
     * `PlatformAddress::from_bech32m_string`: the HRP, the checksum, the type byte and the
     * hash length are Rust's to judge.
     *
     * Either HRP (`dash1…`, `tdash1…`) is accepted whatever the network. The string is passed
     * as it is; trim it first if it may carry whitespace. No network call is made.
     *
     * @throws org.dashfoundation.dashsdk.errors.DashSdkError.InvalidParameter with Rust's
     *   reason for a string that is not a Platform address.
     */
    fun storageBytes(bech32m: String): ByteArray {
        Sdk.initialize()
        return mapNativeErrors { PlatformAddressTextNative.storageBytes(bech32m) }
    }
}
