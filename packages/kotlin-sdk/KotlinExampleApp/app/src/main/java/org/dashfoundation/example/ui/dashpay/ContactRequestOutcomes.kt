package org.dashfoundation.example.ui.dashpay

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import org.dashfoundation.dashsdk.tokens.MissingShieldedAddress
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.tokens.Dashpay
import org.dashfoundation.dashsdk.tokens.ShieldedAddressChoice
import org.dashfoundation.example.util.errorMessageWithCode
import org.dashfoundation.example.util.isPlatformRefusal
import org.dashfoundation.example.util.toHex

/**
 * How a contact request send or accept that threw ended, for the DashPay
 * screens. Follows the send screen (and iOS `SendViewModel.swift`): a shielded
 * spend whose result could not be confirmed (code 18) may already be on chain
 * (Rust keeps its notes reserved), and so may a state transition the SDK could
 * not confirm after it may have been accepted (code 20), so the screen keeps
 * either pending and never offers a fresh submission; the next sync settles
 * it. For a public request the wallet holds the pair itself after a 20, the
 * signed transition kept, until a public contact request sync settles it,
 * and refuses every later request or accept to it with code 76: the screen
 * shows "may have gone through; it is being checked" until the wallet's
 * per-contact read says settled. A private request that was paid for and is
 * not read back yet (code 71 classed as maybe sent) is pending too, and says
 * that it is paid. A pair Rust reports as held for an earlier private request
 * (code 71 classed as not sent), which a public send or accept can also meet,
 * or for an earlier key exchange (code 124), sent nothing new: the screen
 * shows it as pending until the wallet's per-contact read says the pair is
 * free. Unrestored private
 * payments (code 72) hold the wallet, not one contact: the screen shows
 * "setting up" until the wallet's readiness reads restored, or why the last
 * restoration failed; no private sync lifts it. A private store read that did
 * not finish (code 74) sent nothing and is not pending: the user may try
 * again. Every other error is an ordinary failure the user may retry; a
 * storage backend that cannot protect private payments (73) and an SDK
 * pinned below the protocol version (75) are shown as configuration problems.
 * ← Swift `ContactRequestSubmissionOutcome` (`ContactRequestOutcomes.swift`).
 */
sealed interface ContactRequestSubmissionOutcome {
    /** The private reply may have gone through: do not submit again. */
    data object MayHaveGoneThrough : ContactRequestSubmissionOutcome

    /**
     * The private request is paid for and settled, and not read back yet: do
     * not submit again. A sync of the store it is in reads it.
     */
    data object PaidNotReadBack : ContactRequestSubmissionOutcome

    /** The wallet holds the pair for an earlier private request; nothing new was sent. */
    data object PrivateRequestPending : ContactRequestSubmissionOutcome

    /** An earlier key exchange with the contact is paid for and unconfirmed; nothing new was sent. */
    data object KeyExchangePending : ContactRequestSubmissionOutcome

    /**
     * The wallet holds the pair for a public request whose outcome is not
     * proved yet (code 76); nothing was signed. A public contact request
     * sync settles it.
     */
    data object PublicRequestUnconfirmed : ContactRequestSubmissionOutcome

    /** The wallet's private payments are not restored yet; nothing was sent. */
    data object PrivatePaymentsNotRestored : ContactRequestSubmissionOutcome

    /**
     * The private store read every contact request runs first did not
     * finish; nothing was sent, and trying again continues it.
     */
    data object PrivateStoreNotRead : ContactRequestSubmissionOutcome

    /**
     * It failed; the message is the error's. [sentNothing]: that is known, by
     * the class Rust gave the error or because nothing was called. Only an older
     * send or accept can fail without it.
     */
    data class Failed(val message: String, val sentNothing: Boolean = true) : ContactRequestSubmissionOutcome

    /**
     * The whole text of [error], which ended so, for a place that shows none
     * of the wallet's holds: the [reason], after plain words where nothing was
     * sent ([nothingSent]). [mayHaveGoneThrough] as in [reason].
     */
    fun text(
        error: Throwable,
        mayHaveGoneThrough: String = PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE,
    ): String = reason(error, mayHaveGoneThrough).let {
        if (this is Failed && sentNothing) nothingSent(it) else it
    }

    /**
     * Why it ended so, for a sentence that says itself that nothing was sent.
     * [mayHaveGoneThrough] is the caller's own text for a submission that may
     * have gone through; one the wallet marked as Platform's refusal says so
     * instead, and holds the same way.
     */
    fun reason(
        error: Throwable,
        mayHaveGoneThrough: String = PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE,
    ): String = when (this) {
        MayHaveGoneThrough -> refusalOr(error, mayHaveGoneThrough)
        PaidNotReadBack -> PAID_NOT_READ_BACK_MESSAGE
        PrivateRequestPending, KeyExchangePending -> EARLIER_REQUEST_SETTLING_MESSAGE
        PublicRequestUnconfirmed -> refusalOr(error, PUBLIC_REQUEST_UNCONFIRMED_MESSAGE)
        PrivatePaymentsNotRestored -> SETTING_UP_PRIVATE_PAYMENTS_MESSAGE
        PrivateStoreNotRead -> PRIVATE_STORE_NOT_READ_MESSAGE
        is Failed -> message
    }

    private fun refusalOr(error: Throwable, note: String): String =
        if (isPlatformRefusal(error)) errorMessageWithCode(error) ?: note else note

    companion object {
        /**
         * [reason] after the plain words that nothing was sent, unless it says so
         * itself. The one sentence for a send, an accept or a rotation that sent
         * nothing: the wallet's own text never stands alone.
         * ← Swift `ContactRequestSubmissionOutcome.sayingNothingSent`.
         */
        fun nothingSent(reason: String): String {
            val saysSo = NOTHING_SENT.containsMatchIn(reason)
            return if (saysSo) reason else "Nothing was sent. $reason"
        }

        /**
         * [text] of an attempt that sent nothing, where an earlier request to the
         * contact is not settled: that one may have been sent, so nothing new was.
         */
        fun nothingNewSent(text: String): String = text.replace(NOTHING_SENT, "$1othing new was $2sent")

        private val NOTHING_SENT = Regex("([Nn])othing (?:new )?was (signed or )?sent")

        /**
         * [text] of the request to the inviter, after the invitation was claimed:
         * the identity stays, whatever became of the request.
         * ← Swift `ContactRequestSubmissionOutcome.textAfterClaim`.
         */
        fun afterClaim(text: String): String = "Identity claimed. Contact request: $text"

        const val MAY_HAVE_GONE_THROUGH_MESSAGE = "This may have gone through. It shows up " +
            "after the next sync confirms it; do not submit it again."

        /**
         * [MAY_HAVE_GONE_THROUGH_MESSAGE] for a private send or reply: the
         * background DashPay sync does not read the private store, so the user
         * is told which read does.
         */
        const val PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE = "This may have gone through. It shows " +
            "up once private requests are read: pull to refresh on Requests, or tap Sync " +
            "private requests on Add Contact. Do not submit it again."

        /**
         * A public request or accept that may have gone through, as the
         * wallet holds it until a sync settles its outcome.
         */
        const val PUBLIC_REQUEST_UNCONFIRMED_MESSAGE = "This request may have gone through; " +
            "it is being checked. The next sync settles it."

        const val PRIVATE_REQUEST_PENDING_MESSAGE = "A private request to this contact is " +
            "pending. It clears once the request is read back from the private store, " +
            "or once its payment can no longer land, which can take a while. Sync " +
            "private requests to check."

        /**
         * The wallet holds the pair for a request through a key exchange,
         * which another sync ends than the older private kind.
         */
        const val KEY_EXCHANGE_REQUEST_PENDING_MESSAGE = "Your private request to this contact " +
            "is still settling. It clears once the request is read back. Sync requests to check."

        const val PAID_NOT_READ_BACK_MESSAGE = "Your request is paid for, but it has not been " +
            "read back yet. It shows up after the next sync of requests; do not send it again."

        /**
         * The wallet refused a request because of another one to the contact: it
         * is being sent right now, or it is not settled and the wallet's
         * per-contact read holds nothing, as after a restart, when Rust knows of
         * the payment only from its saved record.
         */
        const val EARLIER_REQUEST_SETTLING_MESSAGE = "Another private request to this contact is " +
            "still being sent, or may already be paid for, so nothing new was sent. Sync requests " +
            "before you try again."

        /** The wallet found the request it was asked to send. */
        const val ALREADY_SENT_MESSAGE = "This contact already has your request. Nothing new " +
            "was sent, and nothing was paid."

        const val NO_SHIELDED_FUNDS_MESSAGE = "This wallet has no shielded funds to pay with. " +
            "Shield some funds, then try again."

        const val SHIELDED_BALANCE_HELD_MESSAGE = "Your free shielded funds do not cover this " +
            "payment. Others are held by an earlier payment that is not settled yet. Let the " +
            "shielded sync settle it, then try again."

        const val SHIELDED_BALANCE_NOT_KNOWN_MESSAGE = "This wallet's shielded balance has not " +
            "been read yet. Let the shielded sync finish, then try again."

        const val CONTACT_WITHOUT_KEYS_MESSAGE = "This contact cannot be reached through a key " +
            "exchange yet: their identity has no key for one. They have to add it first."

        const val CODE_OWNER_CHANGED_MESSAGE = "The username of this code belongs to somebody else " +
            "now. Scan the code again to see whom a request would go to."

        const val KEY_EXCHANGE_READ_NOT_SETTLED_MESSAGE = "The wallet could not finish checking " +
            "its key exchanges with the network."

        const val KEY_EXCHANGE_SIGNING_OFF_MESSAGE = "The network has turned off the signatures " +
            "key exchanges need, so no private request can be sent through one."

        /** No request to the contact can be sent any more (code 128). */
        val REQUESTS_USED_UP: ContactRequestSubmissionOutcome get() = Failed(REQUESTS_USED_UP_MESSAGE)

        const val REQUESTS_USED_UP_MESSAGE = "This identity has used up its private requests to " +
            "this contact, so no more can be sent. The contact stays as it is."

        const val SETTING_UP_PRIVATE_PAYMENTS_MESSAGE = "Setting up this wallet's private " +
            "payments. Contact requests wait until it finishes."

        const val PRIVATE_STORE_NOT_READ_MESSAGE = "Still reading private contact requests. " +
            "Nothing was sent; try again in a moment."

        /**
         * Code 73 is a configuration error of the app's storage, which
         * declares what a private payment needs; shown as such.
         */
        const val RECOVERY_UNSUPPORTED_MESSAGE = "This storage backend can't protect " +
            "private payments, so private contact requests are off."

        /**
         * Code 75 is the developer's setting: only raising or removing the
         * SDK's protocol version pin lifts it.
         */
        const val SDK_PINNED_MESSAGE = "This build's SDK is pinned below the protocol " +
            "version private contact requests need. Raise or remove the SDK's protocol " +
            "version pin."

        /**
         * The wallet refused to send or accept publicly (code 68): the requests between
         * the two are private.
         */
        const val NEEDS_PRIVATE_REPLY_MESSAGE = "Your requests with this contact are private, and " +
            "a public one would show that you are connected. To accept theirs, try again: you are " +
            "then asked about a private reply. To send one, turn on Send privately."

        /**
         * The wallet found that the public request it was waiting on had
         * arrived (code 131), and did not send the private one: the two
         * identities are linked on chain already.
         */
        const val PUBLIC_REQUEST_DELIVERED_MESSAGE = "Your earlier public request to this " +
            "contact did arrive, so it is already public that you are connected. A private " +
            "request cannot hide that. To send one as well, tap Send Request, then Send again."

        /** The wallet's last restoration of its private payments failed. */
        fun restoreFailedMessage(reason: String): String =
            "Restoring this wallet's private payments failed: $reason. Contact requests " +
                "wait until a restore succeeds."

        /** The app could not open the shielded store, which restores the wallet's private payments. */
        fun shieldedStoreFailedMessage(reason: String): String =
            "The shielded store could not be opened: $reason. Contact requests wait " +
                "until it opens."

        /**
         * The notice shown while the wallet's private payments are not
         * restored: why opening the shielded store failed, why the last
         * restoration failed, or that they are being set up.
         */
        fun restoringMessage(restoreFailure: String?, shieldedStoreFailure: String?): String = when {
            shieldedStoreFailure != null -> shieldedStoreFailedMessage(shieldedStoreFailure)
            restoreFailure != null -> restoreFailedMessage(restoreFailure)
            else -> SETTING_UP_PRIVATE_PAYMENTS_MESSAGE
        }

        /**
         * Reads the native payment class first: a failure it classes as maybe
         * sent or holding an asset lock may have gone through, whatever its
         * type. Only the contact-request holds are told apart before it,
         * because each carries a marker the class does not: the screens mark
         * that contact pending (an earlier private request in flight, which
         * the wallet classes not sent and not retryable, or this one, classed
         * maybe sent because it is paid for) or unconfirmed (a public
         * request, classed maybe sent), instead of showing a generic failure
         * or "may have gone through". An rs-sdk-ffi unconfirmed transition
         * carries no native class and keeps its own arm.
         *
         * [sentOn] is the route a send or an accept was called on, null while
         * none was. Then a read that comes first failed and nothing was sent,
         * whatever class the error carries: Rust gives every wallet failure
         * one, and that of a failed name lookup is maybe sent. Every screen
         * says here what it called; nothing else decides "possibly sent".
         *
         * What is no ordinary exception, or only ended the wait for the call,
         * says nothing about the request, so it may have gone through. A call
         * through a key exchange pays, so from it on only the wallet can say
         * that nothing was sent: any failure with no class may have gone
         * through too, whatever raised it (a native failure, a panic that
         * reaches Kotlin as a plain exception). Another older call that failed
         * with no class stays an ordinary failure, which does not say that
         * nothing was sent.
         */
        fun of(
            error: Throwable,
            sentOn: Dashpay.ContactRequestRoute?,
        ): ContactRequestSubmissionOutcome {
            if (sentOn == null) return failureOutcome(error)
            val delivery = (error as? DashSdkError)?.delivery
            return when {
                sentOn == Dashpay.ContactRequestRoute.KEY_EXCHANGE && delivery == null -> MayHaveGoneThrough
                error is DashSdkError.PlatformWallet.PrivateContactRequestPending ->
                    if (delivery == PaymentDelivery.MAYBE_SENT) PaidNotReadBack else PrivateRequestPending
                error is DashSdkError.PlatformWallet.PublicContactRequestUnconfirmed -> PublicRequestUnconfirmed
                delivery == PaymentDelivery.MAYBE_SENT || delivery == PaymentDelivery.LOCK_HELD -> MayHaveGoneThrough
                delivery == PaymentDelivery.NOT_SENT -> failureOutcome(error)
                error is DashSdkError.StateTransitionResultUnconfirmed -> MayHaveGoneThrough
                error !is Exception || error is CancellationException -> MayHaveGoneThrough
                else -> failureOutcome(error).let { if (it is Failed) it.copy(sentNothing = false) else it }
            }
        }

        /** The outcome of an attempt that sent nothing. */
        private fun failureOutcome(error: Throwable): ContactRequestSubmissionOutcome = when (error) {
            is DashSdkError.PlatformWallet.PrivateContactPaymentsNotRestored -> PrivatePaymentsNotRestored
            is DashSdkError.PlatformWallet.PrivateContactStoreNotRead -> PrivateStoreNotRead
            is DashSdkError.PlatformWallet.PrivateContactRecoveryUnsupported ->
                Failed(RECOVERY_UNSUPPORTED_MESSAGE)
            is DashSdkError.PlatformWallet.SdkPinnedBelowProtocolVersion -> Failed(SDK_PINNED_MESSAGE)
            is DashSdkError.PlatformWallet.PrivateContactRequestNeedsPrivateReply -> Failed(NEEDS_PRIVATE_REPLY_MESSAGE)
            is DashSdkError.PlatformWallet.PublicContactRequestAlreadyDelivered ->
                Failed(PUBLIC_REQUEST_DELIVERED_MESSAGE)
            is DashSdkError.PlatformWallet.KeyExchangePending -> KeyExchangePending
            is DashSdkError.PlatformWallet.ShieldedBalanceHeld -> Failed(SHIELDED_BALANCE_HELD_MESSAGE)
            is DashSdkError.PlatformWallet.KeyExchangeNoShieldedFunds -> Failed(NO_SHIELDED_FUNDS_MESSAGE)
            is DashSdkError.PlatformWallet.KeyExchangeShieldedBalanceNotKnown ->
                Failed(SHIELDED_BALANCE_NOT_KNOWN_MESSAGE)
            is DashSdkError.PlatformWallet.KeyExchangeSigningKeyMissing ->
                Failed(MissingDashPayKeys.KEY_EXCHANGE.addFirstMessage)
            is DashSdkError.PlatformWallet.KeyExchangeRecipientUnavailable -> Failed(CONTACT_WITHOUT_KEYS_MESSAGE)
            // A contact request meets it only where it is sent from a scanned code.
            is DashSdkError.PlatformWallet.ShieldedTipRecipientMismatch -> Failed(CODE_OWNER_CHANGED_MESSAGE)
            is DashSdkError.PlatformWallet.KeyExchangeReadNotSettled -> Failed(
                KEY_EXCHANGE_READ_NOT_SETTLED_MESSAGE + if (error.isRetryable) " Try again in a moment." else "",
            )
            is DashSdkError.PlatformWallet.KeyExchangeSigningTurnedOff -> Failed(KEY_EXCHANGE_SIGNING_OFF_MESSAGE)
            is DashSdkError.PlatformWallet.KeyExchangeRequestsUsedUp -> REQUESTS_USED_UP
            else -> Failed(errorMessageWithCode(error) ?: "unknown error")
        }

        /**
         * The message a request row shows: the restoring notice while the
         * wallet's private payments are not restored, the being-checked
         * notice while a request to the contact awaits its outcome, the
         * pending notice while the wallet holds the pair for a private
         * request (its own for one through a key exchange), the unavailable
         * notice while the wallet could not be read, and whatever error an
         * earlier attempt left otherwise.
         */
        fun rowMessage(
            pending: Boolean,
            awaitingOutcome: Boolean = false,
            restoring: Boolean = false,
            restoreFailure: String? = null,
            shieldedStoreFailure: String? = null,
            unavailable: Boolean = false,
            keyExchangePending: Boolean = false,
            error: String?,
        ): String? = when {
            restoring -> restoringMessage(restoreFailure, shieldedStoreFailure)
            awaitingOutcome -> PUBLIC_REQUEST_UNCONFIRMED_MESSAGE
            keyExchangePending -> KEY_EXCHANGE_REQUEST_PENDING_MESSAGE
            pending -> PRIVATE_REQUEST_PENDING_MESSAGE
            unavailable -> PrivateRepliesPendingSnapshot.UNAVAILABLE_MESSAGE
            else -> error
        }
    }
}

/**
 * What to say beside "sent" of a request of one of the older types that went out without a
 * shielded address, null where there is nothing to tell. Rust says which reasons are news.
 * ← Swift `MissingShieldedAddress.textForUser`.
 */
internal val MissingShieldedAddress.textForUser: String?
    get() {
        if (isExpected) return null
        val why = when (reason) {
            MissingShieldedAddress.Reason.NETWORK_DOES_NOT_CARRY_IT -> "the network does not support it yet"
            MissingShieldedAddress.Reason.BUILT_WITHOUT_SHIELDED -> "this app was built without shielded support"
            MissingShieldedAddress.Reason.SHIELDED_NOT_SET_UP ->
                "this wallet's shielded balance was not set up when the request was sent"
            MissingShieldedAddress.Reason.IDENTITY_NOT_PROVED ->
                "this wallet could not confirm that the identity comes from its recovery phrase"
            MissingShieldedAddress.Reason.IDENTITY_CHANGED ->
                "the identity changed while the request was being made"
            MissingShieldedAddress.Reason.NO_SHIELDED_ACCOUNT -> "this identity has no shielded account"
            MissingShieldedAddress.Reason.NOT_WANTED -> "you chose not to give them one"
        }
        return "This contact did not get a shielded address to pay you at, because $why."
    }

/**
 * What a screen that sends a contact request tells the user before it closes,
 * with nothing left to submit. ← Swift `ContactRequestClosingNotice`.
 */
data class ContactRequestClosingNotice(val title: String, val message: String) {
    companion object {
        val ALREADY_SENT =
            ContactRequestClosingNotice("Already sent", ContactRequestSubmissionOutcome.ALREADY_SENT_MESSAGE)

        /**
         * The contact has a request, and [again], one of an older type, can be sent to them
         * once more. Says what "Send again" is for and what it costs. ← Swift
         * `alreadySent(offeringAgain:isPrivatePair:)`.
         */
        internal fun alreadySentOfferingAgain(again: ContactRequestCoordinator.Request): ContactRequestClosingNotice {
            val price = if (again.way == ContactRequestCoordinator.Way.PUBLIC) {
                "Its fee is paid from this identity's credits each time."
            } else {
                "It is paid from this wallet's shielded balance, about 0.002 DASH each time."
            }
            val addresses = when (again.shieldedAddress) {
                ShieldedAddressChoice.GIVE ->
                    "It carries the same Dash addresses as before; only the shielded address in it is new."
                ShieldedAddressChoice.LEAVE_OUT ->
                    "It carries the same Dash addresses as before and no shielded address, also where they " +
                        "had one."
            }
            return ALREADY_SENT.copy(
                message = "${ALREADY_SENT.message}\n\nIf ${again.contactName} cannot pay you, you can send the request " +
                    "again. $price $addresses",
            )
        }

        /**
         * The notice after a send or accept that ended in [outcome] with
         * [error]: null when it sent nothing, which leaves the screen open.
         * [mayHaveGoneThrough] as in [ContactRequestSubmissionOutcome.text].
         */
        fun after(
            outcome: ContactRequestSubmissionOutcome,
            error: Throwable,
            mayHaveGoneThrough: String,
        ): ContactRequestClosingNotice? = when (outcome) {
            ContactRequestSubmissionOutcome.MayHaveGoneThrough,
            ContactRequestSubmissionOutcome.PaidNotReadBack,
            -> ContactRequestClosingNotice("Submitted", outcome.text(error, mayHaveGoneThrough))
            ContactRequestSubmissionOutcome.PrivateRequestPending,
            ContactRequestSubmissionOutcome.KeyExchangePending,
            ContactRequestSubmissionOutcome.PublicRequestUnconfirmed,
            ContactRequestSubmissionOutcome.PrivatePaymentsNotRestored,
            ContactRequestSubmissionOutcome.PrivateStoreNotRead,
            is ContactRequestSubmissionOutcome.Failed,
            -> null
        }
    }
}

/**
 * Which contacts (lower hex ids) the wallet holds a pair with for a private
 * request, and which for a public request awaiting its outcome, as the
 * screens last read it ([contactRequestHolds]: per contact, the private pair
 * read, which answers as a send decides it, and the public one). While either
 * holds a pair, Rust refuses another send or reply to that contact, so the
 * screens turn off
 * what would submit one (Accept, Ignore, Send). A failed read is not "nothing
 * pending": the last successful snapshot stays, and those controls stay off
 * for every contact until a read covering it succeeds.
 *
 * A send or accept Rust refused as pending (code 71) marks the contact
 * pending at once; the next successful read covering it decides, as it reads
 * what the refusal read. Controls for a pair re-enable only when that read
 * says it is free: a payment that will never land frees it only once the
 * wallet proves so, which the read shows. So does a send or accept that may
 * have gone through (18 or 20), or was refused as awaiting a public request's
 * outcome (76): the contact shows "being checked" at once, and a read decides
 * it the same way, so a reload whose sync did not settle the wallet's hold
 * keeps it so. A read always covers both holds: a read of the private hold
 * alone would offer a public request awaiting its outcome again.
 *
 * A request through a key exchange holds its pair the same way, and the wallet
 * alone says how long: no sync that merely ended lifts it
 * (dashpay/platform#7711). The snapshot keeps apart which held pairs are held
 * for one, because another sync ends those. The wallet has that hold in memory
 * only, so after a restart it can refuse a request as pending and read the
 * pair as free: [unheldNotice] is the text for that.
 *
 * The wallet holds the pair of a request the app is sending right now as well.
 * That is no hold the user can do anything about: [during] takes those contacts
 * out of every notice and offers nothing for them.
 *
 * Whether the wallet's private payments are restored is the wallet's
 * readiness (`Dashpay.privateContactReadiness`), not anything the screens
 * conclude: a code 72 refusal, or a readiness read that says not restored,
 * shows "setting up" (or why the last restoration failed) for every contact,
 * and only a readiness read that says restored lifts it. A private sync
 * changes neither on its own.
 * ← Swift `PrivateRepliesPendingSnapshot` (`ContactRequestOutcomes.swift`).
 */
data class PrivateRepliesPendingSnapshot(
    /** The contacts the last successful read found held for a private request. */
    val pending: Set<String> = emptySet(),
    /** The contacts the last successful read covered. */
    val covered: Set<String> = emptySet(),
    /** False after a failed read, until a read succeeds. */
    val available: Boolean = true,
    /** Contacts a send or accept was refused for as pending (code 71) since the last successful read covering them. */
    val refused: Set<String> = emptySet(),
    /** The contacts the last successful read found held for a public request awaiting its outcome. */
    val publicUnconfirmed: Set<String> = emptySet(),
    /**
     * Contacts a send or accept may have gone through to (18, 20), or was
     * refused for as awaiting a public request's outcome (76), since the last
     * successful read covering them.
     */
    val awaitingOutcome: Set<String> = emptySet(),
    /** The wallet's readiness for the identity, as last read; null until a read succeeds. */
    val readiness: Dashpay.PrivateContactReadiness? = null,
    /** Why the last restoration failed, as last read with the readiness; null when none failed or it could not be read. */
    val restoreFailure: String? = null,
    /** Set by a code 72 refusal; cleared only by a readiness read that says restored. */
    val restoringRefused: Boolean = false,
    /** Those of [pending] held for a request through a key exchange. */
    val keyExchangePending: Set<String> = emptySet(),
    /** The contacts this app's own request runs for, or ended for since the last read ([during]). */
    val busy: Set<String> = emptySet(),
) {
    /** Whether the last read failed. */
    val isUnavailable: Boolean get() = !available

    /** Whether to say for [contactId] that the last read failed. */
    fun isUnavailable(contactId: String): Boolean = !available && contactId !in busy

    /**
     * What may be shown and offered while this app's own requests to [busy]
     * run ([ContactRequestCoordinator.State.busyContacts]): for those
     * contacts no hold is told, and no send, accept or retry is offered.
     */
    fun during(busy: Set<String>): PrivateRepliesPendingSnapshot = copy(busy = busy)

    /**
     * This snapshot after a read of both holds for [contactIds]
     * ([contactRequestHolds]), or after a failed one ([read] null). A
     * successful read decides each contact it covered, a refusal or a
     * submission that may have gone through included.
     */
    fun recorded(read: ContactRequestHolds?, contactIds: Collection<String>): PrivateRepliesPendingSnapshot =
        if (read == null) {
            copy(available = false)
        } else {
            val decided = contactIds.toSet()
            copy(
                pending = read.privatelyHeld,
                keyExchangePending = read.throughKeyExchange,
                publicUnconfirmed = read.publicUnconfirmed,
                covered = decided,
                refused = refused - decided,
                awaitingOutcome = awaitingOutcome - decided,
                available = true,
            )
        }

    /**
     * This snapshot after a send or accept to [contactId] threw with
     * [outcome]: a 71 or 124 refusal, or a request paid for and not read back,
     * marks it pending and a 72 refusal holds every contact, as [withRefusal] and [withRestoringRefusal] do; one that may
     * have gone through, or a 76 refusal, marks it awaiting its outcome.
     * Nothing else changes a hold.
     */
    fun withOutcome(outcome: ContactRequestSubmissionOutcome, contactId: String): PrivateRepliesPendingSnapshot =
        when (outcome) {
            ContactRequestSubmissionOutcome.PrivateRequestPending,
            ContactRequestSubmissionOutcome.KeyExchangePending,
            ContactRequestSubmissionOutcome.PaidNotReadBack,
            -> withRefusal(contactId)
            ContactRequestSubmissionOutcome.MayHaveGoneThrough,
            ContactRequestSubmissionOutcome.PublicRequestUnconfirmed,
            -> copy(awaitingOutcome = awaitingOutcome + contactId)
            ContactRequestSubmissionOutcome.PrivatePaymentsNotRestored -> withRestoringRefusal()
            ContactRequestSubmissionOutcome.PrivateStoreNotRead,
            is ContactRequestSubmissionOutcome.Failed,
            -> this
        }

    /** This snapshot after a send or accept to [contactId] ended as pending (codes 71 and 124). */
    fun withRefusal(contactId: String): PrivateRepliesPendingSnapshot = copy(refused = refused + contactId)

    /** This snapshot after a send or accept refused because the private payments are not restored (code 72). */
    fun withRestoringRefusal(): PrivateRepliesPendingSnapshot = copy(restoringRefused = true)

    /**
     * This snapshot after a read of the wallet's readiness and, when it flags
     * a failed restoration, the reason read with it; a null readiness (the
     * read failed) keeps what the last read said. A readiness that says
     * restored lifts a code 72 refusal and its failure.
     */
    fun withReadiness(
        read: Dashpay.PrivateContactReadiness?,
        restoreFailure: String? = null,
    ): PrivateRepliesPendingSnapshot =
        if (read == null) {
            this
        } else {
            copy(
                readiness = read,
                restoreFailure = restoreFailure.takeIf { read.privatePaymentsRestoreFailed },
                restoringRefused = restoringRefused && !read.privatePaymentsRestored,
            )
        }

    /**
     * Whether the wallet's private payments are being restored: a send or
     * accept was refused with code 72, or the last readiness read says they
     * are not restored. Every contact waits while they are.
     */
    val isRestoringPrivatePayments: Boolean
        get() = restoringRefused || readiness?.privatePaymentsRestored == false

    /**
     * Whether [contactId] is pending: the last successful read found the
     * pair held, or a send or accept to it was refused as pending since.
     */
    fun isPending(contactId: String): Boolean =
        contactId !in busy && (contactId in pending || contactId in refused)

    /** Whether [contactId] is pending for a request through a key exchange, as the last successful read found it. */
    fun isKeyExchangePending(contactId: String): Boolean = contactId !in busy && contactId in keyExchangePending

    /**
     * Whether the user may have the wallet look again at the request
     * [contactId] is held for ([HeldRequestRetryButton]): one through a key
     * exchange that may have been sent. The wallet ends the hold of a payment
     * that never landed at that next attempt, or once a sync has read the
     * requests past it. [isRotation] says that the contact has a request of
     * this identity through a key exchange already, so that what is held is
     * another one: that is never tried again, as it would be paid for again.
     */
    fun offersKeyExchangeRetry(contactId: String, isRotation: Boolean): Boolean =
        available && isKeyExchangePending(contactId) && !isRotation &&
            !isAwaitingOutcome(contactId) && !isRestoringPrivatePayments

    /**
     * What to say of a send or accept to [contactId] that was refused because
     * an earlier request is not settled, when the wallet's read made since
     * holds nothing for the contact, so no pending mark says it. Null
     * otherwise.
     */
    fun unheldNotice(outcome: ContactRequestSubmissionOutcome?, contactId: String): String? {
        val refusedAsPending = outcome == ContactRequestSubmissionOutcome.PrivateRequestPending ||
            outcome == ContactRequestSubmissionOutcome.KeyExchangePending
        return ContactRequestSubmissionOutcome.EARLIER_REQUEST_SETTLING_MESSAGE
            .takeIf { refusedAsPending && contactId !in busy && !isPending(contactId) && !isUnavailable }
    }

    /**
     * Whether a request to [contactId] awaits its outcome: the last
     * successful read found the pair held for a public request awaiting it,
     * or a send or accept to the contact may have gone through, or was
     * refused so (76), since.
     */
    fun isAwaitingOutcome(contactId: String): Boolean =
        contactId !in busy && (contactId in publicUnconfirmed || contactId in awaitingOutcome)

    /**
     * Whether a send or reply to [contactId] may be offered: a successful
     * read covered it and found the pair free of both holds, and no request of
     * this app runs for it.
     */
    fun allowsSubmission(contactId: String): Boolean =
        available && contactId !in busy && contactId in covered && !isPending(contactId) &&
            !isAwaitingOutcome(contactId) && !isRestoringPrivatePayments

    companion object {
        const val UNAVAILABLE_MESSAGE = "Could not read whether a private request to this " +
            "contact is pending. Sync private requests to check again."
    }
}

/**
 * One read of the wallet's per-contact holds, as lower hex ids.
 * ← Swift `ContactRequestHolds` (`ContactRequestOutcomes.swift`).
 */
data class ContactRequestHolds(
    /** The contacts whose pair the wallet holds for a private request, one through a key exchange included. */
    val privatelyHeld: Set<String> = emptySet(),
    /** Those of them held for a request through a key exchange. */
    val throughKeyExchange: Set<String> = emptySet(),
    /** The contacts whose pair the wallet holds for a public request awaiting its outcome. */
    val publicUnconfirmed: Set<String> = emptySet(),
)

/**
 * Read the wallet's holds: the pairs held for a private request
 * ([readPrivatelyHeld]), those of them held for one through a key exchange
 * ([readThroughKeyExchange]) and those held for a public request awaiting its
 * outcome ([readPublicUnconfirmed]). Null when a read failed, which the
 * screens keep apart from "nothing held" ([PrivateRepliesPendingSnapshot]);
 * an identity the wallet does not manage reads as nothing held in all.
 * ← Swift `contactRequestHolds(contactIds:privatePairHeld:keyExchangePending:publicUnconfirmed:)`.
 */
suspend fun contactRequestHolds(
    readPrivatelyHeld: suspend () -> Set<String>,
    readThroughKeyExchange: suspend () -> Set<String>,
    readPublicUnconfirmed: suspend () -> Set<String>,
): ContactRequestHolds? = try {
    val privatelyHeld = readPrivatelyHeld()
    ContactRequestHolds(
        privatelyHeld = privatelyHeld,
        // Only what the first read holds: that one says whether a send is offered.
        throughKeyExchange = readThroughKeyExchange() intersect privatelyHeld,
        publicUnconfirmed = readPublicUnconfirmed(),
    )
} catch (e: CancellationException) {
    throw e
} catch (e: Exception) {
    null
}

/**
 * The DashPay screens' readiness refresh, one flow for Requests and Add
 * Contact. The wallet owns the recovery: on a store already open, a repeat
 * `configureShielded` retries restoring every wallet whose private payments
 * are still held, a restoration that failed after the store opened included,
 * and defers it to a task while a scan holds the store. So a refresh asks for
 * it whenever the payments are not restored, or the store did not open, and
 * only then reads the readiness it shows: the readiness is read after the
 * attempt, never cached from before it. While the payments stay unrestored (a
 * deferred restoration completes later, changing nothing a screen observes but
 * the end of the shielded scan that held the store), the screen keeps
 * refreshing on a timer for as long as it is shown, and again when a shielded
 * sync pass ends, so the gate lifts without a bind, a restart or a submitted
 * request. The screens change no hold themselves.
 * ← Swift `PrivatePaymentsRecovery` (`ContactRequestOutcomes.swift`).
 */
object PrivatePaymentsRecovery {
    /*
     * The cadence of the automatic refreshes while the payments stay
     * unrestored: every FAST_RECHECK_INTERVAL_MS for the first FAST_RECHECKS
     * of them (a minute), then every SLOW_RECHECK_INTERVAL_MS, for as long as
     * the screen is shown. It never stops on a count: a shielded scan can hold
     * the store for minutes, and the wallet runs a restoration it deferred
     * only once the scan frees it. Each refresh is local and cheap, reads of
     * in-memory wallet state and a repeat `configureShielded` that checks
     * which wallets are still held and queues at most one deferred
     * restoration per wallet, with no network call, so an open-ended poll at
     * this cadence costs little. It stops when the readiness reads restored
     * or the screen leaves the composition; a screen for another identity
     * starts its own.
     */

    /** The automatic refreshes made at the fast cadence. */
    const val FAST_RECHECKS = 20

    /** The pause between automatic refreshes for the first minute. */
    const val FAST_RECHECK_INTERVAL_MS = 3_000L

    /** The pause between automatic refreshes after the first minute. */
    const val SLOW_RECHECK_INTERVAL_MS = 15_000L

    /**
     * Whether a refresh asks the wallet to retry before it reads the
     * readiness it shows: the store did not open last time, or the last
     * readiness read says the payments are not restored.
     */
    fun retries(readiness: Dashpay.PrivateContactReadiness?, storeFailure: String?): Boolean =
        storeFailure != null || readiness?.privatePaymentsRestored == false

    /**
     * The pause before the next automatic refresh after [attempt] of them, or
     * null when there is none: the readiness reads restored, or no read
     * succeeded yet (left to the refresh the screen makes anyway).
     */
    fun recheckDelayMs(after: Dashpay.PrivateContactReadiness?, attempt: Int): Long? = when {
        after?.privatePaymentsRestored != false -> null
        attempt < FAST_RECHECKS -> FAST_RECHECK_INTERVAL_MS
        else -> SLOW_RECHECK_INTERVAL_MS
    }

    /**
     * Wait for the next automatic refresh and say whether to make it: false at
     * once when none is due ([recheckDelayMs]), true after the pause. The
     * screens pass `delay`; a screen leaving the composition cancels the wait,
     * and the cancellation ends its effect.
     */
    suspend fun waitForRecheck(
        after: Dashpay.PrivateContactReadiness?,
        attempt: Int,
        sleep: suspend (Long) -> Unit = { delay(it) },
    ): Boolean {
        val pause = recheckDelayMs(after, attempt) ?: return false
        sleep(pause)
        return true
    }

    /** A refresh's readiness read, null when it failed, and why the store did not open, or null. */
    data class Refreshed(val read: PrivateContactReadinessRead?, val storeFailure: String?)

    /**
     * One refresh. [lastReadiness] is the readiness the screen shows now;
     * [readReadiness] reads the wallet's (with the reason a restoration
     * failed); [configureAgain] asks the wallet to retry and returns why the
     * store did not open, or null. When [retries] says so, the wallet is asked
     * first and the readiness is read after it; otherwise it is read once.
     */
    suspend fun refresh(
        lastReadiness: Dashpay.PrivateContactReadiness?,
        storeFailure: String?,
        readReadiness: suspend () -> PrivateContactReadinessRead?,
        configureAgain: suspend () -> String?,
    ): Refreshed {
        if (retries(lastReadiness, storeFailure)) {
            val failure = configureAgain()
            return Refreshed(readReadiness(), failure)
        }
        val read = readReadiness()
        if (retries(read?.readiness, storeFailure)) {
            val failure = configureAgain()
            return Refreshed(readReadiness(), failure)
        }
        return Refreshed(read, storeFailure)
    }
}

/**
 * How the user answers a contact's request, from **Accept** on Requests and from
 * Add Contact's collision dialog. This is the one place that says whether an
 * answer is paid from the shielded balance, and so whether the user is asked
 * first: no screen looks at the kind of a request for that.
 *
 * It repeats what the wallet says ([of]). Which reply a request takes stays the
 * wallet's: an accept made as [PublicReply], about which nobody was asked, is
 * refused with nothing sent (`PrivateContactRequestNeedsPrivateReply`) where the
 * wallet finds that it needs a private one after all.
 * ← Swift `CollisionAccept` (`ContactRequestOutcomes.swift`).
 */
enum class CollisionAccept {
    /** Reply with one of the older private requests, paid from the shielded balance. */
    PrivateReply,

    /** Reply with a `contactRequest` document, for an ordinary document fee. */
    PublicReply,

    /** Reply through a key exchange, paid from the shielded balance (protocol version 16). */
    ThroughKeyExchange,
    ;

    /** Whether the reply is paid from the shielded balance. The user agrees to that before it goes out. */
    val isPaidFromShieldedBalance: Boolean get() = this != PublicReply

    /** The route it goes out on. */
    val route: Dashpay.ContactRequestRoute
        get() = if (this == ThroughKeyExchange) {
            Dashpay.ContactRequestRoute.KEY_EXCHANGE
        } else {
            Dashpay.ContactRequestRoute.CLASSICAL
        }

    /** How the reply goes out. */
    internal val way: ContactRequestCoordinator.Way
        get() = when (this) {
            PrivateReply -> ContactRequestCoordinator.Way.PRIVATE
            PublicReply -> ContactRequestCoordinator.Way.PUBLIC
            ThroughKeyExchange -> ContactRequestCoordinator.Way.KEY_EXCHANGE
        }

    /** The dialog's accept button. */
    val buttonTitle: String get() = if (isPaidFromShieldedBalance) "Accept privately" else "Accept"

    /** The dialog's message. */
    val message: String
        get() = if (isPaidFromShieldedBalance) {
            "This person already sent you a request. Accept it with a private reply " +
                "instead? The reply is paid from this wallet's shielded balance, and no " +
                "public request names you as its sender."
        } else {
            "This person already sent you a request. Accept it instead?"
        }

    companion object {
        /**
         * The accept on [route]. [repliesPrivately]: the wallet answers their request
         * privately on the older route, as it came privately ([walletRepliesPrivately]).
         * [sendPrivately]: the user chose a private request in Add Contact, so the
         * reply is private even to a request that came publicly: a public one would
         * publish this user as its owner and the contact as its recipient, against
         * that choice.
         */
        fun of(
            route: Dashpay.ContactRequestRoute,
            repliesPrivately: Boolean,
            sendPrivately: Boolean = false,
        ): CollisionAccept = when {
            route == Dashpay.ContactRequestRoute.KEY_EXCHANGE -> ThroughKeyExchange
            repliesPrivately || sendPrivately -> PrivateReply
            else -> PublicReply
        }
    }
}

/**
 * What Add Contact submits, fixed when Send Request is tapped: the
 * recipient, the [route] the form showed, whether "Send privately" was on (the
 * choice between the two older kinds, so it counts on that route only), the
 * account label and the DPNS name the recipient was found by. The route is
 * read again and the local lookup for a request they already sent runs after
 * the tap, and the collision dialog waits on the
 * user; both must act on the choice made at the tap, never on the form as it
 * reads later, or a request submitted privately could go out publicly.
 */
class ContactRequestSubmission(
    val recipient: ByteArray,
    val route: Dashpay.ContactRequestRoute,
    val sendPrivately: Boolean,
    val accountLabel: String?,
    val dpnsLabel: String?,
    /** Whether the wallet answers the request the recipient already sent privately ([answering]). */
    val repliesPrivately: Boolean = false,
    /** Whether an older request, or the reply that accepts theirs, gives them a shielded address. */
    val shieldedAddress: ShieldedAddressChoice = ShieldedAddressChoice.GIVE,
) {
    /** This submission, where the recipient's own request waits and the wallet answers it [privately] or not. */
    fun answering(privately: Boolean) = ContactRequestSubmission(
        recipient,
        route,
        sendPrivately,
        accountLabel,
        dpnsLabel,
        repliesPrivately = privately,
        shieldedAddress = shieldedAddress,
    )

    /** How the collision dialog accepts the request the recipient already sent. */
    val collisionAccept: CollisionAccept get() = CollisionAccept.of(route, repliesPrivately, sendPrivately)

    /** How the request goes out. */
    internal val way: ContactRequestCoordinator.Way
        get() = when {
            route == Dashpay.ContactRequestRoute.KEY_EXCHANGE -> ContactRequestCoordinator.Way.KEY_EXCHANGE
            sendPrivately -> ContactRequestCoordinator.Way.PRIVATE
            else -> ContactRequestCoordinator.Way.PUBLIC
        }

    /** The Submitted notice for a send that may have gone through. */
    val mayHaveGoneThroughMessage: String get() = way.mayHaveGoneThroughMessage

    /** The Submitted notice for the collision dialog's accept that may have gone through. */
    val acceptMayHaveGoneThroughMessage: String get() = collisionAccept.way.mayHaveGoneThroughMessage

    companion object {
        /** The submission the form describes now; the label is trimmed and dropped when empty. */
        fun of(
            recipient: ByteArray,
            route: Dashpay.ContactRequestRoute,
            sendPrivately: Boolean,
            accountLabel: String,
            dpnsLabel: String?,
            noShieldedAddress: Boolean = false,
        ): ContactRequestSubmission = ContactRequestSubmission(
            recipient = recipient.copyOf(),
            route = route,
            sendPrivately = sendPrivately,
            accountLabel = accountLabel.trim().ifEmpty { null },
            dpnsLabel = dpnsLabel,
            // Not offered on another route, where what the form still holds counts for nothing.
            shieldedAddress = shieldedAddressChoice(
                leavesOut = noShieldedAddress && route == Dashpay.ContactRequestRoute.CLASSICAL,
            ),
        )
    }
}

internal fun shieldedAddressChoice(leavesOut: Boolean): ShieldedAddressChoice =
    if (leavesOut) ShieldedAddressChoice.LEAVE_OUT else ShieldedAddressChoice.GIVE

/**
 * Why a read of contact requests may have left some. [notice] says it where only
 * that read was asked for. [failure] is the wallet's own text for a read that
 * failed, null where the app has better words, which [notice] then holds.
 * [identities]: those (lowercase hex ids) it left some of, null for every one.
 */
internal data class UnreadContactRequests(
    val notice: String,
    val failure: String? = null,
    val identities: Set<String>? = null,
)

/**
 * What the request list's private-store refresh tells the user. A network
 * that does not serve the store yet (before protocol version 15) is expected
 * and stays quiet; an operational failure, or requests not read to the end or
 * not saved, is shown so the user knows to refresh again.
 * ← Swift `PrivateContactRefreshNotice` (`ContactRequestOutcomes.swift`).
 */
object PrivateContactRefreshNotice {
    /** The notice a pass that ended without an error leaves, or null when every request was read and reached disk. */
    fun notice(unpersistedIdentityCount: Long, isComplete: Boolean): String? {
        if (unpersistedIdentityCount <= 0) {
            return if (isComplete) null else KeyExchangeContactRefreshNotice.NOT_COMPLETE_MESSAGE
        }
        val who = if (unpersistedIdentityCount == 1L) "identity were" else "identities were"
        return "Private requests for $unpersistedIdentityCount $who read but not saved. " +
            "Pull to refresh again."
    }

    /** The notice a pass that failed leaves, or null when the network does not serve the private store yet. */
    fun notice(error: Throwable): String? = unread(error)?.notice

    internal fun unread(error: Throwable): UnreadContactRequests? =
        KeyExchangeContactRefreshNotice.unread(error, what = "Private requests")
}

/**
 * What the request list's refresh tells the user about the contact requests
 * that come through a key exchange. A network without key exchanges (before
 * protocol version 16) is expected and stays quiet.
 * ← Swift `KeyExchangeContactRefreshNotice` (`ContactRequestOutcomes.swift`).
 */
object KeyExchangeContactRefreshNotice {
    /** Some is left that another read may reach. */
    const val NOT_COMPLETE_MESSAGE =
        "Not every contact request could be read yet, so some may be missing. Try again in a moment."

    /** Some is left where another read right now stops too, as when a node is behind. */
    const val BLOCKED_MESSAGE = "Not every contact request could be read, so some may be missing. Reading " +
        "again right now does not help. Try again later."

    const val SECURE_STORE_LOCKED_MESSAGE =
        "Some contact requests could not be opened because this device's secure storage was locked. " +
            "Unlock the device, then pull to refresh again."

    /**
     * The notice a pass that ended without an error leaves, null for one the
     * wallet calls complete. The counts only say which words fit.
     */
    fun notice(read: Dashpay.KeyExchangeContactSyncResult): String? {
        val unsaved = read.unpersistedIdentityCount
        return when {
            read.disposition == Dashpay.KeyExchangeReadDisposition.COMPLETE -> null
            read.wrappingKeyUnavailable -> SECURE_STORE_LOCKED_MESSAGE
            unsaved > 0 -> "Contact requests for $unsaved ${if (unsaved == 1L) "identity" else "identities"} " +
                "were read but not saved. Pull to refresh again."
            read.disposition == Dashpay.KeyExchangeReadDisposition.BLOCKED -> BLOCKED_MESSAGE
            else -> NOT_COMPLETE_MESSAGE
        }
    }

    /** The notice a pass that failed leaves, or null when the network has no key exchanges yet. */
    fun notice(error: Throwable): String? = unread(error)?.notice

    /** [what] was read, where the reason does not hold for every read alike. */
    internal fun unread(error: Throwable, what: String = "Contact requests"): UnreadContactRequests? {
        val phrase = ContactRequestRouteReader.missingRecoveryPhrase(error)
        return when {
            error is DashSdkError.PlatformWallet.ProtocolVersionNotActive -> null
            error is DashSdkError.PlatformWallet.SdkPinnedBelowProtocolVersion ->
                UnreadContactRequests(ContactRequestSubmissionOutcome.SDK_PINNED_MESSAGE)
            phrase != null -> UnreadContactRequests("Contact requests could not be read: $phrase")
            else -> (errorMessageWithCode(error) ?: "unknown error").let {
                UnreadContactRequests("$what could not be read: $it", failure = it)
            }
        }
    }
}

/** What a read of the public contact requests leaves to say, by identity. The three apps say it in these words. */
internal object PublicContactRefreshNotice {
    const val IDENTITY_MISSED = "Platform did not answer for this identity. Try again in a moment."

    const val NONE_REACHED = "Platform answered for none of this wallet's identities. Try again in a moment."

    const val UNSAVED_MESSAGE = "Contact requests for this identity were read but not saved. Pull to refresh again."

    /** Nothing only for a report that says it is complete. */
    fun unread(report: Dashpay.ContactSyncReport): List<UnreadContactRequests> {
        fun List<ByteArray>.hex() = mapTo(mutableSetOf()) { it.toHex() }
        val missed = report.failedIdentities.hex() + report.degradedIdentities.hex()
        val unsaved = report.unpersistedIdentities.hex() - missed
        fun failed(why: String, identities: Set<String>? = null) =
            UnreadContactRequests("Contact requests could not be read. $why", failure = why, identities)
        return when {
            report.isComplete -> emptyList()
            // It succeeds then too, and no identity counts as read.
            report.reachedNone -> listOf(failed(NONE_REACHED))
            else -> listOfNotNull(
                missed.takeIf { it.isNotEmpty() }?.let { failed(IDENTITY_MISSED, it) },
                unsaved.takeIf { it.isNotEmpty() }?.let { UnreadContactRequests(UNSAVED_MESSAGE, identities = it) },
            ).ifEmpty { listOf(UnreadContactRequests(KeyExchangeContactRefreshNotice.NOT_COMPLETE_MESSAGE)) }
        }
    }
}
