package org.dashfoundation.example.util

import org.dashfoundation.dashsdk.documents.DocumentEraseResultUnreadableException
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet.AssetLockBuiltOutPoint

/**
 * What the app offers a person after a failed payment, read from the native
 * wallet's class alone ([DashSdkError.delivery], [DashSdkError.isRetryable],
 * [DashSdkError.heldAssetLock]), never from the error's type, code or text.
 * The SDK only marshals that class; this mapping to an action and its texts
 * is the app's policy, presented through [PaymentFailure].
 *
 * The analog of SwiftExampleApp's recovery in `PaymentFailure.swift`, with
 * the same texts.
 */
sealed class PaymentRecovery {
    /** Text fit to show a person: what happened and the one action allowed. */
    abstract val suggestion: String

    /**
     * [suggestion] for a failed invitation create, whose held lock is the
     * invitation's voucher: the generic resume refuses a voucher lock, and its
     * funds come back through the voucher's reclaim. The host knows it from
     * the operation that failed; the class is the same.
     */
    open val invitationVoucherSuggestion: String get() = suggestion

    /** Nothing left the wallet and the native wallet allows running it again. */
    data object Retry : PaymentRecovery() {
        override val suggestion = "Nothing was sent. You can try again."
    }

    /**
     * Nothing left the wallet, and running it again as it is is not
     * allowed. The reason is the error's own (its message); offer no retry.
     */
    data object Wait : PaymentRecovery() {
        override val suggestion = "Nothing was sent. This request cannot go through as it is."
    }

    /** The payment holds the tracked asset lock at [outPoint]: resume it, never fund a new one. */
    data class Resume(val outPoint: AssetLockBuiltOutPoint) : PaymentRecovery() {
        override val suggestion =
            "The funds are held in an asset lock. Resume that lock to finish; do not start a new payment."

        override val invitationVoucherSuggestion =
            "The funds are held in the invitation's voucher lock. Reclaim the voucher from Sent " +
                "invitations to get them back; do not create a new invitation."
    }

    /** The payment may have left the wallet: let sync settle it, never offer a second one. */
    data object Reconcile : PaymentRecovery() {
        override val suggestion =
            "The payment may have gone through. Wait for the wallet to sync before doing anything else; " +
                "do not send it again."
    }

    /** No native wallet error classified the failure: unconfirmed, never retried. */
    data object Unconfirmed : PaymentRecovery() {
        override val suggestion =
            "Submission result is unconfirmed. Check history and reconcile the original operation " +
                "before submitting again."
    }

    companion object {
        /**
         * The recovery for a class. A [PaymentDelivery.LOCK_HELD] without its
         * outpoint names no lock to resume, so it waits like
         * [PaymentDelivery.MAYBE_SENT].
         */
        fun of(
            delivery: PaymentDelivery?,
            isRetryable: Boolean,
            heldAssetLock: AssetLockBuiltOutPoint?,
        ): PaymentRecovery = when (delivery) {
            null -> Unconfirmed
            PaymentDelivery.NOT_SENT -> if (isRetryable) Retry else Wait
            PaymentDelivery.MAYBE_SENT -> Reconcile
            PaymentDelivery.LOCK_HELD -> heldAssetLock?.let(::Resume) ?: Reconcile
        }

        /** The recovery for [error]; anything that is not a [DashSdkError] is [Unconfirmed]. */
        fun of(error: Throwable): PaymentRecovery =
            (error as? DashSdkError)?.let { of(it.delivery, it.isRetryable, it.heldAssetLock) }
                ?: Unconfirmed
    }
}

/**
 * Whether a failed payment may already have gone through, so the screen
 * offers no second one. Reads the native wallet's class first
 * ([DashSdkError.delivery]): MAYBE_SENT or LOCK_HELD may have gone through,
 * whatever the error's type (Rust's prepared low-memory fallback is a
 * `PlatformWallet.Generic` with MAYBE_SENT), and NOT_SENT did not. Only a
 * failure with no class keeps a typed check: the errors that reached no
 * verdict (rs-sdk-ffi's unconfirmed transition, a timeout, a network error,
 * and a wallet broadcast-unconfirmed result some exports still return
 * without a class), and an erase whose outcome could not be decoded
 * ([DocumentEraseResultUnreadableException]) may have gone through, as [PaymentRecovery.Unconfirmed]
 * says. Every payment screen decides "may have gone through" here.
 * ← Swift `SendViewModel.mayHaveGoneThrough`, which reads only the wallet's
 * own errors.
 */
fun paymentMayHaveGoneThrough(error: Throwable): Boolean =
    when ((error as? DashSdkError)?.delivery) {
        PaymentDelivery.MAYBE_SENT, PaymentDelivery.LOCK_HELD -> true
        PaymentDelivery.NOT_SENT -> false
        null -> error is DashSdkError.StateTransitionResultUnconfirmed ||
            error is DashSdkError.PlatformWallet.TransactionBroadcastUnconfirmed ||
            error is DashSdkError.Timeout ||
            error is DashSdkError.NetworkError ||
            error is DocumentEraseResultUnreadableException
    }

/**
 * [text], then the consensus code when [error] carries one. The code names the rule Platform
 * answered with; it says nothing about whether the request was sent, which stays the class's
 * ([paymentMayHaveGoneThrough]), so it is shown whatever the class is.
 * ← Swift `PlatformRefusalText.describe`.
 */
fun withConsensusCode(text: String, error: Throwable): String {
    val code = (error as? DashSdkError)?.consensusError?.code ?: return text
    return listOf(text, "Consensus error code: $code").filter { it.isNotBlank() }.joinToString("\n\n")
}

/** [error]'s own message with its consensus code, or null when it has neither. */
fun errorMessageWithCode(error: Throwable): String? =
    withConsensusCode(error.message.orEmpty(), error).takeIf { it.isNotBlank() }

/**
 * What a form shows for a failure [paymentMayHaveGoneThrough] says may have
 * gone through: the error's own text, then why nothing is offered again.
 */
fun mayHaveGoneThroughMessage(error: Throwable): String =
    listOfNotNull(
        errorMessageWithCode(error),
        "It may have gone through. Do not submit it again until you know its outcome.",
    ).joinToString("\n")
