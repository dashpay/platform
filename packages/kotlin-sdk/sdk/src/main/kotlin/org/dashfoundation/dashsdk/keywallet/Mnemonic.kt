package org.dashfoundation.dashsdk.keywallet

import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.ffi.KeyWalletNative
import org.dashfoundation.dashsdk.ffi.MnemonicNative

/**
 * BIP-39 mnemonic operations — port of `SwiftDashSDK/KeyWallet/Mnemonic.swift`.
 * Every operation runs in Rust (platform-wallet-ffi); the phrase transits
 * Kotlin only to be shown for backup, typed in, and stored encrypted.
 *
 * A phrase or passphrase holding U+0000 never reaches Rust cut short at the
 * NUL: [validate] answers false, [normalizePhrase] and [cleanupPhrase] return
 * it unchanged (as Swift does), and the other calls throw
 * [org.dashfoundation.dashsdk.errors.DashSdkError.InvalidParameter].
 */
object Mnemonic {

    /** Mirror of the iOS `MnemonicLanguage` enum (FFIMnemonicLanguage ordinals). */
    enum class Language(val ffiValue: Int) {
        ENGLISH(0),
        CHINESE_SIMPLIFIED(1),
        CHINESE_TRADITIONAL(2),
        CZECH(3),
        FRENCH(4),
        ITALIAN(5),
        JAPANESE(6),
        KOREAN(7),
        PORTUGUESE(8),
        SPANISH(9),
    }

    /**
     * Generate a fresh mnemonic. [wordCount] ∈ {12, 15, 18, 21, 24}.
     * @throws org.dashfoundation.dashsdk.errors.DashSdkError on failure
     */
    fun generate(wordCount: Int = 12, language: Language = Language.ENGLISH): String {
        Sdk.initialize()
        return mapNativeErrors { MnemonicNative.generateMnemonic(wordCount, language.ffiValue) }
    }

    /**
     * Whether [phrase] is a valid BIP-39 mnemonic in any supported language:
     * exactly the phrases the wallet manager accepts when it creates a wallet.
     * Rust gives no reason for a refusal (word count, unknown word, checksum).
     */
    fun validate(phrase: String): Boolean {
        Sdk.initialize()
        return KeyWalletNative.mnemonicValidate(phrase)
    }

    /**
     * The 32-byte id the platform wallet manager gives the wallet of
     * [mnemonic] on [network], computed without creating a wallet. The id is
     * network-scoped: one phrase has a distinct id per network.
     *
     * @throws org.dashfoundation.dashsdk.errors.DashSdkError for a phrase in
     *   no supported wordlist.
     */
    fun walletId(mnemonic: String, network: Network): ByteArray =
        walletId(mnemonic, passphrase = null, network = network)

    /**
     * The 32-byte id the platform wallet manager gives the wallet of
     * [mnemonic] and the BIP-39 [passphrase] (the "25th word") on [network],
     * computed without creating a wallet. Null and `""` give the id of the
     * phrase alone; any other passphrase gives a different id. Rust refuses a
     * passphrase no wallet can have (1024 UTF-8 bytes or more).
     *
     * [PlatformWalletManager.createWallet][org.dashfoundation.dashsdk.wallet.PlatformWalletManager.createWallet]
     * takes no passphrase, so a wallet created through the Kotlin SDK has the
     * id of the phrase alone; the id for a non-empty passphrase is that of a
     * wallet another app (such as the Swift SDK) created with it.
     *
     * @throws org.dashfoundation.dashsdk.errors.DashSdkError for a phrase in
     *   no supported wordlist or a refused passphrase.
     */
    fun walletId(mnemonic: String, passphrase: String?, network: Network): ByteArray {
        Sdk.initialize()
        return mapNativeErrors {
            KeyWalletNative.walletIdFromMnemonic(mnemonic, passphrase, network.ffiValue)
        }
    }

    /**
     * The first receive address of [mnemonic] on [network]: index 0 of the
     * external chain of BIP-44 account 0. Only the address comes back.
     * It is derived with no BIP-39 passphrase, as a wallet created through
     * the Kotlin SDK is.
     *
     * @throws org.dashfoundation.dashsdk.errors.DashSdkError for a phrase in
     *   no supported wordlist.
     */
    fun firstReceiveAddress(mnemonic: String, network: Network): String {
        Sdk.initialize()
        return mapNativeErrors {
            KeyWalletNative.firstReceiveAddressFromMnemonic(mnemonic, network.ffiValue)
        }
    }

    /**
     * The 2048 words of the BIP-39 word list of [language], the primitive a
     * restore screen builds its word checks from.
     */
    fun wordList(language: Language): List<String> {
        Sdk.initialize()
        return mapNativeErrors { KeyWalletNative.mnemonicWordList(language.ffiValue) }.split('\n')
    }

    /** [phrase] NFKD-normalized, lowercased and with its whitespace collapsed. */
    fun normalizePhrase(phrase: String): String {
        // Rust would read only the part before the NUL; as Swift does, hand
        // the phrase back unchanged.
        if ('\u0000' in phrase) return phrase
        Sdk.initialize()
        return mapNativeErrors { KeyWalletNative.mnemonicNormalizePhrase(phrase) }
    }

    /** [phrase] with minimal cleanup and CJK ideographs split into words. */
    fun cleanupPhrase(phrase: String): String {
        if ('\u0000' in phrase) return phrase
        Sdk.initialize()
        return mapNativeErrors { KeyWalletNative.mnemonicCleanupPhrase(phrase) }
    }
}
