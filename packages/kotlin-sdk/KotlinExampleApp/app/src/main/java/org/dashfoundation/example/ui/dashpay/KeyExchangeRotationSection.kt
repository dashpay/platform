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
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import java.util.Date
import org.dashfoundation.dashsdk.persistence.entities.DashpayContactRequestEntity
import org.dashfoundation.dashsdk.wallet.KeyExchangeRequestIntent
import org.dashfoundation.dashsdk.wallet.KeyExchangeRotation
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Key
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Kind
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Request
import org.dashfoundation.example.ui.shielded.rememberProverReady
import org.dashfoundation.example.util.formatDate
import org.dashfoundation.example.util.hexToBytes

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
 * where there is none. So it also tells of a rotation that was interrupted, before
 * the next tap, which the wallet then answers as already sent.
 */
internal fun lastPrivateAddressSentAt(
    rows: List<DashpayContactRequestEntity>,
    contactId: ByteArray,
    sentThroughKeyExchange: Boolean,
): Long? = rows.firstOrNull { it.isOutgoing && it.contactIdentityId.contentEquals(contactId) }
    ?.createdAtMillis?.takeIf { sentThroughKeyExchange && it > 0 }

internal fun lastPrivateAddressSentText(sentAt: Long): String =
    "Last private address sent to this contact: ${formatDate(Date(sentAt))}."

internal fun rotationWarning(contactName: String): String =
    "$contactName gets another private request, with a new shielded address to pay you at. It is " +
        "paid from this wallet's shielded balance, and paid again each time you send one. Only a " +
        "limited number can be sent to a contact."

/**
 * What a contact's page says and offers of a rotation, from what runs or ended for the contact
 * and how the wallet says that its requests stand.
 * ← Swift `KeyExchangeRotationState`.
 */
internal data class KeyExchangeRotationState(
    /**
     * Whether one may be sent now. [ContactStanding] alone says whether it can follow, except
     * while a request of this session runs.
     */
    val offersRotation: Boolean,
    /** The kind of [text], by which a test finds it on the page. */
    val kind: Kind,
    val text: String?,
    /** That a rotation sent nothing, or that one, this or an earlier, may be paid for. */
    val isError: Boolean = false,
    /** Whether the sync that the text asks for is offered beside it. */
    val offersSync: Boolean = false,
    /** Whether it is a rotation that runs. */
    val isRotating: Boolean = false,
) {
    enum class Kind(val tag: String) {
        RUNNING("running"),
        SENT("sent"),
        ALREADY_SENT("alreadySent"),

        /** What the contact waits for, or why the last rotation sent nothing. */
        MESSAGE("message"),
    }

    companion object {
        fun of(
            key: Key,
            requests: ContactRequestCoordinator.State,
            standing: ContactStanding,
        ): KeyExchangeRotationState {
            requests.running[key]?.let {
                return KeyExchangeRotationState(
                    offersRotation = false,
                    kind = Kind.RUNNING,
                    text = it.runningMessage,
                    isRotating = it.kind == ContactRequestCoordinator.Kind.ROTATION,
                )
            }
            val ended = requests.ended[key]?.takeIf { it.request.kind == ContactRequestCoordinator.Kind.ROTATION }
            val answer = requests.answer(key, ContactRequestCoordinator.Place.CONTACT_PAGE, standing, ended) {
                when (it.end) {
                    ContactRequestEnd.Sent -> ROTATION_SENT_MESSAGE
                    ContactRequestEnd.AlreadySent -> ROTATION_ALREADY_SENT_MESSAGE
                    else -> it.answerText
                }
            }
            // Before a hold: that would only say that the earlier one is settling.
            if (ended?.end == ContactRequestEnd.AlreadySent) {
                return KeyExchangeRotationState(
                    offersRotation = standing.offersRotation,
                    kind = Kind.ALREADY_SENT,
                    text = answer?.text,
                    isError = answer?.isError == true,
                    offersSync = true,
                )
            }
            // A button that is off never stands without a word.
            val note = noteOf(standing)
            val isHeld = standing.speaksForEarlierRequest
            val isSent = answer?.isSuccess == true && !isHeld
            // One that may be paid for comes before everything else. A hold says enough beside
            // a rotation that sent nothing.
            val waitsFirst = standing.wait != null && !isSent && answer?.isUnsettled != true
            val lines = if (waitsFirst) {
                listOf(note?.text, answer?.text.takeIf { !isHeld || answer?.offersSync == true })
            } else {
                // The answer to a tap can say it already.
                listOf(answer?.text, note?.text.takeIf { it != null && answer?.text?.contains(it) != true })
            }
            return KeyExchangeRotationState(
                offersRotation = standing.offersRotation,
                kind = if (isSent) Kind.SENT else Kind.MESSAGE,
                text = lines.filterNotNull().joinToString("\n").ifEmpty { null },
                isError = waitsFirst || answer?.isError == true,
                offersSync = note?.control != null || answer?.offersSync == true,
            )
        }

        /** What the contact waits for, or why the wallet says that no rotation can follow. */
        private fun noteOf(standing: ContactStanding): ContactRequestWait? = when {
            standing == ContactStanding.NotReadYet ->
                ContactRequestWait(ContactStanding.NOT_READ_YET_MESSAGE, ContactRequestSync.SYNC_PRIVATE)
            standing is ContactStanding.Settled &&
                standing.latest.rotation == KeyExchangeRotation.REFERENCES_USED_UP ->
                ContactRequestWait(ContactRequestSubmissionOutcome.REQUESTS_USED_UP_MESSAGE, control = null)
            else -> standing.wait
        }
    }
}

/**
 * Gives a contact a new shielded address to pay this identity at: another
 * contact request through a key exchange. Shown for a contact this identity's
 * request went to that way ([ContactRequestAnswers.showsRotation]). Every one is
 * paid for, so it is sent only on this button, after a warning, and never repeated
 * by the app. It runs in [coordinator], past this screen.
 * ← Swift `KeyExchangeRotationSection`.
 */
@Composable
internal fun KeyExchangeRotationSection(
    manager: PlatformWalletManager,
    wallet: ManagedPlatformWallet,
    key: Key,
    contactName: String,
    /** Whether the wallet says that the latest request went through a key exchange. False where it could not say. */
    hasPrivateAddress: Boolean,
    /** [lastPrivateAddressSentAt] */
    lastSentAt: Long?,
    answers: ContactRequestAnswers,
    coordinator: ContactRequestCoordinator,
    hasShielded: Boolean,
    /** A read of the requests runs, whoever started it. */
    isSyncing: Boolean,
    /** Runs every sync that can settle a request to the contact ([settleContactRequests]). */
    onSync: () -> Unit,
) {
    val requests by coordinator.state.collectAsStateWithLifecycle()
    var isConfirming by remember(key) { mutableStateOf(false) }
    // The first proof does not wait for the prover's key then.
    rememberProverReady(active = hasShielded && isConfirming)

    fun rotate() {
        // By what is known at the tap: this page may have been in the background
        // while another one paid, and not have drawn that yet.
        val now = coordinator.state.value
        if (!KeyExchangeRotationState.of(key, now, answers.standing(key, now)).offersRotation) return
        coordinator.start(key, Request(Kind.ROTATION, contactName)) {
            sendThroughKeyExchange(
                wallet,
                manager,
                key.identityIdHex.hexToBytes(),
                key.contactIdHex.hexToBytes(),
                KeyExchangeRequestIntent.ROTATION,
            )
        }
    }

    KeyExchangeRotationContent(
        contactName = contactName,
        hasPrivateAddress = hasPrivateAddress,
        lastSentAt = lastSentAt,
        state = KeyExchangeRotationState.of(key, requests, answers.standing(key, requests)),
        isSyncing = isSyncing,
        onSync = onSync,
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
    state: KeyExchangeRotationState,
    isSyncing: Boolean,
    onSync: () -> Unit,
    isConfirming: Boolean,
    onAsk: (Boolean) -> Unit,
    onRotate: () -> Unit,
) {
    val canSend = state.offersRotation
    val isRotating = state.isRotating
    val answer = state.text?.takeIf { state.kind != KeyExchangeRotationState.Kind.RUNNING }
    val answerInView = remember { BringIntoViewRequester() }
    val answerAndButtonInView = remember { BringIntoViewRequester() }
    // A hold that was there when the page opened answers nothing, so the page
    // stays where it is until a rotation or a sync was started or ran here.
    var hasRun by remember { mutableStateOf(false) }
    LaunchedEffect(answer, isRotating, isSyncing) {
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
            state.text?.let { text ->
                Text(
                    text,
                    style = MaterialTheme.typography.bodySmall,
                    color = when {
                        state.isError -> MaterialTheme.colorScheme.error
                        answer == null -> MaterialTheme.colorScheme.onSurfaceVariant
                        else -> Color.Unspecified
                    },
                    modifier = Modifier
                        .bringIntoViewRequester(answerInView)
                        .testTag("dashpay.detail.rotate.${state.kind.tag}"),
                )
            }
            if (state.offersSync) {
                val sync = ContactRequestSync.SYNC_PRIVATE
                TextButton(
                    onClick = {
                        hasRun = true
                        onSync()
                    },
                    enabled = !isSyncing,
                    modifier = Modifier.testTag("dashpay.detail.rotate.sync"),
                ) { Text(if (isSyncing) sync.runningTitle else sync.title) }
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
