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
import org.dashfoundation.dashsdk.tokens.Dashpay
import org.dashfoundation.dashsdk.wallet.KeyExchangeRequestIntent
import org.dashfoundation.dashsdk.wallet.KeyExchangeRequestOutcome
import org.dashfoundation.dashsdk.wallet.sendKeyExchangeContactRequest
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.di.LocalAppState
import org.dashfoundation.example.navigation.QrScanner
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.SubmitButton
import org.dashfoundation.example.ui.components.collectEachAsStateWithLifecycle
import org.dashfoundation.example.ui.shielded.rememberProverReady
import org.dashfoundation.example.util.Base58
import org.dashfoundation.example.util.hexToBytes
import org.dashfoundation.example.util.toHex

private enum class AddMode { DPNS, IDENTITY_ID }

/** A scanned contact QR and the username it names. */
private data class ScannedCode(val code: String, val username: String)

private sealed interface SearchState {
    data object Idle : SearchState
    data object Searching : SearchState
    data object NotFound : SearchState
    data class Found(val results: List<DpnsSearchResult>) : SearchState
}

/**
 * Add-a-contact form — port of `AddContactView.swift`. Two entry modes:
 * DPNS username (300 ms-debounced live prefix search) and a pasted base58
 * identity id (inline 32-byte validation). A resolved target renders a
 * preview card that gates Send; sending a request the target already sent
 * *you* surfaces a collision dialog (Accept vs Continue anyway). A QR entry
 * scans a DIP-15 auto-accept code and sends the request it describes.
 *
 * Rust says how the picked recipient is reached ([readContactRequestRoute]):
 * read when they are picked, for the form to show, and again right before a
 * send. Where the older requests go out, "Send privately" sends a private one
 * paid from the wallet's shielded balance (`sendPrivateContactRequest`) and
 * makes the collision accept reply privately too ([CollisionAccept]). Where it
 * is a key exchange, the request is private and paid for anyway: the form says
 * so, and it goes out as a first request, so one already sent is found and not
 * paid for again. While a first request, or a reply, that may have been sent
 * holds the recipient, the user can have the wallet look at it again
 * ([HeldRequestRetryButton]). A scanned code whose owner is reached that way
 * sends an ordinary first request, after asking, and the owner accepts it by
 * hand.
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
    // Send a private contact request (protocol version 15): paid from the
    // wallet's shielded balance, so nothing on chain names either side.
    var sendPrivately by remember { mutableStateOf(false) }
    var isSending by remember { mutableStateOf(false) }
    var errorMessage by remember { mutableStateOf<String?>(null) }
    // Set when nothing is left to submit: a private send or reply may have
    // gone through (its result could not be confirmed) or is paid for and not
    // read back yet, or the contact has the request already. The screen only
    // offers to close, never to submit again, as the send screen does for an
    // unconfirmed spend.
    var closingNotice by remember { mutableStateOf<ContactRequestClosingNotice?>(null) }
    // How Rust says the resolved recipient is reached.
    var routeState by remember { mutableStateOf<ContactRequestRouteState>(ContactRequestRouteState.Loading) }
    var routeReadVersion by remember { mutableStateOf(0) }
    // The same two for a scanned QR, whose owner is not the form's recipient.
    var qrError by remember { mutableStateOf<String?>(null) }
    var qrNotice by remember { mutableStateOf<ContactRequestClosingNotice?>(null) }
    // The scanned code while the user is asked whether to send, and pay for, a
    // request through a key exchange to its owner.
    var keyExchangeCode by remember { mutableStateOf<ScannedCode?>(null) }
    // The last send or accept that was refused, by its recipient, for the
    // notice of one the wallet refused as pending but reads as free.
    var refusal by remember { mutableStateOf<Pair<String, ContactRequestSubmissionOutcome>?>(null) }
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
    val recipientIsSelf = resolvedRecipient?.contentEquals(idBytes) == true
    val loadedRoute = (routeState as? ContactRequestRouteState.Loaded)?.route
    val canSend = resolvedRecipient != null && !recipientIsSelf && !isSending &&
        loadedRoute != null && loadedRoute.missingKeys == null &&
        closingNotice == null && qrNotice == null && recipientPending.allowsSubmission(resolvedRecipient.toHex())
    val recipientBlocked = resolvedRecipient != null &&
        (
            recipientPending.isRestoringPrivatePayments ||
                recipientPending.isAwaitingOutcome(resolvedRecipient.toHex()) ||
                recipientPending.isPending(resolvedRecipient.toHex()) ||
                recipientPending.isUnavailable
            )

    // The stored requests between this identity and the recipient, null until
    // they were read.
    val storedRequests by remember(idBytes) {
        container.database.dashpayDao().observeContactRequests(idBytes)
    }.collectAsStateWithLifecycle(initialValue = null)
    val pairRequests = storedRequests?.filter { it.contactIdentityId.contentEquals(resolvedRecipient) }
    // Whether our latest request to the recipient went through a key exchange,
    // as the wallet knows it, read with the holds; null until it was read.
    var sentThroughKeyExchange by remember(resolvedRecipient?.toHex()) { mutableStateOf<Boolean?>(null) }
    // Whether the wallet may be asked again about the first request, or the
    // reply, the recipient is held for. With a request of ours through a key
    // exchange there already, what is held is a rotation. An answer that could
    // not be read counts as one: a rotation is never tried again.
    val offersRetry = resolvedRecipient != null && pairRequests != null && closingNotice == null &&
        loadedRoute == Dashpay.ContactRequestRoute.KEY_EXCHANGE &&
        recipientPending.offersKeyExchangeRetry(
            resolvedRecipient.toHex(),
            isRotation = sentThroughKeyExchange != false,
        )

    // "Send privately" is the choice between the two older kinds: offered where
    // they go out, and kept while it is on with no recipient picked, so the user
    // can turn it off again, which Scan QR needs.
    val offersSendPrivately = if (resolvedRecipient == null) {
        sendPrivately
    } else {
        loadedRoute == Dashpay.ContactRequestRoute.CLASSICAL
    }

    // Send a request to the owner of a scanned QR, the way Rust says they are
    // reached. One through a key exchange is paid for, so the user is asked
    // first, and this runs again once they agreed ([agreedTo]), with the route
    // read again.
    fun sendFromQr(code: String, agreedTo: Dashpay.ContactRequestRoute? = null) {
        val w = wallet ?: return
        val m = manager ?: return
        if (isSending) return
        qrError = null
        val username = ContactQrCode.username(code)
        if (username == null) {
            qrError = ContactQrCode.UNREADABLE_MESSAGE
            return
        }
        isSending = true
        scope.launch {
            // The route the send takes, once it is one
            var sendingOn: Dashpay.ContactRequestRoute? = null
            try {
                val ownerId = w.dashpay.resolveDpnsName(username)
                if (ownerId == null) {
                    qrError = "$username couldn't be found. Nothing was sent."
                    return@launch
                }
                val step = readContactRequestRoute(w, m, idBytes, ownerId).nextStep(agreedTo)
                when {
                    step is ContactRequestStep.Stop -> {
                        qrError = step.message
                        return@launch
                    }
                    step == ContactRequestStep.AskFirst -> {
                        // Never offered while the wallet holds their pair.
                        val owner = ownerId.toHex()
                        val holds = PrivateRepliesPendingSnapshot()
                            .recorded(contactRequestHolds(w, idBytes, listOf(ownerId)), listOf(owner))
                        if (holds.allowsSubmission(owner)) {
                            keyExchangeCode = ScannedCode(code, username)
                        } else {
                            qrError = ContactRequestSubmissionOutcome.rowMessage(
                                pending = holds.isPending(owner),
                                awaitingOutcome = holds.isAwaitingOutcome(owner),
                                unavailable = holds.isUnavailable,
                                keyExchangePending = holds.isKeyExchangePending(owner),
                                error = null,
                            )
                        }
                        return@launch
                    }
                    step == ContactRequestStep.Go(Dashpay.ContactRequestRoute.KEY_EXCHANGE) -> {
                        sendingOn = Dashpay.ContactRequestRoute.KEY_EXCHANGE
                        val outcome = m.sendKeyExchangeContactRequest(
                            walletId = w.walletId,
                            senderIdentityId = idBytes,
                            recipientIdentityId = ownerId,
                            intent = KeyExchangeRequestIntent.FIRST,
                        ).use { it.outcome }
                        if (outcome == KeyExchangeRequestOutcome.ALREADY_SENT) {
                            qrNotice = ContactRequestClosingNotice.ALREADY_SENT
                            return@launch
                        }
                    }
                    // The older QR send is public: never with "Send privately"
                    // on (the scan action is off then; this covers a result
                    // that arrives after the switch was turned on).
                    sendPrivately -> {
                        qrError = "A scanned QR sends a public request. Turn off Send privately to use it."
                        return@launch
                    }
                    else -> {
                        sendingOn = Dashpay.ContactRequestRoute.CLASSICAL
                        w.dashpay.sendContactRequestFromQr(
                            senderIdentityId = idBytes,
                            uri = code,
                            signerHandle = m.signerHandle,
                            coreSignerHandle = m.mnemonicResolverHandle,
                        ).close()
                    }
                }
                kickDashPaySync(scope, m)
                navController.popBackStack()
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                val outcome = ContactRequestSubmissionOutcome.of(e, sendingOn)
                val mayHaveGoneThrough = if (sendingOn == Dashpay.ContactRequestRoute.KEY_EXCHANGE) {
                    ContactRequestSubmissionOutcome.PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE
                } else {
                    ContactRequestSubmissionOutcome.MAY_HAVE_GONE_THROUGH_MESSAGE
                }
                qrNotice = ContactRequestClosingNotice.after(outcome, e, mayHaveGoneThrough)
                if (qrNotice == null) {
                    qrError = outcome.text(e)
                } else {
                    kickDashPaySync(scope, m)
                }
            } finally {
                isSending = false
            }
        }
    }

    // Scan-to-send: consume the QR string handed back by the scanner screen
    // (the house pattern — observe the saved-state flow, then null it out).
    val savedStateHandle = navController.currentBackStackEntry?.savedStateHandle
    LaunchedEffect(savedStateHandle, wallet, manager) {
        // Back from the scanner this screen starts anew, and its wallet is not
        // loaded yet: leave the result in the handle until it is (this effect
        // then runs again).
        if (wallet == null || manager == null) return@LaunchedEffect
        savedStateHandle
            ?.getStateFlow<String?>(QrScanner.RESULT_KEY, null)
            ?.collect { raw ->
                if (raw == null) return@collect
                savedStateHandle[QrScanner.RESULT_KEY] = null
                sendFromQr(raw.trim())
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
    // The one on the form now, for what a running send reads meanwhile.
    val shownRecipientHex by rememberUpdatedState(recipientHex)
    // A send or accept to this recipient the wallet refused as pending, where
    // its read since holds nothing for them.
    val unheldNotice = refusal
        ?.takeIf { it.first == recipientHex }
        ?.let { (contact, outcome) -> recipientPending.unheldNotice(outcome, contact) }
        // A retry that ended so says it as its own answer.
        ?.takeIf { it != errorMessage }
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
        sentThroughKeyExchange = resolvedRecipient?.let { sentThroughKeyExchange(wallet, idBytes, it) }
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
    // How the recipient is reached, for the form. A read for a recipient no
    // longer picked is cancelled with this effect, so it is never shown.
    LaunchedEffect(recipientHex, wallet, manager, routeReadVersion) {
        routeState = ContactRequestRouteState.Loading
        val recipient = resolvedRecipient
        val w = wallet
        val m = manager
        if (recipient != null && !recipientIsSelf && w != null && m != null) {
            routeState = readContactRequestRoute(w, m, idBytes, recipient)
            // The read before the route may have ended the recipient's hold.
            pendingReadVersion++
        }
    }
    // The first proof does not wait for the prover's key then.
    rememberProverReady(
        active = container.shieldedService.isAvailable &&
            (loadedRoute == Dashpay.ContactRequestRoute.KEY_EXCHANGE || keyExchangeCode != null),
    )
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

    // Asks for the route again right before a send or accept the user decided
    // on seeing [agreedTo]. Whether it still holds; otherwise the form shows
    // why not, and nothing is sent.
    suspend fun confirmRoute(recipient: ByteArray, agreedTo: Dashpay.ContactRequestRoute): Boolean {
        val w = wallet ?: return false
        val m = manager ?: return false
        val now = readContactRequestRoute(w, m, idBytes, recipient)
        val step = now.nextStep(agreedTo)
        val isShown = recipient.toHex() == shownRecipientHex
        if (isShown) routeState = now
        // The form's own note says why it failed and which keys are missing.
        if (step is ContactRequestStep.Stop && (!isShown || step.message == ROUTE_CHANGED_MESSAGE)) {
            errorMessage = step.message
        }
        return step is ContactRequestStep.Go
    }

    // Send [submission]'s request, as it was chosen at the tap. [isRetry] for a
    // recipient that is held already: the mark alone would not tell the user
    // what the wallet answered.
    fun send(submission: ContactRequestSubmission, isRetry: Boolean = false) {
        val w = wallet ?: return
        val m = manager ?: return
        val recipient = submission.recipient
        val label = submission.accountLabel
        isSending = true
        errorMessage = null
        refusal = null
        scope.launch {
            // Records the DPNS name the recipient was found by, once a request
            // to them went (or may have gone) out.
            fun recordDpnsHint() {
                submission.dpnsLabel?.let { metaStore.setDpnsHint(it, network, idBytes, recipient) }
            }
            // The route the send takes, once it is one
            var sendingOn: Dashpay.ContactRequestRoute? = null
            try {
                if (!confirmRoute(recipient, agreedTo = submission.route)) return@launch
                sendingOn = submission.route
                if (submission.route == Dashpay.ContactRequestRoute.KEY_EXCHANGE) {
                    // Adding a contact is a first request: one already sent is
                    // found and not paid for again.
                    val outcome = m.sendKeyExchangeContactRequest(
                        walletId = w.walletId,
                        senderIdentityId = idBytes,
                        recipientIdentityId = recipient,
                        intent = KeyExchangeRequestIntent.FIRST,
                        accountLabel = label,
                    ).use { it.outcome }
                    if (outcome == KeyExchangeRequestOutcome.ALREADY_SENT) {
                        recordDpnsHint()
                        closingNotice = ContactRequestClosingNotice.ALREADY_SENT
                        return@launch
                    }
                    // Both older sends sign with the manager's identity signer.
                } else if (submission.sendPrivately) {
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
                recordDpnsHint()
                kickDashPaySync(scope, m)
                navController.popBackStack()
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                val outcome = ContactRequestSubmissionOutcome.of(e, sendingOn)
                recipientPending = recipientPending.withOutcome(outcome, recipient.toHex())
                refusal = recipient.toHex() to outcome
                closingNotice =
                    ContactRequestClosingNotice.after(outcome, e, submission.mayHaveGoneThroughMessage)
                when (outcome) {
                    // Nothing was sent: the wallet holds the pair. The screen
                    // shows it as pending, with the private sync, until the
                    // per-contact read says it is free.
                    ContactRequestSubmissionOutcome.PrivateRequestPending,
                    ContactRequestSubmissionOutcome.KeyExchangePending,
                    -> Unit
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
                    ContactRequestSubmissionOutcome.MayHaveGoneThrough,
                    ContactRequestSubmissionOutcome.PaidNotReadBack,
                    -> {
                        recordDpnsHint()
                        kickDashPaySync(scope, m)
                    }
                    is ContactRequestSubmissionOutcome.Failed -> errorMessage = outcome.message
                }
                if (isRetry && closingNotice == null) errorMessage = outcome.text(e)
            } finally {
                isSending = false
                pendingReadVersion++
            }
        }
    }

    /**
     * Read the private stores, which settles a pending private request, then
     * re-read the recipient's pending state: Send comes back once nothing is
     * pending, for the user to try again.
     */
    fun syncPrivateRequests() {
        val w = wallet ?: return
        val m = manager ?: return
        isSyncingPrivate = true
        scope.launch {
            try {
                errorMessage = syncAllPrivateContactRequests(w, m)
                // Read now: the user may try again, and the wallet decides.
                refusal = null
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

    // The collision dialog's accept of the request [submission]'s recipient
    // already sent. [isRetry] as for [send].
    fun acceptIncoming(submission: ContactRequestSubmission, isRetry: Boolean = false) {
        val w = wallet ?: return
        val m = manager ?: return
        val recipient = submission.recipient
        // A private request to this contact may be pending in the wallet.
        if (!isRetry && !recipientPending.allowsSubmission(recipient.toHex())) return
        // "Send privately" at the tap is the user's choice of a private
        // request, so it holds for the accept too ([CollisionAccept]).
        val accept = submission.collisionAccept
        isSending = true
        errorMessage = null
        refusal = null
        scope.launch {
            // The route the accept was called on, once it was
            var acceptingOn: Dashpay.ContactRequestRoute? = null
            try {
                if (!confirmRoute(recipient, agreedTo = submission.route)) return@launch
                val result = acceptOnRoute(
                    route = ContactRequestRouteState.Loaded(submission.route),
                    agreedTo = submission.route,
                    find = { requestToAccept(w, idBytes, recipient) },
                    accept = { request, route ->
                        acceptingOn = route
                        acceptContactRequest(w, m, request, accept)
                    },
                )
                when (result) {
                    AcceptResult.Accepted -> {
                        kickDashPaySync(scope, m)
                        navController.popBackStack()
                    }
                    AcceptResult.AlreadyAnswered -> closingNotice = ContactRequestClosingNotice.ALREADY_SENT
                    AcceptResult.Missing ->
                        errorMessage = "Their request isn't in local state — pull to refresh and " +
                            "accept it from Requests."
                    is AcceptResult.Stopped -> errorMessage = result.message
                    // The dialog told the user, and the route is the one it showed.
                    AcceptResult.AskFirst -> Unit
                }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                val outcome = ContactRequestSubmissionOutcome.of(e, acceptingOn)
                recipientPending = recipientPending.withOutcome(outcome, recipient.toHex())
                refusal = recipient.toHex() to outcome
                closingNotice =
                    ContactRequestClosingNotice.after(outcome, e, submission.acceptMayHaveGoneThroughMessage)
                when (outcome) {
                    // Pending, not failed: the next sync settles it.
                    ContactRequestSubmissionOutcome.MayHaveGoneThrough,
                    ContactRequestSubmissionOutcome.PaidNotReadBack,
                    -> kickDashPaySync(scope, m)
                    // Nothing was signed: the screen shows the pair being
                    // checked, with the DashPay sync, never a retry.
                    ContactRequestSubmissionOutcome.PublicRequestUnconfirmed -> kickDashPaySync(scope, m)
                    // Nothing was sent: the screen offers the private sync.
                    ContactRequestSubmissionOutcome.PrivateRequestPending,
                    ContactRequestSubmissionOutcome.KeyExchangePending,
                    -> Unit
                    ContactRequestSubmissionOutcome.PrivatePaymentsNotRestored -> Unit
                    ContactRequestSubmissionOutcome.PrivateStoreNotRead ->
                        errorMessage = ContactRequestSubmissionOutcome.PRIVATE_STORE_NOT_READ_MESSAGE
                    is ContactRequestSubmissionOutcome.Failed ->
                        errorMessage = "Accept failed: ${outcome.message}"
                }
                if (isRetry && closingNotice == null) errorMessage = outcome.text(e)
            } finally {
                isSending = false
                pendingReadVersion++
            }
        }
    }

    // The same first send, or the same accept, for a recipient that is held: the
    // wallet decides whether anything is sent ([HeldRequestRetryButton]).
    fun retryHeldRequest() {
        val recipient = resolvedRecipient ?: return
        if (isSending || !offersRetry) return
        val submission = ContactRequestSubmission.of(
            recipient = recipient,
            route = Dashpay.ContactRequestRoute.KEY_EXCHANGE,
            sendPrivately = false,
            accountLabel = accountLabel,
            dpnsLabel = if (mode == AddMode.DPNS) selectedResult?.label else null,
        )
        val rows = pairRequests.orEmpty()
        if (rows.any { !it.isOutgoing } && rows.none { it.isOutgoing }) {
            acceptIncoming(submission, isRetry = true)
        } else {
            send(submission, isRetry = true)
        }
    }

    fun attemptSend() {
        val recipient = resolvedRecipient ?: return
        val route = loadedRoute ?: return
        if (isSending) return
        // Fix the submission at the tap: the lookup below is asynchronous, and
        // what the user changes on the form meanwhile must not change what
        // goes out. Send and the switch are off until it returns.
        val submission = ContactRequestSubmission.of(
            recipient = recipient,
            route = route,
            sendPrivately = sendPrivately,
            accountLabel = accountLabel,
            dpnsLabel = if (mode == AddMode.DPNS) selectedResult?.label else null,
        )
        errorMessage = null
        isSending = true
        scope.launch {
            val pendingIncoming = try {
                runCatching {
                    container.database.dashpayDao().getContactRequestsByOwner(idBytes)
                        .filter { it.contactIdentityId.contentEquals(recipient) }
                        .let { pair -> pair.any { !it.isOutgoing } && pair.none { it.isOutgoing } }
                }.getOrDefault(false)
            } finally {
                isSending = false
            }
            if (pendingIncoming) {
                collisionSubmission = submission
            } else {
                send(submission)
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
                    // A scanned QR sends a public request at once where the
                    // older requests go out (Rust's QR send has no private
                    // form), so it is off while "Send privately" is on. Before
                    // one that is private and paid for, the user is asked.
                    IconButton(
                        onClick = { navController.navigate(QrScanner) },
                        enabled = !isSending && !(offersSendPrivately && sendPrivately),
                        modifier = Modifier.testTag("dashpay.addViaQR"),
                    ) {
                        Icon(
                            Icons.Default.QrCodeScanner,
                            contentDescription = if (offersSendPrivately && sendPrivately) {
                                "Scan QR (sends a public request; turn off Send privately to use it)"
                            } else {
                                "Scan QR (sends a public request, or asks before a private one)"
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
            if (recipient == null && offersSendPrivately) {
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
                if (offersSendPrivately) {
                    SendPrivatelySection(sendPrivately, enabled = !isSending) { sendPrivately = it }
                }
                if (!recipientIsSelf) {
                    ContactRequestRouteNote(
                        state = routeState,
                        testTagPrefix = "dashpay.addContact.route",
                        onRetry = { routeReadVersion++ },
                    )
                }
                SubmitButton(
                    text = "Send Request",
                    isLoading = isSending,
                    enabled = canSend,
                    modifier = Modifier.fillMaxWidth().testTag("dashpay.addContact.send"),
                ) { attemptSend() }
                if (recipientBlocked || unheldNotice != null) {
                    Text(
                        ContactRequestSubmissionOutcome.rowMessage(
                            pending = recipientPending.isPending(recipient.toHex()),
                            awaitingOutcome = recipientPending.isAwaitingOutcome(recipient.toHex()),
                            restoring = recipientPending.isRestoringPrivatePayments,
                            restoreFailure = recipientPending.restoreFailure,
                            shieldedStoreFailure = shieldedStoreFailure,
                            unavailable = recipientPending.isUnavailable,
                            keyExchangePending = recipientPending.isKeyExchangePending(recipient.toHex()),
                            error = unheldNotice,
                        ).orEmpty(),
                        style = MaterialTheme.typography.bodySmall,
                        modifier = Modifier.testTag("dashpay.addContact.pending"),
                    )
                    // A DashPay sync settles a public request awaiting its
                    // outcome, and the private syncs a pending private request;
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
                if (offersRetry) {
                    HeldRequestRetryButton(
                        testTag = "dashpay.addContact.retryHeld",
                        enabled = !isSending && !isSyncingPrivate,
                        onConfirm = { retryHeldRequest() },
                    )
                }
            }

            qrError?.let {
                Text(
                    it,
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.error,
                    modifier = Modifier.testTag("dashpay.qr.error"),
                )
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

    keyExchangeCode?.let { scanned ->
        AlertDialog(
            onDismissRequest = { keyExchangeCode = null },
            title = { Text("Send a private request?") },
            text = {
                Text(
                    "$PRIVATE_AND_PAID_NOTE ${scanned.username} has to accept it by hand: this code " +
                        "does not accept a private request.",
                )
            },
            confirmButton = {
                TextButton(
                    onClick = {
                        keyExchangeCode = null
                        sendFromQr(scanned.code, agreedTo = Dashpay.ContactRequestRoute.KEY_EXCHANGE)
                    },
                    modifier = Modifier.testTag("dashpay.qr.keyExchange.send"),
                ) { Text("Send") }
            },
            dismissButton = {
                TextButton(
                    onClick = { keyExchangeCode = null },
                    modifier = Modifier.testTag("dashpay.qr.keyExchange.cancel"),
                ) { Text("Cancel") }
            },
        )
    }

    (closingNotice ?: qrNotice)?.let { notice ->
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
            title = { Text(notice.title) },
            text = { Text(notice.message) },
            confirmButton = {
                TextButton(
                    onClick = { leave() },
                    modifier = Modifier.testTag(
                        if (closingNotice != null) "dashpay.addContact.submitted.done" else "dashpay.qr.notice.done",
                    ),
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
