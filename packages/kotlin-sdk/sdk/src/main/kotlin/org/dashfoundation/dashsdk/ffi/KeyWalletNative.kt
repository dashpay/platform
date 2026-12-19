package org.dashfoundation.dashsdk.ffi

/**
 * Raw JNI surface for the stateless KeyWallet helpers: mirrors
 * `rs-unified-sdk-jni/src/keywallet.rs`, one export per `platform-wallet-ffi`
 * function.
 *
 * Internal: the public API is [org.dashfoundation.dashsdk.keywallet.Mnemonic],
 * [org.dashfoundation.dashsdk.keywallet.Address] and
 * [org.dashfoundation.dashsdk.keywallet.KeyDerivation]. Networks are
 * `Network.ffiValue`; a string holding U+0000 is refused rather than cut short.
 */
internal object KeyWalletNative {

    /**
     * Whether [phrase] is a BIP-39 mnemonic in any supported language
     * (`platform_wallet_mnemonic_validate`). False for a string holding
     * U+0000 or an unpaired surrogate. Never throws.
     */
    external fun mnemonicValidate(phrase: String): Boolean

    /**
     * The 32-byte wallet id of [mnemonic] and [passphrase] on [network]
     * (`platform_wallet_wallet_id_from_mnemonic_with_passphrase`). A null or
     * empty [passphrase] gives the id of the phrase alone.
     * @throws DashSDKException with the platform-wallet error.
     */
    external fun walletIdFromMnemonic(mnemonic: String, passphrase: String?, network: Int): ByteArray

    /**
     * The first receive address of [mnemonic] on [network]
     * (`platform_wallet_first_receive_address_from_mnemonic`).
     * @throws DashSDKException with the platform-wallet error.
     */
    external fun firstReceiveAddressFromMnemonic(mnemonic: String, network: Int): String

    /**
     * Whether [address] is a valid Core address on [network]
     * (`platform_wallet_address_validate`). Never throws.
     */
    external fun addressValidate(address: String, network: Int): Boolean

    /**
     * The DIP-13 ECDSA identity authentication path
     * (`platform_wallet_identity_authentication_path`). Each index is read as
     * an unsigned 32-bit number.
     * @throws DashSDKException with the platform-wallet error.
     */
    external fun identityAuthenticationPath(network: Int, identityIndex: Int, keyIndex: Int): String

    /**
     * The derivation path of an identity key of [keyType] (a DPP key type
     * number) (`platform_wallet_identity_key_derivation_path`). Indexes as for
     * [identityAuthenticationPath].
     * @throws DashSDKException with the platform-wallet error.
     */
    external fun identityKeyDerivationPath(
        network: Int,
        keyType: Int,
        identityIndex: Int,
        keyIndex: Int,
    ): String

    /**
     * The BIP-39 word list of [language] (an `FFIMnemonicLanguage` ordinal),
     * joined with `\n` (`platform_wallet_mnemonic_word_list`).
     * @throws DashSDKException with the platform-wallet error.
     */
    external fun mnemonicWordList(language: Int): String

    /**
     * [phrase] NFKD-normalized, lowercased, whitespace collapsed
     * (`platform_wallet_mnemonic_normalize_phrase`), or [phrase] itself if it
     * holds U+0000 or an unpaired surrogate.
     * @throws DashSDKException with the platform-wallet error.
     */
    external fun mnemonicNormalizePhrase(phrase: String): String

    /**
     * [phrase] cleaned up, CJK ideographs split into words
     * (`platform_wallet_mnemonic_cleanup_phrase`), or [phrase] itself if it
     * holds U+0000 or an unpaired surrogate.
     * @throws DashSDKException with the platform-wallet error.
     */
    external fun mnemonicCleanupPhrase(phrase: String): String
}
