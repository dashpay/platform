package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.ffi.ShieldedSpendPlanData

/**
 * The shielded spend a [ShieldedSpendPlan] plans, numbered as the FFI's
 * `kind` byte numbers it (`3`, the shield from an identity, spends no notes).
 * Port of Swift's `ShieldedSpendKind` (`PlatformWalletManagerShieldedSync.swift`).
 */
enum class ShieldedSpendKind(internal val native: Int) {
    Transfer(0),
    Unshield(1),
    Withdrawal(2),
    IdentityTopUp(4),
    ;

    internal companion object {
        fun fromNative(native: Int): ShieldedSpendKind =
            entries.firstOrNull { it.native == native }
                ?: throw DashSdkError.SerializationError("unknown shielded spend plan kind $native")
    }
}

/**
 * What a planned shielded spend sends: an exact amount with the fee on top,
 * or the most the largest notes can send after their fee: largest first, at
 * most as many notes as one transition spends, a note joining only when it
 * adds more than the fee it costs (a withdrawal sweep is also capped at the
 * maximum withdrawal); notes left out stay unspent. Port of Swift's
 * `ShieldedSpendAmount`.
 */
sealed class ShieldedSpendAmount {
    /** Send exactly [credits]; the fee comes on top. */
    data class Exact(val credits: Long) : ShieldedSpendAmount()

    /** Send the most the selected notes can send after their fee. */
    data object SweepAll : ShieldedSpendAmount()
}

/**
 * A shielded spend planned before it is confirmed
 * ([PlatformWalletManager.shieldedPlanSpend],
 * [PlatformWalletManager.shieldedPlanWithdrawal]): the notes Rust would
 * select now, by count and digest, and their exact fee. All amounts are
 * credits.
 * Pass it as `plan` to the spend to run exactly this plan; the spend throws
 * [DashSdkError.PlatformWallet.ShieldedPlanChanged] when the notes moved
 * since. Port of Swift's `ShieldedSpendPlan`.
 *
 * Compares by value, the digest by content. [digest] returns a copy.
 */
class ShieldedSpendPlan(
    val kind: ShieldedSpendKind,
    /**
     * The Core fee rate (duffs/byte) a withdrawal plan was made at, `0` for
     * the other kinds. Pass it as `coreFeePerByte` to the withdrawal's `plan`
     * overload: another rate that passes Rust's withdrawal check throws
     * [DashSdkError.PlatformWallet.ShieldedPlanChanged], and an invalid one
     * (zero, or not a Fibonacci number) is refused by that check instead.
     */
    val coreFeePerByte: Int,
    /**
     * What the spend reserves for the recipient: the amount sent, or for a
     * withdrawal the reserve for Core, of which the Core fee is taken.
     */
    val amount: Long,
    /**
     * What the recipient receives, a quote at the plan's protocol version:
     * [amount] for a transfer; for an unshield and an identity top-up, what
     * is credited after the fee of the block that executes the spend, which
     * is [amount] unless that fee differs from [fee]; for a withdrawal, the
     * output the protocol pays (from a reserve that moves the same way):
     * [amount] truncated to whole duffs at versions 12 and 13, minus the Core
     * fee as well from 14. The spend checks [amount] and [fee], not this: a
     * withdrawal still queued when a later version pools it is paid at that
     * version.
     */
    val recipientAmount: Long,
    /**
     * The exact fee for the selected notes at the plan's protocol version.
     * For an unshield, an identity top-up and a withdrawal it is a quote: the
     * spend signs [totalDebited], and the fee of the block that executes it
     * is taken from that, so a fee schedule that changes while the spend is
     * queued changes what the recipient is credited (or a withdrawal's
     * reserve).
     */
    val fee: Long,
    /** The sum of the selected notes. */
    val totalInput: Long,
    /** What leaves the pool: [amount] + [fee] (any rest returns as change). */
    val totalDebited: Long,
    val noteCount: Int,
    digest: ByteArray,
) {
    private val digestBytes: ByteArray = digest.copyOf()

    /** 32 bytes naming the selection; opaque to the host. A copy. */
    val digest: ByteArray get() = digestBytes.copyOf()

    /** The digest for the native call, without a copy. */
    internal val nativeDigest: ByteArray get() = digestBytes

    override fun equals(other: Any?): Boolean =
        this === other || (
            other is ShieldedSpendPlan &&
                kind == other.kind &&
                coreFeePerByte == other.coreFeePerByte &&
                amount == other.amount &&
                recipientAmount == other.recipientAmount &&
                fee == other.fee &&
                totalInput == other.totalInput &&
                totalDebited == other.totalDebited &&
                noteCount == other.noteCount &&
                digestBytes.contentEquals(other.digestBytes)
            )

    override fun hashCode(): Int {
        var result = kind.hashCode()
        result = 31 * result + coreFeePerByte
        result = 31 * result + amount.hashCode()
        result = 31 * result + recipientAmount.hashCode()
        result = 31 * result + fee.hashCode()
        result = 31 * result + totalInput.hashCode()
        result = 31 * result + totalDebited.hashCode()
        result = 31 * result + noteCount
        result = 31 * result + digestBytes.contentHashCode()
        return result
    }

    override fun toString(): String =
        "ShieldedSpendPlan(kind=$kind, coreFeePerByte=$coreFeePerByte, amount=$amount, " +
            "recipientAmount=$recipientAmount, fee=$fee, totalInput=$totalInput, " +
            "totalDebited=$totalDebited, noteCount=$noteCount)"

    internal companion object {
        fun fromNative(data: ShieldedSpendPlanData): ShieldedSpendPlan = ShieldedSpendPlan(
            kind = ShieldedSpendKind.fromNative(data.kind),
            coreFeePerByte = data.coreFeePerByte,
            amount = data.amount,
            recipientAmount = data.recipientAmount,
            fee = data.fee,
            totalInput = data.totalInput,
            totalDebited = data.totalDebited,
            noteCount = data.noteCount,
            digest = data.digest,
        )
    }
}
