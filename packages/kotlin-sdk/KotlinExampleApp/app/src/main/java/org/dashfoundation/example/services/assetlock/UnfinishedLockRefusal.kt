package org.dashfoundation.example.services.assetlock

import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet.AssetLockBuiltOutPoint
import org.dashfoundation.dashsdk.wallet.TrackedAssetLock
import org.dashfoundation.dashsdk.wallet.UnfinishedAssetLock
import org.dashfoundation.example.util.PaymentFailure
import org.dashfoundation.example.util.formatDuffs
import org.dashfoundation.example.util.toHex

/**
 * A new registration or top-up Rust refused beside unfinished asset locks
 * ([DashSdkError.PlatformWallet.UnfinishedAssetLocks]), as the app keeps it
 * until the user has decided. Which locks refuse a payment is Rust's; what
 * follows is the user's: resume one, wait, or pay anyway.
 * ← Swift `UnfinishedLockRefusal` (`UnfinishedLockWarning.swift`).
 */
data class UnfinishedLockRefusal(
    val payment: Payment,
    val outPoints: List<AssetLockBuiltOutPoint>,
) {
    enum class Payment { REGISTRATION, TOP_UP }

    /**
     * A lock the user was shown as unfinished has been used. They agreed to a
     * payment that may still go through, not to one that probably has.
     */
    class UsedMeanwhile : Exception(
        "An earlier payment is no longer unfinished and may have gone through. " +
            "Look at your identities before you pay again.",
    )

    /** A short heading; [finished] when every lock is finished ([UnfinishedLockWarning.allFinished]). */
    fun title(finished: Boolean): String {
        val one = outPoints.size == 1
        val payments = when (payment) {
            Payment.REGISTRATION -> if (one) "An earlier registration" else "Earlier registrations"
            Payment.TOP_UP ->
                if (one) "An earlier top-up of this identity" else "Earlier top-ups of this identity"
        }
        return payments + when {
            finished -> " may have gone through"
            one -> " is unfinished"
            else -> " are unfinished"
        }
    }

    /**
     * Whether its warning may offer to pay beside the locks after [failure],
     * the last one of the form: not while that holds a payment this refusal
     * does not name. A held lock it does name (a resume that failed) is one the
     * user agrees about.
     */
    fun permitsPayAnyway(failure: PaymentFailure?): Boolean =
        PaymentFailure.permitsFreshPayment(failure) || outPoints.any { it == failure?.heldLock }

    companion object {
        /** The refusal [error] stands for, or null for any other failure. */
        fun of(error: Throwable, payment: Payment): UnfinishedLockRefusal? =
            (error as? DashSdkError.PlatformWallet.UnfinishedAssetLocks)
                ?.let { UnfinishedLockRefusal(payment, it.outPoints) }

        /**
         * Records the user's "pay anyway" for every lock the refusal named.
         *
         * A lock that is gone, or no longer the one the refusal named, leaves
         * nothing to agree to, and the others follow: Rust judges the new
         * payment afresh and refuses it again if it has to. It does not for a
         * used lock, so that one throws [UsedMeanwhile], unless the warning
         * said already that the lock is finished ([shownAsFinished]). Any
         * other error ends it too: the new payment would only be refused
         * again. ← Swift `UnfinishedLockRefusal.acknowledge`.
         */
        suspend fun acknowledge(
            outPoints: List<AssetLockBuiltOutPoint>,
            shownAsFinished: Set<AssetLockBuiltOutPoint>,
            acknowledge: suspend (AssetLockBuiltOutPoint) -> Unit,
        ) {
            for (outPoint in outPoints) {
                try {
                    acknowledge(outPoint)
                } catch (_: DashSdkError.PlatformWallet.AssetLockAlreadyConsumed) {
                    if (outPoint !in shownAsFinished) throw UsedMeanwhile()
                } catch (_: DashSdkError.PlatformWallet.AssetLockNotTracked) {
                    // Nothing to agree to.
                }
            }
        }

        fun consequence(finished: Boolean): String =
            if (finished) {
                "This payment was not sent. If the earlier one went through, a new one pays a second time."
            } else {
                "Nothing was sent. An unfinished payment may still go through, and then a new one pays a second time."
            }
    }
}

/**
 * One lock of a refusal, as the warning shows it: Rust's row in [lock], null
 * when Rust lists the lock as unfinished no longer or, without [wasRead], when
 * the list could not be read.
 * ← Swift `UnfinishedLockWarning` (`UnfinishedLockWarning.swift`).
 */
data class UnfinishedLockWarning(
    val outPoint: AssetLockBuiltOutPoint,
    val lock: UnfinishedAssetLock?,
    val wasRead: Boolean,
) {
    /** Whether the warning says that the lock is no longer unfinished. */
    val saysFinished: Boolean get() = lock == null && wasRead

    /** Whether Rust says that a resume takes the lock further. */
    val canResume: Boolean
        get() = when (lock?.action) {
            is UnfinishedAssetLock.Action.RegisterIdentity, is UnfinishedAssetLock.Action.TopUpIdentity -> true
            is UnfinishedAssetLock.Action.RegistrationSlotTaken,
            is UnfinishedAssetLock.Action.LoadIdentity,
            UnfinishedAssetLock.Action.AssignRecipient,
            null,
            -> false
        }

    /** The lock's amount and status, null when there is no row. */
    val summary: String?
        get() = lock?.let { "${formatDuffs(it.amountDuffs)} · ${it.status.name.lowercase().replace('_', ' ')}" }

    /** What the lock is for and what the user can do about it. */
    val explanation: String
        get() {
            val row = lock ?: return if (wasRead) {
                "No longer unfinished: its payment may have gone through. Look at your identities before you pay again."
            } else {
                "What it is for could not be read. It may still go through."
            }
            val purpose = when (val action = row.action) {
                is UnfinishedAssetLock.Action.RegisterIdentity ->
                    "Registers the identity at slot #${action.identityIndex}."
                is UnfinishedAssetLock.Action.RegistrationSlotTaken ->
                    "Cannot be resumed: slot #${action.identityIndex}, which this lock registers, already holds " +
                        "another identity."
                is UnfinishedAssetLock.Action.TopUpIdentity ->
                    "Tops up the identity ${action.identityId.toHex().take(16)}…"
                is UnfinishedAssetLock.Action.LoadIdentity ->
                    "Tops up the identity at slot #${action.identityIndex}, which is not on this device."
                UnfinishedAssetLock.Action.AssignRecipient -> "Records no identity to top up."
            }
            return if (row.status == TrackedAssetLock.Status.RECOVERED_FROM_CHAIN) {
                "$purpose Found on the chain: Platform may already have used it."
            } else {
                purpose
            }
        }

    companion object {
        /**
         * The locks [refusal] names with what Rust's list says about them now;
         * [listed] is null when it could not be read. The refusal carries
         * neither the amount nor what takes a lock further.
         */
        fun of(refusal: UnfinishedLockRefusal, listed: List<UnfinishedAssetLock>?): List<UnfinishedLockWarning> =
            refusal.outPoints.map { outPoint ->
                UnfinishedLockWarning(outPoint, listed?.firstOrNull { it.outPoint == outPoint }, wasRead = listed != null)
            }

        /** Whether every lock is finished, so that nothing is left to wait for or to resume. */
        fun allFinished(warnings: List<UnfinishedLockWarning>): Boolean =
            warnings.isNotEmpty() && warnings.all { it.saysFinished }
    }
}
