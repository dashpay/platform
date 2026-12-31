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
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import org.dashfoundation.dashsdk.tokens.ContactRequestIntent
import org.dashfoundation.dashsdk.tokens.ContactRequestOutcome
import org.dashfoundation.dashsdk.tokens.ContactRequestResult
import org.dashfoundation.dashsdk.tokens.MissingShieldedAddress
import org.dashfoundation.dashsdk.tokens.Dashpay
import org.dashfoundation.dashsdk.tokens.ShieldedAddressChoice
import org.dashfoundation.dashsdk.wallet.KeyExchangeRequestIntent
import org.dashfoundation.dashsdk.wallet.KeyExchangeRequestOutcome
import org.dashfoundation.dashsdk.wallet.KeyExchangeRotation
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager
import org.dashfoundation.dashsdk.wallet.sendKeyExchangeContactRequest
import org.dashfoundation.dashsdk.wallet.sendKeyExchangeContactRequestFromCode
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Key
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Kind
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Way
import org.dashfoundation.example.util.hexToBytes
import org.dashfoundation.example.util.toHex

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

    /** It may have been sent, or an earlier one may have, and since then the wallet read that the contact has it. */
    data object Landed : ContactRequestEnd

    /**
     * It stopped before anything was sent; [reason] says why. [route] is what
     * the read before the send gave, when that is what stopped it.
     */
    data class NotSent(val reason: String, val route: ContactRequestRouteState.Read? = null) : ContactRequestEnd {
        val text: String get() = ContactRequestSubmissionOutcome.nothingSent(reason)
    }

    /**
     * The send or the accept was called and threw. [text] is the whole text of
     * it. [isHeld]: the wallet's read made since holds the contact, so that hold
     * says how the request stands, and ends with it.
     */
    data class Failed(
        val outcome: ContactRequestSubmissionOutcome,
        val text: String,
        val isHeld: Boolean,
    ) : ContactRequestEnd {
        val mayHaveBeenSent: Boolean
            get() = outcome == ContactRequestSubmissionOutcome.MayHaveGoneThrough ||
                outcome == ContactRequestSubmissionOutcome.PaidNotReadBack
    }

    /** Whether it is neither known that the contact has it nor that nothing was sent. */
    val isUnconfirmed: Boolean
        get() = this is Failed &&
            (mayHaveBeenSent || (outcome as? ContactRequestSubmissionOutcome.Failed)?.sentNothing == false)

    /** Whether the contact has the request for certain. */
    val isDelivered: Boolean
        get() = when (this) {
            Sent, is SentFromCode, is SentWithoutAddress, AlreadySent, Landed -> true
            is NotSent, is Failed -> false
        }

    /** Whether the contact has the request, or may have it. */
    val isWithContact: Boolean
        get() = when (this) {
            Sent, is SentFromCode, is SentWithoutAddress, AlreadySent, Landed -> true
            is NotSent -> false
            is Failed -> mayHaveBeenSent
        }

    /** Why nothing, or nothing for certain, reached the contact; null when it has the request. */
    val failure: String?
        get() = when (this) {
            Sent, is SentFromCode, is SentWithoutAddress, AlreadySent, Landed -> null
            is NotSent -> text
            is Failed -> text
        }

    /** What a screen that sends says before it closes, null when it stays open. */
    val closingNotice: ContactRequestClosingNotice?
        get() = when (this) {
            is SentFromCode -> ContactRequestClosingNotice("Request sent", text)
            is SentWithoutAddress -> ContactRequestClosingNotice("Request sent", text)
            AlreadySent -> ContactRequestClosingNotice.ALREADY_SENT
            is Failed -> if (mayHaveBeenSent) ContactRequestClosingNotice("Submitted", text) else null
            Sent, Landed, is NotSent -> null
        }
}

/**
 * Runs one contact request the user agreed to send on the route [agreedTo]:
 * [readRoute] once more, then [send]. [send] calls its argument right before the
 * call that can send. Only from then on may a failure mean that something was
 * sent, and for one that is paid for through a key exchange only the wallet can
 * say then that nothing was. Before it, whatever stopped this sent nothing, a
 * cancellation included.
 * [isHeld] reads whether the wallet holds the contact. [mayHaveGoneThrough] as in
 * [ContactRequestSubmissionOutcome.text].
 */
internal suspend fun runContactRequest(
    agreedTo: Dashpay.ContactRequestRoute,
    readRoute: suspend () -> ContactRequestRouteState.Read,
    isHeld: suspend () -> Boolean,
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
            sentOn != null -> ContactRequestEnd.Failed(
                outcome = outcome,
                text = outcome.text(e, mayHaveGoneThrough),
                isHeld = withContext(NonCancellable) { isHeld() },
            )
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
    isHeld = { holdsContact(wallet, identityId, contactId) },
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
    isHeld = { holdsContact(wallet, identityId, contactId) },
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
    isHeld = { holdsContact(wallet, identityId, contactId) },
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

/** Whether the wallet holds the pair now. */
private suspend fun holdsContact(wallet: ManagedPlatformWallet, identityId: ByteArray, contactId: ByteArray): Boolean =
    contactRequestHolds(wallet, identityId, listOf(contactId)).isKnownToHold(contactId.toHex())

/**
 * Whether this read says that the wallet holds [contactId]. One that failed
 * (null) does not: a payment that may have gone out then counts as held by
 * nobody, and the app holds the contact itself ([ContactRequestCoordinator.Ended.isUnsettled]).
 */
internal fun ContactRequestHolds?.isKnownToHold(contactId: String): Boolean =
    this != null && (contactId in privatelyHeld || contactId in publicUnconfirmed)

/** What a screen may offer for a contact ([offers]). */
internal data class ContactRequestOffers(
    /** A send or an accept. */
    val submit: Boolean,
    /** [HeldRequestRetryButton]. */
    val retry: Boolean,
)

/**
 * What to offer for the contact of [key], by the wallet's [holds] and this
 * app's own requests: nothing while one runs, and after one that may have been
 * paid for only the retry, until the wallet has the request. That the wallet
 * holds nothing is not enough: it drops its hold for a later attempt too, and
 * that one may have sent nothing. The same after one that the wallet refused for
 * an earlier request, until the sync that its text asks for ([stillToSay]). Neither
 * is offered while one may have gone out unseen
 * ([ContactRequestCoordinator.State.unseen]). Once
 * the wallet has the request ([settleLanded]) the user is told so first.
 * [sentThroughKeyExchange]: whether the wallet has a request of ours to them
 * that went this way, null when that is not known. What is held is a rotation
 * then, which is never tried again. Nor is an older request.
 */
internal fun ContactRequestCoordinator.State.offers(
    key: Key,
    holds: PrivateRepliesPendingSnapshot,
    sentThroughKeyExchange: Boolean?,
): ContactRequestOffers {
    val contact = key.contactIdHex
    val isFree = key !in running && holds.allowsSubmission(contact)
    val waits = key in unsettled || waitsForSync(key)
    val isUnseen = unseenFor(key) != null
    return ContactRequestOffers(
        submit = isFree && !waits && !isUnseen && ended[key]?.saysLanded != true,
        retry = key !in running && !isUnseen && sentThroughKeyExchange == false && retryOf(key) != null &&
            (holds.offersKeyExchangeRetry(contact, isRotation = false) || (waits && isFree)),
    )
}

/**
 * [text] of the last request of [key], for a place that offers a send or an
 * accept too. A text that a request may be on its way never stands beside such a
 * control: once one is offered ([offers]), that request is settled, and nothing
 * is left to say of it.
 */
internal fun ContactRequestCoordinator.State.stillToSay(
    key: Key,
    holds: PrivateRepliesPendingSnapshot,
    sentThroughKeyExchange: Boolean?,
    text: (ContactRequestCoordinator.Ended) -> String?,
): String? = ended[key]
    ?.takeIf {
        !it.saysAnEarlierOneMayBeSent ||
            (sentThroughKeyExchange != true && !offers(key, holds, sentThroughKeyExchange).submit)
    }
    ?.let(text)

/**
 * Asks the wallet ([isSent], for a contact's id) whether the requests of
 * [identityIdHex] that may have been sent are with their contacts
 * ([ContactRequestCoordinator.landed]). To call after each read of the
 * wallet's holds, and after a sync before what it settled is forgotten.
 */
internal suspend fun ContactRequestCoordinator.settleLanded(
    identityIdHex: String,
    isSent: suspend (ByteArray) -> Boolean?,
) = landed(
    state.value.waitsToLand.filter {
        it.identityIdHex == identityIdHex && isSent(it.contactIdHex.hexToBytes()) == true
    },
)

/**
 * After a sync of [identityIdHex]'s requests: [settleLanded], then what a
 * refusal said of an earlier request to one of [contactIds] is over. Only where
 * the sync read them all ([hasReadAll]): one that left some says nothing of it.
 */
internal suspend fun ContactRequestCoordinator.settleAfterSync(
    identityIdHex: String,
    contactIds: Collection<String>,
    hasReadAll: Boolean,
    isSent: suspend (ByteArray) -> Boolean?,
) {
    settleLanded(identityIdHex, isSent)
    if (hasReadAll) forget(contactIds.map { Key(identityIdHex, it) })
}

/**
 * Before a scanned code offers a request to [key], whom the form shows no control
 * for: [settleLanded], and the sync of all requests ([syncAll], whether it read
 * them all) where a refusal for an earlier request asks for it.
 */
internal suspend fun ContactRequestCoordinator.settleBeforeScan(
    key: Key,
    syncAll: suspend () -> Boolean,
    isSent: suspend (ByteArray) -> Boolean?,
) {
    if (state.value.waitsForSync(key)) {
        settleAfterSync(key.identityIdHex, listOf(key.contactIdHex), hasReadAll = syncAll(), isSent)
    } else {
        settleLanded(key.identityIdHex, isSent)
    }
}

/**
 * Why a scan of the code of [key] sends nothing now. [stopped] is what the route
 * said, null where it offers a request and the wallet's [holds] or this app's own
 * requests do not. An earlier request that is not settled comes first, and nothing
 * new was sent then. That one runs is left to the line that goes with it, as this
 * stays until the next scan. A rotation has none here ([notices]), so it is said, as
 * what was found then. That one may have gone out unseen is left to the note above
 * the form, whose sync tells. [sentThroughKeyExchange] as for [offers].
 */
internal fun ContactRequestCoordinator.State.scanAnswer(
    key: Key,
    holds: PrivateRepliesPendingSnapshot,
    sentThroughKeyExchange: Boolean?,
    stopped: String?,
): String? {
    running[key]?.let { request ->
        return stopped?.let(ContactRequestSubmissionOutcome::nothingNewSent)
            ?: request.takeIf { it.kind == Kind.ROTATION }?.let { rotationRunsMessage(it.contactName) }
    }
    if (unseenFor(key) != null) return stopped?.let(ContactRequestSubmissionOutcome::nothingNewSent)
    val hold = RecipientHold.of(
        contactId = key.contactIdHex,
        holds = holds,
        shieldedStoreFailure = null,
        leftToSay = unsettledMessage(key, holds, sentThroughKeyExchange),
    )
    if (stopped == null) return hold?.text ?: ended[key]?.messageBesideHolds(key.contactIdHex, holds)
    val earlier = hold?.takeIf { it.isForARequest }?.text ?: return stopped
    return "$earlier\n${ContactRequestSubmissionOutcome.nothingNewSent(stopped)}"
}

internal fun rotationRunsMessage(contactName: String): String =
    "A new private address was being sent to $contactName, so nothing new was sent. Scan the code again once " +
        "that is done."

/**
 * How the request that a form sent for a scanned code ([key]) ended, null where a
 * dialog or a line says it. The form's notes are about its [recipient] alone, so of
 * anybody else this says all.
 */
internal fun ContactRequestCoordinator.State.scannedEndMessage(
    key: Key,
    recipient: Key?,
    holds: PrivateRepliesPendingSnapshot,
    sentThroughKeyExchange: Boolean?,
): String? {
    val end = ended[key]?.takeIf { it.end.closingNotice == null && !it.end.isDelivered } ?: return null
    if (key != recipient) return end.message
    return stillToSay(key, holds, sentThroughKeyExchange) { it.messageBesideHolds(key.contactIdHex, holds) }
}

/**
 * That the request of [key] landed, for a form that shows its own recipient's
 * lines itself. It stands until the user dismisses it, which turns the send on.
 */
internal fun ContactRequestCoordinator.State.landedNotice(key: Key): ContactRequestNotice? =
    ended[key]?.takeIf { it.saysLanded }?.let {
        ContactRequestNotice(key, it.message, isRunning = false, isDelivered = true, staysUntilDismissed = true)
    }

/**
 * What to say of a first request or a reply that may have been paid for where
 * the wallet's [holds] say nothing of it, null where there is none. It stands
 * until the wallet has the request, also after a retry that sent nothing, whose
 * own answer is told beside it. The same of one that was refused for an earlier
 * request, until requests are synced, and of one that may have gone out unseen.
 * [sentThroughKeyExchange] as for [offers].
 */
internal fun ContactRequestCoordinator.State.unsettledMessage(
    key: Key,
    holds: PrivateRepliesPendingSnapshot,
    sentThroughKeyExchange: Boolean?,
): String? = when {
    key !in running && holds.allowsSubmission(key.contactIdHex) && unseenFor(key) != null ->
        unseenFor(key)?.mayHaveBeenSentMessage
    key in running || sentThroughKeyExchange == true || !holds.allowsSubmission(key.contactIdHex) -> null
    key !in unsettled ->
        ContactRequestSubmissionOutcome.EARLIER_REQUEST_SETTLING_MESSAGE.takeIf { waitsForSync(key) }
    else -> (ended[key]?.end as? ContactRequestEnd.Failed)?.takeIf { it.mayHaveBeenSent }?.text
        ?: ContactRequestSubmissionOutcome.PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE
}

/**
 * Whether a rotation may be offered for [key]: where the wallet says that one can
 * follow ([rotation], null when that is not known now) and no request of the pair
 * runs. The wallet allows none while an earlier payment may still land, and answers
 * the next one with an earlier one that did, so the app holds nothing back itself.
 */
internal fun ContactRequestCoordinator.State.offersRotation(key: Key, rotation: KeyExchangeRotation?): Boolean =
    rotation == KeyExchangeRotation.POSSIBLE && key !in running

/**
 * The wallet's answer [read] whether a rotation can follow for [key], as long as it
 * holds: null while a request of the pair runs, and where any ended since it was asked
 * ([readAfter], the [ContactRequestCoordinator.State.ends] then). How one of the
 * pair ended can be forgotten by now, so the count decides.
 */
internal fun ContactRequestCoordinator.State.currentRotation(
    key: Key,
    read: KeyExchangeRotation?,
    readAfter: Int,
): KeyExchangeRotation? = read.takeIf { key !in running && ends == readAfter }

/**
 * Why the wallet offers no rotation, null where it does or where there is nothing
 * one could follow. Said with no tap before it, so not that nothing was sent.
 */
private val KeyExchangeRotation.reason: String?
    get() = when (this) {
        KeyExchangeRotation.POSSIBLE, KeyExchangeRotation.NOTHING_TO_FOLLOW -> null
        KeyExchangeRotation.EARLIER_UNSETTLED -> ROTATION_WAITS_MESSAGE
        KeyExchangeRotation.REFERENCES_USED_UP -> ContactRequestSubmissionOutcome.REQUESTS_USED_UP_MESSAGE
        KeyExchangeRotation.NOT_READ_YET -> ROTATION_NOT_READ_MESSAGE
    }

/** The answer to a rotation that the wallet refused for an earlier request, once it allows another one. */
internal const val ROTATION_FREE_AGAIN_MESSAGE = "Nothing new was sent. You can try again now."

/**
 * The answer to a rotation whose end could not be read, once the wallet allows another one:
 * it is on its way no more, and may have been paid for.
 */
internal const val ROTATION_END_NOT_READ_MESSAGE =
    "It could not be read how sending the new private address ended. The wallet has settled it since. " +
        "Check when the last one was sent before you send another: each one sent is paid for."

internal const val ROTATION_WAITS_MESSAGE =
    "An earlier request to this contact is not settled yet. Sync private requests to check."

internal const val ROTATION_NOT_READ_MESSAGE =
    "The wallet has not read all requests to this contact yet. Sync private requests first."

/** What a contact's page says beside the rotation, and whether it offers the sync that the text asks for. */
internal data class RotationNotice(val text: String?, val offersSync: Boolean)

/**
 * The [RotationNotice] of [key]: the wallet's hold when there is one, else what
 * the last sync ([syncNotice]) or the last rotation left to say, and why the wallet
 * offers none ([rotation], as for [offersRotation]). Nothing while one runs. One that
 * was already sent has its own text ([ROTATION_ALREADY_SENT_MESSAGE]), which stands
 * before a hold: that would only say that the earlier one is settling. Where the
 * wallet says that another one can follow, nothing is said of an earlier one that may
 * be on its way, nor of a hold: it keeps one for a payment that never lands. A rotation
 * whose end could not be read is still answered then ([ROTATION_END_NOT_READ_MESSAGE]).
 */
internal fun ContactRequestCoordinator.State.rotationNotice(
    key: Key,
    holds: PrivateRepliesPendingSnapshot,
    rotation: KeyExchangeRotation?,
    syncNotice: String?,
): RotationNotice {
    val contact = key.contactIdHex
    val last = ended[key]?.takeIf { it.request.kind == Kind.ROTATION }
    if (last?.end == ContactRequestEnd.AlreadySent && syncNotice == null) {
        return RotationNotice(null, offersSync = true)
    }
    val isPossible = rotation == KeyExchangeRotation.POSSIBLE
    val left = when (val end = last?.end) {
        is ContactRequestEnd.NotSent -> end.text
        // While the wallet held it, that hold said how it stood.
        is ContactRequestEnd.Failed -> when {
            end.isHeld -> null
            isPossible && last.isUnsettled -> ROTATION_END_NOT_READ_MESSAGE
            isPossible && last.wasRefusedForAnEarlierOne -> ROTATION_FREE_AGAIN_MESSAGE
            else -> end.text
        }
        else -> null
    }
    val waits = !isPossible && last != null && (last.isUnsettled || last.unheldNotice(contact, holds) != null)
    val isPending = holds.isPending(contact) && !isPossible
    val reason = rotation?.reason?.takeIf {
        val isSaid = waits && rotation == KeyExchangeRotation.EARLIER_UNSETTLED
        key !in running && !isSaid && left?.contains(it) != true
    }
    val asksForSync = syncNotice != null || waits || rotation == KeyExchangeRotation.EARLIER_UNSETTLED ||
        rotation == KeyExchangeRotation.NOT_READ_YET
    return RotationNotice(
        text = ContactRequestSubmissionOutcome.rowMessage(
            pending = isPending,
            awaitingOutcome = holds.isAwaitingOutcome(contact) && !isPossible,
            restoring = holds.isRestoringPrivatePayments,
            restoreFailure = holds.restoreFailure,
            unavailable = holds.isUnavailable(contact),
            keyExchangePending = isPending && holds.isKeyExchangePending(contact),
            // One that may be paid for comes before a sync that failed.
            error = listOfNotNull(
                left.takeIf { syncNotice == null || waits || it == ROTATION_END_NOT_READ_MESSAGE },
                syncNotice,
                reason,
            ).joinToString("\n").ifEmpty { null },
        ).takeIf { running[key]?.kind != Kind.ROTATION },
        offersSync = key !in running && (isPending || holds.isUnavailable(contact) || asksForSync),
    )
}

/**
 * [holds] with what the requests of [identityIdHex] that ended since they were
 * read ([readAfter], as for [ContactRequestCoordinator.State.busyContacts]) say
 * of them ([PrivateRepliesPendingSnapshot.withOutcome]). To apply before the next
 * read is recorded: that one decides, unless it fails.
 */
internal fun ContactRequestCoordinator.State.markOutcomes(
    holds: PrivateRepliesPendingSnapshot,
    identityIdHex: String,
    readAfter: Int,
): PrivateRepliesPendingSnapshot = ended
    .filter { (key, ended) -> key.identityIdHex == identityIdHex && ended.number > readAfter }
    .entries.fold(holds) { marked, (key, ended) ->
        when (val end = ended.end) {
            is ContactRequestEnd.Failed -> marked.withOutcome(end.outcome, key.contactIdHex)
            else -> marked
        }
    }

/**
 * [PrivateRepliesPendingSnapshot.unheldNotice] of a request that ended, for a
 * place that offers the sync it asks for. Null for a retry, which says its own
 * answer ([messageBesideHolds]), and for one the wallet held: it ends with that
 * hold.
 */
internal fun ContactRequestCoordinator.Ended.unheldNotice(
    contactId: String,
    holds: PrivateRepliesPendingSnapshot,
): String? = (end as? ContactRequestEnd.Failed)
    ?.takeIf { !request.isRetry && !it.isHeld }
    ?.let { holds.unheldNotice(it.outcome, contactId) }

/**
 * What is left to say of a request that ended, beside a contact whose holds are
 * shown there too ([ContactRequestSubmissionOutcome.rowMessage]): null where
 * those say it. A retry always says what the wallet answered, as the hold
 * alone would not show that it was asked ([besideAnEarlierOne]).
 */
internal fun ContactRequestCoordinator.Ended.messageBesideHolds(
    contactId: String,
    holds: PrivateRepliesPendingSnapshot,
): String? = when (end) {
    ContactRequestEnd.Sent, is ContactRequestEnd.SentFromCode, is ContactRequestEnd.SentWithoutAddress,
    ContactRequestEnd.AlreadySent, ContactRequestEnd.Landed,
    -> null
    is ContactRequestEnd.NotSent -> end.text
    is ContactRequestEnd.Failed -> when {
        request.isRetry || isUnsettled -> end.text
        // Held when it ended: that hold said how it stood, until it was over.
        end.mayHaveBeenSent -> null
        end.outcome == ContactRequestSubmissionOutcome.PublicRequestUnconfirmed -> null
        end.outcome == ContactRequestSubmissionOutcome.PrivatePaymentsNotRestored &&
            holds.readiness?.privatePaymentsRestored == true -> null
        holds.isPending(contactId) || holds.isAwaitingOutcome(contactId) || holds.isRestoringPrivatePayments -> null
        end.outcome is ContactRequestSubmissionOutcome.Failed && request.kind == Kind.REPLY ->
            "Accept failed: ${end.text}"
        else -> end.text
    }
}?.let(::besideAnEarlierOne)

/** [text] of how it ended. The user asks the wallet again only about a request that may have been sent. */
private fun ContactRequestCoordinator.Ended.besideAnEarlierOne(text: String): String =
    if (request.isRetry) ContactRequestSubmissionOutcome.nothingNewSent(text) else text

/** The route that stopped it, as a form shows it in answer to that tap. Null when it was not the route. */
internal val ContactRequestCoordinator.Ended.routeAfterTap: ContactRequestRouteState.Read?
    get() = (end as? ContactRequestEnd.NotSent)?.route?.afterTap(::besideAnEarlierOne)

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
        val subject = "Your ${request.noun} to ${request.contactName}"
        val wasNotSent = if (request.isRetry) "was not sent again" else "was not sent"
        return when (end) {
            ContactRequestEnd.Sent -> "$subject was sent."
            is ContactRequestEnd.SentFromCode -> "$subject was ${end.text.replaceFirstChar(Char::lowercase)}"
            is ContactRequestEnd.SentWithoutAddress -> "$subject was sent. ${end.why}"
            ContactRequestEnd.Landed -> if (mayBeEarlier) {
                "${request.contactName} has a request from this identity. It may be an earlier one than the one " +
                    "that was not settled yet when the app was closed."
            } else {
                "$subject was sent."
            }
            ContactRequestEnd.AlreadySent -> "$subject had arrived before. Nothing new was sent, and nothing was paid."
            is ContactRequestEnd.NotSent -> "$subject $wasNotSent. ${besideAnEarlierOne(end.reason)}"
            is ContactRequestEnd.Failed -> when {
                end.mayHaveBeenSent -> "$subject: ${end.text}"
                // Its text is about the earlier request, not this one.
                end.outcome == ContactRequestSubmissionOutcome.PublicRequestUnconfirmed ->
                    "$subject was not sent, because an earlier one may have gone through and is being " +
                        "checked. The next sync settles it."
                end.outcome is ContactRequestSubmissionOutcome.Failed -> {
                    val verb = if (end.outcome.sentNothing) wasNotSent else "failed"
                    "$subject $verb. ${besideAnEarlierOne(end.outcome.message)}"
                }
                else -> "$subject $wasNotSent. ${besideAnEarlierOne(end.text)}"
            }
        }
    }

/** Beside "was not sent", where the request before it may have been. */
internal const val EARLIER_MAY_HAVE_GONE_THROUGH_MESSAGE =
    "An earlier one may have gone through. Do not send it again."

/** Whether [message] says of this request, or of the one it was refused for, that it may have been sent. */
private val ContactRequestCoordinator.Ended.saysAnEarlierOneMayBeSent: Boolean
    get() = wasRefusedForAnEarlierOne || (
        end is ContactRequestEnd.Failed &&
            (end.mayHaveBeenSent || end.outcome == ContactRequestSubmissionOutcome.PublicRequestUnconfirmed)
        )

private val ContactRequestCoordinator.Request.noun: String
    get() {
        val what = if (kind == Kind.REPLY) "reply" else "request"
        return if (way == Way.KEY_EXCHANGE || way == Way.PRIVATE) "private $what" else what
    }

/**
 * A request that runs, or ended while its screen was not there to say so.
 * [isDelivered] as in [ContactRequestEnd]. Such a one goes by itself, unless
 * it [staysUntilDismissed].
 */
internal data class ContactRequestNotice(
    val key: Key,
    val text: String,
    val isRunning: Boolean,
    val isDelivered: Boolean = false,
    val staysUntilDismissed: Boolean = false,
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
                val message = if (key in unsettled && !ended.saysAnEarlierOneMayBeSent) {
                    "${ended.message}\n$EARLIER_MAY_HAVE_GONE_THROUGH_MESSAGE"
                } else {
                    ended.message
                }
                ContactRequestNotice(key, message, isRunning = false, isDelivered = ended.end.isDelivered)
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
        notices.filter { it.isDelivered && !it.staysUntilDismissed }.forEach { notice ->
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
                color = if (notice.isRunning || notice.isDelivered) {
                    Color.Unspecified
                } else {
                    MaterialTheme.colorScheme.error
                },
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
