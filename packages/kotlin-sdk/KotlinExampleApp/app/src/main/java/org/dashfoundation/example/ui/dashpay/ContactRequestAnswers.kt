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
     * Whether a first request, or a reply, may be offered. Also where the wallet has not
     * read everything yet: each of them reads the requests first and is refused where
     * something is left that matters, and the older kinds do not need every read.
     */
    val offersSubmission: Boolean get() = this is Settled || this == NotReadYet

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
            NotAsked, is Settled, NotReadYet -> null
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

    companion object {
        /**
         * [latest]: the wallet's answer, null when it could not say. [restoring]: what to
         * say while its private payments are not restored. That comes first: it can be newer
         * than the answer, which then does not know of payments that may still arrive.
         * [unsettled] only words the text.
         */
        fun of(
            latest: LatestContactRequests?,
            restoring: String?,
            unsettled: UnsettledContactRequest,
        ): ContactStanding = when {
            restoring != null -> Restoring(restoring)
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

/** How far the wallet's private payments are restored, as last read. */
internal data class PrivatePaymentsStanding(
    val readiness: Dashpay.PrivateContactReadiness? = null,
    /** Why the last restoration failed, null when none did. */
    val restoreFailure: String? = null,
    /** Why the shielded store could not be opened, null when it is open. */
    val storeFailure: String? = null,
) {
    /**
     * What to say while they are not restored. The wallet's readiness decides. Where it could
     * not be read, a store that did not open says as much.
     */
    val restoringText: String?
        get() = ContactRequestSubmissionOutcome.restoringMessage(restoreFailure, storeFailure)
            .takeUnless { readiness?.privatePaymentsRestored ?: (storeFailure == null) }

    /** After [refreshed]. A readiness that could not be read keeps what the last one said. */
    fun after(refreshed: PrivatePaymentsRecovery.Refreshed) = PrivatePaymentsStanding(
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
        /** Reads how far the private payments are restored, after what was read last. */
        val payments: suspend (PrivatePaymentsStanding) -> PrivatePaymentsStanding,
        /** Null when the wallet could not say. */
        val latest: suspend (Key) -> LatestContactRequests?,
        /** Asked only about a contact with something unsettled. */
        val unsettled: suspend (Key) -> UnsettledContactRequest,
    )

    /** [moment]: the [ContactRequestCoordinator.State.moment] when it was asked. */
    private data class Answer(
        val latest: LatestContactRequests?,
        val unsettled: UnsettledContactRequest,
        val moment: Int,
    )

    private var answers by mutableStateOf(emptyMap<Key, Answer>())

    /**
     * The last answers that said something. How the requests went does not change by a
     * question that failed.
     */
    private var lastKnown by mutableStateOf(emptyMap<Key, LatestContactRequests>())
    var payments by mutableStateOf(PrivatePaymentsStanding())
        private set

    private var isAsking = false
    private var next: Pair<Collection<Key>, Calls>? = null

    /**
     * How the requests of [key] stand, with [requests] as they are now. An answer from
     * before the last attempt for them began or ended says nothing.
     */
    fun standing(key: Key, requests: ContactRequestCoordinator.State): ContactStanding {
        val answer = answers[key]?.takeUnless { requests.hasAttempt(key, after = it.moment) }
            ?: return ContactStanding.NotAsked
        return ContactStanding.of(answer.latest, payments.restoringText, answer.unsettled)
    }

    /**
     * Whether a contact's page has a section for a rotation: this identity's latest request
     * went through a key exchange, or the wallet could not say yet how the one it sent
     * went. The section then says that.
     */
    fun showsRotation(key: Key, hasSentRequest: Boolean): Boolean =
        lastKnown[key]?.isSentThroughKeyExchange ?: (hasSentRequest && key in answers)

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
                payments = wallet.payments(payments)
                asked.forEach { ask(it, coordinator, wallet) }
            }
        } finally {
            isAsking = false
        }
    }

    private suspend fun ask(key: Key, coordinator: ContactRequestCoordinator, calls: Calls) {
        val moment = coordinator.state.value.moment
        val latest = calls.latest(key)
        val unsettled = if (latest?.rotation == KeyExchangeRotation.EARLIER_UNSETTLED) {
            calls.unsettled(key)
        } else {
            UnsettledContactRequest.NOT_NAMED
        }
        // Before the control that this answer turns on: no text that a request may be on
        // its way stands beside one.
        if (latest != null) coordinator.settle(key, latest, askedAt = moment)
        answers = answers + (key to Answer(latest, unsettled, moment))
        if (latest != null) lastKnown = lastKnown + (key to latest)
    }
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
            payments = { last ->
                val key = currentKeys.firstOrNull()
                if (key == null) {
                    last
                } else {
                    val identityId = key.identityIdHex.hexToBytes()
                    // Recovery first: the readiness shown is read after the wallet was asked
                    // to retry a restoration its payments still wait for.
                    last.after(
                        PrivatePaymentsRecovery.refresh(
                            lastReadiness = last.readiness,
                            storeFailure = container.shieldedStoreFailure.value,
                            readReadiness = { privateContactReadiness(currentWalletOf(key), identityId) },
                            configureAgain = { container.configureShieldedStoreAgain() },
                        ),
                    )
                }
            },
            latest = { latestContactRequests(manager, currentWalletOf(it), it) },
            unsettled = { unsettledContactRequest(currentWalletOf(it), it) },
        )
    }
    // Not in the effect that asks: one that starts anew would lose the answer the wallet
    // still works on.
    fun ask() {
        scope.launch { answers.ask(currentKeys, container.contactRequestCoordinator, calls) }
    }
    LaunchedEffect(answers, keys, keys.firstOrNull()?.let(walletOf)) { ask() }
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
    val isRestoring = answers.payments.readiness?.privatePaymentsRestored == false
    LaunchedEffect(answers, isRestoring) {
        var rechecks = 0
        while (PrivatePaymentsRecovery.waitForRecheck(answers.payments.readiness, rechecks)) {
            rechecks++
            ask()
        }
    }
    return answers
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
    val latest = latestContactRequests(manager, wallet, key)
    val payments = privateContactReadiness(wallet, key.identityIdHex.hexToBytes())
    return ContactStanding.of(
        latest,
        PrivatePaymentsStanding(payments?.readiness, payments?.restoreFailure).restoringText,
        unsettledContactRequest(wallet, key),
    )
}

private suspend fun latestContactRequests(
    manager: PlatformWalletManager?,
    wallet: ManagedPlatformWallet?,
    key: Key,
): LatestContactRequests? =
    latestContactRequests(manager, wallet, key.identityIdHex.hexToBytes(), key.contactIdHex.hexToBytes())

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
