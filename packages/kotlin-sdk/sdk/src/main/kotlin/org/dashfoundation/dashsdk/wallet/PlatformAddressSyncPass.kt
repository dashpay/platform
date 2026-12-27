package org.dashfoundation.dashsdk.wallet

import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

/**
 * One completed Platform address sync pass: when it ended and each wallet's
 * result. Port of Swift's `PlatformAddressSyncEvent`
 * (`PlatformWalletManagerAddressSync.swift`), the value
 * [PlatformWalletManager.lastPlatformAddressSyncEvent] holds.
 *
 * @property syncUnixSeconds unix seconds at which the pass ended.
 * @property passId the pass's id, as [WalletSyncEvent.PlatformAddressPassCompleted.passId].
 * @property walletResults each wallet's result, in the order Rust sent them.
 */
data class PlatformAddressSyncPass(
    val syncUnixSeconds: Long,
    val passId: Long,
    val walletResults: List<WalletSyncEvent.PlatformAddressResult>,
) {
    /** The result of [walletId] in this pass, or null when the pass did not sync it. */
    fun result(walletId: ByteArray): WalletSyncEvent.PlatformAddressResult? =
        walletResults.firstOrNull { it.walletId.contentEquals(walletId) }
}

/**
 * Collects a pass's wallet results as the event bridge delivers them and
 * keeps the last completed pass. Rust delivers one pass's events from one
 * callback, in order (each wallet's result, then the pass boundary), and
 * never runs two passes at once, so the results collected up to a boundary
 * are exactly that pass's.
 *
 * Every method takes one lock, so a pass completing while the manager is
 * reset or closed can not publish after it: [clear] and [close] empty what
 * is held, and after [close] nothing is published again.
 */
internal class PlatformAddressSyncPassRecorder {
    private val lock = Any()
    private val pending = ArrayList<WalletSyncEvent.PlatformAddressResult>()
    private var closed = false
    private val _last = MutableStateFlow<PlatformAddressSyncPass?>(null)

    /** The last completed pass, null before one or after [clear] / [close]. */
    val last: StateFlow<PlatformAddressSyncPass?> = _last.asStateFlow()

    fun walletResult(result: WalletSyncEvent.PlatformAddressResult) {
        synchronized(lock) {
            if (!closed) pending.add(result)
        }
    }

    fun passCompleted(syncUnixSeconds: Long, passId: Long) {
        synchronized(lock) {
            val pass = PlatformAddressSyncPass(syncUnixSeconds, passId, pending.toList())
            pending.clear()
            if (!closed) _last.value = pass
        }
    }

    /** Forget the last pass, as a reset of the sync state does. */
    fun clear() {
        synchronized(lock) {
            pending.clear()
            _last.value = null
        }
    }

    /** Forget the last pass and publish none again: the manager is closing. */
    fun close() {
        synchronized(lock) {
            closed = true
            pending.clear()
            _last.value = null
        }
    }
}
