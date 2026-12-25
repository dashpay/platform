package org.dashfoundation.dashsdk.keywallet

import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.ffi.KeyWalletNative
import org.dashfoundation.dashsdk.identity.KeyType

/**
 * Identity key derivation paths — port of
 * `SwiftDashSDK/KeyWallet/KeyDerivation.swift`. Rust builds every path.
 *
 * Indexes are unsigned 32-bit numbers carried in an [Int]: a negative [Int]
 * is an index of `2^31` or more, which cannot be a hardened child and is
 * refused by Rust.
 */
object KeyDerivation {

    /**
     * The DIP-13 ECDSA identity authentication key path for [identityIndex]
     * and [keyIndex] on [network], such as `m/9'/5'/5'/0'/0'/3'/0'` on
     * mainnet.
     *
     * @throws org.dashfoundation.dashsdk.errors.DashSdkError for an index of
     *   `2^31` or more.
     */
    fun identityAuthenticationPath(network: Network, identityIndex: Int, keyIndex: Int): String {
        Sdk.initialize()
        return mapNativeErrors {
            KeyWalletNative.identityAuthenticationPath(network.ffiValue, identityIndex, keyIndex)
        }
    }

    /**
     * The derivation path of the identity key of [keyType] at
     * ([identityIndex], [keyIndex]) on [network], as the wallet derives that
     * key type: the ECDSA identity path for `ECDSA_SECP256K1`, `ECDSA_HASH160`
     * and `EDDSA_25519_HASH160` (the path [identityAuthenticationPath] gives),
     * the hardened tree's path for a post-quantum, ML-KEM or composite type,
     * and the P-384 tree's path for `ECDSA_P384`. A key's derivation
     * breadcrumb is this path.
     *
     * @throws org.dashfoundation.dashsdk.errors.DashSdkError for a type the
     *   wallet does not derive (BLS, a script hash) and an index of `2^31` or
     *   more.
     */
    fun identityKeyDerivationPath(
        network: Network,
        keyType: KeyType,
        identityIndex: Int,
        keyIndex: Int,
    ): String {
        Sdk.initialize()
        return mapNativeErrors {
            KeyWalletNative.identityKeyDerivationPath(
                network.ffiValue,
                keyType.ffiValue,
                identityIndex,
                keyIndex,
            )
        }
    }
}
