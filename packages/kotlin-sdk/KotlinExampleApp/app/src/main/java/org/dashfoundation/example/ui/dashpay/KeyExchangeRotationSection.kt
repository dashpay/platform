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
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.wallet.KeyExchangeRequestIntent
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.dashpay.KeyExchangeRequestCoordinator.Key
import org.dashfoundation.example.ui.dashpay.KeyExchangeRequestCoordinator.Kind
import org.dashfoundation.example.ui.dashpay.KeyExchangeRequestCoordinator.Request
import org.dashfoundation.example.ui.shielded.rememberProverReady
import org.dashfoundation.example.util.toHex

internal const val ROTATION_SENT_MESSAGE =
    "Sent. Once they read it, this contact pays you at the new address."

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
    coordinator: KeyExchangeRequestCoordinator,
    hasShielded: Boolean,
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
    val syncing by manager.dashPaySyncIsSyncing.collectAsStateWithLifecycle()
    LaunchedEffect(key, wallet, requests.ends, syncing, holdsReadVersion) {
        val readAfter = requests.ends
        val readiness = privateContactReadiness(wallet, identityId)
        holdsRead = requests.markOutcomes(holdsRead, identityHex, holdsReadAfter)
            .withReadiness(readiness?.readiness, readiness?.restoreFailure)
            .recorded(contactRequestHolds(wallet, identityId, listOf(contactId)), listOf(contactHex))
        holdsReadAfter = readAfter
    }
    // The first proof does not wait for the prover's key then.
    rememberProverReady(active = hasShielded && isConfirming)

    fun rotate() {
        // By what is known at the tap: this page may have been in the background
        // while another one paid, and not have drawn that yet.
        val now = coordinator.state.value
        if (!now.offersRotation(key, holdsRead.during(now.busyContacts(identityHex, holdsReadAfter)))) return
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
        canSend = requests.offersRotation(key, holds),
        isRotating = isRotating,
        isSent = rotation == KeyExchangeRequestEnd.Sent,
        notice = requests.rotationNotice(key, holds, syncNotice),
        isSyncing = isSyncing,
        onSync = { syncRequests() },
        isConfirming = isConfirming,
        onAsk = { isConfirming = it },
        onRotate = { rotate() },
    )
}

/** What [KeyExchangeRotationSection] shows, with the question before each payment. */
@Composable
internal fun KeyExchangeRotationContent(
    contactName: String,
    canSend: Boolean,
    isRotating: Boolean,
    /** The last rotation was sent. */
    isSent: Boolean,
    notice: RotationNotice,
    isSyncing: Boolean,
    onSync: () -> Unit,
    isConfirming: Boolean,
    onAsk: (Boolean) -> Unit,
    onRotate: () -> Unit,
) {
    FormSection(title = "Private address") {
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
        if (notice.text != null) {
            Text(
                notice.text,
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.tertiary,
                modifier = Modifier.testTag("dashpay.detail.rotate.message"),
            )
        } else if (isSent) {
            Text(
                ROTATION_SENT_MESSAGE,
                style = MaterialTheme.typography.bodySmall,
                modifier = Modifier.testTag("dashpay.detail.rotate.sent"),
            )
        }
        if (notice.offersSync) {
            TextButton(
                onClick = onSync,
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
