package org.dashfoundation.example.ui.dashpay

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.size
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.currentStateAsState
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.delay
import org.dashfoundation.dashsdk.tokens.ContactRequestIntent
import org.dashfoundation.dashsdk.tokens.ContactRequestOutcome
import org.dashfoundation.dashsdk.tokens.ContactRequestResult
import org.dashfoundation.dashsdk.tokens.MissingShieldedAddress
import org.dashfoundation.dashsdk.tokens.Dashpay
import org.dashfoundation.dashsdk.tokens.ShieldedAddressChoice
import org.dashfoundation.dashsdk.wallet.KeyExchangeRequestIntent
import org.dashfoundation.dashsdk.wallet.KeyExchangeRequestOutcome
import org.dashfoundation.dashsdk.wallet.LatestContactRequest
import org.dashfoundation.dashsdk.wallet.LatestContactRequests
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager
import org.dashfoundation.dashsdk.wallet.sendKeyExchangeContactRequest
import org.dashfoundation.dashsdk.wallet.sendKeyExchangeContactRequestFromCode
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Key
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Kind
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Place
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Way

/** How a contact request the app sent ended ([ContactRequestCoordinator]). */
internal sealed interface ContactRequestEnd {
    /** The contact has it. For a reply the wallet does not say whether it sent it just now. */
    data object Sent : ContactRequestEnd

    /**
     * As [Sent], from a scanned contact code. [hasProof]: it carries the proof that it came
     * from the code, as the wallet says.
     */
    data class SentFromCode(val hasProof: Boolean) : ContactRequestEnd {
        val text: String get() = if (hasProof) SENT_WITH_CODE_PROOF_MESSAGE else SENT_WITHOUT_CODE_PROOF_MESSAGE
    }

    /**
     * As [Sent], but the contact got no shielded address of this identity with it, and [why] is
     * for the user to know. Only the older types can go out so.
     */
    data class SentWithoutAddress(val why: String) : ContactRequestEnd {
        val text: String get() = "Sent. $why"
    }

    /** The contact had it before, or was answered before. Nothing was sent. */
    data object AlreadySent : ContactRequestEnd

    /**
     * It may have been on its way, or was refused as an earlier one was, and since then the
     * wallet settled that ([settledBy]). [text] says what became of it. [isSent]: this one
     * was sent.
     */
    data class Settled(val text: String, val isSent: Boolean = false) : ContactRequestEnd

    /**
     * A public one of which it was not known how it ended when the app was closed
     * ([KeepPublicRequests]) or another wallet manager took over. The wallet knows nothing of
     * it any more. It is a text and turns nothing off.
     */
    data object Interrupted : ContactRequestEnd

    /**
     * It stopped before anything was sent; [reason] says why. [route] is what
     * the read before the send gave, when that is what stopped it.
     */
    data class NotSent(val reason: String, val route: ContactRequestRouteState.Read? = null) : ContactRequestEnd {
        val text: String get() = ContactRequestSubmissionOutcome.nothingSent(reason)
    }

    /** The send or the accept was called and threw. [text] is the whole text of it. */
    data class Failed(val outcome: ContactRequestSubmissionOutcome, val text: String) : ContactRequestEnd {
        val mayHaveBeenSent: Boolean
            get() = outcome == ContactRequestSubmissionOutcome.MayHaveGoneThrough ||
                outcome == ContactRequestSubmissionOutcome.PaidNotReadBack
    }

    /** Whether the contact has the request for certain. */
    val isDelivered: Boolean
        get() = when (this) {
            Sent, is SentFromCode, is SentWithoutAddress, AlreadySent -> true
            is Settled -> isSent
            is NotSent, is Failed, Interrupted -> false
        }

    /** Whether the contact has the request, or may have it. */
    val isWithContact: Boolean
        get() = isDelivered || this == Interrupted || (this is Failed && mayHaveBeenSent)

    /** Why nothing, or nothing for certain, reached the contact; null when it has the request. */
    val failure: String?
        get() = when (this) {
            is NotSent -> text
            is Failed -> text
            is Settled -> text.takeUnless { isSent }
            Sent, is SentFromCode, is SentWithoutAddress, AlreadySent, Interrupted -> null
        }

    /** What a screen that sends says before it closes, null when it stays open. */
    val closingNotice: ContactRequestClosingNotice?
        get() = when (this) {
            is SentFromCode -> ContactRequestClosingNotice("Request sent", text)
            is SentWithoutAddress -> ContactRequestClosingNotice("Request sent", text)
            AlreadySent -> ContactRequestClosingNotice.ALREADY_SENT
            is Failed -> if (mayHaveBeenSent) ContactRequestClosingNotice("Submitted", text) else null
            // The notice before it said that it may have gone through.
            is Settled -> if (isSent) ContactRequestClosingNotice("Request sent", text) else null
            Sent, is NotSent, Interrupted -> null
        }
}

/**
 * Runs one contact request the user agreed to send on the route [agreedTo]:
 * [readRoute] once more, then [send]. [send] calls its argument right before the
 * call that can send. Only from then on may a failure mean that something was
 * sent, and for one that is paid for through a key exchange only the wallet can
 * say then that nothing was. Before it, whatever stopped this sent nothing, a
 * cancellation included. [mayHaveGoneThrough] as in [ContactRequestSubmissionOutcome.text].
 */
internal suspend fun runContactRequest(
    agreedTo: Dashpay.ContactRequestRoute,
    readRoute: suspend () -> ContactRequestRouteState.Read,
    mayHaveGoneThrough: String,
    send: suspend (called: () -> Unit) -> ContactRequestEnd,
): ContactRequestEnd {
    var sentOn: Dashpay.ContactRequestRoute? = null
    return try {
        val route = readRoute()
        val step = route.nextStep(agreedTo)
        if (step is ContactRequestStep.Stop) {
            ContactRequestEnd.NotSent(step.message, route)
        } else {
            send { sentOn = agreedTo }
        }
    } catch (e: Throwable) {
        val outcome = ContactRequestSubmissionOutcome.of(e, sentOn)
        when {
            sentOn != null -> ContactRequestEnd.Failed(outcome, outcome.text(e, mayHaveGoneThrough))
            e is CancellationException -> ContactRequestEnd.NotSent("It was stopped before the request was built.")
            else -> ContactRequestEnd.NotSent(outcome.reason(e))
        }
    }
}

/**
 * Sends the first request Add Contact fixed as [submission], the way it says.
 * It finds a request sent before and pays for no second one, except for one of
 * the older types with [olderIntent] [ContactRequestIntent.AGAIN]. Both older
 * sends sign with the manager's identity signer.
 */
internal suspend fun sendFirstRequest(
    wallet: ManagedPlatformWallet,
    manager: PlatformWalletManager,
    identityId: ByteArray,
    submission: ContactRequestSubmission,
    olderIntent: ContactRequestIntent = ContactRequestIntent.FIRST,
): ContactRequestEnd = when (submission.way) {
    Way.KEY_EXCHANGE -> sendThroughKeyExchange(
        wallet,
        manager,
        identityId,
        submission.recipient,
        KeyExchangeRequestIntent.FIRST,
        submission.accountLabel,
    )
    Way.PRIVATE -> sendOlderRequest(wallet, manager, identityId, submission.recipient, submission.way) {
        manager.sendPrivateContactRequest(
            walletId = wallet.walletId,
            senderIdentityId = identityId,
            recipientIdentityId = submission.recipient,
            intent = olderIntent,
            accountLabel = submission.accountLabel,
            shieldedAddress = submission.shieldedAddress,
        )
    }
    Way.PUBLIC -> sendOlderRequest(wallet, manager, identityId, submission.recipient, submission.way) {
        wallet.dashpay.sendContactRequest(
            senderIdentityId = identityId,
            recipientIdentityId = submission.recipient,
            intent = olderIntent,
            signerHandle = manager.signerHandle,
            coreSignerHandle = manager.mnemonicResolverHandle,
            accountLabel = submission.accountLabel,
            shieldedAddress = submission.shieldedAddress,
        )
    }
}

/**
 * Sends [contactId] a request of one of DashPay's older types with [send], where
 * Rust says that they go out. [readRoute] is another read for a caller that asked
 * for the route just now.
 */
internal suspend fun sendOlderRequest(
    wallet: ManagedPlatformWallet,
    manager: PlatformWalletManager,
    identityId: ByteArray,
    contactId: ByteArray,
    way: Way,
    mayHaveGoneThrough: String = way.mayHaveGoneThroughMessage,
    readRoute: suspend () -> ContactRequestRouteState.Read =
        { readContactRequestRoute(wallet, manager, identityId, contactId) },
    send: suspend () -> ContactRequestResult,
): ContactRequestEnd = runContactRequest(
    agreedTo = Dashpay.ContactRequestRoute.CLASSICAL,
    readRoute = readRoute,
    mayHaveGoneThrough = mayHaveGoneThrough,
) { called ->
    called()
    send().readThenClose {
        when (it.outcome) {
            ContactRequestOutcome.SENT -> it.missingShieldedAddress.asSentEnd()
            ContactRequestOutcome.ALREADY_SENT -> ContactRequestEnd.AlreadySent
        }
    }
}

/** How a request of one of the older types that was sent ended, by why it carries no shielded address. */
internal fun MissingShieldedAddress?.asSentEnd(): ContactRequestEnd =
    this?.textForUser?.let(ContactRequestEnd::SentWithoutAddress) ?: ContactRequestEnd.Sent

/** Said of a request that went out from a scanned contact code. How its owner sees it, only their device knows. */
internal const val SENT_WITH_CODE_PROOF_MESSAGE =
    "Sent, with the proof that it came from their code. They have to accept it."
internal const val SENT_WITHOUT_CODE_PROOF_MESSAGE = "Sent. They will see it as an ordinary request."

/** Runs [send], one of the two sends of a request of [identityId] to [contactId] through a key exchange. */
private suspend fun runThroughKeyExchange(
    wallet: ManagedPlatformWallet,
    manager: PlatformWalletManager,
    identityId: ByteArray,
    contactId: ByteArray,
    send: suspend (called: () -> Unit) -> ContactRequestEnd,
): ContactRequestEnd = runContactRequest(
    agreedTo = Dashpay.ContactRequestRoute.KEY_EXCHANGE,
    readRoute = { readContactRequestRoute(wallet, manager, identityId, contactId) },
    mayHaveGoneThrough = Way.KEY_EXCHANGE.mayHaveGoneThroughMessage,
    send = send,
)

/** Sends [contactId] a request of [identityId] through a key exchange, a first one or a rotation as [intent] says. */
internal suspend fun sendThroughKeyExchange(
    wallet: ManagedPlatformWallet,
    manager: PlatformWalletManager,
    identityId: ByteArray,
    contactId: ByteArray,
    intent: KeyExchangeRequestIntent,
    accountLabel: String? = null,
): ContactRequestEnd = runThroughKeyExchange(wallet, manager, identityId, contactId) { called ->
    manager.sendKeyExchangeContactRequest(
        walletId = wallet.walletId,
        senderIdentityId = identityId,
        recipientIdentityId = contactId,
        intent = intent,
        accountLabel = accountLabel,
        onPaying = called,
    ).readThenClose { it.outcome }.asContactRequestEnd()
}

/** Sends the owner [contactId] of the scanned contact [code] a first request of [identityId] through a key exchange. */
private suspend fun sendFromCode(
    wallet: ManagedPlatformWallet,
    manager: PlatformWalletManager,
    identityId: ByteArray,
    contactId: ByteArray,
    code: String,
): ContactRequestEnd = runThroughKeyExchange(wallet, manager, identityId, contactId) { called ->
    manager.sendKeyExchangeContactRequestFromCode(
        walletId = wallet.walletId,
        senderIdentityId = identityId,
        recipientIdentityId = contactId,
        code = code,
        onPaying = called,
    ).readThenClose { it.outcome.asEndFromCode(it.request::hasContactCodeProof) }
}

/**
 * Sends [contactId] the [request] the user agreed to pay for, from the contact code that was
 * scanned for it where there is one. A first one already sent is found and not paid for again.
 */
internal suspend fun sendThroughKeyExchange(
    wallet: ManagedPlatformWallet,
    manager: PlatformWalletManager,
    identityId: ByteArray,
    contactId: ByteArray,
    request: ContactRequestCoordinator.Request,
): ContactRequestEnd = when (request.kind) {
    Kind.REPLY -> replyToRequest(wallet, manager, identityId, contactId, CollisionAccept.ThroughKeyExchange)
    Kind.FIRST -> request.sendFirst(
        fromCode = { code -> sendFromCode(wallet, manager, identityId, contactId, code) },
        plain = { label ->
            sendThroughKeyExchange(wallet, manager, identityId, contactId, KeyExchangeRequestIntent.FIRST, label)
        },
    )
    Kind.ROTATION ->
        sendThroughKeyExchange(wallet, manager, identityId, contactId, KeyExchangeRequestIntent.ROTATION)
}

/** A scanned code is always sent from: the plain send carries no proof that the request came from it. */
internal suspend fun ContactRequestCoordinator.Request.sendFirst(
    fromCode: suspend (code: String) -> ContactRequestEnd,
    plain: suspend (accountLabel: String?) -> ContactRequestEnd,
): ContactRequestEnd = if (code != null) fromCode(code) else plain(accountLabel)

/** What the wallet's answer to a send means, a first request and a rotation alike. */
internal fun KeyExchangeRequestOutcome.asContactRequestEnd(): ContactRequestEnd = when (this) {
    KeyExchangeRequestOutcome.SENT -> ContactRequestEnd.Sent
    KeyExchangeRequestOutcome.ALREADY_SENT -> ContactRequestEnd.AlreadySent
}

/**
 * The same for a send from a scanned contact code. [hasProof] asks the wallet whether the
 * request carries the code's proof. One that cannot be asked changes nothing: it was sent.
 */
internal fun KeyExchangeRequestOutcome.asEndFromCode(hasProof: () -> Boolean): ContactRequestEnd {
    val end = asContactRequestEnd()
    if (end != ContactRequestEnd.Sent) return end
    return runCatching { ContactRequestEnd.SentFromCode(hasProof()) }.getOrDefault(end)
}

/**
 * Accepts the request [contactId] sent [identityId] the way [accept] says.
 * [shieldedAddress] is for a reply of one of the older types. [readRoute] as for [sendOlderRequest].
 */
internal suspend fun replyToRequest(
    wallet: ManagedPlatformWallet,
    manager: PlatformWalletManager,
    identityId: ByteArray,
    contactId: ByteArray,
    accept: CollisionAccept,
    shieldedAddress: ShieldedAddressChoice = ShieldedAddressChoice.GIVE,
    readRoute: suspend () -> ContactRequestRouteState.Read =
        { readContactRequestRoute(wallet, manager, identityId, contactId) },
): ContactRequestEnd = runContactRequest(
    agreedTo = accept.route,
    readRoute = readRoute,
    mayHaveGoneThrough = accept.way.mayHaveGoneThroughMessage,
) { called ->
    acceptOnRoute(
        route = ContactRequestRouteState.Loaded(accept.route),
        agreedTo = accept,
        find = { requestToAccept(wallet, identityId, contactId) },
        repliesPrivately = { walletRepliesPrivately(wallet, identityId, contactId) },
        accept = { request, agreed ->
            acceptContactRequest(wallet, manager, request, agreed, shieldedAddress, onCalling = called)
        },
    ).asContactRequestEnd()
}

/** What an accept that ran without an error means for the reply. */
internal fun AcceptResult.asContactRequestEnd(): ContactRequestEnd = when (this) {
    is AcceptResult.Accepted -> missingShieldedAddress.asSentEnd()
    AcceptResult.AlreadyAnswered -> ContactRequestEnd.AlreadySent
    AcceptResult.Missing -> ContactRequestEnd.NotSent(REQUEST_MISSING_MESSAGE)
    is AcceptResult.Stopped -> ContactRequestEnd.NotSent(message)
    // The user agreed to it before this ran.
    is AcceptResult.AskFirst -> ContactRequestEnd.NotSent(ROUTE_CHANGED_MESSAGE)
}

/** For a send or an accept that ended with its screen while it was only being found out how the contact is reached. */
internal const val STOPPED_WITH_SCREEN_MESSAGE =
    "The screen was closed before the request was built, so nothing was sent. Try again."

internal const val REQUEST_MISSING_MESSAGE =
    "Their request is not in local state. Pull to refresh on Requests, then accept it there."

/**
 * What is left of how this request ended once the wallet answered [latest], asked since:
 * itself where nothing of it changes, null for nothing. Where the text said that a request may
 * be on its way and the wallet says that none is, it is what became of this one. [latest] is null
 * where all the wallet said is that none is, so not whether this one arrived.
 * ← Swift `UnsettledAttempt.ending(by:)`.
 */
internal fun ContactRequestCoordinator.Ended.settledBy(latest: LatestContactRequests?): ContactRequestCoordinator.Ended? {
    if (end == ContactRequestEnd.Interrupted) {
        // The wallet keeps no such request over a restart, so that nothing is unsettled says
        // nothing of it. Once the wallet has a request to the contact, that is said instead.
        val isKnown = latest != null && !request.isAnother && latest.sent != LatestContactRequest.NONE
        return takeUnless { isKnown }
    }
    if (!isUnsettled || latest?.isSettled == false) return this
    // An older request from before says nothing of one through a key exchange.
    val hasArrived = latest != null && !request.isAnother && if (request.way == Way.KEY_EXCHANGE) {
        latest.isSentThroughKeyExchange
    } else {
        latest.sent != LatestContactRequest.NONE
    }
    val mayHaveBeenSent = (end as? ContactRequestEnd.Failed)?.mayHaveBeenSent == true
    return copy(
        end = when {
            mayHaveBeenSent && hasArrived -> ContactRequestEnd.Settled("${request.subject} was sent.", isSent = true)
            mayHaveBeenSent && request.kind == Kind.ROTATION -> ContactRequestEnd.Settled(ROTATION_SETTLED_MESSAGE)
            mayHaveBeenSent && (request.isAnother || latest == null) -> ContactRequestEnd.Settled(NOTHING_ON_ITS_WAY_MESSAGE)
            mayHaveBeenSent -> ContactRequestEnd.Settled(
                "${request.subject} did not arrive, and nothing is on its way any more. You can send it again.",
            )
            hasArrived -> ContactRequestEnd.Settled(ContactRequestSubmissionOutcome.ALREADY_SENT_MESSAGE)
            else -> ContactRequestEnd.Settled(EARLIER_SETTLED_MESSAGE)
        },
        // The user was told that it may have been sent, and is told what became of it.
        isTold = isTold && !mayHaveBeenSent,
    )
}

internal const val NOTHING_ON_ITS_WAY_MESSAGE = "Nothing is on its way to this contact any more."

/** Of a rotation. The page says above it when the last one was sent. */
internal const val ROTATION_SETTLED_MESSAGE = "$NOTHING_ON_ITS_WAY_MESSAGE Check when the last private address was " +
    "sent before you send another: each one sent is paid for."

internal const val EARLIER_SETTLED_MESSAGE = "Nothing new was sent, because an earlier request to this contact was " +
    "not settled. It is now, so you can try again."

/** What is left to say of the last attempt for a contact, beside how its requests stand ([answer]). */
internal data class AttemptAnswer(
    val text: String,
    /** Where a request may be on its way, or nothing was sent or read. */
    val isError: Boolean,
    /** Whether the text asks for a sync, which is then offered beside it. */
    val offersSync: Boolean = false,
    /** Whether it says that a request, this one or an earlier one, may be on its way. */
    val isUnsettled: Boolean = false,
    val isSuccess: Boolean = false,
)

/**
 * What is left to say of [last], the last attempt for [key], and of the last sync that the
 * user asked for beside it at [place]. A text that a request may be on its way never stands beside a
 * wallet that knows better ([standing]): where the wallet tells of an earlier request itself,
 * only why the sync failed is left, and where it knows of none and has not read everything,
 * that is said. [text] of how it ended, null where another place says it.
 * ← Swift `ContactRequestActivity.Ending.shown(beside:)`.
 */
internal fun ContactRequestCoordinator.State.answer(
    key: Key,
    place: Place,
    standing: ContactStanding,
    last: ContactRequestCoordinator.Ended? = this.ended[key],
    text: (ContactRequestCoordinator.Ended) -> String? = { it.answerText },
): AttemptAnswer? {
    // A screen can have the wallet's answer a moment before the texts were settled by it.
    val ended = when (standing) {
        is ContactStanding.Settled -> last?.settledBy(standing.latest)
        ContactStanding.NothingPublicOnItsWay -> last?.settledBy(latest = null)
        else -> last
    }
    val failure = syncFailure(key, place)
    val alone = failure?.let { AttemptAnswer(it, isError = true, offersSync = true) }
    val said = ended?.let(text) ?: return alone
    fun withFailure(first: String) = listOfNotNull(first, failure).joinToString("\n")
    return when {
        ended.isUnsettled -> when (standing) {
            // The wallet settled it above where it could.
            ContactStanding.NotAsked, ContactStanding.Unknown, is ContactStanding.Settled,
            ContactStanding.NothingPublicOnItsWay,
            ->
                AttemptAnswer(withFailure(said), isError = true, offersSync = true, isUnsettled = true)
            is ContactStanding.Restoring, is ContactStanding.Unsettled -> alone
            ContactStanding.NotReadYet -> AttemptAnswer(
                withFailure(ContactStanding.NOT_READ_YET_MESSAGE),
                isError = failure != null,
                offersSync = true,
            )
        }
        // What became of it stays, with why a later sync failed below it.
        ended.end is ContactRequestEnd.Settled || ended.end.isDelivered || ended.end == ContactRequestEnd.Interrupted ->
            AttemptAnswer(
                withFailure(said),
                isError = failure != null || ended.end == ContactRequestEnd.Interrupted,
                offersSync = failure != null,
                isSuccess = ended.end.isDelivered,
            )
        else -> alone ?: AttemptAnswer(said, isError = true)
    }
}

/**
 * How a request ended, beside its contact. Null for one that went through, which a line or a
 * dialog tells, and while the wallet's private payments are not restored, as its answer says that.
 */
internal val ContactRequestCoordinator.Ended.answerText: String?
    get() = when (end) {
        ContactRequestEnd.Sent, is ContactRequestEnd.SentFromCode, is ContactRequestEnd.SentWithoutAddress,
        ContactRequestEnd.AlreadySent,
        -> null
        is ContactRequestEnd.Settled -> end.text
        ContactRequestEnd.Interrupted -> message
        is ContactRequestEnd.NotSent -> end.text
        is ContactRequestEnd.Failed -> when {
            end.outcome == ContactRequestSubmissionOutcome.PrivatePaymentsNotRestored -> null
            end.outcome is ContactRequestSubmissionOutcome.Failed && request.kind == Kind.REPLY ->
                "Accept failed: ${end.text}"
            else -> end.text
        }
    }

/**
 * What an incoming row of Requests shows and offers, from what runs or ended for its contact
 * and how the wallet says that its requests stand. ← Swift `IncomingRequestState`.
 */
internal data class IncomingRequestState(
    /** **Accept** and **Ignore** stand on the row. */
    val offersAnswer: Boolean,
    /** A spinner stands in their place. */
    val isBusy: Boolean,
    /** That a request to the contact runs, null when none does. */
    val running: String?,
    val message: String?,
    val isError: Boolean,
    /** The sync that [message] asks for. */
    val sync: ContactRequestSync?,
) {
    companion object {
        /**
         * [isWorking]: an ignore runs, or it is found out how the contact is reached.
         * [rowError]: why one of the two, on this screen, sent or did nothing.
         */
        fun of(
            key: Key,
            requests: ContactRequestCoordinator.State,
            standing: ContactStanding,
            isWorking: Boolean = false,
            rowError: String? = null,
        ): IncomingRequestState {
            val running = requests.running[key]
            if (running != null) {
                return IncomingRequestState(
                    offersAnswer = false,
                    isBusy = true,
                    running = running.runningMessage,
                    message = null,
                    isError = false,
                    sync = null,
                )
            }
            val wait = standing.wait
            val ended = requests.answer(key, Place.REQUESTS, standing)
            val offersAnswer = !isWorking && standing.offersSubmission
            val sync = (wait?.control ?: ContactRequestSync.SYNC_PRIVATE.takeIf { ended?.offersSync == true })
                ?.takeUnless { isWorking }
            // What may be paid for comes first, with why the last sync failed below it. Beside
            // anything else the last tap is answered first.
            val isHeld = standing.speaksForEarlierRequest
            val answer = if (isHeld) ended?.text else rowError ?: ended?.text
            val lines = if (isHeld) listOfNotNull(wait?.text, answer) else listOfNotNull(answer, wait?.text)
            return IncomingRequestState(
                offersAnswer = offersAnswer,
                isBusy = !offersAnswer && sync == null,
                running = null,
                message = lines.joinToString("\n").ifEmpty { null },
                isError = wait != null || rowError != null || ended?.isError == true,
                sync = sync,
            )
        }
    }
}

/**
 * What Add Contact says above its button of a contact, the one on the form or the owner of a
 * scanned code. A request that may be paid for comes first: under a text about a failed read,
 * it was taken for the one that text is about. ← Swift `AddContactNotes`.
 */
internal data class AddContactNotes(
    /** What the contact waits for, with the sync that settles it. */
    val wait: ContactRequestWait? = null,
    /** How the last attempt for the contact ended. */
    val answer: AttemptAnswer? = null,
    /** Why anything else was not done. */
    val error: String? = null,
) {
    /** The sync that stands below the [answer]: not where the [wait] has it already. */
    val syncOfAnswer: ContactRequestSync?
        get() = ContactRequestSync.SYNC_PRIVATE.takeIf { answer?.offersSync == true && wait?.control == null }

    companion object {
        fun of(
            standing: ContactStanding,
            isRunning: Boolean,
            answer: AttemptAnswer?,
            error: String?,
        ): AddContactNotes = AddContactNotes(
            wait = standing.wait.takeUnless { isRunning },
            answer = answer.takeUnless { isRunning },
            error = if (standing is ContactStanding.Unsettled) {
                error?.let(ContactRequestSubmissionOutcome::nothingNewSent)
            } else {
                error
            },
        )

        /** Said where the last attempt left nothing to say. */
        val hasOurRequest = AttemptAnswer(ContactStanding.HAS_OUR_REQUEST_MESSAGE, isError = false)
    }
}

/**
 * Why a scan of the code of [key] sends nothing while a request to them runs. [stopped] is
 * what the route said, null where it offers a request. That one runs is left to the line that
 * goes with it, as this stays until the next scan. A rotation has none there ([notices]), so it
 * is said, as what was found then.
 */
internal fun ContactRequestCoordinator.State.scanAnswerWhileOneRuns(key: Key, stopped: String?): String? =
    stopped?.let(ContactRequestSubmissionOutcome::nothingNewSent)
        ?: running[key]?.takeIf { it.kind == Kind.ROTATION }?.let { rotationRunsMessage(it.contactName) }

internal fun rotationRunsMessage(contactName: String): String =
    "A new private address was being sent to $contactName, so nothing new was sent. Scan the code again once " +
        "that is done."

/** The route that stopped it, as a form shows it in answer to that tap. Null when it was not the route. */
internal val ContactRequestCoordinator.Ended.routeAfterTap: ContactRequestRouteState.Read?
    get() = (end as? ContactRequestEnd.NotSent)?.route?.afterTap()

/**
 * [ContactRequestCoordinator.start], followed by a DashPay sync unless
 * nothing was sent. [onSent] runs once the contact has the request, or may have
 * it. Both run on the application scope, whatever became of the screen.
 */
internal fun ContactRequestCoordinator.startThenSync(
    key: Key,
    request: ContactRequestCoordinator.Request,
    scope: CoroutineScope,
    manager: PlatformWalletManager,
    onSent: () -> Unit = {},
    run: suspend () -> ContactRequestEnd,
): Boolean = start(key, request) {
    run().also { end ->
        if (end !is ContactRequestEnd.NotSent) kickDashPaySync(scope, manager)
        if (end.isWithContact) onSent()
    }
}

/**
 * The request that the screen which sent this one offers to send again, null for none: one of the
 * older types that the contact had before. Another one through a key exchange is sent from the
 * contact's page. Once a request came or went privately ([isPrivatePair], where the wallet has a
 * `privateContact`) the next one goes so too: the wallet refuses a public one, which would show that
 * the two are connected.
 */
internal fun ContactRequestCoordinator.Ended.toSendAgain(isPrivatePair: Boolean): ContactRequestCoordinator.Request? =
    request.takeIf {
        end == ContactRequestEnd.AlreadySent && it.kind == Kind.FIRST && it.way != Way.KEY_EXCHANGE
    }?.let { if (isPrivatePair) it.copy(way = Way.PRIVATE) else it }

/** What a request that runs says. */
internal val ContactRequestCoordinator.Request.runningMessage: String
    get() {
        val time = if (way == Way.PUBLIC) "can take a minute" else "takes a minute or two"
        return "Sending your $noun to $contactName. This $time, and goes on if you leave this page."
    }

/** The whole of how a request ended, for a place that shows nothing else about the contact. */
internal val ContactRequestCoordinator.Ended.message: String
    get() {
        val subject = request.subject
        return when (end) {
            ContactRequestEnd.Sent -> "$subject was sent."
            is ContactRequestEnd.SentFromCode -> "$subject was ${end.text.replaceFirstChar(Char::lowercase)}"
            is ContactRequestEnd.SentWithoutAddress -> "$subject was sent. ${end.why}"
            is ContactRequestEnd.Settled -> if (end.text.startsWith(subject)) end.text else "$subject: ${end.text}"
            ContactRequestEnd.Interrupted -> request.interruptedMessage
            ContactRequestEnd.AlreadySent -> "$subject had arrived before. Nothing new was sent, and nothing was paid."
            is ContactRequestEnd.NotSent -> "$subject was not sent. ${end.reason}"
            is ContactRequestEnd.Failed -> when {
                end.mayHaveBeenSent -> "$subject: ${end.text}"
                // Its text is about the earlier request, not this one.
                end.outcome == ContactRequestSubmissionOutcome.PublicRequestUnconfirmed ->
                    "$subject was not sent, because an earlier one may have gone through and is being " +
                        "checked. The next sync settles it."
                end.outcome is ContactRequestSubmissionOutcome.Failed ->
                    "$subject ${if (end.outcome.sentNothing) "was not sent" else "failed"}. ${end.outcome.message}"
                else -> "$subject was not sent. ${end.text}"
            }
        }
    }

/** Of a public request that this app cannot say any more how it ended ([ContactRequestEnd.Interrupted]). */
private val ContactRequestCoordinator.Request.interruptedMessage: String
    get() = "It is not known whether your $noun to $contactName was sent." +
        // The contact had one before another one, so the lists do not tell.
        if (isAnother) "" else " If it was, it shows once requests are synced. Check that before you try again."

private val ContactRequestCoordinator.Request.subject: String get() = "Your $noun to $contactName"

private val ContactRequestCoordinator.Request.noun: String
    get() {
        val what = if (kind == Kind.REPLY) "reply" else "request"
        return if (way == Way.KEY_EXCHANGE || way == Way.PRIVATE) "private $what" else what
    }

/**
 * A request that runs, or ended while its screen was not there to say so.
 * [isDelivered] as in [ContactRequestEnd]. Such a one goes by itself.
 */
internal data class ContactRequestNotice(
    val key: Key,
    val text: String,
    val isRunning: Boolean,
    val isDelivered: Boolean = false,
    /** Where nothing was sent, or that is not known. */
    val isError: Boolean = !isRunning && !isDelivered,
)

/** How long a line says that a request was sent. */
private const val DELIVERED_NOTICE_MILLIS = 60_000L

/**
 * What to tell of the requests of [identityIds], but for the contacts in
 * [except], which the screen shows itself. A rotation is told on the contact's
 * page.
 */
internal fun ContactRequestCoordinator.State.notices(
    identityIds: Set<String>,
    except: Set<String> = emptySet(),
): List<ContactRequestNotice> {
    fun shows(key: Key, kind: Kind) =
        kind != Kind.ROTATION && key.identityIdHex in identityIds && key.contactIdHex !in except
    return running.filter { (key, request) -> shows(key, request.kind) }
        .map { (key, request) -> ContactRequestNotice(key, request.runningMessage, isRunning = true) } +
        ended.filter { (key, ended) -> !ended.isTold && shows(key, ended.request.kind) }
            .map { (key, ended) ->
                ContactRequestNotice(
                    key,
                    ended.message,
                    isRunning = false,
                    isDelivered = ended.end.isDelivered,
                    isError = !ended.end.isDelivered && ended.end !is ContactRequestEnd.Settled,
                )
            }
}

/**
 * Shows [notices] on the screens a user comes back to after leaving a send or
 * an accept: that it still runs, then how it ended, until they dismiss it. That
 * one was sent goes by itself after a minute.
 */
@Composable
internal fun ContactRequestNotices(notices: List<ContactRequestNotice>, onDismiss: (Key) -> Unit) {
    // Only while the user can see it: a request can end in the background.
    val lifecycleState by LocalLifecycleOwner.current.lifecycle.currentStateAsState()
    if (lifecycleState.isAtLeast(Lifecycle.State.RESUMED)) {
        notices.filter { it.isDelivered }.forEach { notice ->
            key(notice.key) {
                LaunchedEffect(Unit) {
                    delay(DELIVERED_NOTICE_MILLIS)
                    onDismiss(notice.key)
                }
            }
        }
    }
    notices.forEach { notice ->
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (notice.isRunning) {
                CircularProgressIndicator(
                    modifier = Modifier.size(20.dp).testTag("dashpay.privateRequest.busy"),
                    strokeWidth = 2.dp,
                )
            }
            Text(
                notice.text,
                style = MaterialTheme.typography.bodySmall,
                color = if (notice.isError) MaterialTheme.colorScheme.error else Color.Unspecified,
                modifier = Modifier.weight(1f).testTag("dashpay.privateRequest.notice"),
            )
            if (!notice.isRunning) {
                TextButton(
                    onClick = { onDismiss(notice.key) },
                    modifier = Modifier.testTag("dashpay.privateRequest.dismiss"),
                ) { Text("Dismiss") }
            }
        }
    }
}
