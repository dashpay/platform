package org.dashfoundation.dashsdk.ffi

/**
 * Thin JNI surface over the wallet utilities the Swift SDK calls, implemented
 * in `rs-unified-sdk-jni/src/wallet_utilities.rs`: mnemonic and Core address
 * validation, an account's extended public key as text, a provider key at an
 * index, an identity key derived at its wallet slot, and which identity key a
 * private key belongs to. The method descriptors there are checked only at
 * runtime: change both sides together and keep
 * `FfiSmokeTest.shouldBindTheWalletUtilitySymbols` passing.
 */
internal object WalletUtilitiesNative {
    init { NativeLoader.ensureLoaded() }

    /** `platform_wallet_mnemonic_validate`: whether [phrase] is a BIP-39 mnemonic in any supported language. */
    external fun mnemonicValidate(phrase: String): Boolean

    /** `platform_wallet_address_validate`: whether [address] is a Core address of [networkOrd]. */
    external fun addressValidate(address: String, networkOrd: Int): Boolean

    /**
     * `platform_wallet_account_xpub_to_string`: the text form of an account's
     * extended public key [bytes].
     * @throws DashSDKException for empty or malformed bytes
     */
    external fun accountXpubToString(bytes: ByteArray): String

    /**
     * `platform_wallet_provider_key_at_index`: the provider key of [kind] (the
     * account type tag 8, 9, 10 or 11) at [index] of the wallet
     * [walletHandle], derived with the mnemonic [resolverHandle] gives.
     * @throws DashSDKException on any failure, including a [kind] outside a
     *   byte or a negative [index]
     */
    external fun providerKeyAtIndex(
        walletHandle: Long,
        resolverHandle: Long,
        kind: Int,
        index: Int,
        includePrivate: Boolean,
    ): ProviderDerivedKeyNativeData

    /**
     * `dash_sdk_derive_identity_key_of_type_at_slot_with_resolver`: the
     * identity key of [keyType] the wallet [walletId] derives at
     * ([identityIndex], [keyId]) on [networkOrd]. With
     * [expectedPublicKeyData] Rust returns the key only when it is that key
     * and otherwise throws its `NotFound`. The caller zeroes the returned
     * private key.
     */
    external fun deriveIdentityKeyAtSlot(
        networkOrd: Int,
        walletId: ByteArray,
        resolverHandle: Long,
        keyType: Int,
        identityIndex: Int,
        keyId: Int,
        expectedPublicKeyData: ByteArray?,
    ): DerivedIdentityKeyNativeData

    /**
     * `dash_sdk_identity_public_key_id_for_private_key`: the id of the key
     * (parallel arrays, one entry per key; [disabledAt] 0 for an enabled key)
     * that [privateKey] belongs to on [networkOrd], or -1 when none does.
     * @throws DashSDKException for arrays of different lengths, a negative id
     *   or `disabledAt`, a key type outside a byte, or a refusal by Rust
     */
    external fun identityPublicKeyIdForPrivateKey(
        privateKey: ByteArray,
        keyIds: IntArray,
        keyTypes: IntArray,
        keyData: Array<ByteArray>,
        disabledAt: LongArray,
        networkOrd: Int,
    ): Long
}

/**
 * JNI result of [WalletUtilitiesNative.providerKeyAtIndex]; constructor
 * descriptor `(ILjava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V`.
 */
class ProviderDerivedKeyNativeData(
    @JvmField val index: Int,
    @JvmField val publicKeyHex: String?,
    @JvmField val legacyPublicKeyHex: String?,
    @JvmField val nodeIdHex: String?,
    @JvmField val privateKeyHex: String?,
    @JvmField val address: String?,
    @JvmField val privateKeyWif: String?,
)

/**
 * JNI result of [WalletUtilitiesNative.deriveIdentityKeyAtSlot]; constructor
 * descriptor `([B[B[BLjava/lang/String;)V`.
 */
class DerivedIdentityKeyNativeData(
    @JvmField val privateKey: ByteArray,
    @JvmField val publicKeyData: ByteArray,
    @JvmField val publicKeyHash: ByteArray,
    @JvmField val derivationPath: String,
)
