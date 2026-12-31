package org.dashfoundation.example.ui.dashpay

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.size
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CancellationException
import org.dashfoundation.dashsdk.tokens.MissingShieldedAddress
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.tokens.ContactRequestRef
import org.dashfoundation.dashsdk.tokens.Dashpay
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager
import org.dashfoundation.example.util.errorMessageWithCode

/**
 * What a screen knows of the route Rust names for a contact
 * (`Dashpay.contactRequestRoute`). ← Swift `ContactRequestRouteState`.
 */
internal sealed interface ContactRequestRouteState {
    data object Loading : ContactRequestRouteState

    /** What one read of it gave. */
    sealed interface Read : ContactRequestRouteState

    data class Loaded(val route: Dashpay.ContactRequestRoute) : Read

    /**
     * It could not be read. [message] says only that, for a form that read it by
     * itself: the user may have paid for a request a moment ago, and "nothing was
     * sent" would be taken for that one. [afterTap] says so too, as the answer to
     * a tap that asked to send.
     */
    data class Failed(val message: String, val afterTap: String = message) : Read
}

/** This as the answer to a tap that asked to send, with [say] applied to its text. */
internal fun ContactRequestRouteState.Read.afterTap(say: (String) -> String = { it }): ContactRequestRouteState.Read =
    if (this is ContactRequestRouteState.Failed) ContactRequestRouteState.Failed(say(afterTap)) else this

/**
 * The keys the identity has to add before a request can go out, which the
 * DashPay tab's card offers ([MissingDashPayKeysCards]); null where one can.
 */
internal val Dashpay.ContactRequestRoute.missingKeys: MissingDashPayKeys?
    get() = when (this) {
        Dashpay.ContactRequestRoute.CLASSICAL, Dashpay.ContactRequestRoute.KEY_EXCHANGE -> null
        Dashpay.ContactRequestRoute.KEY_EXCHANGE_KEYS_MISSING -> MissingDashPayKeys.KEY_EXCHANGE
        Dashpay.ContactRequestRoute.CLASSICAL_KEYS_MISSING -> MissingDashPayKeys.CLASSICAL
    }

/** What a screen shows beside its send; null where the older requests go out as before. */
internal val Dashpay.ContactRequestRoute.note: String?
    get() = if (this == Dashpay.ContactRequestRoute.KEY_EXCHANGE) {
        PRIVATE_AND_PAID_NOTE
    } else {
        missingKeys?.addFirstMessage
    }

internal const val PRIVATE_AND_PAID_NOTE = "This request is private and paid from this wallet's " +
    "shielded balance. Nothing on chain names either of you."

/** A request through a key exchange always gives an address: the user turns the choice off, or sends nothing. */
internal const val SHIELDED_ADDRESS_ALWAYS_GIVEN_MESSAGE = "Nothing was sent: a request to this contact always " +
    "gives them a shielded address, as that is how they pay you. Turn off “Don't allow shielded payments” to send it."

/** Shown when the route right before a send is not the one the user saw. */
internal const val ROUTE_CHANGED_MESSAGE = "How this contact can be reached has changed, so " +
    "nothing was sent. Look at it again, then try once more."

/** What a screen does with the route it read right before a send or an accept. */
internal sealed interface ContactRequestStep {
    /** Send or accept on [route]. */
    data class Go(val route: Dashpay.ContactRequestRoute) : ContactRequestStep

    /** The request is paid for, and the user was not told yet: ask first. */
    data object AskFirst : ContactRequestStep

    /** Send nothing and say why. */
    data class Stop(val message: String) : ContactRequestStep
}

/**
 * Follows the route Rust gave, without choosing one. [agreedTo] is the route
 * the user saw when they decided, null when they were shown none: a request
 * that turns out to be paid for, or to be public after all, never goes out on
 * a decision made about another one.
 */
internal fun ContactRequestRouteState.Read.nextStep(agreedTo: Dashpay.ContactRequestRoute?): ContactRequestStep =
    when (this) {
        is ContactRequestRouteState.Failed -> ContactRequestStep.Stop(afterTap)
        is ContactRequestRouteState.Loaded -> {
            val missing = route.missingKeys
            when {
                missing != null -> ContactRequestStep.Stop(missing.addFirstMessage)
                agreedTo != null && agreedTo != route -> ContactRequestStep.Stop(ROUTE_CHANGED_MESSAGE)
                agreedTo == null && route == Dashpay.ContactRequestRoute.KEY_EXCHANGE -> ContactRequestStep.AskFirst
                else -> ContactRequestStep.Go(route)
            }
        }
    }

/**
 * Asks Rust how a contact request goes, in the order it needs: the requests
 * through key exchanges are read first, because until that read has run since
 * the app started the route and the older sends are refused (code 74), and
 * asking again alone does not help. So a retry of this is enough.
 * ← Swift `ContactRequestRouteReader`.
 */
internal object ContactRequestRouteReader {
    /**
     * [sync] runs the read and gives why it is unfinished, null when it is not,
     * or the network has no key exchanges. An unfinished read stops nothing by
     * itself: Rust says whether the route needs it. Whatever stops the route,
     * the message starts in plain words; the wallet's own text only follows.
     */
    suspend fun read(
        sync: suspend () -> ContactRequestRouteState.Failed?,
        route: suspend () -> Dashpay.ContactRequestRoute,
    ): ContactRequestRouteState.Read {
        val unfinished = sync()
        return try {
            ContactRequestRouteState.Loaded(route())
        } catch (e: CancellationException) {
            throw e
        } catch (e: DashSdkError.PlatformWallet.PrivateContactStoreNotRead) {
            unfinished ?: ContactRequestRouteState.Failed(
                message = "Still reading private contact requests. Try again in a moment.",
                afterTap = ContactRequestSubmissionOutcome.PRIVATE_STORE_NOT_READ_MESSAGE,
            )
        } catch (e: Exception) {
            couldNotBeRead(e)
        }
    }

    /**
     * Why a read that ended without an error is unfinished, for a form where
     * the user can try again. Null for one the wallet calls complete: the counts
     * only say which words fit.
     */
    fun unfinished(read: Dashpay.KeyExchangeContactSyncResult): ContactRequestRouteState.Failed? {
        val locked = "Your contact requests could not be opened because this device's secure storage was locked."
        val advice = "Unlock the device, then try again."
        return when {
            read.disposition == Dashpay.KeyExchangeReadDisposition.COMPLETE -> null
            read.wrappingKeyUnavailable ->
                ContactRequestRouteState.Failed("$locked $advice", afterTap = "$locked Nothing was sent. $advice")
            read.unpersistedIdentityCount > 0 ->
                unread("Your contact requests were read but could not be saved", advice = "Try again.")
            read.disposition == Dashpay.KeyExchangeReadDisposition.BLOCKED ->
                unread("Some of your contact requests cannot be read right now", advice = "Try again later.")
            // Another read may reach them: what is said of a route that waits for it is enough.
            else -> null
        }
    }

    /** The same for a read that failed; null when the network has no key exchanges yet. */
    fun unfinished(error: Throwable): ContactRequestRouteState.Failed? = when (error) {
        is DashSdkError.PlatformWallet.ProtocolVersionNotActive -> null
        else -> couldNotBeRead(error)
    }

    private fun couldNotBeRead(error: Throwable) = unread(
        "Your contact requests could not be read",
        advice = missingRecoveryPhrase(error) ?: "Try again. ${errorMessageWithCode(error).orEmpty()}",
    )

    private fun unread(what: String, advice: String) =
        ContactRequestRouteState.Failed("$what. $advice", afterTap = "$what, so nothing was sent. $advice")

    /**
     * Plain words for the one error of the read that trying again never mends,
     * null for any other (code 31): no recovery phrase is stored, and the
     * wallet knows the requests it sent by a key that comes from it. The
     * requests received are kept all the same.
     */
    fun missingRecoveryPhrase(error: Throwable): String? =
        if (error is DashSdkError.PlatformWallet.SigningKeyUnavailable) {
            "This wallet's recovery phrase is not stored on this device, and the wallet needs it to " +
                "tell which requests it sent."
        } else {
            null
        }
}

/**
 * How [identityId] sends a contact request to [contactId] now, or replies to
 * one from it, after the read Rust needs first ([ContactRequestRouteReader]).
 */
internal suspend fun readContactRequestRoute(
    wallet: ManagedPlatformWallet,
    manager: PlatformWalletManager,
    identityId: ByteArray,
    contactId: ByteArray,
): ContactRequestRouteState.Read = ContactRequestRouteReader.read(
    sync = {
        try {
            ContactRequestRouteReader.unfinished(manager.syncKeyExchangeContactRequests(wallet.walletId))
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            ContactRequestRouteReader.unfinished(e)
        }
    },
    route = { wallet.dashpay.contactRequestRoute(identityId, contactId) },
)

/**
 * What the wallet has of a request the user accepts, looked up after the read
 * that comes before every route. That read can find a reply this identity sent
 * before, for one that was held or before a restart. The two are contacts from
 * then on, and the request is no longer among the incoming ones.
 * ← Swift `RequestToAccept`.
 */
internal sealed interface RequestToAccept<out R> {
    /** It waits for an answer. */
    data class Waiting<R>(val request: R) : RequestToAccept<R>

    /** It is answered: the wallet has its sender as a contact. Nothing is left to send. */
    data object Answered : RequestToAccept<Nothing>

    /** The wallet has neither. */
    data object Missing : RequestToAccept<Nothing>

    companion object {
        /** [isContact] is asked only where there is no [incoming] request. */
        suspend fun <R : Any> find(
            incoming: suspend () -> R?,
            isContact: suspend () -> Boolean,
        ): RequestToAccept<R> {
            incoming()?.let { return Waiting(it) }
            return if (isContact()) Answered else Missing
        }
    }
}

/**
 * The request from [senderId] that [identityId] accepts ([RequestToAccept]).
 * Ask for the route first, as that is what reads the requests. Close the one
 * that waits.
 */
internal suspend fun requestToAccept(
    wallet: ManagedPlatformWallet,
    identityId: ByteArray,
    senderId: ByteArray,
): RequestToAccept<ContactRequestRef> = RequestToAccept.find(
    incoming = { wallet.dashpay.incomingContactRequest(identityId, senderId) },
    isContact = { wallet.dashpay.contacts(identityId).established.any { it.contentEquals(senderId) } },
)

/**
 * Whether the wallet answers the request from [senderId] privately, and so from the
 * shielded balance, where the older requests go out: it says so of a request that came
 * privately ([Dashpay.PrivateContactInfo.receivedPrivately]). Ask for the route first,
 * as above. ← Swift `walletRepliesPrivately`.
 */
internal suspend fun walletRepliesPrivately(
    wallet: ManagedPlatformWallet,
    identityId: ByteArray,
    senderId: ByteArray,
): Boolean = wallet.dashpay.privateContact(identityId, senderId)?.receivedPrivately == true

/**
 * What a call that accepted gave: the [contact], to close, and why a reply of one of the older
 * types that it sent carries no shielded address.
 */
class AcceptedReply(
    contact: AutoCloseable,
    val missingShieldedAddress: MissingShieldedAddress? = null,
) : AutoCloseable by contact

/** What became of an accept ([acceptOnRoute]). */
internal sealed interface AcceptResult {
    /**
     * The wallet replied, or took a reply it had sent before. It does not say which.
     * [missingShieldedAddress]: why a reply of one of the older types that it sent carries no
     * shielded address.
     */
    data class Accepted(val missingShieldedAddress: MissingShieldedAddress? = null) : AcceptResult

    /** It was answered before. Nothing was sent. */
    data object AlreadyAnswered : AcceptResult

    /** The request is not in local state. */
    data object Missing : AcceptResult {
        val message: String get() = ContactRequestSubmissionOutcome.nothingSent(REQUEST_MISSING_MESSAGE)
    }

    /** The reply [accept] is paid from the shielded balance, and the user was not told yet: ask first. */
    data class AskFirst(val accept: CollisionAccept) : AcceptResult

    /** Nothing was sent; the message says why. */
    data class Stopped(val message: String) : AcceptResult
}

/**
 * Accepts the request [find] gives on the route Rust gave. It looks at the
 * request before it asks the user anything: one that is answered already is not
 * paid for. [agreedTo] is the accept the user was asked about, which goes out as
 * it is or not at all, null when they were asked nothing: then only a public reply
 * goes out. [repliesPrivately] ([walletRepliesPrivately]) is asked only where it
 * decides that. [accept] sends the reply, and is the
 * only step that can. The contact it returns, null where it sent nothing, and
 * the request are closed here, which changes nothing about how it ended
 * ([closeAfterCall]).
 */
internal suspend fun <R : AutoCloseable> acceptOnRoute(
    route: ContactRequestRouteState.Read,
    agreedTo: CollisionAccept?,
    find: suspend () -> RequestToAccept<R>,
    repliesPrivately: suspend () -> Boolean,
    accept: suspend (R, CollisionAccept) -> AcceptedReply?,
): AcceptResult {
    if (route is ContactRequestRouteState.Failed) return AcceptResult.Stopped(route.afterTap)
    return when (val found = find()) {
        RequestToAccept.Answered -> AcceptResult.AlreadyAnswered
        RequestToAccept.Missing -> AcceptResult.Missing
        is RequestToAccept.Waiting -> found.request.readThenClose { request ->
            when (val step = route.nextStep(agreedTo?.route)) {
                ContactRequestStep.AskFirst -> AcceptResult.AskFirst(CollisionAccept.ThroughKeyExchange)
                is ContactRequestStep.Stop -> AcceptResult.Stopped(step.message)
                is ContactRequestStep.Go -> {
                    val reply = agreedTo ?: CollisionAccept.of(step.route, repliesPrivately())
                    if (agreedTo == null && reply.isPaidFromShieldedBalance) {
                        AcceptResult.AskFirst(reply)
                    } else {
                        val sent = accept(request, reply)
                        sent?.closeAfterCall()
                        AcceptResult.Accepted(sent?.missingShieldedAddress)
                    }
                }
            }
        }
    }
}

/**
 * Says beside a send how the contact is reached: that it is being found out,
 * why it could not be, that the request is private and paid for, or which keys
 * are missing. Shows nothing where the older requests go out as before.
 * ← Swift `ContactRequestRouteNote`.
 */
@Composable
internal fun ContactRequestRouteNote(
    state: ContactRequestRouteState,
    testTagPrefix: String,
    onRetry: () -> Unit,
) {
    when (state) {
        ContactRequestRouteState.Loading -> Row(
            modifier = Modifier.testTag("$testTagPrefix.loading"),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            CircularProgressIndicator(modifier = Modifier.size(18.dp), strokeWidth = 2.dp)
            Text("Checking how to reach this contact…", style = MaterialTheme.typography.bodySmall)
        }
        is ContactRequestRouteState.Loaded -> state.route.note?.let { note ->
            Text(
                note,
                style = MaterialTheme.typography.bodySmall,
                color = if (state.route.missingKeys == null) {
                    MaterialTheme.colorScheme.onSurface
                } else {
                    MaterialTheme.colorScheme.error
                },
                modifier = Modifier.testTag("$testTagPrefix.note"),
            )
        }
        is ContactRequestRouteState.Failed -> {
            Text(
                state.message,
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.error,
                modifier = Modifier.testTag("$testTagPrefix.error"),
            )
            TextButton(onClick = onRetry, modifier = Modifier.testTag("$testTagPrefix.retry")) { Text("Retry") }
        }
    }
}

/**
 * The username a scanned contact code names, as the wallet reads the code
 * ([read]), or why it is refused. The wallet's own words say what is wrong with it,
 * after the plain ones.
 */
internal sealed interface ScannedCode {
    data class Names(val username: String) : ScannedCode
    data class Refused(val message: String) : ScannedCode

    companion object {
        fun of(code: String, read: (String) -> String = Dashpay::contactCodeUsername): ScannedCode = try {
            Names(read(code))
        } catch (e: Exception) {
            Refused("This contact code could not be read, so nothing was sent. ${errorMessageWithCode(e).orEmpty()}".trim())
        }
    }
}
