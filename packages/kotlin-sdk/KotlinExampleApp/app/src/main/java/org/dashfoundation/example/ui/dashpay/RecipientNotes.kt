package org.dashfoundation.example.ui.dashpay

import androidx.compose.foundation.layout.Column
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import org.dashfoundation.example.ui.dashpay.KeyExchangeRequestCoordinator.Key

/** Why Add Contact offers no send to its recipient, and what may end that. */
internal data class RecipientHold(
    val text: String,
    /** An earlier request to the recipient is not settled. False where it is only not known whether there is one. */
    val isForARequest: Boolean,
    /** Null where no read ends it. */
    val control: Control?,
) {
    enum class Control(val title: String, val runningTitle: String, val testTag: String) {
        /** A DashPay sync, which settles a public request awaiting its outcome. */
        CHECK_PUBLIC("Check again", "Checking…", "dashpay.addContact.checkPublic"),

        /** Every read of requests, which tells whether one that nobody saw went out. */
        SYNC_ALL("Sync requests", "Syncing requests…", "dashpay.addContact.syncAll"),

        /** The read of the private requests, which settles a pending private one. */
        SYNC_PRIVATE("Sync private requests", "Syncing private requests…", "dashpay.addContact.syncPrivate"),
    }

    companion object {
        /**
         * The hold on [contactId] by the wallet's [holds], null where there is none.
         * [leftToSay]: what this app says of an earlier request where they say nothing.
         * [isUnseen]: one may have gone out unseen ([KeyExchangeRequestCoordinator.State.unseen]).
         */
        fun of(
            contactId: String,
            holds: PrivateRepliesPendingSnapshot,
            shieldedStoreFailure: String?,
            leftToSay: String?,
            isUnseen: Boolean = false,
        ): RecipientHold? {
            val text = ContactRequestSubmissionOutcome.rowMessage(
                pending = holds.isPending(contactId),
                awaitingOutcome = holds.isAwaitingOutcome(contactId),
                restoring = holds.isRestoringPrivatePayments,
                restoreFailure = holds.restoreFailure,
                shieldedStoreFailure = shieldedStoreFailure,
                unavailable = holds.isUnavailable(contactId),
                keyExchangePending = holds.isKeyExchangePending(contactId),
                error = leftToSay,
            ) ?: return null
            return RecipientHold(
                text = text,
                isForARequest = holds.isAwaitingOutcome(contactId) || holds.isPending(contactId) || leftToSay != null,
                control = when {
                    // Neither read restores the wallet's private payments.
                    holds.isRestoringPrivatePayments -> null
                    isUnseen -> Control.SYNC_ALL
                    holds.isAwaitingOutcome(contactId) -> Control.CHECK_PUBLIC
                    else -> Control.SYNC_PRIVATE
                },
            )
        }
    }
}

/**
 * What Add Contact says of its recipient above **Send Request**. An earlier
 * request comes first: that it is not settled ([hold]), or that it was sent after
 * all ([landed]). The page shows it at once. Only then why a sync left some
 * ([readError]) and how the recipient is reached ([route], null for the identity
 * itself), as a read that failed is easily taken for the fate of a request the user
 * just paid for.
 */
@Composable
internal fun RecipientNotes(
    landed: KeyExchangeRequestNotice?,
    onDismiss: (Key) -> Unit,
    hold: RecipientHold?,
    isSettling: Boolean,
    onSettle: (RecipientHold.Control) -> Unit,
    readError: String?,
    route: ContactRequestRouteState?,
    onRetryRoute: () -> Unit,
) {
    if (landed != null) {
        Column(rememberAnswerInView(landed.text)) { KeyExchangeRequestNotices(listOf(landed), onDismiss) }
    }
    if (hold != null) {
        Column(rememberAnswerInView(hold.text.takeIf { hold.isForARequest })) {
            Text(
                hold.text,
                style = MaterialTheme.typography.bodySmall,
                // As on a Requests row and on the contact's page.
                color = MaterialTheme.colorScheme.error,
                modifier = Modifier.testTag("dashpay.addContact.pending"),
            )
            hold.control?.let { control ->
                TextButton(
                    onClick = { onSettle(control) },
                    enabled = !isSettling,
                    modifier = Modifier.testTag(control.testTag),
                ) { Text(if (isSettling) control.runningTitle else control.title) }
            }
        }
    }
    if (readError != null) {
        Text(
            readError,
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.error,
            modifier = rememberAnswerInView(readError).testTag("dashpay.addContact.readError"),
        )
    }
    if (route != null) {
        ContactRequestRouteNote(route, testTagPrefix = "dashpay.addContact.route", onRetry = onRetryRoute)
    }
}

/**
 * What a scanned code came to. The form has no control for its owner, so the sync that
 * ends a hold on them stands with the text ([offersSync]). ← Swift `AddViaQRSheet`.
 */
@Composable
internal fun ScanAnswer(text: String, offersSync: Boolean, isSyncing: Boolean, onSync: () -> Unit) {
    Column(rememberAnswerInView(text)) {
        Text(
            text,
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.error,
            modifier = Modifier.testTag("dashpay.qr.error"),
        )
        if (offersSync) {
            val control = RecipientHold.Control.SYNC_PRIVATE
            TextButton(onClick = onSync, enabled = !isSyncing, modifier = Modifier.testTag("dashpay.qr.sync")) {
                Text(if (isSyncing) control.runningTitle else control.title)
            }
        }
    }
}
