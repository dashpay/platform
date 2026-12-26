package org.dashfoundation.dashsdk.security

import kotlinx.coroutines.runBlocking
import org.dashfoundation.dashsdk.ffi.MnemonicNative
import org.dashfoundation.dashsdk.ffi.NativeLoader
import org.dashfoundation.dashsdk.ffi.NativeMnemonicBridge
import org.dashfoundation.dashsdk.ffi.copyPassphraseInto

/**
 * Decrypt-on-demand mnemonic resolver — port of
 * `MnemonicResolverAndPersister.swift`.
 *
 * Rust calls [resolveMnemonicInto] synchronously whenever a derivation
 * needs the seed; per the CLAUDE.md doctrine the phrase crosses the
 * boundary exactly there and nowhere else, as raw UTF-8 bytes written
 * into the caller's buffer — never a JVM `String` (the iOS out-buffer
 * discipline; an immutable String can't be scrubbed and would sit in the
 * heap recoverable from a dump). Persisting new mnemonics goes through
 * [WalletStorage.storeMnemonic] (Keystore-wrapped AES-GCM in DataStore).
 *
 * [nativeHandle] is the `MnemonicResolverHandle` to pass into FFI entry
 * points that derive from a stored mnemonic; release with [close].
 */
class MnemonicResolverAndPersister(
    private val storage: WalletStorage,
) : NativeMnemonicBridge(), AutoCloseable {

    private val handleRef: java.util.concurrent.atomic.AtomicLong

    init {
        NativeLoader.ensureLoaded()
        handleRef = java.util.concurrent.atomic.AtomicLong(MnemonicNative.createResolver(this))
    }

    val nativeHandle: Long
        get() = handleRef.get().also {
            check(it != 0L) { "MnemonicResolverAndPersister has been closed" }
        }

    /**
     * Synchronous resolve on the calling (Tokio) thread. `runBlocking` is
     * required — the FFI contract is synchronous write-into-buffer — and
     * safe: this never runs on the main thread. Every intermediate copy
     * of the phrase is zeroed before returning; [out] itself is zeroed by
     * the native trampoline after the copy into Rust-owned memory.
     */
    override fun resolveMnemonicInto(walletId: ByteArray, out: ByteArray): Int = try {
        // A passphrase left by a derivation that stopped between the two
        // callbacks is wiped, never handed to this one.
        takePendingPassphrase()?.wipe()
        val secrets = runBlocking { storage.retrieveSeedSecretsUtf8(walletId) }
        when {
            secrets == null -> RESOLVE_NOT_FOUND
            secrets.mnemonicUtf8.size > out.size -> {
                secrets.wipe()
                RESOLVE_BUFFER_TOO_SMALL
            }
            else -> {
                secrets.mnemonicUtf8.copyInto(out)
                val len = secrets.mnemonicUtf8.size
                secrets.mnemonicUtf8.fill(0)
                // Rust refuses an empty phrase before it asks for the
                // passphrase, so nothing is kept for a call that never comes.
                if (len > 0) {
                    pendingPassphrases[Thread.currentThread()] =
                        PendingPassphrase(walletId.copyOf(), secrets.passphraseUtf8)
                } else {
                    secrets.passphraseUtf8?.fill(0)
                }
                len
            }
        }
    } catch (_: Exception) {
        // Contract: never throw across JNI. A decrypt/Keystore failure on
        // a wallet that MAY have a stored seed is OTHER, not NOT_FOUND —
        // reporting it as "no seed (watch-only)" would misdirect recovery
        // (the iOS `.other` discipline).
        RESOLVE_OTHER
    }

    /**
     * The passphrase callback: the wallet's BIP-39 passphrase, 0 when it has
     * none. Rust calls it right after [resolveMnemonicInto], on the same
     * thread, so it answers with the passphrase read together with that
     * mnemonic ([WalletStorage.retrieveSeedSecretsUtf8]): locking a held
     * wallet between the two callbacks cannot fail a derivation that already
     * has its phrase. Without such a read for [walletId] on this thread it
     * reads [WalletStorage.retrievePassphraseUtf8]. A failed read, a stored
     * passphrase that is empty (no store writes one) and any other exception
     * are [RESOLVE_OTHER], never 0: deriving without a passphrase the wallet
     * has would give another wallet's keys.
     */
    override fun resolvePassphraseInto(walletId: ByteArray, out: ByteArray): Int = try {
        val pending = takePendingPassphrase()
        val plain = if (pending != null && pending.walletId.contentEquals(walletId)) {
            pending.passphraseUtf8
        } else {
            pending?.wipe()
            runBlocking { storage.retrievePassphraseUtf8(walletId) }
        }
        copyPassphraseInto(plain, out)
    } catch (_: Exception) {
        RESOLVE_OTHER
    }

    /** Wipes the passphrase this thread's last [resolveMnemonicInto] kept, if any. */
    override fun discardPendingPassphrase() {
        try {
            takePendingPassphrase()?.wipe()
        } catch (_: Exception) {
            // Contract: never throw across JNI.
        }
    }

    /**
     * The passphrase read with the mnemonic [resolveMnemonicInto] last
     * answered on a thread, for [walletId], until [resolvePassphraseInto]
     * takes it, [discardPendingPassphrase] or the next [resolveMnemonicInto]
     * on that thread wipes it, or [close] wipes them all. Whoever takes it
     * wipes it.
     */
    private class PendingPassphrase(val walletId: ByteArray, val passphraseUtf8: ByteArray?) {
        fun wipe() {
            passphraseUtf8?.fill(0)
        }
    }

    /** By thread: Rust makes both callbacks of a derivation on the same thread. */
    private val pendingPassphrases =
        java.util.concurrent.ConcurrentHashMap<Thread, PendingPassphrase>()

    private fun takePendingPassphrase(): PendingPassphrase? =
        pendingPassphrases.remove(Thread.currentThread())

    /** The passphrases kept between callbacks, the arrays themselves and no copies: for tests. */
    internal val keptPassphrases: List<ByteArray?>
        get() = pendingPassphrases.values.map { it.passphraseUtf8 }

    override fun close() {
        val h = handleRef.getAndSet(0)
        if (h != 0L) MnemonicNative.destroyResolver(h)
        // A copy kept for a callback that never came, on any thread.
        pendingPassphrases.keys.toList().forEach { pendingPassphrases.remove(it)?.wipe() }
    }
}
