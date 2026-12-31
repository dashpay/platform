package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.ffi.ShieldedTransferHoldData
import org.dashfoundation.dashsdk.ffi.ShieldedUnresolvedTransferData

/**
 * A shielded transfer whose outcome is not known: it is being sent, or it may
 * have been sent and no proof of its outcome has arrived. Rust reads it from
 * the record it saved before sending. A value is null when the wallet cannot
 * read it. Unsigned fields preserve the full native range.
 */
data class UnresolvedShieldedTransfer(
    /** The shielded account whose notes it spends. */
    val accountIndex: UInt,
    /** The id of its row in the shielded history. */
    val activityId: ByteArray,
    /**
     * The raw Orchard address it pays (43 bytes). When null, the transfer is
     * counted as paying anyone.
     */
    val recipient: ByteArray?,
    /** The amount it pays, in credits. */
    val amount: ULong?,
    /** Its fee, in credits. */
    val fee: ULong?,
    /** When the wallet recorded it, in milliseconds since the epoch. */
    val startedAtMs: ULong?,
    /**
     * How far the re-broadcasts of it have come: 0 until a shielded sync
     * claimed the first one. Not a number of sendings: the first ones move
     * it one by one, and after those a sync can send once and move it past
     * several it missed.
     */
    val rebroadcasts: UInt,
) {
    internal companion object {
        fun fromNative(transfer: ShieldedUnresolvedTransferData) = UnresolvedShieldedTransfer(
            transfer.accountIndex.toUInt(),
            transfer.activityId.copyOf(),
            transfer.recipient?.copyOf(),
            if (transfer.hasAmount) transfer.amount.toULong() else null,
            if (transfer.hasFee) transfer.fee.toULong() else null,
            if (transfer.hasStartedAtMs) transfer.startedAtMs.toULong() else null,
            transfer.rebroadcasts.toUInt(),
        )
    }
}

/**
 * What holds a wallet's shielded transfers
 * ([PlatformWalletManager.shieldedTransferHold]). The rule is Rust's: while
 * [transfers] is not empty or [unreadable] is true, the wallet refuses another
 * shielded transfer with
 * [org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.ShieldedTransferUnresolved],
 * and a payment into the pool for the recipient of a listed transfer. Show it;
 * keep no record of it.
 */
data class ShieldedTransferHold(
    val transfers: List<UnresolvedShieldedTransfer>,
    /**
     * A saved shielded spend of the wallet does not read back, so what it
     * pays is not known.
     */
    val unreadable: Boolean,
) {
    internal companion object {
        fun fromNative(hold: ShieldedTransferHoldData) = ShieldedTransferHold(
            hold.transfers.map { UnresolvedShieldedTransfer.fromNative(it) },
            hold.unreadable,
        )
    }
}
