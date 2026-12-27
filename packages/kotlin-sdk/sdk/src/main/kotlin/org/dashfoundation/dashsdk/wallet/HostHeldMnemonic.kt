package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.ffi.NativeMnemonicBridge
import org.dashfoundation.dashsdk.ffi.copyPassphraseInto
import org.dashfoundation.dashsdk.security.WalletStorage
import org.dashfoundation.dashsdk.security.strictSeedSecretsUtf8

/**
 * Where a wallet's mnemonic lives once [PlatformWalletManager.createWallet]
 * has returned. A host wallet that keeps the mnemonic in its own encrypted
 * store picks [HOST_HELD] so the phrase is not stored a second time.
 *
 * Identity private keys are not covered: the SDK stores those in
 * [WalletStorage] under either value.
 */
enum class MnemonicStorage {
    /**
     * The SDK stores the mnemonic itself, encrypted under an Android Keystore
     * key ([WalletStorage.storeMnemonic]). Derivation and signing work after
     * every process start with no step from the host.
     */
    STORED,

    /**
     * The SDK writes no mnemonic. The phrase is held in memory
     * ([WalletStorage.holdsMnemonic]) until [PlatformWalletManager.lockWallet],
     * until the wallet is removed, or until its manager closes. A wallet
     * loaded after that, or after a process restart, has no mnemonic, and
     * every call that derives or signs from it fails as for a wallet that has
     * none, until the host hands the phrase over again with
     * [PlatformWalletManager.unlockWalletWithMnemonic].
     */
    HOST_HELD,
}

/**
 * A mnemonic resolver that answers for one wallet with one phrase, and the
 * BIP-39 passphrase that goes with it, that are not held or stored yet: what
 * [holdMnemonicOnceVerified] shows Rust, so that the phrase reaches
 * [WalletStorage], where every other call reads it, only after Rust has
 * confirmed it.
 *
 * Borrows [mnemonicUtf8] and [passphraseUtf8] (`null` for no passphrase); the
 * owner wipes them.
 */
internal class CandidateMnemonicBridge(
    private val walletId: ByteArray,
    private val mnemonicUtf8: ByteArray,
    private val passphraseUtf8: ByteArray? = null,
) : NativeMnemonicBridge() {
    override fun resolveMnemonicInto(walletId: ByteArray, out: ByteArray): Int = when {
        !walletId.contentEquals(this.walletId) -> RESOLVE_NOT_FOUND
        mnemonicUtf8.size > out.size -> RESOLVE_BUFFER_TOO_SMALL
        else -> {
            mnemonicUtf8.copyInto(out)
            mnemonicUtf8.size
        }
    }

    override fun resolvePassphraseInto(walletId: ByteArray, out: ByteArray): Int = when {
        !walletId.contentEquals(this.walletId) -> RESOLVE_OTHER
        // [copyPassphraseInto] wipes what it is given, and these bytes are borrowed.
        else -> copyPassphraseInto(passphraseUtf8?.copyOf(), out)
    }
}

/**
 * Hold [mnemonic] in [walletStorage] as the mnemonic of [walletId], with its
 * BIP-39 [passphrase] (`null` or empty for none), but only once [verify] has
 * returned for the two. [verify] is Rust's check that the phrase
 * reproduces the wallet's key material, run against a resolver that answers
 * with this phrase alone; when it throws, nothing is held, a mnemonic already
 * held for the wallet stays as it was, and the error propagates.
 *
 * The order is the contract: no other call can read a phrase that has not
 * passed the check, so a host that hands over another wallet's mnemonic gets a
 * refusal and never that wallet's keys under this wallet's id. Lives here,
 * outside [PlatformWalletManager.unlockWalletWithMnemonic], so a JVM test pins
 * it without the native library.
 */
internal suspend fun holdMnemonicOnceVerified(
    walletStorage: WalletStorage,
    walletId: ByteArray,
    mnemonic: String,
    passphrase: String? = null,
    verify: suspend (candidate: NativeMnemonicBridge) -> Unit,
) {
    require(walletId.size == 32) { "walletId must be 32 bytes, got ${walletId.size}" }
    val (candidate, candidatePassphrase) = strictSeedSecretsUtf8(mnemonic, passphrase)
    try {
        verify(CandidateMnemonicBridge(walletId, candidate, candidatePassphrase))
        // The storage takes ownership of the bytes it is given, so it gets
        // copies and this function wipes its own.
        walletStorage.holdMnemonicUtf8(walletId, candidate.copyOf(), candidatePassphrase?.copyOf())
    } finally {
        candidate.fill(0)
        candidatePassphrase?.fill(0)
    }
}
