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
import org.dashfoundation.dashsdk.errors.DashSdkError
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

    /** It could not be read; the message says why. Nothing was sent. */
    data class Failed(val message: String) : Read
}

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
        is ContactRequestRouteState.Failed -> ContactRequestStep.Stop(message)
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
     * [sync] runs the read and gives why it is unfinished, null when it is not
     * or the network has no key exchanges. An unfinished read stops nothing by
     * itself: Rust says whether the route needs it.
     */
    suspend fun read(
        sync: suspend () -> String?,
        route: suspend () -> Dashpay.ContactRequestRoute,
    ): ContactRequestRouteState.Read {
        val unfinished = sync()
        return try {
            ContactRequestRouteState.Loaded(route())
        } catch (e: CancellationException) {
            throw e
        } catch (e: DashSdkError.PlatformWallet.PrivateContactStoreNotRead) {
            ContactRequestRouteState.Failed(
                unfinished ?: ContactRequestSubmissionOutcome.PRIVATE_STORE_NOT_READ_MESSAGE,
            )
        } catch (e: Exception) {
            ContactRequestRouteState.Failed(errorMessageWithCode(e) ?: "unknown error")
        }
    }

    /** Why a read that ended without an error is unfinished, for a form where the user can try again. */
    fun unfinished(secureStoreLocked: Boolean): String? = if (secureStoreLocked) {
        "Your contact requests could not be opened because this device's secure storage was locked. " +
            "Nothing was sent. Unlock the device, then try again."
    } else {
        null
    }

    /** The same for a read that failed; null when the network has no key exchanges yet. */
    fun unfinished(error: Throwable): String? = when (error) {
        is DashSdkError.PlatformWallet.ProtocolVersionNotActive -> null
        else -> "Your contact requests could not be read, so nothing was sent. Try again. " +
            errorMessageWithCode(error).orEmpty()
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
            val result = manager.syncKeyExchangeContactRequests(wallet.walletId)
            ContactRequestRouteReader.unfinished(secureStoreLocked = result.wrappingKeyUnavailable)
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            ContactRequestRouteReader.unfinished(e)
        }
    },
    route = { wallet.dashpay.contactRequestRoute(identityId, contactId) },
)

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

/** The text of a contact QR code (`dash:?du=<username>&dapk=<key>`). ← Swift `ContactQRCode`. */
internal object ContactQrCode {
    const val UNREADABLE_MESSAGE = "This is not a contact QR code: it names no username."

    /**
     * The username the code names, null when it names none. Read as Rust's
     * `parse_dashpay_contact_uri` reads it, so that the route is asked for the
     * identity the older send would pick. Rust still checks the code itself in
     * that send; this only finds out whom to ask about.
     */
    fun username(uri: String): String? {
        if (!uri.startsWith(SCHEME)) return null
        return uri.removePrefix(SCHEME)
            .substringAfter('?')
            .split('&')
            .lastOrNull { it.startsWith(USERNAME) }
            ?.removePrefix(USERNAME)
            ?.ifEmpty { null }
    }

    private const val SCHEME = "dash:"
    private const val USERNAME = "du="
}
