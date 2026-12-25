package org.dashfoundation.example.ui.dashpay

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Clear
import androidx.compose.material.icons.filled.QrCodeScanner
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.navigation.NavHostController
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.tokens.Dashpay
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.di.LocalAppState
import org.dashfoundation.example.navigation.QrScanner
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.SubmitButton
import org.dashfoundation.example.ui.components.collectEachAsStateWithLifecycle
import org.dashfoundation.example.util.Base58
import org.dashfoundation.example.util.hexToBytes
import org.dashfoundation.example.util.toHex

private enum class AddMode { DPNS, IDENTITY_ID }

private sealed interface SearchState {
    data object Idle : SearchState
    data object Searching : SearchState
    data object NotFound : SearchState
    data class Found(val results: List<DpnsSearchResult>) : SearchState
}

/**
 * Add-a-contact form (port of `AddContactView.swift`). Two entry modes:
 * DPNS username (300 ms-debounced live prefix search) and a pasted base58
 * identity id (inline 32-byte validation). A resolved target renders a
 * preview card that gates Send; sending a request the target already sent
 * *you* surfaces a collision dialog (Accept vs Continue anyway). A QR entry
 * scans a DIP-15 auto-accept code and sends the request it describes.
 *
 * The screen reads `Dashpay.contactRequestRoute` on open, for each recipient
 * and again before submitting: on `CLASSICAL` it offers the "Send privately" switch
 * (`sendPrivateContactRequest`, and private collision replies via
 * [CollisionAccept]); on `KEY_EXCHANGE` it hides the switch, shows a note
 * (`dashpay.addContact.keyExchangeNote`), and routes Send, QR scan and
 * collision accept through key exchange contact requests; on
 * `KEY_EXCHANGE_KEYS_MISSING` or a failed route lookup it disables sending.
 *
 * Deviation from Swift: the DPNS hint recorded on success is written to the
 * device-local meta store directly here (Swift funnels it through the tab's
 * `onSent`); the cross-screen optimistic-send overlay is not reproduced.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AddContactScreen(identityIdHex: String, navController: NavHostController) {
    val container = LocalAppContainer.current
    val appState = LocalAppState.current
    val scope = rememberCoroutineScope()
    val idBytes = remember(identityIdHex) { identityIdHex.hexToBytes() }

    val network by appState.currentNetwork.collectAsStateWithLifecycle()
    val manager by container.walletManagerStore.activeManager.collectAsStateWithLifecycle()
    val metaStore = container.dashPayContactMetaStore

    val identity by remember(idBytes) {
        container.database.identityDao().observeByIdentityId(idBytes)
    }.collectEachAsStateWithLifecycle(initialValue = null)
    val walletId = identity?.walletId
    val wallet = remember(manager, walletId) {
        walletId?.let { manager?.wallet(forWalletId = it) }
    }

    var mode by remember { mutableStateOf(AddMode.DPNS) }
    var searchText by remember { mutableStateOf("") }
    var searchState by remember { mutableStateOf<SearchState>(SearchState.Idle) }
    var selectedResult by remember { mutableStateOf<DpnsSearchResult?>(null) }
    var idText by remember { mutableStateOf("") }
    var accountLabel by remember { mutableStateOf("") }
    // Send a private contact request (classical route): paid from the
    // wallet's shielded balance, so nothing on chain names either side.
    // Hidden on the key exchange route, which is always private.
    var sendPrivately by remember { mutableStateOf(false) }
    var routeState by remember(wallet, idBytes) {
        mutableStateOf<ContactRequestRouteState>(ContactRequestRouteState.Loading)
    }
    var routeLoadVersion by remember { mutableStateOf(0) }
    var isSending by remember { mutableStateOf(false) }
    var errorMessage by remember { mutableStateOf<String?>(null) }
    // Set when a private send or reply may have gone through (its result
    // could not be confirmed): the screen only offers to close, never to
    // submit again, as the send screen does for an unconfirmed spend.
    var unconfirmedNotice by remember { mutableStateOf<String?>(null) }
    // Whether the wallet holds the pair with the resolved recipient for a
    // private request, as a send decides it (in flight, paid and not yet
    // read back, or kept by the shielded store's journal until the payment is
    // proven never to land), or for a public request awaiting its outcome
    // (`contactRequestHolds`). While it does, Send and the collision accept
    // are off and the screen offers the sync that settles it: the private
    // one, which reads a landed request back, or the DashPay one, which
    // settles a public request. Read from the wallet, so reopening this
    // screen keeps it. A failed read keeps them off until a read succeeds.
    var recipientPending by remember { mutableStateOf(PrivateRepliesPendingSnapshot()) }
    // Why the shielded store could not be opened, as last read with the
    // pending state; null when it is open.
    var shieldedStoreFailure by remember { mutableStateOf<String?>(null) }
    var isSyncingPrivate by remember { mutableStateOf(false) }
    // A DashPay sync the screen started is running.
    var isCheckingPublic by remember { mutableStateOf(false) }
    var pendingReadVersion by remember { mutableStateOf(0) }
    // The automatic refreshes made since the wallet's private payments were
    // last read restored (`PrivatePaymentsRecovery.recheckDelayMs`).
    var readinessRechecks by remember { mutableStateOf(0) }
    // The submission the collision dialog asks about, as fixed at the tap.
    var collisionSubmission by remember { mutableStateOf<ContactRequestSubmission?>(null) }
    var previewProfile by remember { mutableStateOf<DashPayProfile?>(null) }

    val parsedIdentityId = remember(idText) { Base58.decodeIdentifier(idText) }
    val resolvedRecipient: ByteArray? = when (mode) {
        AddMode.DPNS -> selectedResult?.identityId
        AddMode.IDENTITY_ID -> parsedIdentityId
    }
    val loadedRoute = (routeState as? ContactRequestRouteState.Loaded)?.route
    val isClassicalRoute = loadedRoute == Dashpay.ContactRequestRoute.CLASSICAL
    val isKeyExchangeRoute = loadedRoute == Dashpay.ContactRequestRoute.KEY_EXCHANGE
    val routeAllowsSend = isClassicalRoute || isKeyExchangeRoute
    val recipientIsSelf = resolvedRecipient?.contentEquals(idBytes) == true
    val canSend = routeAllowsSend && resolvedRecipient != null && !recipientIsSelf && !isSending &&
        unconfirmedNotice == null && recipientPending.allowsSubmission(resolvedRecipient.toHex())
    val recipientBlocked = resolvedRecipient != null &&
        (
            recipientPending.isRestoringPrivatePayments ||
                recipientPending.isAwaitingOutcome(resolvedRecipient.toHex()) ||
                recipientPending.isKeyExchangePending(resolvedRecipient.toHex()) ||
                recipientPending.isPending(resolvedRecipient.toHex()) ||
                recipientPending.isUnavailable
            )

    val shownRecipientHex by rememberUpdatedState(resolvedRecipient?.toHex())

    // The route to [recipient], shown while they are still the one on the form.
    suspend fun readRoute(
        w: ManagedPlatformWallet,
        recipient: ByteArray?,
    ): Dashpay.ContactRequestRoute? = try {
        val route = w.dashpay.contactRequestRoute(idBytes, recipient)
        if (recipient?.toHex() == shownRecipientHex) {
            routeState = ContactRequestRouteState.Loaded(route)
        }
        route
    } catch (e: CancellationException) {
        throw e
    } catch (e: Exception) {
        val message = e.message ?: "Could not check how this contact request is sent."
        if (recipient?.toHex() == shownRecipientHex) {
            routeState = ContactRequestRouteState.Failed(message)
        } else {
            errorMessage = message
        }
        null
    }

    LaunchedEffect(wallet, idBytes, resolvedRecipient?.toHex(), routeLoadVersion) {
        routeState = ContactRequestRouteState.Loading
        wallet?.let { readRoute(it, resolvedRecipient) }
    }

    // Scan-to-send: consume the QR string handed back by the scanner screen
    // (the house pattern — observe the saved-state flow, then null it out).
    val savedStateHandle = navController.currentBackStackEntry?.savedStateHandle
    LaunchedEffect(savedStateHandle, wallet, manager) {
        savedStateHandle
            ?.getStateFlow<String?>(QrScanner.RESULT_KEY, null)
            ?.collect { raw ->
                if (raw == null) return@collect
                savedStateHandle[QrScanner.RESULT_KEY] = null
                val w = wallet ?: return@collect
                val m = manager ?: return@collect
                isSending = true
                errorMessage = null
                var qrRoute: Dashpay.ContactRequestRoute? = null
                try {
                    // Of the QR's owner, not of the recipient on the form.
                    val route = w.dashpay.contactRequestRouteFromQr(idBytes, raw.trim())
                    qrRoute = route
                    when (route) {
                        Dashpay.ContactRequestRoute.KEY_EXCHANGE_KEYS_MISSING -> {
                            errorMessage = ContactRequestSubmissionOutcome.KEY_EXCHANGE_KEYS_MISSING_MESSAGE
                            return@collect
                        }
                        Dashpay.ContactRequestRoute.CLASSICAL -> {
                            // The classical QR send is public: never with "Send privately" on.
                            if (sendPrivately) {
                                errorMessage =
                                    "A scanned QR sends a public request. Turn off Send privately to use it."
                                return@collect
                            }
                            w.dashpay.sendContactRequestFromQr(
                                senderIdentityId = idBytes,
                                uri = raw.trim(),
                                signerHandle = m.signerHandle,
                                coreSignerHandle = m.mnemonicResolverHandle,
                            ).close()
                        }
                        Dashpay.ContactRequestRoute.KEY_EXCHANGE -> {
                            m.sendKeyExchangeContactRequestFromQr(
                                walletId = w.walletId,
                                senderIdentityId = idBytes,
                                uri = raw.trim(),
                            ).close()
                        }
                    }
                    kickDashPaySync(scope, m)
                    navController.popBackStack()
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    val outcome = ContactRequestSubmissionOutcome.of(e)
                    val unconfirmedText = if (qrRoute == Dashpay.ContactRequestRoute.KEY_EXCHANGE) {
                        ContactRequestSubmissionOutcome.PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE
                    } else {
                        ContactRequestSubmissionOutcome.MAY_HAVE_GONE_THROUGH_MESSAGE
                    }
                    when (outcome) {
                        ContactRequestSubmissionOutcome.MayHaveGoneThrough -> {
                            kickDashPaySync(scope, m)
                            unconfirmedNotice = unconfirmedText
                        }
                        ContactRequestSubmissionOutcome.KeyExchangePending -> {
                            errorMessage = ContactRequestSubmissionOutcome.KEY_EXCHANGE_PENDING_MESSAGE
                        }
                        ContactRequestSubmissionOutcome.PrivateRequestPending -> {
                            if (e is DashSdkError && e.delivery == PaymentDelivery.MAYBE_SENT) {
                                kickDashPaySync(scope, m)
                                unconfirmedNotice = unconfirmedText
                            } else {
                                errorMessage = ContactRequestSubmissionOutcome.PRIVATE_REQUEST_PENDING_MESSAGE
                            }
                        }
                        ContactRequestSubmissionOutcome.PublicRequestUnconfirmed -> {
                            kickDashPaySync(scope, m)
                            errorMessage = ContactRequestSubmissionOutcome.PUBLIC_REQUEST_UNCONFIRMED_MESSAGE
                        }
                        ContactRequestSubmissionOutcome.PrivatePaymentsNotRestored -> {
                            errorMessage = ContactRequestSubmissionOutcome.SETTING_UP_PRIVATE_PAYMENTS_MESSAGE
                        }
                        ContactRequestSubmissionOutcome.PrivateStoreNotRead -> {
                            errorMessage = ContactRequestSubmissionOutcome.PRIVATE_STORE_NOT_READ_MESSAGE
                        }
                        is ContactRequestSubmissionOutcome.Failed -> {
                            errorMessage = "QR request failed: ${outcome.message}"
                        }
                    }
                } finally {
                    isSending = false
                }
            }
    }

    // Debounced (~300 ms) DPNS prefix search. Re-keying on searchText cancels
    // the prior lookup for free; min 2 chars.
    LaunchedEffect(searchText) {
        selectedResult = null
        val trimmed = searchText.trim()
        if (trimmed.length < 2) {
            searchState = SearchState.Idle
            return@LaunchedEffect
        }
        delay(300)
        val w = wallet
        if (w == null) {
            searchState = SearchState.Idle
            errorMessage = "No wallet available for this identity"
            return@LaunchedEffect
        }
        searchState = SearchState.Searching
        try {
            val results = parseDpnsSearchResults(w.dashpay.searchDpnsNames(trimmed, 10))
            searchState = if (results.isEmpty()) SearchState.NotFound else SearchState.Found(results)
        } catch (e: Exception) {
            searchState = SearchState.Idle
            errorMessage = "Search failed: ${e.message ?: "unknown error"}"
        }
    }

    // Cache-only profile for the preview card (local read; most unknown
    // identities won't have one).
    val recipientHex = resolvedRecipient?.toHex()
    LaunchedEffect(recipientHex, wallet, pendingReadVersion) {
        val contactIds = listOfNotNull(resolvedRecipient)
        // Recovery first: the readiness shown is read after the wallet was
        // asked to retry a restoration its payments still wait for.
        val refreshed = PrivatePaymentsRecovery.refresh(
            lastReadiness = recipientPending.readiness,
            storeFailure = container.shieldedStoreFailure.value,
            readReadiness = { privateContactReadiness(wallet, idBytes) },
            configureAgain = { container.configureShieldedStoreAgain() },
        )
        shieldedStoreFailure = refreshed.storeFailure
        val pendingRead = contactRequestHolds(wallet, idBytes, contactIds)
        recipientPending = recipientPending
            .withReadiness(refreshed.read?.readiness, refreshed.read?.restoreFailure)
            .recorded(pendingRead, contactIds.map { it.toHex() })
        // While the payments stay unrestored, refresh again after a pause, for
        // as long as the screen is shown: a restoration the wallet deferred
        // behind a busy store completes later and changes no key of this
        // effect (neither a bind nor a DashPay sync ends for it).
        if (PrivatePaymentsRecovery.waitForRecheck(recipientPending.readiness, readinessRechecks)) {
            readinessRechecks++
            pendingReadVersion++
        } else if (recipientPending.readiness?.privatePaymentsRestored == true) {
            readinessRechecks = 0
        }
    }
    // Binding the shielded account restores the wallet's private payments:
    // read the readiness again then.
    LaunchedEffect(container.shieldedService) {
        container.shieldedService.isBound.collect { pendingReadVersion++ }
    }
    // A deferred restoration runs once the shielded scan holding the store
    // ends: refresh then too, ahead of the timer.
    LaunchedEffect(container.shieldedService) {
        container.shieldedService.state
            .map { it.isSyncing }
            .distinctUntilChanged()
            .collect { syncing -> if (!syncing) pendingReadVersion++ }
    }
    // A DashPay sync settles a public request awaiting its outcome: read the
    // recipient's holds again when one ends, the background pass included.
    LaunchedEffect(manager) {
        manager?.dashPaySyncIsSyncing?.collect { syncing -> if (!syncing) pendingReadVersion++ }
    }
    LaunchedEffect(recipientHex) {
        val recipient = resolvedRecipient
        val w = wallet
        // The profile is only a preview: one the wallet cannot read (a field
        // holding a NUL, say) leaves the screen without it.
        previewProfile = if (recipient != null && w != null) {
            try {
                parseDashPayProfile(
                    w.dashpay.getContactProfile(idBytes, recipient)
                        ?: w.dashpay.getProfile(recipient),
                )
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                null
            }
        } else {
            null
        }
    }

    /** Send [submission]'s request, reloading the route before submitting. */
    fun send(submission: ContactRequestSubmission) {
        val w = wallet ?: return
        val m = manager ?: return
        val recipient = submission.recipient
        val label = submission.accountLabel
        isSending = true
        errorMessage = null
        scope.launch {
            // Records the DPNS name the recipient was found by, once a request
            // to them went (or may have gone) out.
            fun recordDpnsHint() {
                submission.dpnsLabel?.let { metaStore.setDpnsHint(it, network, idBytes, recipient) }
            }
            var activeSubmission = submission
            try {
                val freshRoute = readRoute(w, recipient) ?: return@launch
                if (freshRoute != submission.route &&
                    freshRoute != Dashpay.ContactRequestRoute.KEY_EXCHANGE_KEYS_MISSING
                ) {
                    errorMessage = ContactRequestSubmissionOutcome.ROUTE_CHANGED_MESSAGE
                    return@launch
                }
                activeSubmission = ContactRequestSubmission(
                    recipient = recipient,
                    sendPrivately = submission.sendPrivately &&
                        freshRoute == Dashpay.ContactRequestRoute.CLASSICAL,
                    accountLabel = label,
                    dpnsLabel = submission.dpnsLabel,
                    route = freshRoute,
                )
                when (freshRoute) {
                    Dashpay.ContactRequestRoute.KEY_EXCHANGE_KEYS_MISSING -> {
                        errorMessage = ContactRequestSubmissionOutcome.KEY_EXCHANGE_KEYS_MISSING_MESSAGE
                        return@launch
                    }
                    Dashpay.ContactRequestRoute.KEY_EXCHANGE -> {
                        m.sendKeyExchangeContactRequest(
                            walletId = w.walletId,
                            senderIdentityId = idBytes,
                            recipientIdentityId = recipient,
                            accountLabel = label,
                        ).close()
                    }
                    Dashpay.ContactRequestRoute.CLASSICAL -> {
                        if (activeSubmission.sendPrivately) {
                            m.sendPrivateContactRequest(
                                walletId = w.walletId,
                                senderIdentityId = idBytes,
                                recipientIdentityId = recipient,
                                accountLabel = label,
                            ).close()
                        } else {
                            w.dashpay.sendContactRequest(
                                senderIdentityId = idBytes,
                                recipientIdentityId = recipient,
                                signerHandle = m.signerHandle,
                                coreSignerHandle = m.mnemonicResolverHandle,
                                accountLabel = label,
                            ).close()
                        }
                    }
                }
                recordDpnsHint()
                kickDashPaySync(scope, m)
                navController.popBackStack()
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                val outcome = ContactRequestSubmissionOutcome.of(e)
                recipientPending = recipientPending.withOutcome(outcome, recipient.toHex())
                when (outcome) {
                    // Nothing was sent on V1, or a V2 request was paid and not
                    // read back yet (MAYBE_SENT).
                    ContactRequestSubmissionOutcome.PrivateRequestPending -> {
                        if (activeSubmission.route == Dashpay.ContactRequestRoute.KEY_EXCHANGE) {
                            if (e is DashSdkError && e.delivery == PaymentDelivery.MAYBE_SENT) {
                                recordDpnsHint()
                                kickDashPaySync(scope, m)
                                unconfirmedNotice = activeSubmission.mayHaveGoneThroughMessage
                            } else {
                                recipientPending = recipientPending.withKeyExchangePending(recipient.toHex())
                            }
                        }
                    }
                    ContactRequestSubmissionOutcome.KeyExchangePending -> Unit
                    // Nothing was sent: the screen shows the wallet setting up
                    // its private payments until its readiness says restored.
                    ContactRequestSubmissionOutcome.PrivatePaymentsNotRestored -> Unit
                    // Nothing was signed: an earlier public request to the
                    // recipient awaits its outcome. The screen shows it being
                    // checked, with the DashPay sync, never a retry.
                    ContactRequestSubmissionOutcome.PublicRequestUnconfirmed -> kickDashPaySync(scope, m)
                    // Nothing was sent and nothing is pending: Send stays on,
                    // and sending again continues the read.
                    ContactRequestSubmissionOutcome.PrivateStoreNotRead ->
                        errorMessage = ContactRequestSubmissionOutcome.PRIVATE_STORE_NOT_READ_MESSAGE
                    // Pending, not failed: the next sync settles it.
                    ContactRequestSubmissionOutcome.MayHaveGoneThrough -> {
                        recordDpnsHint()
                        kickDashPaySync(scope, m)
                        unconfirmedNotice = activeSubmission.mayHaveGoneThroughMessage
                    }
                    is ContactRequestSubmissionOutcome.Failed -> errorMessage = outcome.message
                }
            } finally {
                isSending = false
                pendingReadVersion++
            }
        }
    }

    /**
     * Read the private store and key exchange contact requests, which settles a
     * pending request, then re-read the recipient's pending state: Send comes
     * back once nothing is pending, for the user to try again.
     */
    fun syncPrivateRequests() {
        val w = wallet ?: return
        val m = manager ?: return
        isSyncingPrivate = true
        scope.launch {
            try {
                val privateNotice = syncPrivateContactRequests(w, m)
                val keyExchangeNotice = syncKeyExchangeContactRequests(w, m)
                listOfNotNull(privateNotice, keyExchangeNotice)
                    .joinToString("\n").ifEmpty { null }?.let { errorMessage = it }
                if (keyExchangeNotice == null) {
                    recipientPending = recipientPending.clearKeyExchangePending()
                }
            } finally {
                isSyncingPrivate = false
                pendingReadVersion++
            }
        }
    }

    /**
     * Run a DashPay sync, which settles a public request awaiting its
     * outcome first (attaching to one already running), then re-read the
     * recipient's holds: Send comes back once the wallet frees the pair, and
     * a request found is recorded as sent.
     */
    fun checkPublicRequest() {
        val m = manager ?: return
        isCheckingPublic = true
        scope.launch {
            try {
                attachOrStartSync(m)
            } finally {
                isCheckingPublic = false
                pendingReadVersion++
            }
        }
    }

    /** The collision dialog's accept of the request [submission]'s recipient already sent. */
    fun acceptIncoming(submission: ContactRequestSubmission) {
        val w = wallet ?: return
        val m = manager ?: return
        val recipient = submission.recipient
        // A private request to this contact may be pending in the wallet.
        if (!recipientPending.allowsSubmission(recipient.toHex())) return
        // "Send privately" at the tap is the user's choice of a private
        // request, so it holds for the accept too ([CollisionAccept]).
        val accept = submission.collisionAccept
        isSending = true
        errorMessage = null
        scope.launch {
            try {
                when (
                    acceptIncomingContactRequest(
                        wallet = w,
                        manager = m,
                        ourIdentityId = idBytes,
                        senderId = recipient,
                        accept = accept,
                    )
                ) {
                    AcceptIncomingContactRequestResult.ACCEPTED -> {
                        kickDashPaySync(scope, m)
                        navController.popBackStack()
                    }
                    AcceptIncomingContactRequestResult.NOT_IN_LOCAL_STATE -> {
                        errorMessage = "Their request isn't in local state — pull to refresh and " +
                            "accept it from Requests."
                    }
                    AcceptIncomingContactRequestResult.KEYS_MISSING -> {
                        routeState = ContactRequestRouteState.Loaded(
                            Dashpay.ContactRequestRoute.KEY_EXCHANGE_KEYS_MISSING,
                        )
                        errorMessage = ContactRequestSubmissionOutcome.KEY_EXCHANGE_KEYS_MISSING_MESSAGE
                    }
                }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                val outcome = ContactRequestSubmissionOutcome.of(e)
                recipientPending = recipientPending.withOutcome(outcome, recipient.toHex())
                when (outcome) {
                    ContactRequestSubmissionOutcome.MayHaveGoneThrough -> {
                        // Pending, not failed: the next sync settles it.
                        kickDashPaySync(scope, m)
                        unconfirmedNotice = submission.acceptMayHaveGoneThroughMessage
                    }
                    // Nothing was signed: the screen shows the pair being
                    // checked, with the DashPay sync, never a retry.
                    ContactRequestSubmissionOutcome.PublicRequestUnconfirmed -> kickDashPaySync(scope, m)
                    // Nothing was sent on V1, or a V2 reply was paid and not
                    // read back yet (MAYBE_SENT).
                    ContactRequestSubmissionOutcome.PrivateRequestPending -> {
                        if (submission.route == Dashpay.ContactRequestRoute.KEY_EXCHANGE) {
                            if (e is DashSdkError && e.delivery == PaymentDelivery.MAYBE_SENT) {
                                kickDashPaySync(scope, m)
                                unconfirmedNotice = submission.acceptMayHaveGoneThroughMessage
                            } else {
                                recipientPending = recipientPending.withKeyExchangePending(recipient.toHex())
                            }
                        }
                    }
                    ContactRequestSubmissionOutcome.KeyExchangePending -> Unit
                    ContactRequestSubmissionOutcome.PrivatePaymentsNotRestored -> Unit
                    ContactRequestSubmissionOutcome.PrivateStoreNotRead ->
                        errorMessage = ContactRequestSubmissionOutcome.PRIVATE_STORE_NOT_READ_MESSAGE
                    is ContactRequestSubmissionOutcome.Failed ->
                        errorMessage = "Accept failed: ${outcome.message}"
                }
            } finally {
                isSending = false
                pendingReadVersion++
            }
        }
    }

    fun attemptSend() {
        val w = wallet ?: return
        val recipient = resolvedRecipient ?: return
        if (isSending) return
        val currentRoute = loadedRoute ?: return
        if (currentRoute == Dashpay.ContactRequestRoute.KEY_EXCHANGE_KEYS_MISSING) return
        // Fix the submission at the tap: the lookup below is asynchronous, and
        // what the user changes on the form meanwhile must not change what
        // goes out. Send and the switch are off until it returns.
        val capturedSendPrivately = sendPrivately &&
            currentRoute == Dashpay.ContactRequestRoute.CLASSICAL
        val capturedLabel = accountLabel
        val capturedDpns = if (mode == AddMode.DPNS) selectedResult?.label else null
        errorMessage = null
        isSending = true
        scope.launch {
            val pendingIncoming = try {
                runCatching {
                    container.database.dashpayDao().getContactRequestsByOwner(idBytes)
                        .filter { it.contactIdentityId.contentEquals(recipient) }
                        .let { pair -> pair.any { !it.isOutgoing } && pair.none { it.isOutgoing } }
                }.getOrDefault(false)
            } catch (e: CancellationException) {
                isSending = false
                throw e
            }
            if (pendingIncoming) {
                val freshRoute = try {
                    readRoute(w, recipient)
                } finally {
                    isSending = false
                } ?: return@launch
                if (freshRoute == Dashpay.ContactRequestRoute.KEY_EXCHANGE_KEYS_MISSING) {
                    errorMessage = ContactRequestSubmissionOutcome.KEY_EXCHANGE_KEYS_MISSING_MESSAGE
                    return@launch
                }
                if (freshRoute != currentRoute) {
                    errorMessage = ContactRequestSubmissionOutcome.ROUTE_CHANGED_MESSAGE
                    return@launch
                }
                collisionSubmission = ContactRequestSubmission.of(
                    recipient = recipient,
                    sendPrivately = capturedSendPrivately &&
                        freshRoute == Dashpay.ContactRequestRoute.CLASSICAL,
                    accountLabel = capturedLabel,
                    dpnsLabel = capturedDpns,
                    route = freshRoute,
                )
            } else {
                isSending = false
                send(
                    ContactRequestSubmission.of(
                        recipient = recipient,
                        sendPrivately = capturedSendPrivately,
                        accountLabel = capturedLabel,
                        dpnsLabel = capturedDpns,
                        route = currentRoute,
                    ),
                )
            }
        }
    }

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Add Contact") },
                navigationIcon = {
                    TextButton(
                        onClick = { navController.popBackStack() },
                        enabled = !isSending,
                        modifier = Modifier.testTag("dashpay.addContact.cancel"),
                    ) { Text("Cancel") }
                },
                actions = {
                    val qrEnabled = !isSending && loadedRoute != null &&
                        !(isClassicalRoute && sendPrivately)
                    IconButton(
                        onClick = { navController.navigate(QrScanner) },
                        enabled = qrEnabled,
                        modifier = Modifier.testTag("dashpay.addViaQR"),
                    ) {
                        Icon(
                            Icons.Default.QrCodeScanner,
                            contentDescription = when {
                                isClassicalRoute && sendPrivately ->
                                    "Scan QR (can send a public request; turn off Send privately to use it)"
                                else ->
                                    "Scan QR (sends a public request, or a private one paid from your " +
                                        "shielded balance where it goes through a key exchange)"
                            },
                        )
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
            when (val state = routeState) {
                ContactRequestRouteState.Loading -> {
                    Row(
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        CircularProgressIndicator(modifier = Modifier.size(18.dp), strokeWidth = 2.dp)
                        HintText("Checking how this contact request is sent…")
                    }
                }
                is ContactRequestRouteState.Failed -> {
                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        Text(
                            "Could not check contact request support: ${state.message}",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.error,
                            modifier = Modifier.testTag("dashpay.addContact.routeError"),
                        )
                        TextButton(
                            onClick = { routeLoadVersion++ },
                            enabled = !isSending,
                            modifier = Modifier.testTag("dashpay.addContact.routeRetry"),
                        ) { Text("Retry") }
                    }
                }
                is ContactRequestRouteState.Loaded -> when (state.route) {
                    Dashpay.ContactRequestRoute.CLASSICAL -> Unit
                    Dashpay.ContactRequestRoute.KEY_EXCHANGE -> {
                        Text(
                            "This contact request is private and paid from your shielded balance.",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            modifier = Modifier.testTag("dashpay.addContact.keyExchangeNote"),
                        )
                    }
                    Dashpay.ContactRequestRoute.KEY_EXCHANGE_KEYS_MISSING -> {
                        Text(
                            ContactRequestSubmissionOutcome.KEY_EXCHANGE_KEYS_MISSING_MESSAGE,
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.error,
                            modifier = Modifier.testTag("dashpay.addContact.keysMissing"),
                        )
                    }
                }
            }

            org.dashfoundation.example.ui.components.AccessiblePicker(
                label = "Search by",
                options = AddMode.entries,
                selected = mode,
                optionLabel = { if (it == AddMode.DPNS) "Username (DPNS)" else "Identity ID" },
                testTag = "dashpay.addContact.mode",
            ) { mode = it }

            when (mode) {
                AddMode.DPNS -> DpnsSection(
                    searchText = searchText,
                    onSearchTextChange = { searchText = it },
                    onClear = { searchText = "" },
                    state = searchState,
                    selectedResult = selectedResult,
                    onSelect = { selectedResult = it; errorMessage = null },
                )
                AddMode.IDENTITY_ID -> IdSection(
                    idText = idText,
                    onIdTextChange = { idText = it },
                    isInvalid = idText.trim().isNotEmpty() && parsedIdentityId == null,
                )
            }

            val recipient = resolvedRecipient
            if (recipient == null && isClassicalRoute && sendPrivately) {
                // Kept while it is on with no recipient picked, so the user can
                // turn it off again, which Scan QR needs.
                SendPrivatelySection(sendPrivately, enabled = !isSending) { sendPrivately = it }
            }
            if (recipient != null) {
                PreviewSection(
                    recipient = recipient,
                    profile = previewProfile,
                    dpnsLabel = selectedResult?.label,
                    isSelf = recipientIsSelf,
                )
                FormSection(title = "Account label (optional)") {
                    OutlinedTextField(
                        value = accountLabel,
                        onValueChange = { accountLabel = it },
                        modifier = Modifier.fillMaxWidth().testTag("dashpay.addContact.accountLabel"),
                        placeholder = { Text("e.g. Main wallet") },
                        singleLine = true,
                    )
                }
                if (isClassicalRoute) {
                    SendPrivatelySection(sendPrivately, enabled = !isSending) { sendPrivately = it }
                }
                SubmitButton(
                    text = "Send Request",
                    isLoading = isSending,
                    enabled = canSend,
                    modifier = Modifier.fillMaxWidth().testTag("dashpay.addContact.send"),
                ) { attemptSend() }
                if (recipientBlocked) {
                    Text(
                        ContactRequestSubmissionOutcome.rowMessage(
                            pending = recipientPending.isPending(recipient.toHex()),
                            awaitingOutcome = recipientPending.isAwaitingOutcome(recipient.toHex()),
                            restoring = recipientPending.isRestoringPrivatePayments,
                            restoreFailure = recipientPending.restoreFailure,
                            shieldedStoreFailure = shieldedStoreFailure,
                            unavailable = recipientPending.isUnavailable,
                            keyExchangePending = recipientPending.isKeyExchangePending(recipient.toHex()),
                            error = null,
                        ).orEmpty(),
                        style = MaterialTheme.typography.bodySmall,
                        modifier = Modifier.testTag("dashpay.addContact.pending"),
                    )
                    // A DashPay sync settles a public request awaiting its
                    // outcome, and a private sync a pending private request;
                    // neither restores private payments, so neither is offered
                    // for that.
                    when {
                        recipientPending.isRestoringPrivatePayments -> Unit
                        recipientPending.isAwaitingOutcome(recipient.toHex()) -> TextButton(
                            onClick = { checkPublicRequest() },
                            enabled = !isCheckingPublic,
                            modifier = Modifier.testTag("dashpay.addContact.checkPublic"),
                        ) { Text(if (isCheckingPublic) "Checking…" else "Check again") }
                        else -> TextButton(
                            onClick = { syncPrivateRequests() },
                            enabled = !isSyncingPrivate,
                            modifier = Modifier.testTag("dashpay.addContact.syncPrivate"),
                        ) { Text(if (isSyncingPrivate) "Syncing private requests…" else "Sync private requests") }
                    }
                }
            }

            if (errorMessage != null) {
                Text(
                    errorMessage!!,
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.error,
                    modifier = Modifier.testTag("dashpay.addContact.error"),
                )
            }
        }
    }

    val collision = collisionSubmission
    if (collision != null) {
        val accept = collision.collisionAccept
        AlertDialog(
            onDismissRequest = { collisionSubmission = null },
            title = { Text("Request already received") },
            text = { Text(accept.message) },
            confirmButton = {
                TextButton(
                    onClick = {
                        collisionSubmission = null
                        acceptIncoming(collision)
                    },
                    modifier = Modifier.testTag("dashpay.addContact.collision.accept"),
                ) { Text(accept.buttonTitle) }
            },
            dismissButton = {
                TextButton(
                    onClick = {
                        collisionSubmission = null
                        send(collision)
                    },
                    modifier = Modifier.testTag("dashpay.addContact.collision.continue"),
                ) { Text("Continue anyway") }
            },
        )
    }

    unconfirmedNotice?.let { notice ->
        // Leaves once: the dialog can report several dismissals before it is
        // gone, and each further pop would close the screen below this one.
        // The notice stays set, since it also keeps Send off.
        var left by remember { mutableStateOf(false) }
        fun leave() {
            if (left) return
            left = true
            navController.popBackStack()
        }
        AlertDialog(
            onDismissRequest = { leave() },
            title = { Text("Submitted") },
            text = { Text(notice) },
            confirmButton = {
                TextButton(
                    onClick = { leave() },
                    modifier = Modifier.testTag("dashpay.addContact.submitted.done"),
                ) { Text("Done") }
            },
        )
    }
}

/**
 * "Send privately", one toggleable row so TalkBack reads the label with the
 * switch's role and state. ← Swift `AddContactView.sendPrivatelySection`.
 */
@Composable
private fun SendPrivatelySection(sendPrivately: Boolean, enabled: Boolean, onChange: (Boolean) -> Unit) {
    FormSection {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier
                .fillMaxWidth()
                .toggleable(
                    value = sendPrivately,
                    enabled = enabled,
                    role = Role.Switch,
                    onValueChange = onChange,
                )
                .testTag("dashpay.addContact.sendPrivately"),
        ) {
            Text("Send privately", modifier = Modifier.weight(1f))
            Switch(checked = sendPrivately, onCheckedChange = null, enabled = enabled)
        }
        Text(
            "Paid from this wallet's shielded balance, so nothing on chain names either of you.",
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}

@Composable
private fun DpnsSection(
    searchText: String,
    onSearchTextChange: (String) -> Unit,
    onClear: () -> Unit,
    state: SearchState,
    selectedResult: DpnsSearchResult?,
    onSelect: (DpnsSearchResult) -> Unit,
) {
    FormSection(title = "Username") {
        OutlinedTextField(
            value = searchText,
            onValueChange = onSearchTextChange,
            modifier = Modifier.fillMaxWidth().testTag("dashpay.addContact.input"),
            placeholder = { Text("Search usernames") },
            singleLine = true,
            trailingIcon = {
                if (searchText.isNotEmpty()) {
                    IconButton(onClick = onClear, modifier = Modifier.testTag("dashpay.addContact.clear")) {
                        Icon(Icons.Default.Clear, contentDescription = "Clear")
                    }
                }
            },
        )
        when (state) {
            SearchState.Idle -> {
                if (searchText.trim().length < 2) {
                    HintText("Type at least 2 characters to search.")
                }
            }
            SearchState.Searching -> {
                Row(
                    modifier = Modifier.padding(vertical = 8.dp),
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    CircularProgressIndicator(modifier = Modifier.size(18.dp), strokeWidth = 2.dp)
                    HintText("Searching…")
                }
            }
            SearchState.NotFound -> {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    HintText("No usernames match \"${searchText.trim()}\".")
                    TextButton(
                        onClick = onClear,
                        modifier = Modifier.testTag("dashpay.addContact.retry"),
                    ) { Text("Clear and try again") }
                }
            }
            is SearchState.Found -> {
                state.results.forEach { result ->
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .clickable { onSelect(result) }
                            .testTag("dashpay.addContact.result.${result.label}")
                            .padding(vertical = 6.dp),
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        DashPayAvatar(avatarUrl = null, displayName = result.label, size = 32.dp)
                        Column(Modifier.weight(1f)) {
                            Text(result.label, style = MaterialTheme.typography.bodyLarge)
                            Text(
                                Base58.encode(result.identityId).take(16) + "…",
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                        if (selectedResult == result) {
                            Icon(
                                Icons.Default.Check,
                                contentDescription = "Selected",
                                tint = MaterialTheme.colorScheme.primary,
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun IdSection(idText: String, onIdTextChange: (String) -> Unit, isInvalid: Boolean) {
    FormSection(title = "Identity ID") {
        OutlinedTextField(
            value = idText,
            onValueChange = onIdTextChange,
            modifier = Modifier.fillMaxWidth().testTag("dashpay.addContact.idInput"),
            placeholder = { Text("Paste identity ID (base58)") },
            singleLine = true,
        )
        if (isInvalid) {
            Text(
                "Not a valid identity id (expected base58)",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.error,
            )
        }
    }
}

@Composable
private fun PreviewSection(
    recipient: ByteArray,
    profile: DashPayProfile?,
    dpnsLabel: String?,
    isSelf: Boolean,
) {
    val name = dashPayContactDisplayName(
        contactId = recipient,
        alias = null,
        profileDisplayName = profile?.displayName,
        dpnsLabel = dpnsLabel,
    )
    FormSection(title = "Send to") {
        Row(
            modifier = Modifier.fillMaxWidth().padding(vertical = 4.dp),
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            DashPayAvatar(profile?.avatarUrl, name)
            Column(Modifier.weight(1f)) {
                Text(name, style = MaterialTheme.typography.titleMedium)
                Text(
                    Base58.encode(recipient).take(20) + "…",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                val message = profile?.publicMessage?.trim()
                if (!message.isNullOrEmpty()) {
                    Text(
                        message,
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        maxLines = 2,
                    )
                }
            }
        }
        if (isSelf) {
            Text(
                "That's this identity — pick someone else.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.error,
            )
        }
    }
}

@Composable
private fun HintText(text: String) {
    Text(
        text,
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
    )
}
