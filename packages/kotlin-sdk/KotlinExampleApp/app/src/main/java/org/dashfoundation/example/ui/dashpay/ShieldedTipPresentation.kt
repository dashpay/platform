package org.dashfoundation.example.ui.dashpay

import kotlinx.coroutines.CancellationException
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.wallet.ShieldedIdentityBalance
import org.dashfoundation.dashsdk.wallet.ShieldedTipRecipientChange
import org.dashfoundation.dashsdk.wallet.ShieldedTipReview
import org.dashfoundation.dashsdk.wallet.ShieldedTipSource
import org.dashfoundation.example.ui.shielded.ShieldedPaymentOutcome
import org.dashfoundation.example.ui.wallet.formatCreditsExact
import org.dashfoundation.example.util.paymentMayHaveGoneThrough
import org.dashfoundation.example.util.Base58

// How the app words a shielded tip to a DashPay username. The wallet
// (`platform-wallet`'s `wallet/shielded/tip_payment.rs`) decides everything
// about a tip: the amount the typed text means, whom the name pays, whether
// that changed since the wallet last paid the name, which account pays,
// whether an earlier payment to the recipient is unresolved and whether the
// tip may be sent now. Nothing here decides any of that; it words what the
// wallet returned.

/** The wallet's main shielded account, the account the other shielded sends pay from. */
internal const val SHIELDED_TIP_MAIN_ACCOUNT = 0

/**
 * Which account the user picked to pay a tip from. The wallet resolves the
 * account and refuses one it may not pay from.
 */
internal enum class ShieldedTipSourceChoice(val label: String, val tag: String) {
    /** The sending identity's own shielded account, proved with the seed when the tip is sent. */
    IDENTITY("This identity", "dashpay.tip.source.identity"),

    /** The wallet's main shielded account (account 0). */
    MAIN_ACCOUNT("Main shielded", "dashpay.tip.source.main"),
    ;

    fun source(identityId: ByteArray): ShieldedTipSource = when (this) {
        IDENTITY -> ShieldedTipSource.Identity(identityId)
        MAIN_ACCOUNT -> ShieldedTipSource.Account(SHIELDED_TIP_MAIN_ACCOUNT)
    }
}

/**
 * What the user reviewed: the amount the wallet parsed from the typed text,
 * the name as it was reviewed, the payer it was reviewed for, and the
 * wallet's review of it. The send takes all four back unchanged: a review is
 * read for its payer, so it is never sent from another one.
 */
internal data class ReviewedShieldedTip(
    val username: String,
    val credits: Long,
    val source: ShieldedTipSourceChoice,
    val review: ShieldedTipReview,
)

/** Which account pays a reviewed tip, as far as its exact fee can be planned. */
internal sealed interface ShieldedTipPayer {
    /** The account is known: the tip is sent as its plan only. */
    data class Known(val account: Int) : ShieldedTipPayer

    /** The wallet said the identity's account is not proved yet; it proves it when the tip is sent. */
    data object NotProved : ShieldedTipPayer

    /** Not read, or the read failed: nothing is sent until it is known. */
    data object NotKnown : ShieldedTipPayer

    companion object {
        fun of(source: ShieldedTipSourceChoice, identityBalance: ShieldedIdentityBalance?): ShieldedTipPayer =
            when (source) {
                ShieldedTipSourceChoice.MAIN_ACCOUNT -> Known(SHIELDED_TIP_MAIN_ACCOUNT)
                ShieldedTipSourceChoice.IDENTITY -> when (identityBalance) {
                    is ShieldedIdentityBalance.Available -> Known(identityBalance.account)
                    is ShieldedIdentityBalance.Unavailable -> Known(identityBalance.account)
                    ShieldedIdentityBalance.Unverified -> NotProved
                    null -> NotKnown
                }
            }
    }
}

/** The saved contact a tip was opened from: its identity (lowercase hex) and DPNS name. */
data class ShieldedTipContact(val identityIdHex: String, val username: String)

/**
 * The paying identity's shielded balance as last read from the wallet.
 * A busy read ([DashSdkError.PlatformWallet.ShieldedBalanceBusy]: a scan or
 * spend holds the store) keeps the last balance, to read again, but no failure
 * before it; any other failure takes the place of the balance, is shown, and is
 * not retried.
 */
internal data class ShieldedIdentityBalanceRead(
    val balance: ShieldedIdentityBalance? = null,
    val failure: String? = null,
    val isBusy: Boolean = false,
) {
    fun applySuccess(balance: ShieldedIdentityBalance) = ShieldedIdentityBalanceRead(balance, null)

    fun applyFailure(error: Throwable): ShieldedIdentityBalanceRead =
        if (error is DashSdkError.PlatformWallet.ShieldedBalanceBusy) {
            ShieldedIdentityBalanceRead(balance, isBusy = true)
        } else {
            // Error only: an earlier state must not drive the form (for
            // example a stale Unverified offering Prepare).
            ShieldedIdentityBalanceRead(failure = error.message ?: "unknown error")
        }

    val text: String
        get() = failure?.let { "Could not read: $it" } ?: ShieldedTipMessages.identityBalanceText(balance)

    /** Said while the wallet is busy: there is no balance yet, or the last one can be out of date. */
    val busyText: String? get() = STORE_BUSY_TEXT.takeIf { isBusy }
}

/** Shown beside what was read last while a scan or a spend holds the shielded store. */
internal const val STORE_BUSY_TEXT = "The shielded store is busy. Reading again shortly."

/** The fields a review reads, as they were when it started: the name, the amount and the payer. */
internal data class ShieldedTipDraft(
    val username: String,
    val amountText: String,
    val source: ShieldedTipSourceChoice,
)

/** What the screen does with a review the wallet returned. */
internal sealed interface ShieldedTipReviewStep {
    /** The draft changed while the wallet reviewed it: drop the result. */
    data object Discard : ShieldedTipReviewStep

    /**
     * A re-check of a review that said an earlier payment is unresolved found
     * it resolved. The review is dropped, not turned into an enabled Send:
     * the earlier payment may have executed, and another tip is a new one.
     */
    data object HoldEnded : ShieldedTipReviewStep

    /** The recipient changed since the last confirmation: ask before showing it. */
    data class ConfirmChange(val tip: ReviewedShieldedTip) : ShieldedTipReviewStep

    data class Show(val tip: ReviewedShieldedTip) : ShieldedTipReviewStep
}

/**
 * Route a review the wallet returned for [started], with the form now at
 * [now]. [recheck] marks the automatic read again of a review that was
 * unresolved.
 */
internal fun shieldedTipReviewStep(
    started: ShieldedTipDraft,
    now: ShieldedTipDraft,
    recheck: Boolean,
    tip: ReviewedShieldedTip,
): ShieldedTipReviewStep = when {
    started != now -> ShieldedTipReviewStep.Discard
    recheck && !tip.review.unresolved -> ShieldedTipReviewStep.HoldEnded
    tip.review.change is ShieldedTipRecipientChange.Changed -> ShieldedTipReviewStep.ConfirmChange(tip)
    else -> ShieldedTipReviewStep.Show(tip)
}

/** Wording for a shielded tip. */
internal object ShieldedTipMessages {
    const val ACCOUNT_READY =
        "This identity's shielded account is ready now, so the exact fee can be shown. Nothing was sent. " +
            "Review the tip again."

    const val SENDING =
        "Sending the tip. Building the proof takes tens of seconds; leaving this " +
            "screen does not stop it, and its outcome is shown when you come back."

    const val PENDING =
        "This attempt sent nothing. Another tip from this wallet is being sent, or an " +
            "earlier payment to this recipient may still execute. A shielded sync resolves " +
            "it either way, so the refusal ending does not mean that payment failed: check " +
            "Shielded Activity before you tip again."

    const val UNRESOLVED =
        "An earlier payment from this wallet to this recipient may still execute, so " +
            "the wallet refuses another one. It clears once a shielded sync sees that " +
            "payment executed or proves it cannot execute."

    /**
     * Shown when a re-check no longer reports the hold of [UNRESOLVED]; the
     * review is dropped. The review answers for the recipient as it is now,
     * not for the earlier payment, so this claims nothing about that payment.
     */
    const val HOLD_ENDED =
        "The refreshed review no longer reports a hold on this recipient. That does not " +
            "say what became of the earlier payment: check it in Shielded Activity before " +
            "you tip again. Reviewing again starts a new tip, which is a new payment."

    const val IDENTITY_NOT_HELD =
        "This wallet does not hold the paying identity. Nothing was sent."

    const val RECIPIENT_CHANGED_TITLE = "Tip recipient changed"

    const val RECIPIENT_CHANGED =
        "This username now pays a different identity or shielded address than the " +
            "recipient this wallet last confirmed, or may have paid, for it. Check the " +
            "change with the recipient before you send."

    const val NO_USERNAME =
        "No DashPay username is known for this contact. A tip is paid to the shielded " +
            "address a username's profile publishes."

    const val RECIPIENT_MISMATCH =
        "This contact's username now belongs to a different identity, so the tip was " +
            "refused and nothing was sent. To tip the name's new owner, start a tip from " +
            "the DashPay tab and type the name."

    const val ALREADY_RUNNING =
        "A tip from this identity is still being sent, or its outcome was not shown yet. " +
            "Nothing new was sent."

    /** A returned send: submitted, not yet seen by a shielded sync. */
    fun submittedText(credits: Long): String =
        "Tip of ${formatCreditsExact(credits)} submitted. Your shielded balance shows the " +
            "spend after the next shielded sync."

    /** A send that may have left the wallet. Never offered again. */
    fun mayHaveGoneThroughText(credits: Long): String =
        "The tip of ${formatCreditsExact(credits)} may have gone through. Do not send it " +
            "again. A shielded sync resolves it; until then the wallet refuses another tip " +
            "to this recipient, and the refusal ending does not mean the tip failed."

    /**
     * The review line for how the recipient compares with the one the paying
     * identity last confirmed for the name, or one an earlier tip may have
     * paid. A recipient is confirmed once a tip to it executed.
     */
    fun changeText(change: ShieldedTipRecipientChange): String = when (change) {
        ShieldedTipRecipientChange.New ->
            "No recipient was confirmed for this username from this wallet before."
        ShieldedTipRecipientChange.Unchanged ->
            "Same recipient as the one last confirmed for this username."
        is ShieldedTipRecipientChange.Changed ->
            "Differs from the recipient last confirmed, or possibly paid, for this username. " +
                "Previously: " +
                "identity ${change.previous.identityId.toBase58Short()}."
        is ShieldedTipRecipientChange.MaybePaid ->
            "An earlier tip to this username may already have been paid, to identity " +
                "${change.recipient.identityId.toBase58Short()}, and the wallet can no longer " +
                "tell whether it was. Check shielded activity before sending again."
    }

    /** Whether the review line is shown as a warning. */
    fun changeIsWarning(change: ShieldedTipRecipientChange): Boolean = when (change) {
        ShieldedTipRecipientChange.New, ShieldedTipRecipientChange.Unchanged -> false
        is ShieldedTipRecipientChange.Changed, is ShieldedTipRecipientChange.MaybePaid -> true
    }

    /**
     * The paying identity's own shielded balance as the wallet reports it,
     * or null before the first read. Unknown is never shown as zero.
     */
    fun identityBalanceText(balance: ShieldedIdentityBalance?): String = when (balance) {
        null -> "Not read yet"
        ShieldedIdentityBalance.Unverified ->
            "Not known until this identity's shielded account is prepared in this session"
        is ShieldedIdentityBalance.Unavailable ->
            "Not known until a shielded sync restores account ${balance.account}"
        is ShieldedIdentityBalance.Available -> formatCreditsExact(balance.credits)
    }

    /** The main account's balance, or null while it is not known. */
    fun mainBalanceText(credits: Long?): String =
        credits?.let { formatCreditsExact(it) } ?: "Not known yet"

    /**
     * The wallet's refusals made before anything was selected, built or
     * sent, worded for this flow; null for any other error, whose own
     * message is shown.
     */
    fun refusal(error: Throwable): String? = when (error) {
        is DashSdkError.PlatformWallet.ShieldedTipPending -> PENDING
        is DashSdkError.PlatformWallet.ShieldedTipRecipientMismatch -> RECIPIENT_MISMATCH
        // `ErrorIdentityNotFound` (7). The wallet's own NotFound (98, a
        // removed wallet) keeps its message.
        is DashSdkError.NotFound -> IDENTITY_NOT_HELD
        else -> null
    }

    /** The text for a review the wallet refused. */
    fun reviewError(error: Throwable): String = when (error) {
        is DashSdkError.PlatformWallet.ShieldedTipRecipientMismatch -> RECIPIENT_MISMATCH
        else -> error.message ?: "Could not review the tip."
    }

    /**
     * The outcome of a `sendShieldedTip` call that threw [error], or
     * returned when [error] is null. The SDK keeps the result of a call that
     * completed after its caller was cancelled, so a cancellation here means
     * the call never completed; it is rethrown, never retried.
     */
    fun outcome(error: Throwable?): ShieldedPaymentOutcome = when {
        error == null -> ShieldedPaymentOutcome.Submitted
        error is CancellationException -> throw error
        paymentMayHaveGoneThrough(error) -> ShieldedPaymentOutcome.MayHaveGoneThrough
        else -> ShieldedPaymentOutcome.Failed(
            refusal(error) ?: error.message ?: "The tip was not sent.",
        )
    }
}

private fun ByteArray.toBase58Short(): String =
    Base58.encode(this).let { if (it.length > 16) it.take(16) + "…" else it }
