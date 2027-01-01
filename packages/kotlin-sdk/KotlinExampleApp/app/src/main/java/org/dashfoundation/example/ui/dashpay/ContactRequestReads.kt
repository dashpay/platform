package org.dashfoundation.example.ui.dashpay

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.flow.updateAndGet
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.persistence.entities.IdentityEntity
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager
import org.dashfoundation.example.di.AppContainer
import org.dashfoundation.example.util.errorMessageWithCode
import org.dashfoundation.example.util.toHex

/**
 * How far the contact requests of an identity were read since the app started.
 * ← Swift `ContactRequestReads.State`.
 */
internal sealed interface ContactRequestReadState {
    data object NotRead : ContactRequestReadState

    data object Reading : ContactRequestReadState

    /** The last read left some; [reason] says why. [hasFailed]: a part of it could not be read at all. */
    data class Incomplete(val reason: String, val hasFailed: Boolean = false) : ContactRequestReadState {
        companion object {
            /** What a list says of [unread], null when nothing is. */
            fun of(unread: List<UnreadContactRequests>): Incomplete? {
                val failure = unread.firstNotNullOfOrNull { it.failure }?.let {
                    "Contact requests could not be read, so this list may be incomplete. $it"
                }
                val others = unread.filter { it.failure == null }.map { it.notice }.distinct()
                    // The failure says that already. It does not say where another read stops too.
                    .filter { failure == null || it != KeyExchangeContactRefreshNotice.NOT_COMPLETE_MESSAGE }
                val lines = listOfNotNull(failure) + others
                return if (lines.isEmpty()) null else Incomplete(lines.joinToString("\n"), failure != null)
            }
        }
    }

    /** The last read went to the end. Only then does an empty list mean that there is nothing. */
    data object Complete : ContactRequestReadState

    /** What a list says of it. One with rows does not mention that nothing was read yet. */
    fun text(isListEmpty: Boolean): String? = when (this) {
        NotRead -> (
            "Not read yet. Private contact requests are read when this list is refreshed, and that has " +
                "not happened since the app was started."
            ).takeIf { isListEmpty }
        Reading -> "Reading contact requests. The first time can take a minute."
        is Incomplete -> reason
        Complete -> null
    }

    /** Why some may be missing, where no list is shown. Null for a read that went to the end. */
    val textOnAForm: String?
        get() = when (this) {
            Complete -> null
            is Incomplete -> reason.replace(", so this list may be incomplete", "")
            NotRead, Reading -> KeyExchangeContactRefreshNotice.NOT_COMPLETE_MESSAGE
        }

    /** The control to read, null where there is none to offer. */
    fun control(isListEmpty: Boolean): String? = when (this) {
        NotRead -> "Read now".takeIf { isListEmpty }
        is Incomplete -> "Read again"
        Reading, Complete -> null
    }
}

/**
 * How far the contact requests of each identity were read. The private ones are
 * read only when a list is refreshed, and the first read takes a while, so an
 * empty list alone does not say that there are none. Not state of a screen: a
 * read runs on [scope] and goes on when its list is left.
 * ← Swift `ContactRequestReads`.
 */
internal class ContactRequestReads(private val scope: CoroutineScope) {

    /**
     * An identity by its stored row: one that was deleted and restored has a new
     * row, and nothing was read for it.
     */
    data class Key(val identityIdHex: String, val storedAt: Long) {
        companion object {
            fun of(row: IdentityEntity) = Key(row.identityId.toHex(), row.createdAt.time)
        }
    }

    /**
     * What a read came to: the identities it was made for ([readFor]), and those
     * of which some requests may be [missing], with why. [privatelyMissing]: why some of the
     * private ones may be, null when none are. [settleFailure]: why the shielded sync that was
     * to settle a request did not end, null when it did or was not asked for.
     */
    data class Result(
        val readFor: Set<Key>,
        val missing: Map<Key, ContactRequestReadState.Incomplete> = emptyMap(),
        val privatelyMissing: ContactRequestReadState.Incomplete? = null,
        val settleFailure: String? = null,
    ) {
        private fun stateOf(key: Key, missing: ContactRequestReadState.Incomplete?): ContactRequestReadState = when {
            missing != null -> missing
            key in readFor -> ContactRequestReadState.Complete
            else -> ContactRequestReadState.NotRead
        }

        fun stateOf(key: Key): ContactRequestReadState = stateOf(key, missing[key])

        /** Whether the private requests of [key] were read to the end, whatever came of the public ones. */
        fun isReadPrivately(key: Key): Boolean = stateOf(key, privatelyMissing) == ContactRequestReadState.Complete

        /**
         * Why the syncs did not do all that a contact of [key] waits for, null when they did.
         * A public request ([isPublic]) is settled by the read of the public ones, and one
         * through a private store needs no word about that.
         * ← Swift `ContactRequestReads.Outcome.settleFailure(of:isPublic:)`.
         */
        fun settleFailure(key: Key, isPublic: Boolean): String? =
            (if (isPublic) stateOf(key) else stateOf(key, privatelyMissing)).textOnAForm ?: settleFailure
    }

    data class State(
        private val running: Map<Key, Int> = emptyMap(),
        private val last: Map<Key, Last> = emptyMap(),
        /** How many reads were started, so the number of the latest one. */
        val starts: Int = 0,
        /** The latest read that says nothing any more ([forgetAll]). */
        private val forgotten: Int = 0,
    ) {
        /** What the read number [start] came to. */
        data class Last(val start: Int, val state: ContactRequestReadState)

        fun of(key: Key): ContactRequestReadState = when {
            key in running -> ContactRequestReadState.Reading
            else -> last[key]?.state ?: ContactRequestReadState.NotRead
        }

        fun started(keys: Set<Key>) =
            copy(running = running + keys.associateWith { (running[it] ?: 0) + 1 }, starts = starts + 1)

        /**
         * The read number [start] is over. [result] is null for one that was stopped:
         * what the one before came to stays, as it does where a later one is over.
         */
        fun ended(keys: Set<Key>, start: Int, result: Result?): State {
            val hasSaid = result != null && start > forgotten
            val said = keys.filter { hasSaid && (last[it]?.start ?: 0) < start }
            return copy(
                running = (running + keys.associateWith { (running[it] ?: 0) - 1 }).filterValues { it > 0 },
                last = last + said.associateWith {
                    Last(start, result?.stateOf(it) ?: ContactRequestReadState.NotRead)
                },
            )
        }

        fun forgotten() = copy(last = emptyMap(), forgotten = starts)
    }

    private val _state = MutableStateFlow(State())
    val state: StateFlow<State> = _state.asStateFlow()

    /** Runs [read] for [identities]. */
    suspend fun read(identities: Set<Key>, read: suspend () -> Result): Result {
        val start = _state.updateAndGet { it.started(identities) }.starts
        var result: Result? = null
        try {
            return read().also { result = it }
        } finally {
            _state.update { it.ended(identities, start, result) }
        }
    }

    /**
     * Another wallet manager took over: what was read is in the memory of the one
     * before, also by a read that still runs.
     */
    fun forgetAll() = _state.update { it.forgotten() }

    /**
     * Reads what Requests and Contacts show, for [identity] and every other one
     * [ofWallet]. Goes on when the caller is cancelled. With [settleByShieldedSync], a
     * shielded sync that begins when it is called and gives why it did not end
     * ([ShieldedSettlingPass]), it runs every sync that can settle a request to a contact,
     * and the order matters:
     *
     * 1. The DashPay sync settles a public request.
     * 2. The read of the older private store finds one of those that arrived. The wallet
     *    waits on for it until the next shielded sync drops the record of its payment.
     * 3. That sync also gives up a payment, of either private kind, that cannot land any
     *    more. No read does.
     * 4. The read of the requests through key exchanges has to reach the block of the last
     *    payment that the shielded sync found.
     *
     * Then the public requests, of which the DashPay sync does not name the missed
     * identities.
     * ← Swift `ContactRequestReadCalls.read`.
     */
    suspend fun refresh(
        identity: IdentityEntity,
        ofWallet: suspend () -> List<IdentityEntity>,
        syncDashPay: suspend () -> Unit,
        settleByShieldedSync: (suspend () -> String?)? = null,
        wallet: () -> ContactRequestWallet?,
    ): Result = scope.async {
        val identities = (ofWallet() + identity).mapTo(mutableSetOf(), Key::of)
        read(identities) {
            syncDashPay()
            val source = wallet()
            if (source == null) {
                val why = ContactRequestReadState.Incomplete(
                    "No wallet is loaded for this identity, so its private contact requests cannot be read.",
                )
                return@read Result(emptySet(), identities.associateWith { why }, privatelyMissing = why)
            }
            // Taken before the reads, which read for no other. Rust answers one
            // that had no identity to read for as one that left nothing.
            val loaded = source.loadedIdentities()
            val older = source.readOlderPrivate()
            val settleFailure = settleByShieldedSync?.invoke()
            val privately = listOfNotNull(older, source.readThroughKeyExchanges())
            val unread = privately + source.readPublic()
            fun missing(key: Key) = ContactRequestReadState.Incomplete.of(
                unread.filter { it.identities == null || key.identityIdHex in it.identities },
            )
            Result(
                readFor = identities.filterTo(mutableSetOf()) { it.identityIdHex in loaded },
                missing = identities.mapNotNull { key -> missing(key)?.let { key to it } }.toMap(),
                privatelyMissing = ContactRequestReadState.Incomplete.of(privately),
                settleFailure = settleFailure,
            )
        }
    }.await()
}

/**
 * A shielded sync that begins after this was called. A pass drops the record of a payment
 * whose request was read back as it begins, so one that runs already is of no use: it is
 * waited for first. A call made while one runs starts none and returns at once, and one that
 * began in between is as good as its own.
 * ← Swift `ShieldedSettlingPass`.
 */
internal class ShieldedSettlingPass(
    private val isSyncing: suspend () -> Boolean,
    private val sync: suspend () -> Unit,
    private val pause: suspend () -> Unit = { delay(PAUSE_MILLIS) },
) {
    /** Runs it, and gives why it did not end. */
    suspend fun run(): String? = try {
        if (!isIdle()) {
            STILL_RUNNING_MESSAGE
        } else {
            sync()
            if (isIdle()) null else STILL_RUNNING_MESSAGE
        }
    } catch (e: CancellationException) {
        throw e
    } catch (e: Exception) {
        "The shielded sync failed: ${errorMessageWithCode(e) ?: "unknown error"}"
    }

    private suspend fun isIdle(): Boolean {
        repeat(POLLS) {
            if (!isSyncing()) return true
            pause()
        }
        return !isSyncing()
    }

    companion object {
        private const val PAUSE_MILLIS = 500L

        /** How often it is asked whether a pass still runs: for a minute. */
        const val POLLS = 120

        const val STILL_RUNNING_MESSAGE = "The shielded sync is still running. What this contact waits for can only " +
            "clear once it has ended."

        /**
         * None in a build without shielded support: there is no such sync, whose call would fail,
         * and no payment that it settles.
         */
        fun where(hasShielded: Boolean, isSyncing: suspend () -> Boolean, sync: suspend () -> Unit) =
            if (hasShielded) ShieldedSettlingPass(isSyncing, sync) else null
    }
}

/** A loaded wallet, as [ContactRequestReads.refresh] reads it. Each read gives why some requests may be left, or null. */
internal interface ContactRequestWallet {
    /** The identities (lowercase hex ids) it has loaded, none when it could not say. */
    suspend fun loadedIdentities(): Set<String>

    suspend fun readPublic(): List<UnreadContactRequests>
    suspend fun readOlderPrivate(): UnreadContactRequests?
    suspend fun readThroughKeyExchanges(): UnreadContactRequests?
}

/** [ContactRequestReads.refresh] with what the app has loaded. */
internal suspend fun AppContainer.refreshContactRequests(identity: IdentityEntity, manager: PlatformWalletManager?) {
    readContactRequests(identity, manager, settles = false)
}

/**
 * Runs every sync that can settle what [keys], contacts of [identity], wait for, as the text
 * beside the control asks, and keeps at [place] why one of them failed. It is the same refresh as that of
 * the lists, so whichever of them ran, every screen goes by it. Goes on when the screen is left.
 * ← Swift `settleContactRequests`.
 */
internal suspend fun AppContainer.settleContactRequests(
    identity: IdentityEntity,
    manager: PlatformWalletManager?,
    keys: Collection<ContactRequestCoordinator.Key>,
    place: ContactRequestCoordinator.Place,
) = applicationScope.launch {
    val startedAt = contactRequestCoordinator.state.value.moment
    val wallet = identity.walletId?.let { manager?.wallet(forWalletId = it) }
    val isPublic = keys.associateWith {
        waitsForPublicRead(shieldedService.isAvailable) { unsettledContactRequest(wallet, it) }
    }
    val result = readContactRequests(identity, manager, settles = true)
    for ((key, waitsForPublic) in isPublic) {
        val failure = result.settleFailure(ContactRequestReads.Key.of(identity), waitsForPublic)
        contactRequestCoordinator.syncEnded(key, place, failure, startedAt)
    }
}.join()

/**
 * Whether what a contact waits for is settled by the read of the public requests, so that it is
 * said why that one failed. In a build without shielded support it always is: both private kinds
 * are paid from the shielded balance, so the wallet sends only public ones there.
 */
internal suspend fun waitsForPublicRead(
    hasShielded: Boolean,
    unsettled: suspend () -> UnsettledContactRequest,
): Boolean = !hasShielded || unsettled() == UnsettledContactRequest.PUBLIC

private suspend fun AppContainer.readContactRequests(
    identity: IdentityEntity,
    manager: PlatformWalletManager?,
    settles: Boolean,
): ContactRequestReads.Result {
    val readAt = contactRequestCoordinator.state.value.moment
    val pass = if (settles && manager != null) {
        ShieldedSettlingPass.where(shieldedService.isAvailable, manager::isShieldedSyncing, manager::syncShieldedNow)
    } else {
        null
    }
    val result = contactRequestReads.refresh(
        identity,
        ofWallet = { identity.walletId?.let { database.identityDao().observeByWallet(it).first() }.orEmpty() },
        syncDashPay = { if (manager != null) attachOrStartSync(manager) },
        settleByShieldedSync = pass?.let { it::run },
        wallet = {
            val wallet = identity.walletId?.let { manager?.wallet(forWalletId = it) }
            if (manager == null || wallet == null) null else LoadedContactRequestWallet(wallet, manager)
        },
    )
    for (key in result.readFor) {
        if (result.isReadPrivately(key)) {
            contactRequestCoordinator.forgetFailedReads(key.identityIdHex, readAt = readAt)
        }
        if (result.stateOf(key) == ContactRequestReadState.Complete) {
            contactRequestCoordinator.forgetInterrupted(key.identityIdHex)
        }
    }
    ContactRequestSyncs.note()
    return result
}

private class LoadedContactRequestWallet(
    private val wallet: ManagedPlatformWallet,
    private val manager: PlatformWalletManager,
) : ContactRequestWallet {
    override suspend fun loadedIdentities(): Set<String> = try {
        wallet.inMemoryIdentityIds().mapTo(mutableSetOf()) { it.toHex() }
    } catch (e: CancellationException) {
        throw e
    } catch (e: Exception) {
        emptySet()
    }

    override suspend fun readPublic() = syncPublicContactRequests(wallet)
    override suspend fun readOlderPrivate() = syncPrivateContactRequests(wallet, manager)
    override suspend fun readThroughKeyExchanges() = syncKeyExchangeContactRequests(wallet, manager)
}

/**
 * The top of a list of requests: that they are being read, or that some may be
 * missing and why, with the control to read them ([onRead]). [emptyRow] stands
 * only once a read went to the end. [state] is null while it is not known yet.
 * ← Swift `ContactRequestReadSection`.
 */
internal fun LazyListScope.contactRequestReadItems(
    state: ContactRequestReadState?,
    isListEmpty: Boolean,
    onRead: () -> Unit,
    emptyRow: @Composable () -> Unit,
) {
    if (state?.text(isListEmpty) != null) {
        item(key = "contactRequestRead") { ContactRequestReadNote(state, isListEmpty, onRead) }
    }
    if (isListEmpty && state == ContactRequestReadState.Complete) item { emptyRow() }
}

@Composable
private fun ContactRequestReadNote(state: ContactRequestReadState, isListEmpty: Boolean, onRead: () -> Unit) {
    val isReading = state == ContactRequestReadState.Reading
    Column {
        Row(
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (isReading) CircularProgressIndicator(modifier = Modifier.size(20.dp), strokeWidth = 2.dp)
            Text(
                state.text(isListEmpty).orEmpty(),
                style = MaterialTheme.typography.bodySmall,
                color = if (state is ContactRequestReadState.Incomplete) {
                    MaterialTheme.colorScheme.error
                } else {
                    MaterialTheme.colorScheme.onSurfaceVariant
                },
                modifier = Modifier.testTag(
                    when {
                        isReading -> "dashpay.requests.reading"
                        state == ContactRequestReadState.NotRead -> "dashpay.requests.notRead"
                        (state as? ContactRequestReadState.Incomplete)?.hasFailed == true -> "dashpay.requests.readFailed"
                        else -> "dashpay.requests.privateRefreshNotice"
                    },
                ),
            )
        }
        state.control(isListEmpty)?.let { control ->
            TextButton(onClick = onRead, modifier = Modifier.testTag("dashpay.requests.read")) { Text(control) }
        }
    }
}
