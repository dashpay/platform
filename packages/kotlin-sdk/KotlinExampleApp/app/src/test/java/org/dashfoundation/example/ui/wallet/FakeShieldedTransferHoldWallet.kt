package org.dashfoundation.example.ui.wallet

import org.dashfoundation.dashsdk.wallet.ShieldedTransferHold
import org.dashfoundation.dashsdk.wallet.UnresolvedShieldedTransfer

/** A wallet that holds itself as Rust's does: by what it has on file, until a sync settles it or the user releases it. */
internal class FakeShieldedTransferHoldWallet(
    var onFile: ShieldedTransferHold = ShieldedTransferHold(emptyList(), unreadable = false),
) : ShieldedTransferHoldWallet {

    /** What a read throws, when it does. */
    var readError: Exception? = null

    /** Runs in each read after it took what is on file, and can wait there while another read is made. */
    var beforeAnswer: suspend () -> Unit = {}
    var releaseError: Exception? = null

    /** What a shielded sync proves: by default nothing. */
    var onSync: () -> Unit = {}

    var reads = 0
    val released = mutableListOf<UnresolvedShieldedTransfer>()
    var unreadableReleases = 0
    var syncs = 0

    override suspend fun hold(): ShieldedTransferHold {
        reads++
        readError?.let { throw it }
        val answer = onFile
        beforeAnswer()
        return answer
    }

    override suspend fun release(transfer: UnresolvedShieldedTransfer) {
        releaseError?.let { throw it }
        released += transfer
        onFile = onFile.copy(transfers = onFile.transfers.filterNot { it === transfer })
    }

    override suspend fun releaseUnreadable() {
        releaseError?.let { throw it }
        unreadableReleases++
        onFile = onFile.copy(unreadable = false)
    }

    override suspend fun sync() {
        syncs++
        onSync()
    }

    /** A shielded sync saw the transfers executed, or proved that they never can. */
    fun settle() {
        onFile = ShieldedTransferHold(emptyList(), onFile.unreadable)
    }
}

/** 1.50000000001 DASH to an address of bytes 0x07, started 2026-12-23, as the wallet lists it. */
internal fun unresolvedTransfer(
    recipient: ByteArray? = ByteArray(43) { 7 },
    amount: ULong? = 150_000_000_001u,
    fee: ULong? = 150_000_000u,
    startedAtMs: ULong? = 1_798_000_000_000u,
    rebroadcasts: UInt = 0u,
    accountIndex: UInt = 0u,
    activityId: Byte = 9,
) = UnresolvedShieldedTransfer(
    accountIndex = accountIndex,
    activityId = ByteArray(32) { activityId },
    recipient = recipient,
    amount = amount,
    fee = fee,
    startedAtMs = startedAtMs,
    rebroadcasts = rebroadcasts,
)

internal fun heldBy(vararg transfers: UnresolvedShieldedTransfer, unreadable: Boolean = false) =
    ShieldedTransferHold(transfers.toList(), unreadable)
