package org.dashfoundation.dashsdk.security

import kotlinx.coroutines.runBlocking
import org.dashfoundation.dashsdk.errors.releasingAfterPaidCall
import org.dashfoundation.dashsdk.ffi.KeyExchangesNative
import org.dashfoundation.dashsdk.ffi.NativeKeyExchangeSecretStoreBridge

/**
 * [WalletStorage] as the store of key exchange wrapping keys: answers the
 * wallet's two calls for the one random 32-byte key the secrets of its key
 * exchanges are wrapped under. Rust makes the key and does the wrapping; this
 * only keeps the bytes and gives them back.
 * ← Swift `KeychainKeyExchangeWrappingKeyStorage`.
 */
internal class WalletStorageWrappingKeys(
    private val storage: WalletStorage,
) : NativeKeyExchangeSecretStoreBridge() {

    // `runBlocking`: the callbacks are synchronous, and never on the main thread.
    override fun readWrappingKey(walletId: ByteArray, out: ByteArray): Int = answering {
        val key = runBlocking { storage.keyExchangeWrappingKey(walletId) } ?: return STORE_NOT_FOUND
        try {
            if (key.size != out.size) return STORE_FAILED
            key.copyInto(out)
            STORE_FOUND
        } finally {
            key.fill(0)
        }
    }

    override fun writeWrappingKey(walletId: ByteArray, key: ByteArray): Int = answering {
        runBlocking { storage.storeKeyExchangeWrappingKey(walletId, key) }
        STORE_STORED
    }

    /** [call]'s answer, or the code of what it threw: nothing is thrown across JNI. */
    private inline fun answering(call: () -> Int): Int = try {
        call()
    } catch (_: KeystoreDeviceLockedException) {
        STORE_LOCKED
    } catch (_: Exception) {
        STORE_FAILED
    }
}

/**
 * Runs [call] with a native secret store over [storage], created for it and
 * destroyed once it ended. [call] may have paid, so a store that cannot be
 * destroyed does not change how it ended ([releasingAfterPaidCall]). [call] must
 * not return while Rust still uses the handle: a blocking native call does not.
 * Tests replace [create] and [destroy], as they never load the native library.
 */
internal inline fun <T> withKeyExchangeSecretStore(
    storage: WalletStorage,
    create: (WalletStorageWrappingKeys) -> Long = KeyExchangesNative::createSecretStore,
    destroy: (Long) -> Unit = KeyExchangesNative::destroySecretStore,
    call: (handle: Long) -> T,
): T {
    val handle = create(WalletStorageWrappingKeys(storage))
    check(handle != 0L) { "native createSecretStore returned no handle" }
    try {
        return call(handle)
    } finally {
        releasingAfterPaidCall("the key exchange secret store") { destroy(handle) }
    }
}
