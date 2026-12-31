package org.dashfoundation.example.ui.dashpay

import android.util.Log
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.Send
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.navigation.NavHostController
import java.text.DateFormat
import java.util.Date
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.persistence.entities.DashpayPaymentEntity
import org.dashfoundation.dashsdk.tokens.ContactInfoPublishOutcome
import org.dashfoundation.dashsdk.wallet.LatestContactRequest
import org.dashfoundation.dashsdk.wallet.ReceivedShieldedPayment
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.di.LocalAppState
import org.dashfoundation.example.navigation.DashPaySendShieldedTip
import org.dashfoundation.example.navigation.SendTransaction
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.GatedBottomSheet
import org.dashfoundation.example.ui.components.LabeledContent
import org.dashfoundation.example.ui.components.LocalFieldEditor
import org.dashfoundation.example.ui.components.ScreenLeftEffect
import org.dashfoundation.example.ui.components.collectEachAsStateWithLifecycle
import org.dashfoundation.example.ui.shielded.ContactPayment
import org.dashfoundation.example.ui.shielded.NEEDS_OTHERS_NOTE
import org.dashfoundation.example.ui.shielded.ReceivedPaymentsRead
import org.dashfoundation.example.ui.shielded.SENT_PRIVATELY_NOTE
import org.dashfoundation.example.ui.shielded.contactPayments
import org.dashfoundation.example.ui.shielded.rememberReceivedPayments
import org.dashfoundation.example.ui.theme.appStatusColors
import org.dashfoundation.example.ui.wallet.formatCreditsExact
import org.dashfoundation.example.util.Base58
import org.dashfoundation.example.util.formatDuffs
import org.dashfoundation.example.util.hexToBytes
import org.dashfoundation.example.util.toHex

/**
 * One contact's detail — port of `ContactDetailView.swift`: profile header,
 * Send Dash (via [SendDashPayPaymentSheet]), Room-driven payment history
 * (Rust stores it again for `refreshDashPayPayments`), and the
 * device-synced alias / note / hide controls backed by
 * `dashpay.setContactInfo` — surfacing the DIP-15 deferred / watch-only
 * publish outcomes as notices.
 *
 * A contact this identity's request went to through a key exchange can be given
 * a new shielded address ([KeyExchangeRotationSection]), and one whose latest
 * request carries a private address can be paid there ([PayPrivatelySection]).
 *
 * Below the header, the contact's last known payment addresses from its
 * cached profile row (`DashPayPublishedPaymentAddressesSection`, hidden when
 * the contact publishes none, noting they may have changed since), as
 * `ContactDetailView.swift` shows them.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ContactDetailScreen(
    identityIdHex: String,
    contactIdHex: String,
    navController: NavHostController,
) {
    val container = LocalAppContainer.current
    val appState = LocalAppState.current
    val scope = rememberCoroutineScope()
    val idBytes = remember(identityIdHex) { identityIdHex.hexToBytes() }
    val contactBytes = remember(contactIdHex) { contactIdHex.hexToBytes() }

    val network by appState.currentNetwork.collectAsStateWithLifecycle()
    val manager by container.walletManagerStore.activeManager.collectAsStateWithLifecycle()
    val metaStore = container.dashPayContactMetaStore
    val metaVersion by metaStore.version.collectAsStateWithLifecycle()

    val identity by remember(idBytes) {
        container.database.identityDao().observeByIdentityId(idBytes)
    }.collectEachAsStateWithLifecycle(initialValue = null)
    val walletId = identity?.walletId

    val allRows by remember(idBytes) {
        container.database.dashpayDao().observeContactRequests(idBytes)
    }.collectAsStateWithLifecycle(emptyList())
    val pairRows = remember(allRows, contactBytes) {
        allRows.filter { it.contactIdentityId.contentEquals(contactBytes) }
    }
    val contactProfile by remember(idBytes, contactBytes) {
        container.database.dashpayDao().observeContactProfile(idBytes, contactBytes)
    }.collectAsStateWithLifecycle(initialValue = null)
    // A contact that is another identity of this same wallet is not kept in
    // the contact-profile cache (the wallet's own copy is authoritative, and
    // a row cached before the identity joined the wallet is no longer
    // refreshed); its profile is that identity's own profile row.
    val contactOwnProfileRow by remember(contactBytes) {
        container.database.dashpayDao().observeProfileByIdentity(contactBytes)
    }.collectAsStateWithLifecycle(initialValue = null)
    val contactIdentity by remember(contactBytes) {
        container.database.identityDao().observeByIdentityId(contactBytes)
    }.collectEachAsStateWithLifecycle(initialValue = null)
    val contactIsSameWallet = walletId != null &&
        contactIdentity?.walletId?.contentEquals(walletId) == true
    val payments by remember(idBytes, contactBytes) {
        container.database.dashpayDao().observePayments(idBytes, contactBytes)
    }.collectAsStateWithLifecycle(emptyList())

    val channelBroken = pairRows.any { it.paymentChannelBroken }
    val localAlias = pairRows.firstNotNullOfOrNull { it.contactAlias }
    val localNote = pairRows.firstNotNullOfOrNull { it.contactNote }
    val contactAccountLabel = pairRows.firstOrNull { !it.isOutgoing }?.contactAccountLabel
    val isHidden = pairRows.any { it.contactHidden }
    val dpnsHint = remember(metaVersion, network) { metaStore.dpnsHint(network, idBytes, contactBytes) }
    val displayName = dashPayContactDisplayName(
        contactId = contactBytes,
        alias = localAlias,
        profileDisplayName = contactProfile?.displayName,
        dpnsLabel = dpnsHint,
    )

    var showPaymentSheet by remember { mutableStateOf(false) }
    var aliasEditorOpen by remember { mutableStateOf(false) }
    var noteEditorOpen by remember { mutableStateOf(false) }
    var isRefreshingPayments by remember { mutableStateOf(false) }
    var paymentsError by remember { mutableStateOf<String?>(null) }
    var isSavingContactInfo by remember { mutableStateOf(false) }
    var contactInfoError by remember { mutableStateOf<String?>(null) }
    var publishNotice by remember { mutableStateOf<String?>(null) }

    fun refreshPayments() {
        val m = manager ?: return
        val wid = walletId ?: run { paymentsError = "Identity has no wallet association"; return }
        if (isRefreshingPayments) return
        isRefreshingPayments = true
        paymentsError = null
        scope.launch {
            try {
                m.refreshDashPayPayments(wid, idBytes)
            } catch (e: Exception) {
                paymentsError = "Payment refresh failed: ${e.message ?: "unknown error"}"
            } finally {
                isRefreshingPayments = false
            }
        }
    }

    fun saveContactInfo(alias: String?, note: String?, hidden: Boolean) {
        val m = manager ?: return
        val wid = walletId ?: run { contactInfoError = "No wallet available for this identity"; return }
        val wallet = m.wallet(forWalletId = wid) ?: run {
            contactInfoError = "No wallet available for this identity"
            return
        }
        isSavingContactInfo = true
        contactInfoError = null
        publishNotice = null
        scope.launch {
            try {
                val outcome = wallet.dashpay.setContactInfo(
                    identityId = idBytes,
                    contactId = contactBytes,
                    alias = alias?.ifBlank { null },
                    note = note?.ifBlank { null },
                    displayHidden = hidden,
                    signerHandle = m.signerHandle,
                    coreSignerHandle = m.mnemonicResolverHandle,
                )
                publishNotice = when (outcome) {
                    ContactInfoPublishOutcome.PUBLISHED -> null
                    ContactInfoPublishOutcome.DEFERRED_UNTIL_TWO_CONTACTS ->
                        "Saved on this device. It will sync to your other devices once this " +
                            "identity has two or more contacts."
                    ContactInfoPublishOutcome.SKIPPED_WATCH_ONLY ->
                        "Saved on this device only — this watch-only identity can't publish to Platform."
                }
            } catch (e: Exception) {
                contactInfoError = "Save failed: ${e.message ?: "unknown error"}"
            } finally {
                isSavingContactInfo = false
            }
        }
    }

    // Key on the manager instance + wallet-id availability, NOT Unit:
    // refreshPayments() no-ops until both `manager` and `walletId` are
    // non-null, and the Room identity emits null first (initialValue), so a
    // one-shot LaunchedEffect(Unit) runs the initial refresh too early, skips
    // the refreshDashPayPayments call, and never retries once the
    // wallet association arrives. Re-firing when they become available drives
    // the refresh at the right moment. (Keyed on `walletId != null` rather
    // than the ByteArray so an identity-row re-emit with the same wallet
    // doesn't trigger a redundant refresh.)
    LaunchedEffect(manager, walletId != null) {
        if (manager != null && walletId != null) refreshPayments()
    }
    val syncingFlow = remember(manager) { manager?.dashPaySyncIsSyncing ?: MutableStateFlow(false) }
    val isSyncing by syncingFlow.collectAsStateWithLifecycle(false)
    LaunchedEffect(isSyncing) { if (!isSyncing) refreshPayments() }

    // How the wallet says that the requests between the two stand. What the page shows of the
    // past keeps its last answer where a later question fails.
    val contactWallet = remember(manager, walletId) {
        walletId?.let { manager?.wallet(forWalletId = it) }
    }
    val pairKey = remember(identityIdHex, contactIdHex) { ContactRequestCoordinator.Key(identityIdHex, contactIdHex) }
    val answers = rememberContactRequestAnswers(if (contactWallet == null) emptyList() else listOf(pairKey), manager) {
        contactWallet
    }
    val latestKnown = answers.lastKnown(pairKey)
    val sentThroughKeyExchange = latestKnown?.isSentThroughKeyExchange == true
    ScreenLeftEffect(navController) { container.contactRequestCoordinator.leftContactPage(pairKey) }
    val isShieldedBound by container.shieldedService.isBound.collectAsStateWithLifecycle()

    // How the contact can be paid: whether its latest request came through a key
    // exchange, and so gives no Core address, and whether it carries a private
    // one. The wallet stores both. A newer request never gives a Core address
    // either, but it can give another private one, so that one counts only once
    // the requests were read since the start. Looked at again when a read or a sync
    // ends, when a stored row changes and when the wallet's answer above does. While the wallet cannot say, the private
    // payment is not offered, and the line of the Core one keeps the last answer.
    val reads by container.contactRequestReads.state.collectAsStateWithLifecycle()
    val requestsRead = identity?.let { reads.of(ContactRequestReads.Key.of(it)) } ?: ContactRequestReadState.NotRead
    var payPrivately by remember(contactWallet, contactIdHex) { mutableStateOf<PayPrivatelyState?>(null) }
    LaunchedEffect(contactWallet, contactIdHex, isSyncing, pairRows, requestsRead, isShieldedBound, latestKnown) {
        val wallet = contactWallet ?: return@LaunchedEffect
        try {
            val latest = latestContactRequests(manager, wallet, idBytes, contactBytes)
            payPrivately =
                PayPrivatelyState.of(requestsRead, latest, wallet.dashpay.privateContact(idBytes, contactBytes))
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            Log.w("DashPay", "Could not read how a contact can be paid", e)
        }
    }
    val nameInText = dashPayContactNameInText(
        contactId = contactBytes,
        alias = localAlias,
        profileDisplayName = contactProfile?.displayName,
        dpnsLabel = dpnsHint,
    )

    // The private payments, read again when a shielded sync ends or the contact
    // requests, which tell whose address each was paid to, were read further
    val shieldedSyncs by remember {
        container.shieldedService.state.map { it.syncCountSinceLaunch }.distinctUntilChanged()
    }.collectAsStateWithLifecycle(initialValue = 0)
    var privatePaymentReads by remember { mutableIntStateOf(0) }
    val received = rememberReceivedPayments(
        manager.takeIf { container.shieldedService.isAvailable }, walletId, identityIdHex,
        shieldedSyncs, isSyncing, requestsRead, isShieldedBound, privatePaymentReads,
    )
    val allPayments = remember(payments, received, contactIdHex) {
        contactPayments(payments, received.received, contactBytes)
    }

    var paymentSending by remember { mutableStateOf(false) }

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text(displayName) },
                navigationIcon = {
                    IconButton(onClick = { navController.popBackStack() }) {
                        Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back")
                    }
                },
            )
        },
    ) { padding ->
        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(padding)
                .verticalScroll(rememberScrollState())
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            // Header
            FormSection {
                Row(
                    modifier = Modifier.fillMaxWidth().padding(vertical = 4.dp),
                    horizontalArrangement = Arrangement.spacedBy(14.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    DashPayAvatar(contactProfile?.avatarUrl, displayName, size = 56.dp)
                    Column(Modifier.weight(1f)) {
                        Text(displayName, style = MaterialTheme.typography.titleLarge)
                        dpnsHint?.let {
                            Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                        }
                        Text(
                            Base58.encode(contactBytes).take(20) + "…",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        contactProfile?.publicMessage?.trim()?.takeIf { it.isNotEmpty() }?.let {
                            Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 2)
                        }
                    }
                }
                localNote?.let { LabeledContent("Note", it) }
                contactAccountLabel?.let { LabeledContent("Their account", it) }
            }

            // Rendered for the identity's own network, never the selected
            // one: a route restored after a network switch still names the
            // old network's identities, and the stored Core and Platform
            // bytes carry no network, so another network would render them
            // as addresses the contact never published there. Rows of
            // another network are not shown.
            val identityNetworkRaw = identity?.networkRaw
            DashPayPublishedPaymentAddressesSection(
                profile = if (contactIsSameWallet) {
                    contactOwnProfileRow?.takeIf { it.networkRaw == identityNetworkRaw }?.toDashPayProfile()
                } else {
                    contactProfile?.takeIf { it.networkRaw == identityNetworkRaw }?.toDashPayProfile()
                },
                network = identityNetworkRaw?.let { raw -> Network.entries.firstOrNull { it.ffiValue == raw } },
                identifierPrefix = "dashpay.contact.paymentAddress",
                showsUnpublished = false,
                isLastKnown = true,
            )

            // Send
            FormSection {
                SendDashEntry(
                    receivedThroughKeyExchange = latestKnown?.let { it.received == LatestContactRequest.KEY_EXCHANGE },
                    payPrivately = payPrivately.takeIf { container.shieldedService.isAvailable },
                    isEnabled = !channelBroken,
                    onSend = { showPaymentSheet = true },
                )
                if (container.shieldedService.isAvailable) {
                    // The wallet refuses the tip if the contact's saved name
                    // now belongs to another identity (contactIdentityId).
                    val tipUsername = dpnsHint
                    ListItem(
                        modifier = Modifier
                            .fillMaxWidth()
                            .clickable(enabled = tipUsername != null) {
                                if (tipUsername != null) {
                                    navController.navigate(
                                        DashPaySendShieldedTip(identityIdHex, contactIdHex, tipUsername),
                                    )
                                }
                            }
                            .testTag("dashpay.tip.contactEntry"),
                        leadingContent = { Icon(Icons.AutoMirrored.Filled.Send, contentDescription = null) },
                        headlineContent = {
                            Text(
                                "Send Shielded Tip",
                                color = if (tipUsername == null) {
                                    MaterialTheme.colorScheme.onSurfaceVariant
                                } else {
                                    MaterialTheme.colorScheme.onSurface
                                },
                            )
                        },
                        supportingContent = if (tipUsername == null) {
                            {
                                Text(
                                    ShieldedTipMessages.NO_USERNAME,
                                    style = MaterialTheme.typography.bodySmall,
                                    modifier = Modifier.testTag("dashpay.tip.contactNoUsername"),
                                )
                            }
                        } else {
                            null
                        },
                    )
                }
                if (channelBroken) {
                    Text(
                        "Payment channel broken — ask the contact to send you another request: Add Contact, Send Request, and Send again if it was sent already",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.tertiary,
                    )
                }
            }

            if (contactWallet != null && container.shieldedService.isAvailable) {
                PayPrivatelySection(
                    payPrivately,
                    onPay = {
                        navController.navigate(
                            SendTransaction(contactWallet.walletIdHex, identityIdHex, contactIdHex, nameInText),
                        )
                    },
                    onRead = { scope.launch { identity?.let { container.refreshContactRequests(it, manager) } } },
                )
            }

            // Another request through a key exchange follows one that went that
            // way, so it is offered only then.
            val hasSentRequest = pairRows.any { it.isOutgoing && it.contactIdentityId.contentEquals(contactBytes) }
            val hasShielded = container.shieldedService.isAvailable
            if (contactWallet != null && answers.showsRotation(pairKey, hasSentRequest, hasShielded)) {
                KeyExchangeRotationSection(
                    manager = manager!!,
                    wallet = contactWallet,
                    key = pairKey,
                    contactName = nameInText,
                    hasPrivateAddress = sentThroughKeyExchange,
                    lastSentAt = lastPrivateAddressSentAt(pairRows, contactBytes, sentThroughKeyExchange),
                    answers = answers,
                    coordinator = container.contactRequestCoordinator,
                    hasShielded = hasShielded,
                    isSyncing = requestsRead == ContactRequestReadState.Reading,
                    onSync = {
                        identity?.let {
                            scope.launch {
                                container.settleContactRequests(
                                    it,
                                    manager,
                                    listOf(pairKey),
                                    ContactRequestCoordinator.Place.CONTACT_PAGE,
                                )
                            }
                        }
                    },
                )
            }

            // Payments
            FormSection(title = "Payments (${allPayments.size})") {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.End,
                ) {
                    IconButton(
                        onClick = {
                            refreshPayments()
                            privatePaymentReads++
                        },
                        enabled = !isRefreshingPayments,
                        modifier = Modifier.testTag("dashpay.detail.refreshPayments"),
                    ) {
                        if (isRefreshingPayments) {
                            CircularProgressIndicator(modifier = Modifier.size(20.dp), strokeWidth = 2.dp)
                        } else {
                            Icon(Icons.Default.Refresh, contentDescription = "Refresh payments")
                        }
                    }
                }
                if (allPayments.isEmpty()) {
                    // Not said while a private one can be missing, which the note below says
                    val isAll = !container.shieldedService.isAvailable || received.hasEveryPayment
                    if (isRefreshingPayments || isAll) {
                        Text(
                            if (isRefreshingPayments) "Loading payments…" else "No payments yet",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                } else {
                    allPayments.forEach { payment ->
                        when (payment) {
                            is ContactPayment.Core -> PaymentHistoryRow(payment.payment)
                            is ContactPayment.Private -> PrivatePaymentRow(payment.payment)
                        }
                    }
                }
                if (container.shieldedService.isAvailable) {
                    PrivatePaymentsNotes(
                        received,
                        payPrivately,
                        requestsRead,
                        onRead = { scope.launch { identity?.let { container.refreshContactRequests(it, manager) } } },
                    )
                }
                paymentsError?.let {
                    Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error)
                }
            }

            // Local settings
            FormSection(title = "Contact settings") {
                ListItem(
                    modifier = Modifier.fillMaxWidth().clickable { aliasEditorOpen = true }.testTag("dashpay.detail.aliasEdit"),
                    headlineContent = { Text("Alias") },
                    trailingContent = { Text(localAlias ?: "None", color = MaterialTheme.colorScheme.onSurfaceVariant) },
                )
                ListItem(
                    modifier = Modifier.fillMaxWidth().clickable { noteEditorOpen = true }.testTag("dashpay.detail.noteEdit"),
                    headlineContent = { Text("Note") },
                    trailingContent = { Text(if (localNote == null) "None" else "Edit", color = MaterialTheme.colorScheme.onSurfaceVariant) },
                )
                Row(
                    modifier = Modifier.fillMaxWidth().padding(vertical = 6.dp),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text("Hide contact")
                    Switch(
                        checked = isHidden,
                        onCheckedChange = { saveContactInfo(localAlias, localNote, it) },
                        enabled = !isSavingContactInfo,
                        modifier = Modifier.testTag("dashpay.detail.hideToggle"),
                    )
                }
                if (isSavingContactInfo) {
                    Text("Saving…", style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                }
                contactInfoError?.let {
                    Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error)
                }
                publishNotice?.let {
                    Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.tertiary)
                }
                Text(
                    "Alias, note and hide are encrypted and synced to your other devices via " +
                        "Platform once this identity has two or more contacts.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }
    }

    if (showPaymentSheet && manager != null && walletId != null) {
        // Block interactive dismissal (swipe / scrim / back) while a send is
        // in flight, so the sheet can't be torn down mid-broadcast (the send
        // itself is also NonCancellable — defense in depth).
        GatedBottomSheet(busy = { paymentSending }, onDismiss = { showPaymentSheet = false }) {
            SendDashPayPaymentSheet(
                manager = manager!!,
                walletId = walletId!!,
                senderIdentityId = idBytes,
                contactId = contactBytes,
                contactDisplayName = displayName,
                contactDpnsName = dpnsHint,
                onSendingChange = { paymentSending = it },
                onSent = { refreshPayments() },
                onClose = { showPaymentSheet = false },
            )
        }
    }

    if (aliasEditorOpen) {
        LocalFieldEditor(
            title = "Alias",
            prompt = "e.g. Mom",
            initialValue = localAlias ?: "",
            identifierPrefix = "dashpay.detail.alias",
            onDismiss = { aliasEditorOpen = false },
            onSave = { value ->
                aliasEditorOpen = false
                saveContactInfo(value, localNote, isHidden)
            },
        )
    }
    if (noteEditorOpen) {
        LocalFieldEditor(
            title = "Note",
            prompt = "Anything to remember about this contact",
            initialValue = localNote ?: "",
            identifierPrefix = "dashpay.detail.note",
            onDismiss = { noteEditorOpen = false },
            onSave = { value ->
                noteEditorOpen = false
                saveContactInfo(localAlias, value, isHidden)
            },
        )
    }
}

@Composable
private fun PaymentHistoryRow(payment: DashpayPaymentEntity) {
    val sent = payment.directionRaw == 0
    Row(
        modifier = Modifier.fillMaxWidth().padding(vertical = 2.dp),
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            Text(
                if (sent) "Sent" else "Received",
                style = MaterialTheme.typography.bodyMedium,
                fontWeight = FontWeight.Medium,
            )
            Text(
                payment.txid.take(16) + "…",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            payment.memo?.takeIf { it.isNotEmpty() }?.let {
                Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1)
            }
        }
        Column(horizontalAlignment = Alignment.End) {
            Text(formatDuffs(payment.amountDuffs), style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.SemiBold)
            Text(
                statusLabel(payment.statusRaw),
                style = MaterialTheme.typography.bodySmall,
                color = statusColor(payment.statusRaw),
            )
        }
    }
}

/** A payment to the private address this contact was given. */
@Composable
internal fun PrivatePaymentRow(payment: ReceivedShieldedPayment) {
    Row(
        modifier = Modifier.fillMaxWidth().padding(vertical = 2.dp).testTag("dashpay.detail.privatePayment"),
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            Text(
                "Received privately",
                style = MaterialTheme.typography.bodyMedium,
                fontWeight = FontWeight.Medium,
            )
            Text(
                payment.firstSeenMs?.let { "Seen ${DateFormat.getDateTimeInstance().format(Date(it))}" }
                    ?: "Date not known",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            if (payment.needsOthersToSpend && !payment.isSpent) {
                Text(
                    NEEDS_OTHERS_NOTE,
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.testTag("dashpay.detail.privatePayment.belowFee"),
                )
            }
        }
        Column(horizontalAlignment = Alignment.End) {
            Text(
                formatCreditsExact(payment.credits),
                style = MaterialTheme.typography.bodyMedium,
                fontWeight = FontWeight.SemiBold,
            )
            // Not said of the others that they are not: a payment that is not settled may be spending one
            if (payment.isSpent) {
                Text(
                    "Spent",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }
    }
}

/**
 * What the list does not have: private payments not read yet or of a contact that is not known, with
 * the read of the contact requests ([requests], [onRead]) that can tell, and those that were sent. The
 * latter is said also while the contact's address was not read since the start: an earlier run can have
 * paid it.
 */
@Composable
internal fun PrivatePaymentsNotes(
    received: ReceivedPaymentsRead,
    payPrivately: PayPrivatelyState?,
    requests: ContactRequestReadState,
    onRead: () -> Unit,
) {
    received.busyText?.let {
        Text(
            it,
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.testTag("dashpay.detail.privatePayments.busy"),
        )
    }
    received.note?.let {
        Text(
            it,
            style = MaterialTheme.typography.bodySmall,
            color = if (received.failure != null) {
                MaterialTheme.colorScheme.error
            } else {
                MaterialTheme.colorScheme.onSurfaceVariant
            },
            modifier = Modifier.testTag("dashpay.detail.privatePayments.note"),
        )
    }
    if (received.missesAContact) ReadRequestsButton(requests, onRead, "dashpay.detail.privatePayments.readRequests")
    if (payPrivately is PayPrivatelyState.Payable || payPrivately is PayPrivatelyState.NotRead) {
        Text(
            SENT_PRIVATELY_NOTE,
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.testTag("dashpay.detail.sentPrivatelyNote"),
        )
    }
}

/** Offers the read of the contact requests, where it was not made or did not go to the end. */
@Composable
internal fun ReadRequestsButton(requests: ContactRequestReadState, onRead: () -> Unit, testTag: String) {
    requests.control(isListEmpty = true)?.let {
        TextButton(onClick = onRead, modifier = Modifier.testTag(testTag)) { Text(it) }
    }
}

@Composable
private fun statusColor(statusRaw: Int) = when (statusRaw) {
    1 -> appStatusColors.success
    2 -> MaterialTheme.colorScheme.error
    else -> MaterialTheme.colorScheme.tertiary
}

private fun statusLabel(statusRaw: Int) = when (statusRaw) {
    1 -> "Confirmed"
    2 -> "Failed"
    else -> "Pending"
}
