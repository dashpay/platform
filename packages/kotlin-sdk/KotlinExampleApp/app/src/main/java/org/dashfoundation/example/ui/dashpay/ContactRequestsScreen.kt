package org.dashfoundation.example.ui.dashpay

import android.text.format.DateUtils
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.navigation.NavHostController
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.tokens.Dashpay
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.di.LocalAppState
import org.dashfoundation.example.ui.components.ScreenLeftEffect
import org.dashfoundation.example.ui.components.SectionHeader
import org.dashfoundation.example.ui.components.collectEachAsStateWithLifecycle
import org.dashfoundation.example.ui.dashpay.KeyExchangeRequestCoordinator.Key
import org.dashfoundation.example.ui.dashpay.KeyExchangeRequestCoordinator.Kind
import org.dashfoundation.example.ui.dashpay.KeyExchangeRequestCoordinator.Request
import org.dashfoundation.example.ui.shielded.rememberProverReady
import org.dashfoundation.example.util.hexToBytes
import org.dashfoundation.example.util.toHex

/**
 * Incoming + outgoing contact requests — port of `ContactRequestsView.swift`.
 * Incoming rows carry Accept / Ignore with per-row in-flight state + inline
 * error; the Outgoing section shows pending sent requests. Rows are derived
 * from the Room contact-request rows: a `(owner, contact)` pair with only an
 * incoming row is a pending incoming request, only an outgoing row a pending
 * sent one, and both directions an established contact (shown in Contacts).
 *
 * Accept asks Rust how the contact is reached ([readContactRequestRoute]) and
 * follows it. A reply through a key exchange is private and paid for from the
 * shielded balance, so the user is asked first, unless the read before the
 * route found the request answered already: then the row just leaves. Such a
 * reply runs in [KeyExchangeRequestCoordinator], past this screen: its row shows
 * that it runs, also when the screen is opened again, and how it ended. While
 * one that may have been sent holds the row, the user can have the wallet look
 * at it again ([HeldRequestRetryButton]).
 *
 * Deviation from Swift: the cross-screen optimistic *sent* overlay is dropped
 * (AddContact is a separate route here, not a child sharing a `@Binding`); a
 * sent request appears once the post-send sync persists its outgoing row.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ContactRequestsScreen(identityIdHex: String, navController: NavHostController) {
    val container = LocalAppContainer.current
    val appState = LocalAppState.current
    val scope = rememberCoroutineScope()
    val idBytes = remember(identityIdHex) { identityIdHex.hexToBytes() }

    val network by appState.currentNetwork.collectAsStateWithLifecycle()
    val manager by container.walletManagerStore.activeManager.collectAsStateWithLifecycle()
    val metaStore = container.dashPayContactMetaStore
    val metaVersion by metaStore.version.collectAsStateWithLifecycle()

    val identity by remember(idBytes) {
        container.database.identityDao().observeByIdentityId(idBytes)
    }.collectEachAsStateWithLifecycle(initialValue = null)
    val walletId = identity?.walletId
    val wallet = remember(manager, walletId) {
        walletId?.let { manager?.wallet(forWalletId = it) }
    }

    // Null until Room answered.
    val storedRows by remember(idBytes) {
        container.database.dashpayDao().observeContactRequests(idBytes)
    }.collectAsStateWithLifecycle(null)
    val rows = storedRows.orEmpty()
    val reads by container.contactRequestReads.state.collectAsStateWithLifecycle()
    val contactProfiles by remember(idBytes) {
        container.database.dashpayDao().observeContactProfiles(idBytes)
    }.collectAsStateWithLifecycle(emptyList())
    val profilesByHex = remember(contactProfiles) {
        contactProfiles.associateBy { it.contactIdentityId.toHex() }
    }

    // The rows an older accept or an ignore runs for. A reply through a key
    // exchange runs outside this screen ([requests]).
    var inFlightIds by remember { mutableStateOf(emptySet<String>()) }
    // The rows Accept was tapped on, while it is found out how the contact is
    // reached. Going back waits for it, and a screen that is made anew says what
    // became of it.
    val looks = rememberSavedLooks()
    val checkingIds = looks.runningContacts
    val coordinator = container.keyExchangeRequestCoordinator
    val requests by coordinator.state.collectAsStateWithLifecycle()
    fun keyOf(contactIdHex: String) = Key(identityIdHex, contactIdHex)
    var removedOverlayIds by remember { mutableStateOf(emptySet<String>()) }
    var rowErrors by remember { mutableStateOf(emptyMap<String, String>()) }
    // Why an accept stopped as the requests could not be read, until they were.
    var readErrors by remember { mutableStateOf(emptyMap<String, String>()) }
    // The last accept of each contact that was refused, for the notice of one
    // the wallet refused as pending but reads as free (`unheldNotice`).
    var refusals by remember { mutableStateOf(emptyMap<String, ContactRequestSubmissionOutcome>()) }
    // The contact (lower hex) whose request would be accepted through a key
    // exchange, and so be paid for, while the user is asked.
    var keyExchangeAccept by rememberSaveable { mutableStateOf<String?>(null) }
    // The first proof does not wait for the prover's key then.
    rememberProverReady(active = container.shieldedService.isAvailable && keyExchangeAccept != null)
    var isRefreshing by remember { mutableStateOf(false) }
    // Hex ids whose pair the wallet holds for a private request, as a send
    // decides it, or for a public request awaiting its outcome
    // (`contactRequestHolds`): the row stays pending or "being checked",
    // without its buttons, until the wallet's read says the pair is free.
    // Read from the wallet, not kept by this screen, so leaving and reopening it keeps the
    // state. Re-read on composition and row changes, after an accept, on
    // refresh and after each sync pass. A failed read keeps the last snapshot
    // and leaves every row without its buttons until a read succeeds.
    var walletPending by remember { mutableStateOf(PrivateRepliesPendingSnapshot()) }
    // How many requests through a key exchange had ended when it was read: a
    // read from before one ended says nothing about it.
    var walletReadAfter by remember { mutableIntStateOf(0) }
    val holds = walletPending.during(requests.busyContacts(identityIdHex, walletReadAfter))
    // Why the shielded store could not be opened, as last read with the
    // pending state; null when it is open.
    var shieldedStoreFailure by remember { mutableStateOf<String?>(null) }
    var pendingReadVersion by remember { mutableStateOf(0) }
    // The automatic refreshes made since the wallet's private payments were
    // last read restored (`PrivatePaymentsRecovery.recheckDelayMs`).
    var readinessRechecks by remember { mutableStateOf(0) }

    // Prune the optimistic-removal overlay against the backing query: keep a
    // hex only while its pair is STILL incoming-only, so an entry is dropped
    // exactly when Room reflects the action's own change (accept promotes the
    // pair to established → it gains an outgoing row; ignore deletes the row →
    // the group disappears). This is scoped to the row change itself, so an
    // unrelated sweep completing can no longer flash the row back.
    LaunchedEffect(rows) {
        val byContact = rows.groupBy { it.contactIdentityId.toHex() }
        removedOverlayIds = removedOverlayIds.filter { hex ->
            val group = byContact[hex] ?: return@filter false
            group.any { !it.isOutgoing } && group.none { it.isOutgoing }
        }.toSet()
    }
    // The rows a reply through a key exchange answered, or a first request that
    // was found to have landed: they leave the list, as those of the overlay
    // above, until Room has the reply.
    val answeredIds = requests.ended
        .filter { (key, ended) ->
            val isAnswer = ended.request.kind == Kind.REPLY && ended.end.isDelivered
            key.identityIdHex == identityIdHex && (isAnswer || ended.end == KeyExchangeRequestEnd.Landed)
        }
        .keys.mapTo(mutableSetOf()) { it.contactIdHex }

    fun displayNameFor(contactId: ByteArray): String = dashPayContactDisplayName(
        contactId = contactId,
        alias = metaStore.alias(network, idBytes, contactId),
        profileDisplayName = profilesByHex[contactId.toHex()]?.displayName,
        dpnsLabel = metaStore.dpnsHint(network, idBytes, contactId),
    )

    fun nameInText(contactIdHex: String): String = contactIdHex.hexToBytes().let { contactId ->
        dashPayContactNameInText(
            contactId = contactId,
            alias = metaStore.alias(network, idBytes, contactId),
            profileDisplayName = profilesByHex[contactIdHex]?.displayName,
            dpnsLabel = metaStore.dpnsHint(network, idBytes, contactId),
        )
    }

    val incomingPending = remember(rows, removedOverlayIds, answeredIds, profilesByHex, metaVersion, network) {
        rows.groupBy { it.contactIdentityId.toHex() }
            .mapNotNull { (hex, group) ->
                if (hex in removedOverlayIds || hex in answeredIds) return@mapNotNull null
                if (group.any { it.isOutgoing }) return@mapNotNull null
                val incoming = group.firstOrNull { !it.isOutgoing } ?: return@mapNotNull null
                RequestRowItem(
                    contactId = incoming.contactIdentityId,
                    displayName = displayNameFor(incoming.contactIdentityId),
                    // Privacy: never load an unsolicited sender's avatar before
                    // the user accepts (an image GET leaks the recipient's IP).
                    avatarUrl = null,
                    createdAtMillis = incoming.createdAtMillis,
                )
            }
            .sortedByDescending { it.createdAtMillis }
    }

    LaunchedEffect(rows, requests.ended, incomingPending) {
        // A row shows how its reply ended. One that was answered leaves, and a
        // line above the list says that the reply was sent.
        val shown = incomingPending.mapTo(mutableSetOf()) { it.contactId.toHex() }
        requests.ended.filter { (key, ended) ->
            key.identityIdHex == identityIdHex && key.contactIdHex in shown &&
                ended.request.kind != Kind.ROTATION && !ended.isTold
        }.keys.forEach(coordinator::told)
        // Room has the reply, and the line is over: the pair is a contact from here on.
        coordinator.forget(
            rows.filter { it.isOutgoing }.map { it.contactIdentityId.toHex() }.filter { it in answeredIds }
                .map(::keyOf).filter { requests.ended[it]?.isTold == true },
        )
    }
    // The line stands on this screen only.
    ScreenLeftEffect(navController) { coordinator.toldDelivered(identityIdHex) }

    val outgoingPending = remember(rows, profilesByHex, metaVersion, network) {
        rows.groupBy { it.contactIdentityId.toHex() }
            .mapNotNull { (hex, group) ->
                if (group.any { !it.isOutgoing }) return@mapNotNull null
                val outgoing = group.firstOrNull { it.isOutgoing } ?: return@mapNotNull null
                RequestRowItem(
                    contactId = outgoing.contactIdentityId,
                    displayName = displayNameFor(outgoing.contactIdentityId),
                    avatarUrl = profilesByHex[hex]?.avatarUrl,
                    createdAtMillis = outgoing.createdAtMillis,
                )
            }
            .sortedByDescending { it.createdAtMillis }
    }

    LaunchedEffect(wallet, rows, pendingReadVersion, requests.ends) {
        val readAfter = requests.ends
        val contactIds = rows.filter { !it.isOutgoing }.map { it.contactIdentityId }
        // Recovery first: the readiness shown is read after the wallet was
        // asked to retry a restoration its payments still wait for.
        val refreshed = PrivatePaymentsRecovery.refresh(
            lastReadiness = walletPending.readiness,
            storeFailure = container.shieldedStoreFailure.value,
            readReadiness = { privateContactReadiness(wallet, idBytes) },
            configureAgain = { container.configureShieldedStoreAgain() },
        )
        shieldedStoreFailure = refreshed.storeFailure
        val read = contactRequestHolds(
            wallet = wallet,
            ourIdentityId = idBytes,
            contactIds = contactIds,
        )
        // A reply that may have been sent and is there now: its row goes, and the line above says so.
        coordinator.settleLanded(identityIdHex) { sentThroughKeyExchange(manager, wallet, idBytes, it) }
        coordinator.settleUnseen(idBytes, hasReadAll = false, wallet, manager)
        walletPending = requests.markOutcomes(walletPending, identityIdHex, walletReadAfter)
            .withReadiness(refreshed.read?.readiness, refreshed.read?.restoreFailure)
            .recorded(read, contactIds.map { it.toHex() })
        walletReadAfter = readAfter
        // While the payments stay unrestored, refresh again after a pause, for
        // as long as the screen is shown: a restoration the wallet deferred
        // behind a busy store completes later and changes no key of this
        // effect.
        if (PrivatePaymentsRecovery.waitForRecheck(walletPending.readiness, readinessRechecks)) {
            readinessRechecks++
            pendingReadVersion++
        } else if (walletPending.readiness?.privatePaymentsRestored == true) {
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
    LaunchedEffect(manager) {
        manager?.dashPaySyncIsSyncing?.collect { syncing -> if (!syncing) pendingReadVersion++ }
    }

    // Sends [request] through a key exchange, as the user agreed to pay for it. It
    // runs on when this screen is left. The route is read again first.
    fun send(hex: String, request: Request) {
        val w = wallet ?: return
        val m = manager ?: return
        rowErrors = rowErrors - hex
        refusals = refusals - hex
        coordinator.startThenSync(
            key = keyOf(hex),
            request = request,
            scope = container.applicationScope,
            manager = m,
        ) { sendThroughKeyExchange(w, m, idBytes, hex.hexToBytes(), request) }
    }

    // Accepts the older way, on the [route] Rust gave.
    fun acceptOlder(contactId: ByteArray, route: Dashpay.ContactRequestRoute) {
        val w = wallet ?: return
        val m = manager ?: return
        val hex = contactId.toHex()
        inFlightIds = inFlightIds + hex
        scope.launch {
            // The route the accept was called on, once it was
            var acceptingOn: Dashpay.ContactRequestRoute? = null
            try {
                val result = acceptOnRoute(
                    route = ContactRequestRouteState.Loaded(route),
                    agreedTo = route,
                    find = { requestToAccept(w, idBytes, contactId) },
                    accept = { request, _ ->
                        acceptingOn = route
                        acceptContactRequest(w, m, request, CollisionAccept.of(route, sendPrivately = false))
                    },
                )
                when (result) {
                    is AcceptResult.Stopped -> rowErrors = rowErrors + (hex to result.message)
                    AcceptResult.AskFirst -> Unit
                    AcceptResult.Missing -> rowErrors = rowErrors + (hex to AcceptResult.Missing.message)
                    AcceptResult.Accepted, AcceptResult.AlreadyAnswered -> {
                        removedOverlayIds = removedOverlayIds + hex
                        kickDashPaySync(scope, m)
                    }
                }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                val outcome = ContactRequestSubmissionOutcome.of(e, acceptingOn)
                walletPending = walletPending.withOutcome(outcome, hex)
                refusals = refusals + (hex to outcome)
                when (outcome) {
                    ContactRequestSubmissionOutcome.MayHaveGoneThrough,
                    ContactRequestSubmissionOutcome.PaidNotReadBack,
                    ContactRequestSubmissionOutcome.PublicRequestUnconfirmed,
                    -> {
                        // As the send screen treats an unconfirmed spend: not
                        // a failure to retry. The wallet holds the pair (a
                        // private reply pending, or a public one awaiting its
                        // outcome, 76 when an earlier one still does), and the
                        // row reads that; the sync settles it.
                        kickDashPaySync(scope, m)
                    }
                    ContactRequestSubmissionOutcome.PrivateRequestPending,
                    ContactRequestSubmissionOutcome.KeyExchangePending,
                    -> {
                        // Nothing was sent: the wallet holds the pair. The
                        // row stays pending until its per-contact read says
                        // free.
                        kickDashPaySync(scope, m)
                    }
                    ContactRequestSubmissionOutcome.PrivatePaymentsNotRestored -> {
                        // The wallet is held until its private payments are
                        // restored; every row waits for the readiness to say so.
                    }
                    ContactRequestSubmissionOutcome.PrivateStoreNotRead -> {
                        // Nothing was sent and nothing is pending: the user may
                        // accept again, which continues the read.
                        rowErrors = rowErrors +
                            (hex to ContactRequestSubmissionOutcome.PRIVATE_STORE_NOT_READ_MESSAGE)
                    }
                    is ContactRequestSubmissionOutcome.Failed ->
                        rowErrors = rowErrors + (hex to "Accept failed: ${outcome.text(e)}")
                }
            } finally {
                inFlightIds = inFlightIds - hex
                pendingReadVersion++
            }
        }
    }

    // Accept was tapped. Finds out how the contact is reached, which takes a
    // while and sends nothing, then asks, says why not, or accepts the older way.
    fun accept(contactId: ByteArray) {
        val w = wallet ?: return
        val m = manager ?: return
        val hex = contactId.toHex()
        rowErrors = rowErrors - hex
        readErrors = readErrors - hex
        refusals = refusals - hex
        coordinator.forget(listOf(keyOf(hex)))
        val reply = Request(Kind.REPLY, nameInText(hex), isOlder = true)
        looks.start(container.contactRequestLooks, scope, hex, reply) { look ->
            var older: Dashpay.ContactRequestRoute? = null
            var isUnread = false
            val result = try {
                acceptOnRoute(
                    route = readContactRequestRoute(w, m, idBytes, contactId)
                        .also { isUnread = it is ContactRequestRouteState.Failed },
                    agreedTo = null,
                    find = { requestToAccept(w, idBytes, contactId) },
                    accept = { _, route ->
                        older = route
                        null
                    },
                )
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                AcceptResult.Stopped(ContactRequestSubmissionOutcome.of(e, sentOn = null).text(e))
            }
            when (result) {
                is AcceptResult.Stopped ->
                    if (isUnread) {
                        readErrors = readErrors + (hex to result.message)
                    } else {
                        rowErrors = rowErrors + (hex to result.message)
                    }
                AcceptResult.AskFirst -> keyExchangeAccept = hex
                AcceptResult.Missing -> rowErrors = rowErrors + (hex to AcceptResult.Missing.message)
                AcceptResult.AlreadyAnswered -> {
                    removedOverlayIds = removedOverlayIds + hex
                    kickDashPaySync(scope, m)
                }
                AcceptResult.Accepted -> older?.let {
                    looks.sends(look, hex)
                    acceptOlder(contactId, it)
                }
            }
            pendingReadVersion++
        }
    }
    // Rows that were being checked when the screen went: that ended with it, or, where
    // that is not known, may have gone on to a reply.
    LaunchedEffect(Unit) { looks.cameBack(container.contactRequestLooks, coordinator, identityIdHex) }
    BackHandler(enabled = checkingIds.isNotEmpty()) { /* the question comes, or why there is none */ }

    fun ignore(contactId: ByteArray) {
        val w = wallet ?: return
        val hex = contactId.toHex()
        rowErrors = rowErrors - hex
        looks.seen(hex)
        inFlightIds = inFlightIds + hex
        scope.launch {
            try {
                w.dashpay.ignoreContactSender(ourIdentityId = idBytes, contactIdentityId = contactId)
                removedOverlayIds = removedOverlayIds + hex
            } catch (e: Exception) {
                rowErrors = rowErrors + (hex to "Ignore failed: ${e.message ?: "unknown error"}")
            } finally {
                inFlightIds = inFlightIds - hex
            }
        }
    }

    // Also one that was started before this screen was opened again.
    val readState = identity?.let { reads.of(ContactRequestReads.Key.of(it)) }
    LaunchedEffect(readState) {
        if (readState == ContactRequestReadState.Complete) {
            readErrors = emptyMap()
            coordinator.forgetFailedReads(identityIdHex)
        }
        pendingReadVersion++
    }

    fun refresh() {
        scope.launch {
            isRefreshing = true
            identity?.let { container.refreshContactRequests(it, manager) }
            val read = identity?.let { container.contactRequestReads.state.value.of(ContactRequestReads.Key.of(it)) }
            val hasReadAll = wallet != null && read == ContactRequestReadState.Complete
            // Read now: the user may try again, and the wallet decides.
            if (hasReadAll) refusals = emptyMap()
            coordinator.settleAfterSync(
                identityIdHex,
                contactIds = incomingPending.map { it.contactId.toHex() },
                hasReadAll = hasReadAll,
            ) { sentThroughKeyExchange(manager, wallet, idBytes, it) }
            isRefreshing = false
        }
    }

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Requests") },
                navigationIcon = {
                    IconButton(onClick = { navController.popBackStack() }, enabled = checkingIds.isEmpty()) {
                        Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back")
                    }
                },
            )
        },
    ) { padding ->
        PullToRefreshBox(
            isRefreshing = isRefreshing,
            onRefresh = { refresh() },
            modifier = Modifier.fillMaxSize().padding(padding),
        ) {
            LazyColumn(
                modifier = Modifier.fillMaxSize().testTag("dashpay.requests.list"),
                contentPadding = PaddingValues(16.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                val isListEmpty = storedRows != null && incomingPending.isEmpty() && outgoingPending.isEmpty()
                val notices = requests.notices(
                    setOf(identityIdHex),
                    except = incomingPending.mapTo(mutableSetOf()) { it.contactId.toHex() },
                )
                if (notices.isNotEmpty()) {
                    item { KeyExchangeRequestNotices(notices, onDismiss = coordinator::told) }
                }
                val unseen = requests.unseenMessages(
                    identityIdHex,
                    except = incomingPending.mapTo(mutableSetOf()) { it.contactId.toHex() },
                )
                if (unseen.isNotEmpty()) {
                    item { UnseenRequestNotes(unseen, isSyncing = isRefreshing, onSync = { refresh() }) }
                }
                contactRequestReadItems(
                    state = readState,
                    isListEmpty = isListEmpty,
                    onRead = { refresh() },
                ) {
                    DashPayEmptyRow(
                        title = "No pending requests",
                        message = "Incoming contact requests and your pending sent requests " +
                            "show up here.",
                    )
                }
                if (!isListEmpty) {
                    if (incomingPending.isNotEmpty()) {
                        item { SectionHeader("Incoming (${incomingPending.size})") }
                        items(incomingPending, key = { "in:${it.contactId.toHex()}" }) { row ->
                            val hex = row.contactId.toHex()
                            val isInFlight = hex in inFlightIds || hex in checkingIds
                            // An incoming row has no request of ours yet, so
                            // what is held is never a rotation.
                            val offers = requests.offers(keyOf(hex), holds, sentThroughKeyExchange = false)
                            val ended = requests.ended[keyOf(hex)]
                            val refusedForAnother = holds.unheldNotice(refusals[hex], hex)
                            IncomingRequestRow(
                                item = row,
                                // No Accept beside a text that an earlier one may be on its way.
                                isInFlight = isInFlight || !offers.submit || refusedForAnother != null,
                                runningMessage = requests.running[keyOf(hex)]?.runningMessage,
                                errorMessage = ContactRequestSubmissionOutcome.rowMessage(
                                    pending = holds.isPending(hex),
                                    awaitingOutcome = holds.isAwaitingOutcome(hex),
                                    restoring = holds.isRestoringPrivatePayments,
                                    restoreFailure = holds.restoreFailure,
                                    shieldedStoreFailure = shieldedStoreFailure,
                                    unavailable = holds.isUnavailable(hex),
                                    keyExchangePending = holds.isKeyExchangePending(hex),
                                    error = rowErrors[hex]
                                        ?: STOPPED_WITH_SCREEN_MESSAGE.takeIf { hex in looks.stopped }
                                        ?: requests.unsettledMessage(keyOf(hex), holds, sentThroughKeyExchange = false)
                                        ?: readErrors[hex]
                                        ?: requests.stillToSay(keyOf(hex), holds, sentThroughKeyExchange = false) {
                                            it.messageBesideHolds(hex, holds)
                                        }
                                        ?: refusedForAnother,
                                ),
                                onAccept = { accept(row.contactId) },
                                onIgnore = { ignore(row.contactId) },
                                // Shown beside the row's pending text, which
                                // alone would not say that the wallet was asked.
                                retryAnswer = ended?.takeIf { it.request.isRetry }?.messageBesideHolds(hex, holds),
                                // The same request, which need not be an
                                // accept: the wallet decides whether anything is
                                // sent, as the user was told.
                                onRetryHeld = requests.retryOf(keyOf(hex))
                                    ?.takeIf { offers.retry && !isInFlight }
                                    ?.let { { send(hex, it) } },
                            )
                        }
                    }
                    if (outgoingPending.isNotEmpty()) {
                        item { SectionHeader("Outgoing (${outgoingPending.size})") }
                        items(outgoingPending, key = { "out:${it.contactId.toHex()}" }) { row ->
                            OutgoingRequestRow(row)
                        }
                    }
                }
            }
        }
    }

    keyExchangeAccept?.let { contactId ->
        KeyExchangeAcceptDialog(
            contactName = nameInText(contactId),
            // It can come back with the screen before the wallet is loaded.
            canAccept = wallet != null && manager != null,
            onAccept = {
                keyExchangeAccept = null
                send(contactId, Request(Kind.REPLY, nameInText(contactId)))
            },
            onDismiss = { keyExchangeAccept = null },
        )
    }
}

/** Asks before an accept that is paid for. ← Swift `ContactRequestsView`'s "Accept privately?" alert. */
@Composable
private fun KeyExchangeAcceptDialog(
    contactName: String,
    canAccept: Boolean,
    onAccept: () -> Unit,
    onDismiss: () -> Unit,
) {
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text("Accept privately?") },
        text = {
            Text(
                "You answer $contactName with a private request. It is paid from this wallet's " +
                    "shielded balance.",
            )
        },
        confirmButton = {
            TextButton(
                onClick = onAccept,
                enabled = canAccept,
                modifier = Modifier.testTag("dashpay.request.keyExchange.accept"),
            ) { Text("Accept") }
        },
        dismissButton = {
            TextButton(
                onClick = onDismiss,
                modifier = Modifier.testTag("dashpay.request.keyExchange.cancel"),
            ) { Text("Cancel") }
        },
    )
}

/** UI model for one request row (incoming or outgoing). */
internal data class RequestRowItem(
    val contactId: ByteArray,
    val displayName: String,
    val avatarUrl: String?,
    val createdAtMillis: Long,
)

@Composable
internal fun IncomingRequestRow(
    item: RequestRowItem,
    isInFlight: Boolean,
    /** That a reply to the contact runs, null when none does. */
    runningMessage: String?,
    errorMessage: String?,
    onAccept: () -> Unit,
    onIgnore: () -> Unit,
    /** What the wallet answered when it was last asked again, while it still holds the contact. */
    retryAnswer: String?,
    /** Asks the wallet again about a held reply; null when there is none to ask about. */
    onRetryHeld: (() -> Unit)?,
) {
    Column(
        modifier = Modifier.fillMaxWidth().padding(vertical = 4.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            DashPayAvatar(item.avatarUrl, item.displayName)
            Column(Modifier.weight(1f)) {
                Text(item.displayName, style = MaterialTheme.typography.titleMedium)
                Text(
                    relativeTimestamp(item.createdAtMillis),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }
        if (isInFlight) {
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.Center) {
                CircularProgressIndicator(
                    modifier = Modifier.size(20.dp).testTag("dashpay.request.busy"),
                    strokeWidth = 2.dp,
                )
            }
        } else {
            Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                Button(onClick = onAccept, modifier = Modifier.testTag("dashpay.request.accept")) {
                    Text("Accept")
                }
                OutlinedButton(
                    onClick = onIgnore,
                    modifier = Modifier.testTag("dashpay.request.ignore"),
                ) {
                    Text("Ignore")
                }
            }
        }
        if (runningMessage != null) {
            Text(
                runningMessage,
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.testTag("dashpay.request.running"),
            )
        }
        if (errorMessage != null) {
            Text(
                errorMessage,
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.error,
                modifier = Modifier.testTag("dashpay.request.message"),
            )
        }
        if (onRetryHeld != null) {
            if (retryAnswer != null && retryAnswer != errorMessage) {
                Text(
                    retryAnswer,
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.error,
                    modifier = Modifier.testTag("dashpay.request.retryAnswer"),
                )
            }
            HeldRequestRetryButton(testTag = "dashpay.request.retryHeld", onConfirm = onRetryHeld)
        }
    }
}

@Composable
private fun OutgoingRequestRow(item: RequestRowItem) {
    Row(
        modifier = Modifier.fillMaxWidth().padding(vertical = 4.dp),
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        DashPayAvatar(item.avatarUrl, item.displayName)
        Column(Modifier.weight(1f)) {
            Text(item.displayName, style = MaterialTheme.typography.titleMedium)
            Text(
                relativeTimestamp(item.createdAtMillis),
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        Text(
            "Pending",
            style = MaterialTheme.typography.labelMedium,
            fontWeight = FontWeight.Medium,
            color = MaterialTheme.colorScheme.tertiary,
            modifier = Modifier.testTag("dashpay.request.outgoingPending"),
        )
    }
}

/** "3 min. ago"-style relative time from Unix millis; "—" for the zero sentinel. */
private fun relativeTimestamp(millis: Long): String {
    if (millis <= 0) return "—"
    return DateUtils.getRelativeTimeSpanString(
        millis,
        System.currentTimeMillis(),
        DateUtils.MINUTE_IN_MILLIS,
    ).toString()
}
