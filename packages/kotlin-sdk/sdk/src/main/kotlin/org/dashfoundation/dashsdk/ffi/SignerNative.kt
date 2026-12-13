package org.dashfoundation.dashsdk.ffi

/**
 * Raw JNI surface for the async signer — mirrors
 * `rs-unified-sdk-jni/src/signer.rs`.
 */
internal object SignerNative {

    /**
     * `DashSDKSignerErrorCode::Generic` — unclassified signing failure
     * (the historical behavior). Mirrors `rs-sdk-ffi/src/signer.rs`.
     */
    const val SIGNER_ERROR_CODE_GENERIC = 0

    /**
     * `DashSDKSignerErrorCode::SigningKeyUnavailable` — the signer has no
     * usable private key for the requested public key; the operation itself
     * did not fail. Travels typed across the completion ABI and comes back
     * as `PlatformWalletFFIResultCode::ErrorSigningKeyUnavailable` (31) →
     * `DashSdkError.PlatformWallet.SigningKeyUnavailable`
     * (dashpay/platform#4060 finding 7). Mirrors `rs-sdk-ffi/src/signer.rs`.
     */
    const val SIGNER_ERROR_CODE_KEY_UNAVAILABLE = 1

    /** Create a native `SignerHandle` backed by [bridge] (held as GlobalRef). */
    external fun createSigner(bridge: NativeSignerBridge): Long

    /** Destroy a handle from [createSigner]; drops the bridge ref. Safe on 0. */
    external fun destroySigner(handle: Long)

    /**
     * Complete an in-flight sign request. Exactly once per token; pass
     * either a signature or an error message. [errorCode] is a
     * `DashSDKSignerErrorCode` discriminant classifying a failure
     * ([SIGNER_ERROR_CODE_GENERIC] when unclassified; ignored on success).
     */
    external fun completeSign(
        token: Long,
        signature: ByteArray?,
        errorCode: Int,
        errorMessage: String?,
    )

    /**
     * Whether [signWithIdentityPrivateKey] signs for an identity key of the
     * DPP [keyType]: Rust's answer
     * (`dash_sdk_identity_private_key_signs_key_type`), true for the ECDSA
     * secp256k1 key types (ECDSA_SECP256K1, ECDSA_HASH160) and the
     * post-quantum signature types (ML-DSA-65, SLH-DSA-SHA2-128s, ML-DSA-65
     * Hash256, ML-DSA-44), false for every other type (ECDSA_P384 and
     * ML_DSA_65_ECDSA_P384 among them: Rust does not sign either from a
     * stored private key yet) and for a value outside a byte. Needs no
     * private key, so it is asked before one is decrypted.
     */
    external fun identityPrivateKeySignsKeyType(keyType: Int): Boolean

    /**
     * Whether [privateKey] is the private key of the identity key of the DPP
     * [keyType] whose data is [publicKey], answered without signing anything
     * (`dash_sdk_identity_private_key_match`, the wallet's one rule), for
     * every key type a private key can belong to, EdDSA, BLS, ML-KEM,
     * ECDSA_P384, ML_DSA_65_ECDSA_P384 and ML_KEM_768_ECDH_P384 included,
     * whatever the size of the type's private key (32 bytes, 48, 64, 80 or
     * 112). Returns the code [IdentityPrivateKeyMatch.fromCode] reads:
     * `0` matches, `1` does not match, `2` cannot be checked. Throws nothing.
     * Caller zeroes [privateKey] after the call.
     */
    external fun identityPrivateKeyMatch(
        keyType: Int,
        publicKey: ByteArray,
        privateKey: ByteArray,
        network: Int,
    ): Int

    /**
     * One-shot sign for an identity key with the private key stored for it,
     * in the scheme of the key's type, entirely inside Rust
     * (`dash_sdk_sign_with_identity_private_key`): Rust checks that
     * [privateKey] belongs to the key of type [keyType] whose data is
     * [publicKey] (the bytes the signer callback received), then signs
     * [data]. Caller zeroes [privateKey] after the call.
     * @throws DashSDKException with the FFI error code on failure:
     *   [DashSDKException.CODE_NOT_FOUND] when the private key is not the
     *   key's or not of the size its type takes;
     *   [DashSDKException.CODE_CRYPTO_ERROR] when signing failed;
     *   `InvalidParameter` (1) for a key type
     *   [identityPrivateKeySignsKeyType] refuses.
     */
    external fun signWithIdentityPrivateKey(
        keyType: Int,
        publicKey: ByteArray,
        privateKey: ByteArray,
        network: Int,
        data: ByteArray,
    ): ByteArray?

    /**
     * A signer of one raw secp256k1 [privateKey] (32 bytes):
     * `dash_sdk_signer_create_from_private_key`, as Swift `RawKeySigner.sign`
     * (`KeyWallet/KeyManager.swift`) makes it. Free the handle with
     * [destroySigner]. Rust copies the key; the caller zeroes [privateKey].
     * @throws DashSDKException `InvalidParameter` (1) for a key that is not a
     *   32-byte secp256k1 scalar.
     */
    external fun signerCreateFromPrivateKey(privateKey: ByteArray, network: Int): Long

    /**
     * Sign [data] with a signer from [signerCreateFromPrivateKey]:
     * `dash_sdk_signer_sign`, which hashes [data] with SHA256d and returns the
     * compact recoverable ECDSA signature, as Swift `RawKeySigner.sign` does.
     * @throws DashSDKException [DashSDKException.CODE_CRYPTO_ERROR] when
     *   signing failed.
     */
    external fun signerSign(handle: Long, data: ByteArray): ByteArray?

    /**
     * One-shot derive-then-sign for platform-address keys (the
     * `keyType == 0xFF` branch). Derives an ECDSA secp256k1 key from
     * `(mnemonicUtf8, derivationPath)`, signs [data], returns the signature —
     * entirely inside Rust (`dash_sdk_sign_with_mnemonic_and_path`). The
     * derived key never crosses JNI; the seed + scalar are held in
     * Rust-owned zeroizing buffers. Mirrors
     * `KeychainSigner.signPlatformAddressOnDemand` on iOS.
     *
     * [mnemonicUtf8] is the raw UTF-8 phrase bytes (never a `java.lang.String`,
     * which cannot be scrubbed). The caller OWNS the array and MUST `fill(0)`
     * it after the call; Rust copies it into a scrubbed buffer and holds no
     * other copy.
     * @throws DashSDKException on any derivation/signing failure
     */
    external fun signWithMnemonicAndPathInto(
        mnemonicUtf8: ByteArray,
        derivationPath: String,
        network: Int,
        data: ByteArray,
    ): ByteArray?
}

/**
 * Kotlin side of the async signer vtable. Both methods are invoked from
 * Rust on Tokio worker threads; implementations must be thread-safe and
 * MUST NOT throw.
 *
 * Method names/signatures are looked up by the native trampolines
 * (`signAsync` `([BI[BJ)V`, `canSignWith` `([BI)Z`) — keep in sync with
 * `signer.rs`.
 */
abstract class NativeSignerBridge {

    /**
     * Asynchronously produce a signature for [data] with the private key
     * matching [pubkeyBytes]/[keyType] (KeyType discriminant, or 0xFF for
     * platform-address-hash lookups). MUST return promptly and arrange for
     * [SignerNative.completeSign] to be called with [completionToken]
     * exactly once — Rust bounds the wait at five minutes, after which the
     * request fails with a protocol error.
     */
    abstract fun signAsync(
        pubkeyBytes: ByteArray,
        keyType: Int,
        data: ByteArray,
        completionToken: Long,
    )

    /** Fast synchronous availability check — no I/O beyond a cache/DB hit. */
    abstract fun canSignWith(pubkeyBytes: ByteArray, keyType: Int): Boolean
}
