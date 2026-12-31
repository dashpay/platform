package org.dashfoundation.example.ui.dashpay

import java.util.UUID
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.tokens.ShieldedAddressChoice
import org.dashfoundation.dashsdk.wallet.LatestContactRequests

/**
 * Owns the app's contact requests while they run: first requests, replies and
 * rotations, of DashPay's older types and through a key exchange. Each reads the
 * network for up to half a minute, and one that is paid for then proves for
 * about another: a screen that is left or made anew meanwhile must neither stop
 * it, nor start a second one, nor lose how it ended. So they run on the
 * application scope, one at a time for each pair whatever its kind, and every
 * screen that offers a send, an accept or a rotation reads [state]. That one runs
 * is the only thing the app holds a contact for: whether a request is settled is
 * the wallet's to say ([ContactStanding]). How the last one ended is kept as text
 * alone.
 * ← Swift `ContactRequestActivity`.
 */
internal class ContactRequestCoordinator(private val scope: CoroutineScope) {

    /** Tells this one, and with it this run of the app, from the one before ([KeepPublicRequests]). */
    val id: String = UUID.randomUUID().toString()

    /** The pair of one of this app's identities and a contact (lowercase hex ids). */
    data class Key(val identityIdHex: String, val contactIdHex: String)

    enum class Kind { FIRST, REPLY, ROTATION }

    /** A screen that says why the sync it was asked for failed. */
    enum class Place {
        /** The form, and what it says of a scanned code. */
        ADD_CONTACT,
        REQUESTS,
        CONTACT_PAGE,
        ;

        /** Whether it says how [request] ended: a rotation is told on the contact's page, and nothing else there. */
        fun tellsOf(request: Request): Boolean = (this == CONTACT_PAGE) == (request.kind == Kind.ROTATION)
    }

    /** How a request goes out. */
    enum class Way {
        /** Through a key exchange, paid from the shielded balance (protocol version 16). */
        KEY_EXCHANGE,

        /** A `privateContactRequest`, paid from the shielded balance. */
        PRIVATE,

        /** A `contactRequest` document. */
        PUBLIC,
        ;

        /** For one that may have gone through: which read shows it. */
        val mayHaveGoneThroughMessage: String
            get() = when (this) {
                KEY_EXCHANGE, PRIVATE -> ContactRequestSubmissionOutcome.PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE
                PUBLIC -> ContactRequestSubmissionOutcome.MAY_HAVE_GONE_THROUGH_MESSAGE
            }
    }

    /**
     * What was asked for. [contactName] is what a text calls the contact.
     * [accountLabel] went out with a first request; a reply carries none. [code]: the
     * scanned contact code that a first request through a key exchange is sent from. It
     * has a key in it, so it is neither logged nor kept over the end of the app.
     */
    data class Request(
        val kind: Kind,
        val contactName: String,
        val way: Way = Way.KEY_EXCHANGE,
        val accountLabel: String? = null,
        val code: String? = null,
        /** Of an older request that offers to be sent again: what the user chose for it. */
        val shieldedAddress: ShieldedAddressChoice = ShieldedAddressChoice.GIVE,
        /** An older one sent again on purpose, to a contact that has one. */
        val isAgain: Boolean = false,
    ) {
        /**
         * Whether it follows a request that the contact has. That the contact has a request
         * says nothing of this one.
         */
        val isAnother: Boolean get() = isAgain || kind == Kind.ROTATION

        /** Without the [code]. */
        override fun toString(): String =
            "Request(kind=$kind, contactName=$contactName, way=$way, accountLabel=$accountLabel, isAgain=$isAgain)"
    }

    /**
     * The last request of a pair that ended. [number] counts the ends. [isTold]: the user
     * has seen it.
     */
    data class Ended(
        val request: Request,
        val end: ContactRequestEnd,
        val number: Int,
        val isTold: Boolean = false,
    ) {
        /**
         * Whether its text says that a request, this one or an earlier one, may be on its
         * way. Once the wallet says that none is, another text takes its place ([settledBy]).
         */
        val isUnsettled: Boolean get() = end is ContactRequestEnd.Failed && end.outcome.isUnsettled

        /** Whether nothing was sent because the requests could not be read. */
        val wasUnread: Boolean
            get() = when (end) {
                is ContactRequestEnd.NotSent -> end.route is ContactRequestRouteState.Failed
                is ContactRequestEnd.Failed -> end.outcome == ContactRequestSubmissionOutcome.PrivateStoreNotRead
                else -> false
            }

        /**
         * Whether a public request may have gone out that nothing knows of once the app is
         * closed: the wallet holds the contact for one in memory only, where the two private
         * kinds are held by what the wallet saved of their payment.
         */
        internal val isPublicInDoubt: Boolean
            get() = when (end) {
                ContactRequestEnd.Interrupted -> true
                is ContactRequestEnd.Failed ->
                    end.outcome == ContactRequestSubmissionOutcome.PublicRequestUnconfirmed ||
                        (request.way == Way.PUBLIC && end.mayHaveBeenSent)
                else -> false
            }
    }

    data class State(
        val running: Map<Key, Request> = emptyMap(),
        val ended: Map<Key, Ended> = emptyMap(),
        /** Why the last sync that the user asked for beside a contact failed, on the screen that was asked. */
        private val syncFailures: Map<Pair<Key, Place>, String> = emptyMap(),
        /** How many ended since the app started. */
        val ends: Int = 0,
        /** Counts the attempts as they begin and end, for a question to say when it was asked. */
        val moment: Int = 0,
        /** The [moment] at which the last attempt for a contact began or ended. */
        private val moments: Map<Key, Int> = emptyMap(),
    ) {
        /**
         * Whether an attempt for [key] began or ended after the moment [after]: what the
         * wallet was asked then says nothing about it.
         */
        fun hasAttempt(key: Key, after: Int): Boolean = moments[key]?.let { it > after } == true

        fun syncFailure(key: Key, place: Place): String? = syncFailures[key to place]

        fun withSyncFailure(key: Key, place: Place, failure: String) =
            copy(syncFailures = syncFailures + (key to place to failure))

        /** Without why a sync failed, where [isOver] says so of the contact and the screen. */
        fun withoutSyncFailures(isOver: (Key, Place) -> Boolean) =
            copy(syncFailures = syncFailures.filterKeys { (key, place) -> !isOver(key, place) })

        /** With one more attempt for [key] begun or ended. */
        fun attempted(key: Key) = copy(moment = moment + 1, moments = moments + (key to moment + 1))

        /** The contacts of [identityIds] with a text that a request may be on its way: the wallet is asked about them. */
        fun unsettledKeys(identityIds: Set<String>): List<Key> =
            ended.filter { (key, ended) -> key.identityIdHex in identityIds && ended.isUnsettled }.keys.toList()

        /**
         * What [KeepPublicRequests] keeps over the end of the app. Not what the user was told
         * already that it is not known.
         */
        val publicInDoubt: Map<Key, Request>
            get() = ended.filterValues {
                it.isPublicInDoubt && !(it.isTold && it.end == ContactRequestEnd.Interrupted)
            }.mapValues { it.value.request } +
                running.filterValues { it.way == Way.PUBLIC }
    }

    private val _state = MutableStateFlow(State())
    val state: StateFlow<State> = _state.asStateFlow()

    /**
     * Start [run] for [key], unless a request of the pair runs already. Returns whether it
     * started. [run] says how it ended.
     */
    fun start(key: Key, request: Request, run: suspend () -> ContactRequestEnd): Boolean {
        // Launch only after this caller's own compare-and-set took the slot,
        // so two taps can never both pay.
        while (true) {
            val current = _state.value
            if (key in current.running) return false
            val started = current.copy(
                running = current.running + (key to request),
                ended = current.ended - key,
            ).withoutSyncFailures { of, _ -> of == key }.attempted(key)
            if (_state.compareAndSet(current, started)) break
        }
        scope.launch {
            // [run] maps what the request threw. Anything it still throws says
            // nothing about whether it went out.
            val end = runCatching { run() }.getOrElse {
                ContactRequestEnd.Failed(
                    outcome = ContactRequestSubmissionOutcome.MayHaveGoneThrough,
                    text = request.way.mayHaveGoneThroughMessage,
                )
            }
            _state.update {
                it.copy(
                    running = it.running - key,
                    ended = it.ended + (key to Ended(request, end, number = it.ends + 1)),
                    ends = it.ends + 1,
                ).attempted(key)
            }
        }
        return true
    }

    /**
     * [request] to [key] was not even tried, as the wallet's answer ([standing]) says that an
     * earlier one is not settled. Said as a refusal of the wallet is. What is told of that
     * earlier one stays.
     */
    fun refuse(key: Key, request: Request, standing: ContactStanding.Unsettled) = _state.update {
        if (key in it.running || it.ended[key]?.isUnsettled == true) return@update it
        val end = if (standing.request == UnsettledContactRequest.PUBLIC) {
            ContactRequestEnd.Failed(
                ContactRequestSubmissionOutcome.PublicRequestUnconfirmed,
                ContactRequestSubmissionOutcome.PUBLIC_REQUEST_UNCONFIRMED_MESSAGE,
            )
        } else {
            ContactRequestEnd.Failed(
                ContactRequestSubmissionOutcome.PrivateRequestPending,
                ContactRequestSubmissionOutcome.EARLIER_REQUEST_SETTLING_MESSAGE,
            )
        }
        // An attempt too: an answer from before it says nothing of what this was refused for.
        // The screen that asked says it.
        val ended = Ended(request, end, number = it.ends + 1, isTold = true)
        it.copy(ended = it.ended + (key to ended), ends = ended.number).attempted(key)
    }

    /**
     * The app was closed before it was known how [request], or a public one before it, ended
     * ([ContactRequestEnd.Interrupted]). What this app saw itself has the last word.
     */
    fun interrupted(key: Key, request: Request) = _state.update {
        if (key in it.running || key in it.ended) return@update it
        it.copy(
            ended = it.ended + (key to Ended(request, ContactRequestEnd.Interrupted, number = it.ends + 1)),
            ends = it.ends + 1,
        )
    }

    /**
     * The wallet, asked at the moment [askedAt], answered [latest] about [key]. Where that
     * says that nothing is on its way any more, no text may go on saying that something is:
     * what became of the attempt takes its place, on every screen ([settledBy]). [latest] is
     * null where all the wallet said is that ([ContactStanding.NothingPublicOnItsWay]).
     * ← Swift `ContactRequestActivity.settle`.
     */
    fun settle(key: Key, latest: LatestContactRequests?, askedAt: Int) = _state.update { current ->
        val ended = current.ended[key] ?: return@update current
        if (current.hasAttempt(key, after = askedAt)) return@update current
        val settled = ended.settledBy(latest)
        when {
            settled == ended -> current
            settled == null -> current.copy(ended = current.ended - key)
            else -> current.copy(ended = current.ended + (key to settled))
                .withoutSyncFailures { of, _ -> of == key }
        }
    }

    /**
     * What came of a sync that the user asked for beside [key] at [place], and that started
     * at the moment [startedAt]: why it failed, null when it did not. What that screen said of
     * the last attempt is over after one that did not, but for what became of a request that
     * may be on its way, and a request that the contact has, which its own line tells. An
     * attempt since then has the last word. ← Swift `ContactRequestActivity.keepSync`.
     */
    fun syncEnded(key: Key, place: Place, failure: String?, startedAt: Int) = _state.update { current ->
        if (current.hasAttempt(key, after = startedAt)) return@update current
        if (failure != null) return@update current.withSyncFailure(key, place, failure)
        val isOver = current.ended[key]?.let {
            place.tellsOf(it.request) && !it.isUnsettled && it.end !is ContactRequestEnd.Settled && it.end != ContactRequestEnd.Interrupted &&
                (it.request.kind == Kind.ROTATION || !it.end.isDelivered)
        } == true
        // It read all that the contact waits for, whichever screen a sync before it failed on.
        current.copy(ended = if (isOver) current.ended - key else current.ended)
            .withoutSyncFailures { of, _ -> of == key }
    }

    /** The user has seen how the last request of [key] ended. */
    fun told(key: Key) = _state.update { current ->
        val ended = current.ended[key] ?: return@update current
        current.copy(ended = current.ended + (key to ended.copy(isTold = true)))
    }

    /** The same for all of [identityIdHex]'s that the contact has: the screen that said so was left. */
    fun toldDelivered(identityIdHex: String) = _state.update { current ->
        current.copy(
            ended = current.ended.mapValues { (key, ended) ->
                if (key.identityIdHex == identityIdHex && ended.end.isDelivered) ended.copy(isTold = true) else ended
            },
        )
    }

    /**
     * The requests of [identityIdHex] could be read by a read that started at the moment
     * [readAt], or how [contactIdHex] alone is reached. So what the user has seen of one that
     * stopped because that could not be read is over, and so is why a sync failed.
     */
    fun forgetFailedReads(
        identityIdHex: String,
        contactIdHex: String? = null,
        readAt: Int = Int.MAX_VALUE,
    ) = _state.update { current ->
        fun isRead(key: Key) = key.identityIdHex == identityIdHex && !current.hasAttempt(key, after = readAt)
        val read = current.copy(
            ended = current.ended.filterNot { (key, ended) ->
                isRead(key) && (contactIdHex == null || key.contactIdHex == contactIdHex) &&
                    ended.isTold && ended.wasUnread
            },
        )
        if (contactIdHex == null) read.withoutSyncFailures { key, _ -> isRead(key) } else read
    }

    /** All requests of [identityIdHex] were read since the app was opened again: the lists show whether one arrived. */
    fun forgetInterrupted(identityIdHex: String) = _state.update { current ->
        current.copy(
            ended = current.ended.filterNot { (key, ended) ->
                key.identityIdHex == identityIdHex && ended.end == ContactRequestEnd.Interrupted
            },
        )
    }

    /**
     * Another wallet manager took over. What the one before refused or could not read
     * is over where the user has seen it; of a rotation the contact's page says it, which
     * is read anew. What the contact has, or may have been sent, is still told, and so is a
     * request that still runs. The new manager's wallet holds nothing for a public one that
     * may be on its way, so its answer says nothing of that one ([Ended.isPublicInDoubt]).
     * That is told anew.
     */
    fun walletReplaced() = _state.update { current ->
        current.copy(
            ended = current.ended.mapValues { (_, ended) ->
                if (ended.isPublicInDoubt && ended.end != ContactRequestEnd.Interrupted) {
                    // The one in doubt is public, also where a private one was refused for it.
                    ended.copy(
                        request = ended.request.copy(way = Way.PUBLIC),
                        end = ContactRequestEnd.Interrupted,
                        isTold = false,
                    )
                } else {
                    ended
                }
            }.filterNot { (_, ended) ->
                (ended.isTold || ended.request.kind == Kind.ROTATION) && !ended.end.isWithContact
            },
        ).withoutSyncFailures { _, _ -> true }
    }

    /** [place] was left, which showed why a sync beside a contact of [identityIdHex] failed. Another screen's stays. */
    fun forgetSyncFailures(identityIdHex: String, place: Place) = _state.update { current ->
        current.withoutSyncFailures { key, of -> of == place && key.identityIdHex == identityIdHex }
    }

    /** The contact's page was left: what it said of the last rotation is over. One that still runs says it to the next. */
    fun leftContactPage(key: Key) = _state.update { current ->
        val isRotation = current.ended[key]?.request?.kind == Kind.ROTATION
        current.copy(ended = if (isRotation) current.ended - key else current.ended)
            .withoutSyncFailures { of, place -> of == key && place == Place.CONTACT_PAGE }
    }

    /** Forget how the requests of [keys] ended: another attempt starts, or it was said where it had to be. */
    fun forget(keys: Collection<Key>) = _state.update { it.copy(ended = it.ended - keys.toSet()) }
}
