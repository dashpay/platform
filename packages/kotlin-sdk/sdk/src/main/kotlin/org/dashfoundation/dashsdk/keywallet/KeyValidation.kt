package org.dashfoundation.dashsdk.keywallet

import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.ffi.MasternodeVotingKeyNative
import org.dashfoundation.dashsdk.ffi.WalletUtilitiesNative

/**
 * Typed private keys: reading one and finding the identity key it belongs to.
 * Port of `SwiftDashSDK/Utils/KeyValidation.swift`
 * (`privateKeyBytes(fromText:)`, `matchPrivateKeyToPublicKeys`), over the
 * same Rust functions (`dash_sdk_private_key_bytes_from_text`,
 * `dash_sdk_identity_public_key_id_for_private_key`), so both SDKs read a
 * typed key and match it by one rule.
 */
object KeyValidation {

    /** One identity key a private key may belong to. */
    class PublicKeyCandidate(
        /** The key id. */
        val id: Int,
        /** The key type's number (`KeyType.ffiValue`, the dpp `KeyType`). */
        val keyType: Int,
        /** The key data as the identity holds it. */
        val data: ByteArray,
        /** When the key was disabled, in milliseconds; null for an enabled key. */
        val disabledAt: Long? = null,
    )

    /**
     * The 32 secret bytes of a private key typed as 64 hex characters or in
     * WIF. Rust reads the text and decides which form it is. The returned
     * array is the caller's to zero. [text] crosses JNI as a UTF-8 copy that
     * is zeroed before this returns; the [String] itself cannot be zeroed.
     *
     * @throws org.dashfoundation.dashsdk.errors.DashSdkError with Rust's
     *   reason when the text is neither form, an uncompressed WIF, not a
     *   secp256k1 secret key, or contains a NUL character. The reason never
     *   contains the text.
     */
    fun privateKeyBytesFromText(text: String): ByteArray {
        Sdk.initialize()
        val utf8 = text.toByteArray(Charsets.UTF_8)
        try {
            return mapNativeErrors { MasternodeVotingKeyNative.privateKeyBytesFromText(utf8) }
        } finally {
            utf8.fill(0)
        }
    }

    /**
     * The id of the key of [publicKeys] that [privateKey] belongs to on
     * [network], or null when none holds it. Rust picks the key: of the keys
     * dpp's ownership check matches, an enabled key first, then the lowest key
     * id. A key whose type takes no private key of this size matches nothing.
     * [privateKey] stays the caller's to zero.
     *
     * @throws IllegalArgumentException for a negative key id or `disabledAt`
     * @throws org.dashfoundation.dashsdk.errors.DashSdkError when Rust refuses
     *   the input (a key type that names no key type, for one)
     */
    fun matchPrivateKeyToPublicKeys(
        privateKey: ByteArray,
        publicKeys: List<PublicKeyCandidate>,
        network: Network,
    ): Int? {
        publicKeys.forEachIndexed { index, key ->
            require(key.id >= 0) { "publicKeys[$index].id must be non-negative" }
            require((key.disabledAt ?: 0L) >= 0) { "publicKeys[$index].disabledAt must be non-negative" }
        }
        Sdk.initialize()
        val found = mapNativeErrors {
            WalletUtilitiesNative.identityPublicKeyIdForPrivateKey(
                privateKey,
                IntArray(publicKeys.size) { publicKeys[it].id },
                IntArray(publicKeys.size) { publicKeys[it].keyType },
                Array(publicKeys.size) { publicKeys[it].data },
                LongArray(publicKeys.size) { publicKeys[it].disabledAt ?: 0L },
                network.ffiValue,
            )
        }
        return if (found < 0) null else found.toInt()
    }
}
