package org.dashfoundation.example.ui.dashpay

import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.filter
import kotlinx.coroutines.flow.flowOf
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.merge
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.services.ShieldedService
import org.dashfoundation.dashsdk.tokens.Dashpay
import org.dashfoundation.dashsdk.wallet.KeyExchangeRotation
import org.dashfoundation.dashsdk.wallet.LatestContactRequest
import org.dashfoundation.dashsdk.wallet.LatestContactRequests
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Key
import org.dashfoundation.example.util.hexToBytes

/**
 * What an unsettled request to a contact is, for the text about it alone
 * ([unsettledContactRequest]). That there is one is the word of [latestContactRequests].
 * ← Swift `UnsettledContactRequest` (`ContactRequestAnswers.swift`).
 */
internal enum class UnsettledContactRequest {
    /** A `contactRequest` whose outcome is not proved yet. */
    PUBLIC,

    /** A `privateContactRequest` that is paid for or on its way. */
    OLDER_PRIVATE,
    THROUGH_KEY_EXCHANGE,

    /** The wallet did not say which. */
    NOT_NAMED,
}

/**
 * How the requests between an identity and a contact stand, by the wallet's answer
 * ([latestContactRequests]). Every control that sends to the contact, and the sentence
 * beside it, follows this and what runs now ([ContactRequestCoordinator.State.running]).
 * The app holds a contact for no other reason.
 * ← Swift `ContactStanding` (`ContactRequestAnswers.swift`).
 */
internal sealed interface ContactStanding {
    /** The wallet was not asked since the last attempt for the contact began or ended. */
    data object NotAsked : ContactStanding

    /** It could not say. */
    data object Unknown : ContactStanding

    /** It has to restore its private payments first, and [text] says how that goes. */
    data class Restoring(val text: String) : ContactStanding

    /** A request to the contact, of any kind, is on its way or may still arrive. */
    data class Unsettled(val request: UnsettledContactRequest) : ContactStanding

    /**
     * Nothing is on its way as far as the wallet has read, and it has not read every
     * request between the two.
     */
    data object NotReadYet : ContactStanding

    /** Nothing is on its way, and everything is read. */
    data class Settled(val latest: LatestContactRequests) : ContactStanding

    /**
     * No public request is on its way, in a build that sends no other kind ([askWallet]).
     * Whether there is a request between the two, and of which kind, the wallet did not say.
     */
    data object NothingPublicOnItsWay : ContactStanding

    /**
     * Whether a first request, or a reply, may be offered. Also where the wallet has not
     * read everything yet: each of them reads the requests first and is refused where
     * something is left that matters, and the older kinds do not need every read.
     */
    val offersSubmission: Boolean
        get() = this is Settled || this == NotReadYet || this == NothingPublicOnItsWay

    /** Whether another request may follow the latest one. */
    val offersRotation: Boolean get() = this is Settled && latest.rotation == KeyExchangeRotation.POSSIBLE

    /**
     * Whether the text of [wait] says all there is about an earlier request. What the last
     * attempt was told of one adds nothing then.
     */
    val speaksForEarlierRequest: Boolean get() = this is Restoring || this is Unsettled

    /** Whether the wallet has a request of the identity to the contact. */
    val hasOurRequest: Boolean get() = this is Settled && latest.sent != LatestContactRequest.NONE

    /** What the contact waits for, null where nothing stands in the way of a request. */
    val wait: ContactRequestWait?
        get() = when (this) {
            NotAsked, is Settled, NotReadYet, NothingPublicOnItsWay -> null
            Unknown -> ContactRequestWait(UNKNOWN_MESSAGE, ContactRequestSync.SYNC_PRIVATE, isForARequest = false)
            is Restoring -> ContactRequestWait(text, control = null, isForARequest = false)
            is Unsettled -> when (request) {
                UnsettledContactRequest.PUBLIC -> ContactRequestWait(
                    ContactRequestSubmissionOutcome.PUBLIC_REQUEST_UNCONFIRMED_MESSAGE,
                    ContactRequestSync.CHECK_PUBLIC,
                )
                UnsettledContactRequest.OLDER_PRIVATE -> ContactRequestWait(
                    ContactRequestSubmissionOutcome.PRIVATE_REQUEST_PENDING_MESSAGE,
                    ContactRequestSync.SYNC_PRIVATE,
                )
                UnsettledContactRequest.THROUGH_KEY_EXCHANGE -> ContactRequestWait(
                    ContactRequestSubmissionOutcome.KEY_EXCHANGE_REQUEST_PENDING_MESSAGE,
                    ContactRequestSync.SYNC_PRIVATE,
                )
                UnsettledContactRequest.NOT_NAMED ->
                    ContactRequestWait(UNSETTLED_MESSAGE, ContactRequestSync.SYNC_PRIVATE)
            }
        }

    /**
     * This, or that the wallet's private payments are not restored ([restoring]: what to say
     * meanwhile). That comes first: it can be newer than the answer, which then does not know
     * of payments that may still arrive.
     */
    fun orRestoring(restoring: String?): ContactStanding = restoring?.let(::Restoring) ?: this

    companion object {
        /** [latest]: the wallet's answer, null when it could not say. [unsettled] only words the text. */
        fun of(latest: LatestContactRequests?, unsettled: UnsettledContactRequest): ContactStanding = when {
            latest == null -> Unknown
            latest.isSettled -> Settled(latest)
            latest.rotation == KeyExchangeRotation.NOT_READ_YET -> NotReadYet
            else -> Unsettled(unsettled)
        }

        const val UNKNOWN_MESSAGE = "Could not read whether a private request to this contact is " +
            "pending. Sync private requests to check again."

        const val NOT_READ_YET_MESSAGE =
            "The wallet has not read all requests to this contact yet. Sync private requests first."

        const val UNSETTLED_MESSAGE =
            "An earlier request to this contact is not settled yet. Sync private requests to check."

        /** Said where nobody tapped anything yet. */
        const val HAS_OUR_REQUEST_MESSAGE = "This contact already has a request from you."
    }
}

/**
 * How the sync beside a text about an earlier request is named. Each is the same one, which
 * runs all that can settle a request ([settleContactRequests]).
 */
internal enum class ContactRequestSync(val title: String, val runningTitle: String, val tag: String) {
    /** Beside a public request that awaits its outcome. */
    CHECK_PUBLIC("Check again", "Checking…", "checkPublic"),
    SYNC_PRIVATE("Sync private requests", "Syncing private requests…", "syncPrivate"),
}

/** What a contact waits for, in words, and what the user can do about it. */
internal data class ContactRequestWait(
    val text: String,
    /** Null where no sync settles it: private payments that are being restored. */
    val control: ContactRequestSync?,
    /** False where it is only not known whether there is a request. */
    val isForARequest: Boolean = true,
)

/**
 * Whether nothing from the identity to the contact, of any kind, is on its way, and every
 * request between the two is read. The wallet gives these three answers only then
 * ([KeyExchangeRotation]).
 */
internal val LatestContactRequests.isSettled: Boolean
    get() = when (rotation) {
        KeyExchangeRotation.POSSIBLE,
        KeyExchangeRotation.NOTHING_TO_FOLLOW,
        KeyExchangeRotation.REFERENCES_USED_UP,
        -> true
        KeyExchangeRotation.EARLIER_UNSETTLED, KeyExchangeRotation.NOT_READ_YET -> false
    }

/** How far the private payments of one identity are restored, as its wallet said last. */
internal data class PrivatePaymentsStanding(
    val readiness: Dashpay.PrivateContactReadiness? = null,
    /** Why the last restoration failed, null when none did. */
    val restoreFailure: String? = null,
    /** Why the shielded store could not be opened, null when it is open. */
    val storeFailure: String? = null,
    /** The wallet (lowercase hex id) that said so, null where the identity has none loaded. */
    val walletIdHex: String? = null,
) {
    /**
     * What to say while they are not restored. The wallet's readiness decides. Where it could
     * not be read, a store that did not open says as much.
     */
    val restoringText: String?
        get() = ContactRequestSubmissionOutcome.restoringMessage(restoreFailure, storeFailure)
            .takeUnless { readiness?.privatePaymentsRestored ?: (storeFailure == null) }

    /** This, as long as the identity is in the same wallet: what another one said is not true of this one. */
    fun inWallet(walletIdHex: String?): PrivatePaymentsStanding =
        if (this.walletIdHex == walletIdHex) this else PrivatePaymentsStanding(walletIdHex = walletIdHex)

    /** After [refreshed]. A readiness that could not be read keeps what the last one said. */
    fun after(refreshed: PrivatePaymentsRecovery.Refreshed) = copy(
        readiness = refreshed.read?.readiness ?: readiness,
        restoreFailure = if (refreshed.read == null) restoreFailure else refreshed.read.restoreFailure,
        storeFailure = refreshed.storeFailure,
    )
}

/**
 * What the wallet answers about the contacts of one screen. A question that comes while one
 * runs is asked once that ended: the wallet may wait for its shielded store, which a scan
 * can hold, and syncs end every few seconds. Used on the main thread only.
 * ← Swift `ContactRequestAnswers`.
 */
@Stable
internal class ContactRequestAnswers {
    /** The wallet's calls, apart from the screen so that tests can answer them. */
    class Calls(
        /** Reads how far the private payments of an identity are restored, after what was read of it last. */
        val payments: suspend (identityIdHex: String, last: PrivatePaymentsStanding) -> PrivatePaymentsStanding,
        val ask: suspend (Key) -> WalletAnswer,
    )

    /** [moment]: the [ContactRequestCoordinator.State.moment] when it was asked. */
    private data class Answer(val answer: WalletAnswer, val moment: Int)

    private var answers by mutableStateOf(emptyMap<Key, Answer>())

    /**
     * The last answers that said something. How the requests went does not change by a
     * question that failed.
     */
    private var lastKnown by mutableStateOf(emptyMap<Key, LatestContactRequests>())

    /** By identity (lowercase hex id): one screen can ask about contacts of several, in several wallets. */
    private var payments by mutableStateOf(emptyMap<String, PrivatePaymentsStanding>())

    /** Those whose private payments are not restored, with what their wallets said. */
    val restoring: Map<String, Dashpay.PrivateContactReadiness>
        get() = buildMap {
            for ((identity, standing) in payments) {
                standing.readiness?.takeIf { !it.privatePaymentsRestored }?.let { put(identity, it) }
            }
        }

    private var isAsking = false
    private var next: Pair<Collection<Key>, Calls>? = null

    /**
     * How the requests of [key] stand, with [requests] as they are now. An answer from
     * before the last attempt for them began or ended says nothing.
     */
    fun standing(key: Key, requests: ContactRequestCoordinator.State): ContactStanding {
        val answer = answers[key]?.takeUnless { requests.hasAttempt(key, after = it.moment) }
            ?: return ContactStanding.NotAsked
        return answer.answer.standing.orRestoring(payments[key.identityIdHex]?.restoringText)
    }

    /**
     * Whether a contact's page has a section for a rotation: this identity's latest request
     * went through a key exchange, or the wallet could not say yet how the one it sent
     * went. The section then says that. Never in a build that sends public requests alone.
     */
    fun showsRotation(key: Key, hasSentRequest: Boolean): Boolean = lastKnown[key]?.isSentThroughKeyExchange
        ?: (hasSentRequest && answers[key]?.answer?.isOfPublicOnesAlone == false)

    /**
     * How the latest requests of [key] went, also where a later question failed or an
     * attempt began since. For what a page shows of the past, never for a control.
     */
    fun lastKnown(key: Key): LatestContactRequests? = lastKnown[key]

    /** Asks the wallet about [keys], and tells [coordinator] what it says. */
    suspend fun ask(keys: Collection<Key>, coordinator: ContactRequestCoordinator, calls: Calls) {
        next = keys to calls
        if (isAsking) return
        isAsking = true
        try {
            while (true) {
                val (asked, wallet) = next ?: break
                next = null
                if (answers.keys.any { it !in asked }) answers = answers.filterKeys { it in asked }
                if (asked.isEmpty()) continue
                val identities = asked.mapTo(mutableSetOf()) { it.identityIdHex }
                payments = identities.associateWith { wallet.payments(it, payments[it] ?: PrivatePaymentsStanding()) }
                asked.forEach { ask(it, coordinator, wallet) }
            }
        } finally {
            isAsking = false
        }
    }

    private suspend fun ask(key: Key, coordinator: ContactRequestCoordinator, calls: Calls) {
        val moment = coordinator.state.value.moment
        val answer = calls.ask(key)
        // Before the control that this answer turns on: no text that a request may be on
        // its way stands beside one.
        if (answer.latest != null || answer.standing == ContactStanding.NothingPublicOnItsWay) {
            coordinator.settle(key, answer.latest, askedAt = moment)
        }
        answers = answers + (key to Answer(answer, moment))
        answer.latest?.let { lastKnown = lastKnown + (key to it) }
    }
}

/**
 * What the wallet answered about a contact. [latest]: how its latest requests went, null where
 * the wallet did not say. [isOfPublicOnesAlone]: it was asked in a build without shielded support.
 */
internal data class WalletAnswer(
    val standing: ContactStanding,
    val latest: LatestContactRequests? = null,
    val isOfPublicOnesAlone: Boolean = false,
)

/**
 * Asks the wallet how the requests to a contact stand. The one place that knows of a build
 * without shielded support (`build_android.sh --no-shielded`): its wallet has no
 * [latestContactRequests] to ask, and sends only public requests, as both private kinds are paid
 * from the shielded balance. So whether a public one still awaits its outcome is all that its
 * wallet has to say, and nothing is concluded from it about a request of another kind.
 * [unsettled] is asked only about a contact with something unsettled.
 */
internal suspend fun askWallet(
    hasShielded: Boolean,
    latest: suspend () -> LatestContactRequests?,
    unsettled: suspend () -> UnsettledContactRequest,
    isPublicUnconfirmed: suspend () -> Boolean,
): WalletAnswer {
    if (hasShielded) {
        val answer = latest()
        val isUnsettled = answer?.rotation == KeyExchangeRotation.EARLIER_UNSETTLED
        val which = if (isUnsettled) unsettled() else UnsettledContactRequest.NOT_NAMED
        return WalletAnswer(ContactStanding.of(answer, which), answer)
    }
    val standing = try {
        if (isPublicUnconfirmed()) {
            ContactStanding.Unsettled(UnsettledContactRequest.PUBLIC)
        } else {
            ContactStanding.NothingPublicOnItsWay
        }
    } catch (e: CancellationException) {
        throw e
    } catch (e: Exception) {
        ContactStanding.Unknown
    }
    return WalletAnswer(standing, isOfPublicOnesAlone = true)
}

private suspend fun askWallet(
    manager: PlatformWalletManager?,
    wallet: ManagedPlatformWallet?,
    key: Key,
): WalletAnswer {
    val identityId = key.identityIdHex.hexToBytes()
    val contactId = key.contactIdHex.hexToBytes()
    return askWallet(
        hasShielded = Sdk.hasShielded(),
        latest = { latestContactRequests(manager, wallet, identityId, contactId) },
        unsettled = { unsettledContactRequest(wallet, key) },
        isPublicUnconfirmed = {
            checkNotNull(wallet) { "the wallet is not loaded" }
                .dashpay.publicContactRequestsUnconfirmed(identityId, listOf(contactId)).isNotEmpty()
        },
    )
}

/**
 * The syncs this app ran that can have changed what the wallet answers, counted as they
 * end, however they ended and whoever started them ([contactRequestQuestions]). The
 * DashPay sync and the shielded one, which run by themselves too, also tell it themselves.
 * ← Swift `ContactRequestActivity.noteSync`.
 */
internal object ContactRequestSyncs {
    private val _ended = MutableStateFlow(0)
    val ended: StateFlow<Int> = _ended.asStateFlow()

    /** Runs [sync] and counts it. */
    inline fun <T> counting(sync: () -> T): T = try {
        sync()
    } finally {
        note()
    }

    fun note() = _ended.update { it + 1 }
}

/**
 * When a screen asks the wallet again: an attempt began or ended on any screen, or a sync
 * ended that can settle a request or read one, whoever started it.
 */
internal fun contactRequestQuestions(
    requests: Flow<ContactRequestCoordinator.State>,
    syncs: Flow<Int>,
    isDashPaySyncing: Flow<Boolean>,
    shielded: Flow<ShieldedService.ShieldedSyncState>,
    isShieldedBound: Flow<Boolean>,
): Flow<Unit> = merge(
    requests.map { it.moment }.distinctUntilChanged().map { },
    syncs.distinctUntilChanged().map { },
    isDashPaySyncing.distinctUntilChanged().filter { !it }.map { },
    // Drops the record of a payment that was read back, and one that cannot land. A quick
    // pass ends before it shows as running, and is counted.
    shielded.map { it.isSyncing to it.syncCountSinceLaunch }.distinctUntilChanged()
        .filter { (isSyncing, _) -> !isSyncing }.map { },
    // Binding the shielded account restores the wallet's private payments.
    isShieldedBound.distinctUntilChanged().map { },
)

/**
 * The wallet's answers about [keys], contacts of identities whose wallet [walletOf] gives:
 * asked when [keys] change, at every one of the [contactRequestQuestions], and on a timer
 * while the wallet's private payments are not restored ([PrivatePaymentsRecovery]).
 * ← Swift `View.asksWallet(about:walletId:into:)`.
 */
@Composable
internal fun rememberContactRequestAnswers(
    keys: List<Key>,
    manager: PlatformWalletManager?,
    walletOf: (Key) -> ManagedPlatformWallet?,
): ContactRequestAnswers {
    val container = LocalAppContainer.current
    val scope = rememberCoroutineScope()
    // What another manager's wallet said is over with it.
    val answers = remember(manager) { ContactRequestAnswers() }
    val currentKeys by rememberUpdatedState(keys)
    val currentWalletOf by rememberUpdatedState(walletOf)
    val calls = remember(manager) {
        ContactRequestAnswers.Calls(
            payments = { identityIdHex, last ->
                val wallet = currentKeys.firstOrNull { it.identityIdHex == identityIdHex }?.let(currentWalletOf)
                val before = last.inWallet(wallet?.walletIdHex)
                // Recovery first: the readiness shown is read after the wallet was asked
                // to retry a restoration its payments still wait for.
                before.after(
                    PrivatePaymentsRecovery.refresh(
                        lastReadiness = before.readiness,
                        storeFailure = container.shieldedStoreFailure.value,
                        readReadiness = { privateContactReadiness(wallet, identityIdHex.hexToBytes()) },
                        configureAgain = { container.configureShieldedStoreAgain() },
                    ),
                )
            },
            ask = { askWallet(manager, currentWalletOf(it), it) },
        )
    }
    // Not in the effect that asks: one that starts anew would lose the answer the wallet
    // still works on.
    fun ask() {
        scope.launch { answers.ask(currentKeys, container.contactRequestCoordinator, calls) }
    }
    // Each of them: the wallet of one identity can be loaded after that of another.
    LaunchedEffect(answers, keys, keys.map(walletOf)) { ask() }
    LaunchedEffect(answers) {
        contactRequestQuestions(
            requests = container.contactRequestCoordinator.state,
            syncs = ContactRequestSyncs.ended,
            isDashPaySyncing = manager?.dashPaySyncIsSyncing ?: flowOf(false),
            shielded = container.shieldedService.state,
            isShieldedBound = container.shieldedService.isBound,
        ).collect { ask() }
    }
    // A restoration that the wallet deferred behind a busy store completes later and
    // changes nothing that a screen observes.
    LaunchedEffect(answers, answers.restoring.keys) { answers.recheckWhileRestoring { ask() } }
    return answers
}

/** Asks again on the timer of [PrivatePaymentsRecovery] while the private payments of any identity are not restored. */
internal suspend fun ContactRequestAnswers.recheckWhileRestoring(
    // Not a lambda: the compiler (2.1.20) can fail on a suspend lambda as a default value.
    sleep: suspend (Long) -> Unit = ::delay,
    ask: suspend () -> Unit,
) {
    var rechecks = 0
    while (PrivatePaymentsRecovery.waitForRecheck(restoring.values.firstOrNull(), rechecks, sleep)) {
        rechecks++
        ask()
    }
}

/**
 * How the requests of [key] stand at this moment, for what is decided in the middle of a
 * look that no screen shows the contact of. ← Swift `contactStandingNow`.
 */
internal suspend fun contactStandingNow(
    manager: PlatformWalletManager,
    wallet: ManagedPlatformWallet,
    key: Key,
): ContactStanding {
    val answer = askWallet(manager, wallet, key)
    val payments = privateContactReadiness(wallet, key.identityIdHex.hexToBytes())
    return answer.standing.orRestoring(
        PrivatePaymentsStanding(payments?.readiness, payments?.restoreFailure).restoringText,
    )
}

/**
 * Which request the wallet waits for. It only words a text: a read that fails here frees
 * nothing. ← Swift `unsettledContactRequest`.
 */
internal suspend fun unsettledContactRequest(wallet: ManagedPlatformWallet?, key: Key): UnsettledContactRequest {
    val dashpay = wallet?.dashpay ?: return UnsettledContactRequest.NOT_NAMED
    val identityId = key.identityIdHex.hexToBytes()
    val contact = listOf(key.contactIdHex.hexToBytes())
    return unsettledContactRequest(
        isPublicUnconfirmed = { dashpay.publicContactRequestsUnconfirmed(identityId, contact).isNotEmpty() },
        isKeyExchangePending = { dashpay.keyExchangeRequestsPending(identityId, contact).isNotEmpty() },
        isPrivatePairHeld = { dashpay.privateRepliesPending(identityId, contact).isNotEmpty() },
    )
}

internal suspend fun unsettledContactRequest(
    isPublicUnconfirmed: suspend () -> Boolean,
    isKeyExchangePending: suspend () -> Boolean,
    isPrivatePairHeld: suspend () -> Boolean,
): UnsettledContactRequest = try {
    when {
        isPublicUnconfirmed() -> UnsettledContactRequest.PUBLIC
        isKeyExchangePending() -> UnsettledContactRequest.THROUGH_KEY_EXCHANGE
        isPrivatePairHeld() -> UnsettledContactRequest.OLDER_PRIVATE
        else -> UnsettledContactRequest.NOT_NAMED
    }
} catch (e: CancellationException) {
    throw e
} catch (e: Exception) {
    UnsettledContactRequest.NOT_NAMED
}
