package org.dashfoundation.dashsdk.ffi

/**
 * Raw JNI surface for the mnemonic resolver — mirrors
 * `rs-unified-sdk-jni/src/mnemonic.rs`.
 */
internal object MnemonicNative {

    /**
     * Create a native `MnemonicResolverHandle` backed by [bridge], with its
     * passphrase callback (`dash_sdk_mnemonic_resolver_create_with_passphrase`):
     * every derivation reads the wallet's phrase through
     * [NativeMnemonicBridge.resolveMnemonicInto] and then its BIP-39
     * passphrase through [NativeMnemonicBridge.resolvePassphraseInto].
     * The bridge is held as a JNI GlobalRef until [destroyResolver].
     */
    external fun createResolver(bridge: NativeMnemonicBridge): Long

    /** Destroy a handle from [createResolver]; drops the bridge ref. Safe on 0. */
    external fun destroyResolver(handle: Long)

    /**
     * Generate a BIP-39 mnemonic (platform-wallet-ffi). wordCount ∈ {12,15,18,21,24};
     * language is the FFIMnemonicLanguage ordinal (0 = English).
     * @throws DashSDKException on failure
     */
    external fun generateMnemonic(wordCount: Int, language: Int): String
}

/**
 * Kotlin side of the synchronous mnemonic- and passphrase-resolve callbacks.
 * Called from Rust (possibly on Tokio worker threads) — implementations must
 * be thread-safe and fast, and MUST NOT throw.
 *
 * Method names and the `([B[B)I` signature are looked up by the native
 * trampolines — keep in sync with `mnemonic.rs`.
 */
abstract class NativeMnemonicBridge {

    companion object {
        /** No mnemonic stored for the wallet (watch-only / external-signable). */
        const val RESOLVE_NOT_FOUND: Int = -1

        /** The phrase does not fit in the caller-supplied buffer. */
        const val RESOLVE_BUFFER_TOO_SMALL: Int = -2

        /**
         * A mnemonic IS stored but could not be produced — Keystore
         * locked, decrypt failure, etc. Distinct from [RESOLVE_NOT_FOUND]
         * so a transient failure is never reported as "this wallet has no
         * seed" (the iOS `.other` channel; collapsing them points the
         * user toward the wrong remediation).
         */
        const val RESOLVE_OTHER: Int = -3
    }

    /**
     * Write the UTF-8 bytes of the BIP-39 phrase for the 32-byte
     * [walletId] into the caller-supplied [out] buffer and return the
     * byte count, or [RESOLVE_NOT_FOUND] / [RESOLVE_BUFFER_TOO_SMALL].
     *
     * Out-buffer discipline (mirrors iOS `MaskedMnemonicUTF8` /
     * `retrieveMnemonicUTF8Bytes`): the phrase must never be materialized
     * as a JVM `String` — an immutable String cannot be scrubbed and
     * lives on the heap until (if ever) collected, recoverable from a
     * heap dump. Implementations copy raw bytes into [out] and zero every
     * intermediate buffer of their own before returning; the native
     * trampoline zeroes [out] after copying it into Rust-owned memory.
     */
    abstract fun resolveMnemonicInto(walletId: ByteArray, out: ByteArray): Int

    /**
     * Write the UTF-8 bytes of the BIP-39 passphrase (the "25th word") of the
     * 32-byte [walletId] into [out] and return the byte count, with the same
     * out-buffer discipline as [resolveMnemonicInto]. Rust asks for it right
     * after the phrase, on every derivation.
     *
     * Return 0 only when the wallet is known to have no passphrase. A
     * passphrase that should be there and cannot be read returns
     * [RESOLVE_OTHER] (or [RESOLVE_BUFFER_TOO_SMALL] when it does not fit):
     * Rust then derives nothing, because deriving without the passphrase would
     * give another wallet's keys. Which passphrases are valid is Rust's to
     * check. Port of the passphrase callback of Swift
     * `MnemonicResolverAndPersister`.
     */
    abstract fun resolvePassphraseInto(walletId: ByteArray, out: ByteArray): Int

    /**
     * Called by the native side on the calling thread when a callback of a
     * derivation failed, so the [resolvePassphraseInto] that would follow
     * [resolveMnemonicInto] never comes or never reached this bridge. A bridge
     * that keeps the passphrase it read with the phrase for that call wipes it
     * here. Never throws; the default does nothing.
     */
    open fun discardPendingPassphrase() {}
}

/**
 * What a [NativeMnemonicBridge.resolvePassphraseInto] returns for the
 * passphrase bytes [plain] it read (`null`: the wallet has none): the byte
 * count copied into [out], 0 for none, [NativeMnemonicBridge.RESOLVE_OTHER]
 * for an empty array (a passphrase is never stored empty, so an empty one is
 * a failed read) and [NativeMnemonicBridge.RESOLVE_BUFFER_TOO_SMALL] when it
 * does not fit. Wipes [plain] in every case.
 */
internal fun copyPassphraseInto(plain: ByteArray?, out: ByteArray): Int {
    if (plain == null) return 0
    return try {
        when {
            plain.isEmpty() -> NativeMnemonicBridge.RESOLVE_OTHER
            plain.size > out.size -> NativeMnemonicBridge.RESOLVE_BUFFER_TOO_SMALL
            else -> {
                plain.copyInto(out)
                plain.size
            }
        }
    } finally {
        plain.fill(0)
    }
}
