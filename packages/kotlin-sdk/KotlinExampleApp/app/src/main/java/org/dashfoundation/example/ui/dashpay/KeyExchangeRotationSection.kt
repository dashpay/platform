package org.dashfoundation.example.ui.dashpay

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.size
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.tokens.Dashpay
import org.dashfoundation.dashsdk.wallet.KeyExchangeRequestIntent
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager
import org.dashfoundation.dashsdk.wallet.sendKeyExchangeContactRequest
import org.dashfoundation.example.services.shielded.ContactRequestRotationCoordinator
import org.dashfoundation.example.services.shielded.ContactRequestRotationCoordinator.State
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.shielded.rememberProverReady
import org.dashfoundation.example.util.toHex

internal const val ROTATION_SENT_MESSAGE =
    "Sent. Once they read it, this contact pays you at the new address."

internal fun rotationWarning(displayName: String): String =
    "$displayName gets another private request, with a new shielded address to pay you at. It is " +
        "paid from this wallet's shielded balance, and paid again each time you send one. Only a " +
        "limited number can be sent to a contact."

/**
 * Gives a contact a new shielded address to pay this identity at: another
 * contact request through a key exchange. Shown for a contact this identity's
 * request went to that way. Every one is paid for, so it is sent only on this
 * button, after a warning, and never repeated by the app: one that may have been
 * sent has no [HeldRequestRetryButton] either.
 * ← Swift `KeyExchangeRotationSection`.
 */
@Composable
internal fun KeyExchangeRotationSection(
    manager: PlatformWalletManager,
    wallet: ManagedPlatformWallet,
    identityId: ByteArray,
    contactId: ByteArray,
    displayName: String,
    coordinator: ContactRequestRotationCoordinator,
    hasShielded: Boolean,
) {
    val scope = rememberCoroutineScope()
    val contactHex = contactId.toHex()
    val key = remember(wallet, identityId, contactHex) {
        ContactRequestRotationCoordinator.Key(wallet.walletId.toHex(), identityId.toHex(), contactHex)
    }
    val states by coordinator.states.collectAsStateWithLifecycle()
    val rotation = states[key]

    var isConfirming by remember(key) { mutableStateOf(false) }
    var isSyncing by remember(key) { mutableStateOf(false) }
    var syncNotice by remember(key) { mutableStateOf<String?>(null) }
    var holdsReadVersion by remember(key) { mutableIntStateOf(0) }
    // The wallet's holds on the contact, and the rotation they were read after:
    // a read made before one ended says nothing about it.
    var holds by remember(key) { mutableStateOf(PrivateRepliesPendingSnapshot()) }
    var holdsReadAfter by remember(key) { mutableStateOf<State?>(null) }
    val syncing by manager.dashPaySyncIsSyncing.collectAsStateWithLifecycle()
    LaunchedEffect(key, rotation, syncing, holdsReadVersion) {
        val readiness = privateContactReadiness(wallet, identityId)
        holds = holds
            .withReadiness(readiness?.readiness, readiness?.restoreFailure)
            .recorded(contactRequestHolds(wallet, identityId, listOf(contactId)), listOf(contactHex))
        holdsReadAfter = rotation
    }
    // The first proof does not wait for the prover's key then.
    rememberProverReady(active = hasShielded && isConfirming)

    val canSend = rotation != State.Sending && (rotation as? State.Ended)?.unsettled != true &&
        holdsReadAfter == rotation && holds.allowsSubmission(contactHex)

    fun rotate() {
        syncNotice = null
        coordinator.start(key) {
            // The route the send takes, once it is one
            var sendingOn: Dashpay.ContactRequestRoute? = null
            try {
                val step = readContactRequestRoute(wallet, manager, identityId, contactId)
                    .nextStep(agreedTo = Dashpay.ContactRequestRoute.KEY_EXCHANGE)
                if (step is ContactRequestStep.Stop) return@start State.Ended(step.message, unsettled = false)
                sendingOn = Dashpay.ContactRequestRoute.KEY_EXCHANGE
                manager.sendKeyExchangeContactRequest(
                    walletId = wallet.walletId,
                    senderIdentityId = identityId,
                    recipientIdentityId = contactId,
                    intent = KeyExchangeRequestIntent.ROTATION,
                ).close()
                State.Sent
            } catch (e: CancellationException) {
                throw e
            } catch (e: Throwable) {
                // Not only exceptions: what is thrown before the send was called
                // sent nothing, and must not hold the contact as if it had.
                val failed = failedKeyExchangeRequest(e, sendingOn, contactHex) {
                    contactRequestHolds(wallet, identityId, listOf(contactId))
                }
                State.Ended(failed.message, failed.unsettled)
            }
        }
    }

    // Read the private stores, which ends the hold of a request that landed.
    fun syncRequests() {
        isSyncing = true
        scope.launch {
            try {
                syncNotice = syncAllPrivateContactRequests(wallet, manager)
            } finally {
                isSyncing = false
                holdsReadVersion++
            }
        }
    }

    FormSection(title = "Private address") {
        ListItem(
            modifier = Modifier
                .fillMaxWidth()
                .clickable(enabled = canSend) { isConfirming = true }
                .testTag("dashpay.detail.rotate"),
            leadingContent = {
                if (rotation == State.Sending) {
                    CircularProgressIndicator(
                        modifier = Modifier.size(24.dp).testTag("dashpay.detail.rotate.busy"),
                        strokeWidth = 2.dp,
                    )
                } else {
                    Icon(Icons.Default.Refresh, contentDescription = null)
                }
            },
            headlineContent = {
                Text(
                    "Send a new private address",
                    color = if (canSend) {
                        MaterialTheme.colorScheme.onSurface
                    } else {
                        MaterialTheme.colorScheme.onSurfaceVariant
                    },
                )
            },
        )
        // The wallet's hold when there is one, else what the last attempt left.
        val message = ContactRequestSubmissionOutcome.rowMessage(
            pending = holds.isPending(contactHex),
            awaitingOutcome = holds.isAwaitingOutcome(contactHex),
            restoring = holds.isRestoringPrivatePayments,
            restoreFailure = holds.restoreFailure,
            unavailable = holds.isUnavailable,
            keyExchangePending = holds.isKeyExchangePending(contactHex),
            error = syncNotice ?: (rotation as? State.Ended)?.message,
        ).takeIf { rotation != State.Sending }
        if (message != null) {
            Text(
                message,
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.tertiary,
                modifier = Modifier.testTag("dashpay.detail.rotate.message"),
            )
        } else if (rotation == State.Sent) {
            Text(
                ROTATION_SENT_MESSAGE,
                style = MaterialTheme.typography.bodySmall,
                modifier = Modifier.testTag("dashpay.detail.rotate.sent"),
            )
        }
        if (rotation != State.Sending && (holds.isPending(contactHex) || holds.isUnavailable)) {
            TextButton(
                onClick = { syncRequests() },
                enabled = !isSyncing,
                modifier = Modifier.testTag("dashpay.detail.rotate.sync"),
            ) { Text(if (isSyncing) "Syncing private requests…" else "Sync private requests") }
        }
        Text(
            "This contact pays you at a shielded address made for them. You can give them a new one.",
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }

    if (isConfirming) {
        AlertDialog(
            onDismissRequest = { isConfirming = false },
            title = { Text("Send a new private address?") },
            text = { Text(rotationWarning(displayName)) },
            confirmButton = {
                TextButton(
                    onClick = {
                        isConfirming = false
                        rotate()
                    },
                    modifier = Modifier.testTag("dashpay.detail.rotate.confirm"),
                ) { Text("Send and pay") }
            },
            dismissButton = {
                TextButton(
                    onClick = { isConfirming = false },
                    modifier = Modifier.testTag("dashpay.detail.rotate.cancel"),
                ) { Text("Cancel") }
            },
        )
    }
}
