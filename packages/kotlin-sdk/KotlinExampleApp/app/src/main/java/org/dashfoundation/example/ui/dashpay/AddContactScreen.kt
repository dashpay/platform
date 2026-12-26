package org.dashfoundation.example.ui.dashpay

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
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
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.navigation.NavBackStackEntry
import androidx.navigation.NavHostController
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.tokens.Dashpay
import org.dashfoundation.dashsdk.wallet.KeyExchangeRequestIntent
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.di.LocalAppState
import org.dashfoundation.example.navigation.QrScanner
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.SubmitButton
import org.dashfoundation.example.ui.components.collectEachAsStateWithLifecycle
import org.dashfoundation.example.ui.dashpay.KeyExchangeRequestCoordinator.Key
import org.dashfoundation.example.ui.dashpay.KeyExchangeRequestCoordinator.Kind
import org.dashfoundation.example.ui.dashpay.KeyExchangeRequestCoordinator.Request
import org.dashfoundation.example.ui.shielded.rememberProverReady
import org.dashfoundation.example.util.Base58
import org.dashfoundation.example.util.errorMessageWithCode
import org.dashfoundation.example.util.hexToBytes
import org.dashfoundation.example.util.toHex

private const val NO_WALLET_MESSAGE = "No wallet available for this identity"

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
 * paid for again. Such a request, or reply, runs in
 * [KeyExchangeRequestCoordinator], past this screen: a form that is left or made
 * anew shows that it runs and how it ended. While one that may have been sent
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
    val focusManager = LocalFocusManager.current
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

    val form = rememberAddContactForm()
    var errorMessage by remember { mutableStateOf<String?>(null) }
    // Why the last sync of the private requests left some, until a read works.
    var readError by remember { mutableStateOf<String?>(null) }
    // Set when nothing is left to submit after an older send or accept: it may
    // have gone through (its result could not be confirmed) or is paid for and
    // not read back yet, or the contact has the request already. The screen only
    // offers to close, never to submit again, as the send screen does for an
    // unconfirmed spend. For a request through a key exchange, [ownEnd] says so.
    var closingNotice by remember { mutableStateOf<ContactRequestClosingNotice?>(null) }
    // How Rust says the resolved recipient is reached.
    var routeState by remember { mutableStateOf<ContactRequestRouteState>(ContactRequestRouteState.Loading) }
    var routeReadVersion by remember { mutableStateOf(0) }
    // The same two for a scanned QR, whose owner is not the form's recipient.
    var qrError by remember { mutableStateOf<String?>(null) }
    // The owner (lower hex) whose earlier request it is about. The form says
    // that itself of its own recipient, as it stands now.
    var qrErrorOwner by remember { mutableStateOf<String?>(null) }
    // Whether it only says that something could not be read.
    var isQrErrorUnread by remember { mutableStateOf(false) }
    var qrNotice by remember { mutableStateOf<ContactRequestClosingNotice?>(null) }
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
    // How many requests through a key exchange had ended when it was read: a
    // read from before one ended says nothing about it.
    var recipientReadAfter by remember { mutableIntStateOf(0) }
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
    var previewProfile by remember { mutableStateOf<DashPayProfile?>(null) }

    val parsedIdentityId = remember(form.idText) { Base58.decodeIdentifier(form.idText) }
    val resolvedRecipient: ByteArray? = when (form.mode) {
        AddMode.DPNS -> form.shownResult?.identityId
        AddMode.IDENTITY_ID -> parsedIdentityId
    }
    val shownDpnsLabel = form.shownResult?.label
    val recipientIsSelf = resolvedRecipient?.contentEquals(idBytes) == true
    val loadedRoute = (routeState as? ContactRequestRouteState.Loaded)?.route

    // This app's requests through a key exchange run outside this screen. The
    // form's own one is found again when the screen is made anew.
    val coordinator = container.keyExchangeRequestCoordinator
    val requests by coordinator.state.collectAsStateWithLifecycle()
    val ownKey = form.submittedTo?.let { Key(identityIdHex, it) }
    val ownEnd = ownKey?.let { requests.ended[it] }?.takeIf { it.request.kind != Kind.ROTATION }
    val recipientKey = resolvedRecipient?.let { Key(identityIdHex, it.toHex()) }
    val runningRequest = ownKey?.let { requests.running[it] } ?: recipientKey?.let { requests.running[it] }
    val holds = recipientPending.during(requests.busyContacts(identityIdHex, recipientReadAfter))
    val isSending = form.isChecking || form.isSendingOlder || runningRequest != null

    // The stored requests between this identity and the recipient, null until
    // they were read.
    val storedRequests by remember(idBytes) {
        container.database.dashpayDao().observeContactRequests(idBytes)
    }.collectAsStateWithLifecycle(initialValue = null)
    val pairRequests = storedRequests?.filter { it.contactIdentityId.contentEquals(resolvedRecipient) }
    // Whether our latest request to the recipient went through a key exchange,
    // as the wallet knows it, read with the holds; null until it was read, and
    // when it could not be. With one there already, what the recipient is held
    // for is a rotation.
    var sentThroughKeyExchange by remember(resolvedRecipient?.toHex()) { mutableStateOf<Boolean?>(null) }
    val offers = recipientKey?.let { requests.offers(it, holds, sentThroughKeyExchange) }
        ?: ContactRequestOffers(submit = false, retry = false)
    val unsettledMessage = recipientKey?.let { requests.unsettledMessage(it, holds, sentThroughKeyExchange) }
    val finalNotice = closingNotice ?: qrNotice ?: ownEnd?.end?.closingNotice
    val canSend = !recipientIsSelf && !isSending && loadedRoute != null && loadedRoute.missingKeys == null &&
        finalNotice == null && offers.submit
    // Whether the wallet may be asked again about the first request, or the
    // reply, the recipient is held for.
    val offersRetry = pairRequests != null && finalNotice == null && !isSending &&
        loadedRoute == Dashpay.ContactRequestRoute.KEY_EXCHANGE && offers.retry
    val landed = recipientKey?.let { requests.landedNotice(it) }
    // What is left to say of the last request to the recipient: all of it for
    // one this form did not send. Then of the form's own, when the user picked
    // another recipient while it ran.
    val recipientEnd = recipientKey?.let { requests.ended[it] }?.takeIf { it.request.kind != Kind.ROTATION }
    val recipientEndMessage = when {
        recipientEnd == null || (recipientKey == ownKey && recipientEnd.end.closingNotice != null) -> null
        // Has a line of its own, with the control that ends it.
        recipientEnd.saysLanded -> null
        // The wallet has the request by now, or it is said beside the button.
        recipientEnd.end.isUnsettled && (sentThroughKeyExchange == true || unsettledMessage != null) -> null
        recipientKey == ownKey -> requests.stillToSay(recipientKey, holds, sentThroughKeyExchange) {
            it.messageBesideHolds(recipientKey.contactIdHex, holds)
        }
        !recipientEnd.isTold || recipientEnd.end.isUnsettled ->
            requests.stillToSay(recipientKey, holds, sentThroughKeyExchange) { it.message }
        else -> null
    } ?: ownEnd?.takeIf {
        ownKey != recipientKey && !form.submittedFromQr && it.end.closingNotice == null &&
            it.end != KeyExchangeRequestEnd.Landed
    }?.message

    fun nameInText(submission: ContactRequestSubmission): String = dashPayContactNameInText(
        contactId = submission.recipient,
        alias = metaStore.alias(network, idBytes, submission.recipient),
        profileDisplayName = previewProfile?.displayName
            ?.takeIf { submission.recipient.contentEquals(resolvedRecipient) },
        dpnsLabel = submission.dpnsLabel,
    )

    // "Send privately" is the choice between the two older kinds: offered where
    // they go out, and kept while it is on with no recipient picked, so the user
    // can turn it off again, which Scan QR needs.
    val offersSendPrivately = if (resolvedRecipient == null) {
        form.sendPrivately
    } else {
        loadedRoute == Dashpay.ContactRequestRoute.CLASSICAL
    }

    // Leaves this screen once, and only this one: what ends here can end while
    // the user is already on the way out.
    val ownEntryId = (LocalLifecycleOwner.current as? NavBackStackEntry)?.id
    var left by remember { mutableStateOf(false) }
    fun isShown(): Boolean = !left && (ownEntryId == null || navController.currentBackStackEntry?.id == ownEntryId)
    fun leave() {
        if (!isShown()) return
        left = true
        navController.popBackStack()
    }

    // Sends a first request, or the reply ([kind]), through a key exchange, as
    // the user agreed to pay for it. It runs on when this screen is left.
    fun submitThroughKeyExchange(
        contactId: ByteArray,
        kind: Kind,
        contactName: String,
        accountLabel: String? = null,
        dpnsLabel: String? = null,
        isRetry: Boolean = false,
        fromQr: Boolean = false,
    ) {
        val w = wallet ?: return
        val m = manager ?: return
        val hex = contactId.toHex()
        errorMessage = null
        qrError = null
        refusal = null
        form.submitted(hex, fromQr)
        coordinator.startThenSync(
            key = Key(identityIdHex, hex),
            request = Request(kind, contactName, isRetry),
            scope = container.applicationScope,
            manager = m,
            // The DPNS name the recipient was found by names the contact.
            onSent = { dpnsLabel?.let { metaStore.setDpnsHint(it, network, idBytes, contactId) } },
        ) {
            if (kind == Kind.REPLY) {
                replyThroughKeyExchange(w, m, idBytes, contactId)
            } else {
                // Adding a contact is a first request: one already sent is
                // found and not paid for again.
                sendThroughKeyExchange(w, m, idBytes, contactId, KeyExchangeRequestIntent.FIRST, accountLabel)
            }
        }
    }

    // How the form's own request ended: the screen closes, a dialog offers only
    // that, or the form says why nothing was sent.
    LaunchedEffect(ownEnd?.number) {
        val ended = ownEnd ?: return@LaunchedEffect
        // That it landed after all is told by a line with its own Dismiss.
        if (ended.isTold || ended.saysLanded || !isShown()) return@LaunchedEffect
        coordinator.told(Key(identityIdHex, form.submittedTo ?: return@LaunchedEffect))
        when (val end = ended.end) {
            KeyExchangeRequestEnd.Sent -> leave()
            is KeyExchangeRequestEnd.NotSent ->
                if (!form.submittedFromQr && resolvedRecipient?.toHex() == form.submittedTo) {
                    ended.routeAfterTap?.let { routeState = it }
                }
            KeyExchangeRequestEnd.AlreadySent, KeyExchangeRequestEnd.Landed, is KeyExchangeRequestEnd.Failed -> Unit
        }
    }

    // Follow a scanned QR the way Rust says its owner is reached. A request
    // through a key exchange is paid for, so the user is asked first.
    fun followCode(code: String) {
        val w = wallet ?: return
        val m = manager ?: return
        // Read live: the effect that calls this keeps the values of its start.
        if (form.isChecking || form.isSendingOlder) return
        qrError = null
        qrErrorOwner = null
        isQrErrorUnread = false
        val username = ContactQrCode.username(code)
        if (username == null) {
            qrError = ContactQrCode.UNREADABLE_MESSAGE
            return
        }
        form.isChecking = true
        scope.launch {
            // The route the older send was called on, once it was
            var sendingOn: Dashpay.ContactRequestRoute? = null
            try {
                val ownerId = try {
                    w.dashpay.resolveDpnsName(username)
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    qrError = "$username could not be looked up, so nothing was sent. Try again. " +
                        errorMessageWithCode(e).orEmpty()
                    isQrErrorUnread = true
                    return@launch
                }
                if (ownerId == null) {
                    qrError = "$username couldn't be found. Nothing was sent."
                    return@launch
                }
                val route = readContactRequestRoute(w, m, idBytes, ownerId)
                val step = route.nextStep(agreedTo = null)
                when {
                    step is ContactRequestStep.Stop -> {
                        isQrErrorUnread = route is ContactRequestRouteState.Failed
                        // One to them that is not settled comes first, and nothing new was sent then.
                        val owner = ownerId.toHex()
                        val now = coordinator.state.value
                        val ownerHolds = PrivateRepliesPendingSnapshot()
                            .recorded(contactRequestHolds(w, idBytes, listOf(ownerId)), listOf(owner))
                            .during(now.busyContacts(identityIdHex, readAfter = now.ends))
                        val hasOurs = sentThroughKeyExchange(w, idBytes, ownerId)
                        val earlier = now.running[Key(identityIdHex, owner)]?.runningMessage
                            ?: RecipientHold.of(
                                contactId = owner,
                                holds = ownerHolds,
                                shieldedStoreFailure = null,
                                leftToSay = now.unsettledMessage(Key(identityIdHex, owner), ownerHolds, hasOurs),
                            )?.takeIf { it.isForARequest }?.text
                        qrError = if (earlier == null) {
                            step.message
                        } else {
                            "$earlier\n${ContactRequestSubmissionOutcome.nothingNewSent(step.message)}"
                        }
                    }
                    step == ContactRequestStep.AskFirst -> {
                        // Never offered while the wallet holds their pair, or a
                        // request of this app to them runs.
                        val owner = ownerId.toHex()
                        val ownerKey = Key(identityIdHex, owner)
                        // The read before the route is the sync that a refusal asks for.
                        // Where the owner has our request, a line says so first.
                        coordinator.settleLanded(identityIdHex) { sentThroughKeyExchange(w, idBytes, it) }
                        if (coordinator.state.value.waitsForSync(ownerKey)) coordinator.forget(listOf(ownerKey))
                        val now = coordinator.state.value
                        val ownerHolds = PrivateRepliesPendingSnapshot()
                            .recorded(contactRequestHolds(w, idBytes, listOf(ownerId)), listOf(owner))
                            .during(now.busyContacts(identityIdHex, readAfter = now.ends))
                        val hasOurs = sentThroughKeyExchange(w, idBytes, ownerId)
                        if (now.offers(ownerKey, ownerHolds, hasOurs).submit) {
                            form.ownerToConfirm = ScannedOwner(username, owner)
                        } else {
                            qrErrorOwner = owner
                            qrError = now.running[ownerKey]?.runningMessage
                                ?: ContactRequestSubmissionOutcome.rowMessage(
                                    pending = ownerHolds.isPending(owner),
                                    awaitingOutcome = ownerHolds.isAwaitingOutcome(owner),
                                    unavailable = ownerHolds.isUnavailable(owner),
                                    keyExchangePending = ownerHolds.isKeyExchangePending(owner),
                                    error = now.unsettledMessage(ownerKey, ownerHolds, hasOurs)
                                        ?: now.ended[ownerKey]?.messageBesideHolds(owner, ownerHolds),
                                )
                        }
                    }
                    // The older QR send is public: never with "Send privately"
                    // on (the scan action is off then; this covers a result
                    // that arrives after the switch was turned on).
                    form.sendPrivately ->
                        qrError = "A scanned QR sends a public request. Turn off Send privately to use it."
                    else -> {
                        form.isSendingOlder = true
                        form.isChecking = false
                        sendingOn = Dashpay.ContactRequestRoute.CLASSICAL
                        w.dashpay.sendContactRequestFromQr(
                            senderIdentityId = idBytes,
                            uri = code,
                            signerHandle = m.signerHandle,
                            coreSignerHandle = m.mnemonicResolverHandle,
                        ).close()
                        kickDashPaySync(scope, m)
                        leave()
                    }
                }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                val outcome = ContactRequestSubmissionOutcome.of(e, sendingOn)
                qrNotice = ContactRequestClosingNotice.after(
                    outcome,
                    e,
                    ContactRequestSubmissionOutcome.MAY_HAVE_GONE_THROUGH_MESSAGE,
                )
                if (qrNotice == null) qrError = outcome.text(e)
                // Settles what may have gone through: this request, or the
                // earlier public one that it was refused for.
                if (qrNotice != null || outcome == ContactRequestSubmissionOutcome.PublicRequestUnconfirmed) {
                    kickDashPaySync(scope, m)
                }
            } finally {
                form.isSendingOlder = false
                // Kept when the screen goes, so that the next one can say it.
                if (isActive) form.isChecking = false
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
                followCode(raw.trim())
            }
    }

    // What was only being found out when the screen went ended with it.
    LaunchedEffect(Unit) {
        if (form.isChecking) {
            form.isChecking = false
            errorMessage = STOPPED_WITH_SCREEN_MESSAGE
        }
    }
    BackHandler(enabled = form.isChecking) { /* nothing is sent yet; how it goes on is shown here */ }

    // Debounced (~300 ms) DPNS prefix search. Re-keying on searchText cancels
    // the prior lookup for free; min 2 chars.
    // Again once the wallet is loaded, for a text the form came back with.
    LaunchedEffect(form.searchText, wallet) {
        if (errorMessage == NO_WALLET_MESSAGE) errorMessage = null
        val trimmed = form.searchText.trim()
        if (trimmed.length < 2) {
            form.searchState = SearchState.Idle
            return@LaunchedEffect
        }
        delay(300)
        val w = wallet
        if (w == null) {
            form.searchState = SearchState.Idle
            errorMessage = NO_WALLET_MESSAGE
            return@LaunchedEffect
        }
        form.searchState = SearchState.Searching
        try {
            val results = parseDpnsSearchResults(w.dashpay.searchDpnsNames(trimmed, 10))
            form.searchState = if (results.isEmpty()) SearchState.NotFound else SearchState.Found(results)
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            form.searchState = SearchState.Idle
            errorMessage = "Search failed: ${e.message ?: "unknown error"}"
        }
    }

    // Cache-only profile for the preview card (local read; most unknown
    // identities won't have one).
    val recipientHex = resolvedRecipient?.toHex()
    // The one on the form now, for what a running send reads meanwhile.
    val shownRecipientHex by rememberUpdatedState(recipientHex)
    // A send or accept to this recipient the wallet refused as pending, where
    // its read since holds nothing for them. Shown with the sync that it asks for,
    // and never beside a Send that is on.
    val unheldNotice = refusal
        ?.takeIf { it.first == recipientHex }
        ?.let { (contact, outcome) -> holds.unheldNotice(outcome, contact) }
        ?: recipientEnd?.takeIf { recipientKey == ownKey && sentThroughKeyExchange != true }
            ?.unheldNotice(recipientKey!!.contactIdHex, holds)
    LaunchedEffect(recipientHex, wallet, pendingReadVersion, requests.ends) {
        val readAfter = requests.ends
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
        coordinator.settleLanded(identityIdHex) { sentThroughKeyExchange(wallet, idBytes, it) }
        sentThroughKeyExchange = resolvedRecipient?.let { sentThroughKeyExchange(wallet, idBytes, it) }
        recipientPending = requests.markOutcomes(recipientPending, identityIdHex, recipientReadAfter)
            .withReadiness(refreshed.read?.readiness, refreshed.read?.restoreFailure)
            .recorded(pendingRead, contactIds.map { it.toHex() })
        recipientReadAfter = readAfter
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
    // The requests could be read: what was said of a read that failed is over.
    fun endFailedReads() {
        readError = null
        if (isQrErrorUnread) qrError = null
        coordinator.forgetFailedReads(identityIdHex)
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
            if (routeState is ContactRequestRouteState.Loaded) endFailedReads()
            // The read before the route may have ended the recipient's hold.
            pendingReadVersion++
        }
    }
    // The recipient has the request after all: what failed to be read before is over.
    LaunchedEffect(landed != null) {
        if (landed == null) return@LaunchedEffect
        endFailedReads()
        if (routeState is ContactRequestRouteState.Failed) routeReadVersion++
    }
    // The first proof does not wait for the prover's key then.
    rememberProverReady(
        active = container.shieldedService.isAvailable &&
            (loadedRoute == Dashpay.ContactRequestRoute.KEY_EXCHANGE || form.ownerToConfirm != null),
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
    LaunchedEffect(recipientHex, wallet) {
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
        if (isShown) routeState = now.afterTap()
        // The form's own note says why it failed and which keys are missing.
        if (step is ContactRequestStep.Stop && (!isShown || step.message == ROUTE_CHANGED_MESSAGE)) {
            errorMessage = step.message
        }
        return step is ContactRequestStep.Go
    }

    // Send [submission]'s request, as it was chosen at the tap. [isRetry] for a
    // recipient that is held already. One through a key exchange runs on when
    // this screen is left; an older one runs in the screen.
    fun send(submission: ContactRequestSubmission, isRetry: Boolean = false) {
        val w = wallet ?: return
        val m = manager ?: return
        val recipient = submission.recipient
        val label = submission.accountLabel
        if (submission.route == Dashpay.ContactRequestRoute.KEY_EXCHANGE) {
            submitThroughKeyExchange(
                recipient,
                Kind.FIRST,
                nameInText(submission),
                accountLabel = label,
                dpnsLabel = submission.dpnsLabel,
                isRetry = isRetry,
            )
            return
        }
        form.isChecking = true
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
                form.isSendingOlder = true
                form.isChecking = false
                sendingOn = submission.route
                // Both older sends sign with the manager's identity signer.
                if (submission.sendPrivately) {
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
                leave()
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
                    is ContactRequestSubmissionOutcome.Failed -> errorMessage = outcome.text(e)
                }
            } finally {
                form.isSendingOlder = false
                // Kept when the screen goes, so that the next one can say it.
                if (isActive) form.isChecking = false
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
                val left = syncAllPrivateContactRequests(w, m)
                errorMessage = null
                readError = left
                // Read now: the user may try again, and the wallet decides.
                if (left == null) refusal = null
                coordinator.settleAfterSync(
                    identityIdHex,
                    contactIds = listOfNotNull(recipientKey?.contactIdHex),
                    hasReadAll = left == null,
                ) { sentThroughKeyExchange(w, idBytes, it) }
                if (left == null) {
                    endFailedReads()
                    if (routeState is ContactRequestRouteState.Failed) routeReadVersion++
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

    // The collision dialog's accept of the request [submission]'s recipient
    // already sent. [isRetry] as for [send].
    fun acceptIncoming(submission: ContactRequestSubmission, isRetry: Boolean = false) {
        val w = wallet ?: return
        val m = manager ?: return
        val recipient = submission.recipient
        // A private request to this contact may be pending in the wallet.
        if (!isRetry && !holds.allowsSubmission(recipient.toHex())) return
        // "Send privately" at the tap is the user's choice of a private
        // request, so it holds for the accept too ([CollisionAccept]).
        val accept = submission.collisionAccept
        if (accept == CollisionAccept.ThroughKeyExchange) {
            submitThroughKeyExchange(recipient, Kind.REPLY, nameInText(submission), isRetry = isRetry)
            return
        }
        form.isChecking = true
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
                        form.isSendingOlder = true
                        form.isChecking = false
                        acceptingOn = route
                        acceptContactRequest(w, m, request, accept)
                    },
                )
                when (result) {
                    AcceptResult.Accepted -> {
                        kickDashPaySync(scope, m)
                        leave()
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
                        errorMessage = "Accept failed: ${outcome.text(e)}"
                }
            } finally {
                form.isSendingOlder = false
                // Kept when the screen goes, so that the next one can say it.
                if (isActive) form.isChecking = false
                pendingReadVersion++
            }
        }
    }

    // The same first send, or the same accept, for a recipient that is held: the
    // wallet decides whether anything is sent ([HeldRequestRetryButton]).
    fun retryHeldRequest() {
        val recipient = resolvedRecipient ?: return
        if (isSending || !offersRetry) return
        focusManager.clearFocus()
        val submission = ContactRequestSubmission.of(
            recipient = recipient,
            route = Dashpay.ContactRequestRoute.KEY_EXCHANGE,
            sendPrivately = false,
            accountLabel = form.accountLabel,
            dpnsLabel = shownDpnsLabel,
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
        // Closes the keyboard, which covers what is said under the button.
        focusManager.clearFocus()
        // Fix the submission at the tap: the lookup below is asynchronous, and
        // what the user changes on the form meanwhile must not change what
        // goes out. Send and the switch are off until it returns.
        val submission = ContactRequestSubmission.of(
            recipient = recipient,
            route = route,
            sendPrivately = form.sendPrivately,
            accountLabel = form.accountLabel,
            dpnsLabel = shownDpnsLabel,
        )
        errorMessage = null
        form.isChecking = true
        scope.launch {
            form.submit(
                submission,
                theirRequestWaits = {
                    container.database.dashpayDao().getContactRequestsByOwner(idBytes)
                        .filter { it.contactIdentityId.contentEquals(recipient) }
                        .let { pair -> pair.any { !it.isOutgoing } && pair.none { it.isOutgoing } }
                },
                send = { send(it) },
            )?.let { errorMessage = it }
        }
    }

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Add Contact") },
                navigationIcon = {
                    // A request through a key exchange goes on without the
                    // screen, so it may be left then, which cancels nothing.
                    TextButton(
                        onClick = { leave() },
                        enabled = !isSending || runningRequest != null,
                        modifier = Modifier.testTag("dashpay.addContact.cancel"),
                    ) { Text(if (runningRequest != null) "Close" else "Cancel") }
                },
                actions = {
                    // A scanned QR sends a public request at once where the
                    // older requests go out (Rust's QR send has no private
                    // form), so it is off while "Send privately" is on. Before
                    // one that is private and paid for, the user is asked.
                    IconButton(
                        onClick = { navController.navigate(QrScanner) },
                        enabled = !isSending && !(offersSendPrivately && form.sendPrivately),
                        modifier = Modifier.testTag("dashpay.addViaQR"),
                    ) {
                        Icon(
                            Icons.Default.QrCodeScanner,
                            contentDescription = if (offersSendPrivately && form.sendPrivately) {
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
                .imePadding()
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            KeyExchangeRequestNotices(
                notices = requests.notices(
                    setOf(identityIdHex),
                    except = setOfNotNull(form.submittedTo.takeIf { ownEnd?.saysLanded != true }, recipientHex),
                ),
                onDismiss = coordinator::told,
            )
            org.dashfoundation.example.ui.components.AccessiblePicker(
                label = "Search by",
                options = AddMode.entries,
                selected = form.mode,
                optionLabel = { if (it == AddMode.DPNS) "Username (DPNS)" else "Identity ID" },
                testTag = "dashpay.addContact.mode",
            ) { form.mode = it }

            when (form.mode) {
                AddMode.DPNS -> DpnsSection(
                    searchText = form.searchText,
                    onSearchTextChange = form::search,
                    onClear = { form.search("") },
                    state = form.searchState,
                    selectedResult = form.selectedResult,
                    onSelect = { form.selectedResult = it; errorMessage = null },
                )
                AddMode.IDENTITY_ID -> IdSection(
                    idText = form.idText,
                    onIdTextChange = { form.idText = it },
                    isInvalid = form.idText.trim().isNotEmpty() && parsedIdentityId == null,
                )
            }

            val recipient = resolvedRecipient
            if (recipient == null && offersSendPrivately) {
                SendPrivatelySection(form.sendPrivately, enabled = !isSending) { form.sendPrivately = it }
            }
            if (recipient != null) {
                PreviewSection(
                    recipient = recipient,
                    profile = previewProfile,
                    dpnsLabel = shownDpnsLabel,
                    isSelf = recipientIsSelf,
                )
                FormSection(title = "Account label (optional)") {
                    OutlinedTextField(
                        value = form.accountLabel,
                        onValueChange = { form.accountLabel = it },
                        modifier = Modifier.fillMaxWidth().testTag("dashpay.addContact.accountLabel"),
                        placeholder = { Text("e.g. Main wallet") },
                        singleLine = true,
                    )
                }
                if (offersSendPrivately) {
                    SendPrivatelySection(form.sendPrivately, enabled = !isSending) { form.sendPrivately = it }
                }
                RecipientNotes(
                    landed = landed,
                    onDismiss = coordinator::told,
                    hold = RecipientHold.of(
                        contactId = recipient.toHex(),
                        holds = holds,
                        shieldedStoreFailure = shieldedStoreFailure,
                        leftToSay = unheldNotice ?: unsettledMessage,
                    ),
                    isSettling = isSyncingPrivate || isCheckingPublic,
                    onSettle = {
                        when (it) {
                            RecipientHold.Control.CHECK_PUBLIC -> checkPublicRequest()
                            RecipientHold.Control.SYNC_PRIVATE -> syncPrivateRequests()
                        }
                    },
                    readError = readError,
                    route = routeState.takeIf { !recipientIsSelf },
                    onRetryRoute = {
                        coordinator.forget(listOfNotNull(recipientKey))
                        routeReadVersion++
                    },
                )
                SubmitButton(
                    text = "Send Request",
                    isLoading = isSending,
                    enabled = canSend && unheldNotice == null,
                    modifier = Modifier.fillMaxWidth().testTag("dashpay.addContact.send"),
                ) { attemptSend() }
                if (offersRetry) {
                    HeldRequestRetryButton(
                        testTag = "dashpay.addContact.retryHeld",
                        enabled = !isSending && !isSyncingPrivate,
                        onConfirm = { retryHeldRequest() },
                    )
                }
            }

            runningRequest?.let {
                Text(
                    it.runningMessage,
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.testTag("dashpay.addContact.running"),
                )
            }
            val ownEndFromQr = ownEnd?.takeIf { form.submittedFromQr && it.end.closingNotice == null }
            val shownQrError = qrError?.takeIf { qrErrorOwner == null || qrErrorOwner != recipientHex }
            val ownQrMessage = ownEndFromQr?.let { end ->
                if (ownKey == recipientKey) {
                    requests.stillToSay(ownKey!!, holds, sentThroughKeyExchange) {
                        it.messageBesideHolds(ownKey.contactIdHex, holds)
                    }
                } else {
                    end.messageBesideHolds(ownKey!!.contactIdHex, holds)
                }
            }
            (shownQrError ?: ownQrMessage)?.let {
                Text(
                    it,
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.error,
                    modifier = rememberAnswerInView(it).testTag("dashpay.qr.error"),
                )
            }
            // The form's note says it already when it was the route that stopped it.
            val endMessage = recipientEndMessage
                ?.takeIf { !(form.submittedFromQr && recipientKey == ownKey) }
                ?.takeIf { it != unheldNotice && it != unsettledMessage }
                ?.takeIf {
                    routeState !is ContactRequestRouteState.Failed || recipientKey != ownKey ||
                        recipientEnd?.wasUnread != true
                }
            (errorMessage ?: endMessage)?.let {
                // One that another page sent can have arrived.
                val hasArrived = listOfNotNull(recipientEnd, ownEnd).any { ended ->
                    ended.end.isDelivered && ended.message == it
                }
                Text(
                    it,
                    style = MaterialTheme.typography.bodySmall,
                    color = if (hasArrived) Color.Unspecified else MaterialTheme.colorScheme.error,
                    // What another page's request came to answers no tap here.
                    modifier = rememberAnswerInView(it.takeIf { errorMessage != null || recipientKey == ownKey })
                        .testTag("dashpay.addContact.error"),
                )
            }
        }
    }

    // A dialog can come back with the screen before the wallet is loaded: its
    // buttons wait for it, as a tap would do nothing.
    val isReady = wallet != null && manager != null
    val collision = form.collision
    if (collision != null) {
        val accept = collision.collisionAccept
        AlertDialog(
            onDismissRequest = { form.collision = null },
            title = { Text("Request already received") },
            text = { Text(accept.message) },
            confirmButton = {
                TextButton(
                    onClick = {
                        form.collision = null
                        acceptIncoming(collision)
                    },
                    enabled = isReady && offers.submit,
                    modifier = Modifier.testTag("dashpay.addContact.collision.accept"),
                ) { Text(accept.buttonTitle) }
            },
            dismissButton = {
                TextButton(
                    onClick = {
                        form.collision = null
                        send(collision)
                    },
                    enabled = isReady && offers.submit,
                    modifier = Modifier.testTag("dashpay.addContact.collision.continue"),
                ) { Text("Continue anyway") }
            },
        )
    }

    form.ownerToConfirm?.let { owner ->
        AlertDialog(
            onDismissRequest = { form.ownerToConfirm = null },
            title = { Text("Send a private request?") },
            text = {
                Text(
                    "$PRIVATE_AND_PAID_NOTE ${owner.username} has to accept it by hand: this code " +
                        "does not accept a private request.",
                )
            },
            confirmButton = {
                TextButton(
                    onClick = {
                        form.ownerToConfirm = null
                        submitThroughKeyExchange(
                            owner.identityIdHex.hexToBytes(),
                            Kind.FIRST,
                            owner.username,
                            fromQr = true,
                        )
                    },
                    enabled = isReady,
                    modifier = Modifier.testTag("dashpay.qr.keyExchange.send"),
                ) { Text("Send") }
            },
            dismissButton = {
                TextButton(
                    onClick = { form.ownerToConfirm = null },
                    modifier = Modifier.testTag("dashpay.qr.keyExchange.cancel"),
                ) { Text("Cancel") }
            },
        )
    }

    finalNotice?.let { notice ->
        val isForForm = if (qrNotice != null) false else closingNotice != null || !form.submittedFromQr
        AlertDialog(
            onDismissRequest = { leave() },
            title = { Text(notice.title) },
            text = { Text(notice.message) },
            confirmButton = {
                TextButton(
                    onClick = { leave() },
                    modifier = Modifier.testTag(
                        if (isForForm) "dashpay.addContact.submitted.done" else "dashpay.qr.notice.done",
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
