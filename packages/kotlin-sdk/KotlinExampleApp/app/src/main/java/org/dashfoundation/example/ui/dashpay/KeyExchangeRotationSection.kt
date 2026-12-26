package org.dashfoundation.example.ui.dashpay

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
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
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import java.util.Date
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.persistence.entities.DashpayContactRequestEntity
import org.dashfoundation.dashsdk.wallet.KeyExchangeRequestIntent
import org.dashfoundation.dashsdk.wallet.KeyExchangeRotation
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.dashpay.KeyExchangeRequestCoordinator.Key
import org.dashfoundation.example.ui.dashpay.KeyExchangeRequestCoordinator.Kind
import org.dashfoundation.example.ui.dashpay.KeyExchangeRequestCoordinator.Request
import org.dashfoundation.example.ui.shielded.rememberProverReady
import org.dashfoundation.example.util.formatDate
import org.dashfoundation.example.util.toHex

internal const val ROTATION_SENT_MESSAGE =
    "Sent. Once they read it, this contact pays you at the new address."

/**
 * The wallet answered a rotation with an earlier one, of this device or of
 * another one with the same recovery phrase. ← Swift `Ending.rotationAlreadySent`.
 */
internal const val ROTATION_ALREADY_SENT_MESSAGE =
    "This contact already has a newer private address from this identity. Nothing new was sent, and " +
        "nothing was paid. Once requests are synced, asking again sends another one, which is paid for."

/**
 * When this identity's latest request to [contactId] was sent, by the time its
 * stored row has from Platform, for one that went through a key exchange
 * ([sentThroughKeyExchange], the wallet's answer for that same request). Null
 * where there is none. The wallet knows an interrupted rotation only as long as
 * the app runs, so after a second start this is what tells the user of it.
 */
internal fun lastPrivateAddressSentAt(
    rows: List<DashpayContactRequestEntity>,
    contactId: ByteArray,
    sentThroughKeyExchange: Boolean,
): Long? = rows.firstOrNull { it.isOutgoing && it.contactIdentityId.contentEquals(contactId) }
    ?.createdAtMillis?.takeIf { sentThroughKeyExchange && it > 0 }

internal fun lastPrivateAddressSentText(sentAt: Long): String =
    "Last private address sent to this contact: ${formatDate(Date(sentAt))}."

/**
 * Whether a contact's page has the section: this identity's latest request went
 * through a key exchange, or the wallet could not say yet how the one it sent went
 * ([hasReadFailed], with [sentThroughKeyExchange] still null). The section then says that.
 * ← Swift `LatestRequestsRead.showsRotationSection`.
 */
internal fun showsRotationSection(
    sentThroughKeyExchange: Boolean?,
    hasSentRequest: Boolean,
    hasReadFailed: Boolean,
): Boolean = sentThroughKeyExchange ?: (hasSentRequest && hasReadFailed)

internal fun rotationWarning(contactName: String): String =
    "$contactName gets another private request, with a new shielded address to pay you at. It is " +
        "paid from this wallet's shielded balance, and paid again each time you send one. Only a " +
        "limited number can be sent to a contact."

/**
 * Gives a contact a new shielded address to pay this identity at: another
 * contact request through a key exchange. Shown for a contact this identity's
 * request went to that way. Every one is paid for, so it is sent only on this
 * button, after a warning, and never repeated by the app: one that may have been
 * sent has no [HeldRequestRetryButton] either. It runs in [coordinator], past
 * this screen.
 * ← Swift `KeyExchangeRotationSection`.
 */
@Composable
internal fun KeyExchangeRotationSection(
    manager: PlatformWalletManager,
    wallet: ManagedPlatformWallet,
    identityId: ByteArray,
    contactId: ByteArray,
    contactName: String,
    /** Whether the wallet says that the latest request went through a key exchange. False where it could not say. */
    hasPrivateAddress: Boolean,
    /** [lastPrivateAddressSentAt] */
    lastSentAt: Long?,
    coordinator: KeyExchangeRequestCoordinator,
    hasShielded: Boolean,
    /** The wallet's answers need its shielded store: they are read again once it is there. */
    isShieldedBound: Boolean,
) {
    val scope = rememberCoroutineScope()
    val contactHex = contactId.toHex()
    val identityHex = identityId.toHex()
    val key = remember(identityHex, contactHex) { Key(identityHex, contactHex) }
    val requests by coordinator.state.collectAsStateWithLifecycle()
    val isRotating = requests.running[key]?.kind == Kind.ROTATION
    val rotation = requests.ended[key]?.takeIf { it.request.kind == Kind.ROTATION }?.end

    var isConfirming by remember(key) { mutableStateOf(false) }
    var isSyncing by remember(key) { mutableStateOf(false) }
    var syncNotice by remember(key) { mutableStateOf<String?>(null) }
    var holdsReadVersion by remember(key) { mutableIntStateOf(0) }
    // The wallet's holds on the contact, and how many requests had ended when
    // they were read: a read made before one ended says nothing about it.
    var holdsRead by remember(key) { mutableStateOf(PrivateRepliesPendingSnapshot()) }
    var holdsReadAfter by remember(key) { mutableIntStateOf(-1) }
    val holds = holdsRead.during(requests.busyContacts(identityHex, holdsReadAfter))
    // The wallet's answer whether another one can follow, read with them.
    var rotationRead by remember(key) { mutableStateOf<KeyExchangeRotation?>(null) }
    fun rotationNow(now: KeyExchangeRequestCoordinator.State): KeyExchangeRotation? =
        now.currentRotation(key, rotationRead, holdsReadAfter)
    val syncing by manager.dashPaySyncIsSyncing.collectAsStateWithLifecycle()
    LaunchedEffect(key, wallet, requests.ends, syncing, isShieldedBound, holdsReadVersion) {
        val readAfter = requests.ends
        val readiness = privateContactReadiness(wallet, identityId)
        val latest = latestContactRequests(manager, wallet, identityId, contactId)
        // Without the wallet's answer nothing is known of the contact, whatever it holds.
        val read = contactRequestHolds(wallet, identityId, listOf(contactId)).takeIf { latest != null }
        holdsRead = requests.markOutcomes(holdsRead, identityHex, holdsReadAfter)
            .withReadiness(readiness?.readiness, readiness?.restoreFailure)
            .recorded(read, listOf(contactHex))
        rotationRead = latest?.rotation
        holdsReadAfter = readAfter
    }
    // The first proof does not wait for the prover's key then.
    rememberProverReady(active = hasShielded && isConfirming)

    fun rotate() {
        // By what is known at the tap: this page may have been in the background
        // while another one paid, and not have drawn that yet.
        val now = coordinator.state.value
        if (!now.offersRotation(key, rotationNow(now))) return
        syncNotice = null
        coordinator.start(key, Request(Kind.ROTATION, contactName)) {
            sendThroughKeyExchange(wallet, manager, identityId, contactId, KeyExchangeRequestIntent.ROTATION)
        }
    }

    // Read the private stores, which ends the hold of a request that landed.
    fun syncRequests() {
        isSyncing = true
        scope.launch {
            try {
                syncNotice = syncAllPrivateContactRequests(wallet, manager)
                // Read now: what a refusal said of an earlier request is over.
                if (syncNotice == null) coordinator.forget(listOf(key))
            } finally {
                isSyncing = false
                holdsReadVersion++
            }
        }
    }

    KeyExchangeRotationContent(
        contactName = contactName,
        hasPrivateAddress = hasPrivateAddress,
        lastSentAt = lastSentAt,
        canSend = requests.offersRotation(key, rotationNow(requests)),
        isRotating = isRotating,
        running = requests.running[key]?.runningMessage,
        end = rotation,
        notice = requests.rotationNotice(key, holds, rotationNow(requests), syncNotice),
        isSyncing = isSyncing,
        onSync = { syncRequests() },
        isConfirming = isConfirming,
        onAsk = { isConfirming = it },
        onRotate = { rotate() },
    )
}

/**
 * What [KeyExchangeRotationSection] shows, with the question before each
 * payment. All that is said stands above the button, as another tap pays again,
 * and the page scrolls to an answer that is not in view with the button.
 */
@Composable
internal fun KeyExchangeRotationContent(
    contactName: String,
    hasPrivateAddress: Boolean,
    lastSentAt: Long?,
    canSend: Boolean,
    isRotating: Boolean,
    /** Says what runs for the contact, a rotation or another request, null when nothing does. */
    running: String?,
    /** How the last rotation ended, null when none did. */
    end: KeyExchangeRequestEnd?,
    notice: RotationNotice,
    isSyncing: Boolean,
    onSync: () -> Unit,
    isConfirming: Boolean,
    onAsk: (Boolean) -> Unit,
    onRotate: () -> Unit,
) {
    val answer = when {
        // The last one that could be sent.
        end == KeyExchangeRequestEnd.Sent && notice.text == ContactRequestSubmissionOutcome.REQUESTS_USED_UP_MESSAGE ->
            RotationAnswer("$ROTATION_SENT_MESSAGE\n${notice.text}", "sent")
        // A hold, a refusal, or that it may have been paid for: as on a Requests row.
        notice.text != null -> RotationAnswer(notice.text, "message", MaterialTheme.colorScheme.error)
        end == KeyExchangeRequestEnd.Sent -> RotationAnswer(ROTATION_SENT_MESSAGE, "sent")
        end == KeyExchangeRequestEnd.AlreadySent -> RotationAnswer(ROTATION_ALREADY_SENT_MESSAGE, "alreadySent")
        else -> null
    }
    val answerInView = remember { BringIntoViewRequester() }
    val answerAndButtonInView = remember { BringIntoViewRequester() }
    // A hold that was there when the page opened answers nothing, so the page
    // stays where it is until a rotation or a sync was started or ran here.
    var hasRun by remember { mutableStateOf(false) }
    LaunchedEffect(answer?.text, isRotating, isSyncing) {
        if (isRotating || isSyncing) {
            hasRun = true
        } else if (hasRun && answer != null) {
            answerAndButtonInView.bringIntoViewOnceLaidOut()
            // Where the two do not fit together, the answer comes first.
            answerInView.bringIntoView()
        }
    }

    FormSection(title = "Private address") {
        if (hasPrivateAddress) {
            Text(
                "This contact pays you at a shielded address made for them. You can give them a new one.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        lastSentAt?.let {
            Text(
                lastPrivateAddressSentText(it),
                style = MaterialTheme.typography.bodySmall,
                modifier = Modifier.testTag("dashpay.detail.rotate.lastSent"),
            )
        }
        Column(Modifier.bringIntoViewRequester(answerAndButtonInView)) {
            if (running != null) {
                Text(
                    running,
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.testTag("dashpay.detail.rotate.running"),
                )
            }
            if (answer != null) {
                Text(
                    answer.text,
                    style = MaterialTheme.typography.bodySmall,
                    color = answer.color,
                    modifier = Modifier
                        .bringIntoViewRequester(answerInView)
                        .testTag("dashpay.detail.rotate.${answer.tag}"),
                )
            }
            if (notice.offersSync) {
                TextButton(
                    onClick = {
                        hasRun = true
                        onSync()
                    },
                    enabled = !isSyncing,
                    modifier = Modifier.testTag("dashpay.detail.rotate.sync"),
                ) { Text(if (isSyncing) "Syncing private requests…" else "Sync private requests") }
            }
            ListItem(
                modifier = Modifier
                    .fillMaxWidth()
                    .clickable(enabled = canSend) { onAsk(true) }
                    .testTag("dashpay.detail.rotate"),
                leadingContent = {
                    if (isRotating) {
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
        }
    }

    // The page can be open twice, in two activities: what was asked before the
    // other one paid, or before the wallet held the contact, is over.
    LaunchedEffect(canSend) { if (!canSend) onAsk(false) }
    if (isConfirming && canSend) {
        AlertDialog(
            onDismissRequest = { onAsk(false) },
            title = { Text("Send a new private address?") },
            text = { Text(rotationWarning(contactName)) },
            confirmButton = {
                TextButton(
                    onClick = {
                        hasRun = true
                        onAsk(false)
                        onRotate()
                    },
                    modifier = Modifier.testTag("dashpay.detail.rotate.confirm"),
                ) { Text("Send and pay") }
            },
            dismissButton = {
                TextButton(
                    onClick = { onAsk(false) },
                    modifier = Modifier.testTag("dashpay.detail.rotate.cancel"),
                ) { Text("Cancel") }
            },
        )
    }
}

/** What the section says of a rotation. [tag] ends the text's test tag. */
private class RotationAnswer(val text: String, val tag: String, val color: Color = Color.Unspecified)
