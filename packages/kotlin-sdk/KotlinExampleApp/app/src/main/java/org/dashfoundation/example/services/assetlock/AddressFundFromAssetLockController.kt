package org.dashfoundation.example.services.assetlock

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet.AssetLockBuiltOutPoint
import org.dashfoundation.example.util.PaymentFailure
import org.dashfoundation.example.util.PaymentRecovery

/** What an attempt does with its asset lock, so that every screen names it correctly. */
enum class FundingPurpose {
    /** Credits an address of this wallet. */
    OwnAddress,

    /** Pays the recipients its lock recorded, someone else among them. */
    ExternalPayment,

    /**
     * Takes such a payment back because the network can no longer make it:
     * the recorded recipients are not paid. Neither a payment nor a top-up.
     */
    Refund,
}

/**
 * Per-slot state for a single "fund a Platform address from an asset lock"
 * attempt — 1:1 port of `AddressFundFromAssetLockController.swift`.
 *
 * One controller is created per
 * `(walletId, platformAccountIndex, recipientHash)` slot when the user
 * submits the fund-from-asset-lock flow. It owns the in-flight [Job],
 * exposes its current [phase] via a [StateFlow], and survives view
 * dismissal via [AddressFundFromAssetLockCoordinator] on the app
 * container. Multiple controllers can be active simultaneously (one per
 * slot).
 *
 * A payment to someone else that is being completed picks no address: it
 * pays the recipients its lock recorded, so its slot is the wallet and
 * [recordedLockOutPointHex], and [platformAccountIndex], [recipientHash] and
 * [recipientType] are null. ← Swift, whose external resume has no recipient.
 * The refund of such a payment has the same slot, so the two never run at the
 * same time; [purpose] tells them apart.
 *
 * Unlike identity registration there is no "unconfirmed" terminal — the
 * asset-lock funding either credits the address ([Phase.Completed] with
 * the proof-attested balance) or fails; the funding step-set + IS/CL proof
 * progress is read from the matching Room `AssetLockEntity` rows, not from
 * this controller.
 */
class AddressFundFromAssetLockController(
    val walletId: ByteArray,
    val platformAccountIndex: Int?,
    val recipientHash: ByteArray?,
    /** The storage type byte of the address: 0 = P2PKH, 2 = P2PQKH. */
    val recipientType: Int?,
    private val scope: CoroutineScope,
    private val now: () -> Long = System::currentTimeMillis,
    /**
     * `<txid>:<vout>` of the lock whose recorded recipients this slot pays, or
     * whose payment it takes back, null when it funds an address of this
     * wallet.
     */
    val recordedLockOutPointHex: String? = null,
    val purpose: FundingPurpose = if (recordedLockOutPointHex != null) {
        FundingPurpose.ExternalPayment
    } else {
        FundingPurpose.OwnAddress
    },
    /** The controller this one replaces in its slot, whose unsettled attempts it takes over. */
    earlier: AddressFundFromAssetLockController? = null,
) {
    /**
     * Funding phase. Flow: [Idle] → [InFlight] (submit) →
     * [Completed] | [Failed]. ← the Swift `Phase` enum, case-for-case.
     */
    sealed interface Phase {
        /** Pre-submit; controller exists but [submit] hasn't fired. */
        data object Idle : Phase

        /** FFI funding call in flight; the asset-lock progress is read from Room. */
        data object InFlight : Phase

        /**
         * Funding done. [newBalance] is the picked address's proof-attested
         * credit balance, or null when the result establishes none: a payment
         * to someone else credits no picked address, and the result can carry
         * no update when a sync already applied the balance. A stand-in 0
         * would be false.
         */
        data class Completed(val newBalance: Long?) : Phase

        /**
         * Failure terminal state, presented by [PaymentFailure] from the
         * native wallet's class; its action says what may run again (a
         * retry, or only the resume of the held lock). Stays until dismissed.
         *
         * For a refund, [refund] holds what the user reads: the texts of a
         * payment would tell them not to try again. [failure] then only says
         * what a payment of the same lock may do, and stays the one that
         * blocks it when a later refund fails without sending anything.
         */
        data class Failed(val failure: PaymentFailure, val refund: RefundFailure? = null) : Phase {
            val title: String get() = refund?.title ?: failure.title
            val message: String get() = refund?.message ?: failure.message
        }

        /**
         * Whether the controller is currently holding its slot against a
         * fresh funding. Only [InFlight] holds it; what may run on a failed
         * slot again is [permitsSubmit]'s to decide. ← Swift `isActive`.
         */
        val isActive: Boolean
            get() = this is InFlight

        /**
         * Whether an operation resuming [resuming] (null for a fresh
         * funding) may start from this phase: from [Idle], and from
         * [Failed] only as its class allows. ← Swift `permitsSubmit`.
         *
         * A refund ([purpose]) may follow any failure, one with an unknown
         * outcome included, of a payment or of an earlier refund: Platform
         * takes the lock once, so the refund either gives the money back or
         * reports the lock as used. It credits this wallet only.
         */
        fun permitsSubmit(
            resuming: AssetLockBuiltOutPoint?,
            purpose: FundingPurpose = FundingPurpose.ExternalPayment,
        ): Boolean = when (this) {
            is Idle -> true
            is Failed -> purpose == FundingPurpose.Refund || failure.permitsRestart(resuming)
            is InFlight, is Completed -> false
        }
    }

    private val _phase = MutableStateFlow<Phase>(Phase.Idle)
    val phase: StateFlow<Phase> = _phase.asStateFlow()

    /** Timestamp (millis) of the most recent [submit] — drives the coordinator's TTL. */
    var lastSubmittedAt: Long? = null
        private set

    private var task: Job? = null

    /**
     * The failure that keeps the payment of [recordedLockOutPointHex] from
     * being sent, of any attempt in this slot. Only leaving the slot lifts it.
     */
    private var paymentHold: PaymentFailure? = earlier?.paymentHold

    /**
     * Whether an attempt of this slot, a payment or a refund, may have gone
     * through. A later refund that sent nothing does not settle that; one the
     * lock was reported as used for does. ← Swift `hasUnsettledAttempt`.
     */
    private var hasUnsettledAttempt: Boolean = earlier?.hasUnsettledAttempt ?: false

    /** The last refund, kept so that it can run again with the payees the user confirmed for it. */
    private var lastRefund: Pair<suspend () -> Long?, AssetLockBuiltOutPoint?>? = null

    /**
     * Whether a failed refund may be cleared from the pending list. Its lock
     * stays listed, so the refund can be opened again. ← Swift `isDismissible`.
     */
    val isRefundDismissible: Boolean
        get() = purpose == FundingPurpose.Refund && _phase.value is Phase.Failed && !hasUnsettledAttempt

    /** Composite id for stable list diffing — wallet hex + account + recipient hex, or the lock. */
    val slotRowId: String
        get() = walletId.toHex() + "-" +
            (recordedLockOutPointHex ?: "$platformAccountIndex-${recipientHash?.toHex()}")

    /**
     * Submit the funding. Defensively rejects [Phase.InFlight] and
     * [Phase.Completed] (re-firing would race a duplicate FFI call or
     * re-fund the address), and a [Phase.Failed] whose class does not allow
     * this operation ([Phase.permitsSubmit]). [resuming] names the lock
     * [body] resumes, null for a fresh funding. ← Swift `submit`.
     *
     * [body] performs the actual FFI call and returns the new credit
     * balance (null when the result establishes none, see
     * [reportedBalance]), or throws. It runs on its own dispatcher; the
     * terminal phase flip hops back to [scope].
     */
    fun submit(body: suspend () -> Long?, resuming: AssetLockBuiltOutPoint? = null) {
        if (!_phase.value.permitsSubmit(resuming, purpose)) return
        _phase.value = Phase.InFlight
        lastSubmittedAt = now()
        if (purpose == FundingPurpose.Refund) lastRefund = body to resuming
        task = scope.launch {
            try {
                val newBalance = body()
                _phase.value = Phase.Completed(newBalance)
            } catch (e: Throwable) {
                _phase.value = failedPhase(e, resuming)
            }
        }
    }

    /** Run the failed refund again as it was. Returns whether it started. ← Swift `submitRefundAgain`. */
    fun submitRefundAgain(): Boolean {
        val (body, resuming) = lastRefund ?: return false
        if (_phase.value !is Phase.Failed) return false
        submit(body, resuming)
        return true
    }

    private fun failedPhase(error: Throwable, resuming: AssetLockBuiltOutPoint?): Phase.Failed {
        if (recordedLockOutPointHex == null) return Phase.Failed(PaymentFailure.of(error))
        val isRefund = purpose == FundingPurpose.Refund
        val failure = if (isRefund) refundPaymentFailure(error) else PaymentFailure.of(error)
        if (paymentHold == null && !failure.permitsRestart(resuming)) paymentHold = failure
        if (isRefund && error is DashSdkError.PlatformWallet.AssetLockAlreadyConsumed) {
            hasUnsettledAttempt = false
        } else if (failure.releasableAfterReconciliation) {
            hasUnsettledAttempt = true
        }
        return Phase.Failed(paymentHold ?: failure, RefundFailure.of(error).takeIf { isRefund })
    }

    private fun ByteArray.toHex(): String = joinToString("") { "%02x".format(it) }

    companion object {
        /**
         * The balance a funding reported for [recipientHash], or null when
         * its result carries no update for that address.
         * ← Swift `reportedBalance(of:in:)`.
         */
        fun reportedBalance(
            recipientHash: ByteArray,
            updates: List<ManagedPlatformWallet.UpdatedBalance>,
        ): Long? = updates.firstOrNull { it.hash.contentEquals(recipientHash) }?.balance
    }
}

/**
 * A refund that was not submitted because something it needs is missing.
 * [message] says what; nothing was sent to Platform.
 */
class RefundNotStartedException(message: String, cause: Throwable? = null) : Exception(message, cause)

/** What a failed refund allows a payment of the same lock to do. */
private fun refundPaymentFailure(error: Throwable): PaymentFailure = when (error) {
    is RefundNotStartedException -> PaymentFailure(PaymentRecovery.Wait, error.message.orEmpty())
    // Reported as used, so a payment is not sent, whatever class came with it.
    is DashSdkError.PlatformWallet.AssetLockAlreadyConsumed ->
        PaymentFailure(PaymentRecovery.Reconcile, PaymentFailure.of(error).detail)
    else -> PaymentFailure.of(error)
}

/**
 * What the user reads after a failed refund of a payment to someone else. It
 * speaks of that attempt only: an earlier one may have gone through, so it
 * never says where the money is.
 */
data class RefundFailure(val title: String, val message: String) {
    companion object {
        fun of(error: Throwable): RefundFailure {
            val failure = refundPaymentFailure(error)
            return when {
                // A node's report, which nothing proves: the wallet may keep the lock. Its own
                // detail says that the lock cannot be used again, which Try Again contradicts.
                error is DashSdkError.PlatformWallet.AssetLockAlreadyConsumed -> RefundFailure(
                    "Reported as already used",
                    "Platform reported this asset lock as already used. The payees may have been paid after " +
                        "all, or the money may have been returned already. Check Platform Balance → Post-Quantum " +
                        "Addresses for it. You can try again if it is not there; the lock can be credited only " +
                        "once.",
                )
                // Both classes say that nothing of this attempt reached Platform.
                !failure.holdsSlot || failure.lockHeld -> RefundFailure(
                    "Nothing was sent",
                    "This attempt sent nothing to Platform, so it returned no money. You can try again. " +
                        failure.detail,
                )
                else -> RefundFailure(
                    "Refund not confirmed",
                    "It is not known whether the money was returned. You can try again: that returns it, or " +
                        "ends with a report that the asset lock is already used. The lock can be credited " +
                        "only once. ${failure.detail}",
                )
            }
        }
    }
}
