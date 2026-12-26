package org.dashfoundation.example.ui.dashpay

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.wallet.KeyExchangeRotation

/**
 * Owns the app's requests through a key exchange while they run: first
 * requests, replies and rotations. Each one pays, reads the network for up to
 * half a minute before that and then proves for about another: a screen that is
 * left or made anew meanwhile must neither stop it, nor start a second one, nor
 * lose how it ended. So they run on the application scope, one at a time for
 * each pair whatever its kind, and every screen that offers a send, an accept,
 * a rotation or [HeldRequestRetryButton] reads [state]
 * ([PrivateRepliesPendingSnapshot.during]). It holds no payment rule: whether
 * one may be sent is the wallet's to say.
 */
internal class KeyExchangeRequestCoordinator(private val scope: CoroutineScope) {

    /** The pair of one of this app's identities and a contact (lowercase hex ids). */
    data class Key(val identityIdHex: String, val contactIdHex: String)

    enum class Kind { FIRST, REPLY, ROTATION }

    /**
     * What was asked for. [contactName] is what a text calls the contact.
     * [isRetry]: the user asked the wallet again about one that is held
     * ([State.retryOf]). [accountLabel] went out with a first request; a reply
     * carries none. [isOlder]: of one of DashPay's older types, which run in their
     * screen. Only [State.unseen] has such a one.
     */
    data class Request(
        val kind: Kind,
        val contactName: String,
        val isRetry: Boolean = false,
        val accountLabel: String? = null,
        val isOlder: Boolean = false,
    )

    /**
     * The last request of a pair that ended. [number] counts the ends, so that
     * a read of the wallet's holds can be told from one made before it.
     * [isTold]: the user has seen it. [waitsForSync]: it, or the one before it,
     * was refused for an earlier request ([wasRefusedForAnEarlierOne]) while the
     * wallet held nothing for the contact. Nothing says then when the earlier
     * one is settled, so requests have to be synced first, as the refusal asks
     * for. Where it was held, that hold says it. [followsDelivered]: the contact had
     * a request before it. Whether that is the one it was refused for, the wallet says.
     */
    data class Ended(
        val request: Request,
        val end: KeyExchangeRequestEnd,
        val number: Int,
        val isTold: Boolean = false,
        val waitsForSync: Boolean = false,
        val followsDelivered: Boolean = false,
    ) {
        /**
         * Whether the wallet sent nothing because an earlier private request to
         * the contact is not settled. That one may be paid for, also where the
         * wallet's holds do not name it, as after a restart.
         */
        val wasRefusedForAnEarlierOne: Boolean
            get() = end is KeyExchangeRequestEnd.Failed && (
                end.outcome == ContactRequestSubmissionOutcome.PrivateRequestPending ||
                    end.outcome == ContactRequestSubmissionOutcome.KeyExchangePending
                )

        /** Whether it stopped before the send because the requests could not be read. */
        val wasUnread: Boolean
            get() = end is KeyExchangeRequestEnd.NotSent && end.route is ContactRequestRouteState.Failed

        /** The contact has it after all ([landed]). Nothing is offered until the user has seen that. */
        val saysLanded: Boolean get() = end == KeyExchangeRequestEnd.Landed && !isTold
    }

    data class State(
        val running: Map<Key, Request> = emptyMap(),
        val ended: Map<Key, Ended> = emptyMap(),
        /** How many ended since the app started. */
        val ends: Int = 0,
        /**
         * The pairs whose rotation may have been paid for while the wallet
         * holds nothing for it, so nothing will say when it is settled. A
         * repeated rotation pays again, so none starts there until the wallet has
         * read all requests ([rotationReadBack]).
         */
        val unsettledRotations: Set<Key> = emptySet(),
        /**
         * The pairs whose first request or reply may have been paid for, until one
         * ended as arrived. A later attempt that sent nothing says nothing about
         * that payment, so it does not end this.
         */
        val unsettled: Map<Key, Request> = emptyMap(),
        /**
         * What was being prepared when the app was closed ([SavedLooks.cameBack]). It
         * may have gone out after the screen was saved, and nobody saw it. Nothing is
         * sent to the contact until all requests were read and the wallet can say
         * ([settleUnseen]), to no contact of the identity where it was not known yet
         * whom it was for ([UNKNOWN_CONTACT]).
         */
        val unseen: Map<Key, Request> = emptyMap(),
    ) {
        /** What keeps [key] waiting so. */
        fun unseenFor(key: Key): Request? = unseen[key] ?: unseen[key.copy(contactIdHex = UNKNOWN_CONTACT)]

        /**
         * The pairs whose request may be with the contact, by what the wallet
         * said last: whether it is, the wallet knows once it has read it
         * ([settleLanded]). Not for a rotation, as a request was there before it.
         */
        val waitsToLand: Set<Key>
            get() = unsettled.keys + ended.filterValues {
                it.request.kind != Kind.ROTATION && (it.wasRefusedForAnEarlierOne || it.waitsForSync)
            }.keys - running.keys

        /**
         * Whether no rotation starts for [key]: one may be paid for already
         * ([unsettledRotations]), or the last one was refused for an earlier request,
         * which only a sync settles ([forget]). Whether one can follow otherwise is the
         * wallet's to say ([offersRotation]).
         */
        fun refusesRotation(key: Key): Boolean = key in unsettledRotations ||
            ended[key]?.let { it.request.kind == Kind.ROTATION && it.waitsForSync } == true

        /**
         * The request that "Ask the wallet again" repeats for [key]: the one that
         * may have been sent, else the one that the wallet refused for an earlier
         * one. As it can be paid for, it is that request with all that went out with
         * it, whatever a form or a list shows now. Null where this app knows of
         * none: then there is nothing to ask again about, and the user has to choose
         * anew. Never a rotation, which pays each time.
         */
        fun retryOf(key: Key): Request? = (
            unsettled[key] ?: ended[key]?.takeIf { it.wasRefusedForAnEarlierOne || it.waitsForSync }?.request
            )?.takeIf { it.kind != Kind.ROTATION }?.copy(isRetry = true)

        /** The same for a first request or a reply that was refused so: none is offered until requests were synced. */
        fun waitsForSync(key: Key): Boolean =
            ended[key]?.let { it.request.kind != Kind.ROTATION && it.waitsForSync } == true

        /**
         * The contacts of [identityIdHex] the wallet's holds say nothing about
         * now: a request to them runs, or ended after the holds were read
         * ([readAfter], the [ends] at that read).
         */
        fun busyContacts(identityIdHex: String, readAfter: Int): Set<String> =
            (running.keys + ended.filterValues { it.number > readAfter }.keys)
                .filter { it.identityIdHex == identityIdHex }
                .mapTo(mutableSetOf()) { it.contactIdHex }
    }

    private val _state = MutableStateFlow(State())
    val state: StateFlow<State> = _state.asStateFlow()

    /**
     * Start [run] for [key], unless a request of the pair runs already, may have
     * gone out unseen ([State.unseen]), or it is a rotation that the state refuses
     * ([State.refusesRotation]). Returns whether it started. [run] says how it ended.
     */
    fun start(key: Key, request: Request, run: suspend () -> KeyExchangeRequestEnd): Boolean {
        // Launch only after this caller's own compare-and-set took the slot,
        // so two taps can never both pay.
        var hasWaitedForSync = false
        var wasWithContact = false
        while (true) {
            val current = _state.value
            if (key in current.running) return false
            if (request.kind == Kind.ROTATION && current.refusesRotation(key)) return false
            if (request.kind != Kind.ROTATION && current.unseenFor(key) != null) return false
            hasWaitedForSync = request.kind != Kind.ROTATION && current.waitsForSync(key)
            wasWithContact = request.kind != Kind.ROTATION &&
                current.ended[key]?.let { it.request.kind != Kind.ROTATION && it.end.isDelivered } == true
            val started = current.copy(running = current.running + (key to request), ended = current.ended - key)
            if (_state.compareAndSet(current, started)) break
        }
        scope.launch {
            // [run] maps what the request threw. Anything it still throws says
            // nothing about the payment.
            val result = runCatching { run() }.getOrElse {
                KeyExchangeRequestEnd.Failed(
                    outcome = ContactRequestSubmissionOutcome.MayHaveGoneThrough,
                    text = ContactRequestSubmissionOutcome.PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE,
                    isHeld = false,
                )
            }
            // The user asks again only about a request that this wallet may have paid
            // for. "Already sent" adds that nothing was paid, so what is found then is
            // said as sent.
            val end = if (request.isRetry && result == KeyExchangeRequestEnd.AlreadySent) {
                KeyExchangeRequestEnd.Landed
            } else {
                result
            }
            _state.update {
                val number = it.ends + 1
                val isUnsettledRotation = request.kind == Kind.ROTATION && end.isUnsettled
                val ended = Ended(request, end, number)
                val waitsForSync = when {
                    end.isDelivered || (end as? KeyExchangeRequestEnd.Failed)?.isHeld == true -> false
                    // An attempt that sent nothing says nothing about the earlier one either.
                    else -> ended.wasRefusedForAnEarlierOne || hasWaitedForSync
                }
                it.copy(
                    running = it.running - key,
                    ended = it.ended + (key to ended.copy(waitsForSync = waitsForSync, followsDelivered = wasWithContact)),
                    ends = number,
                    unsettledRotations = if (isUnsettledRotation) it.unsettledRotations + key else it.unsettledRotations,
                    unsettled = when {
                        end.isDelivered -> it.unsettled - key
                        request.kind != Kind.ROTATION && end is KeyExchangeRequestEnd.Failed && end.mayHaveBeenSent ->
                            it.unsettled + (key to request)
                        else -> it.unsettled
                    },
                )
            }
        }
        return true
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
     * The wallet has the request of each of [keys], so one that may have been
     * sent was ([State.waitsToLand]). Said as any request that was sent, or as one
     * that the contact had already where the user knew that ([Ended.followsDelivered]).
     */
    fun landed(keys: Collection<Key>) = _state.update { current ->
        keys.filter { it in current.waitsToLand }.fold(current) { state, key ->
            val last = state.ended[key]
            val request = state.unsettled[key] ?: last?.request ?: return@fold state
            val end = if (key !in state.unsettled && last?.followsDelivered == true) {
                // The user was told of that one, and this attempt only found it.
                last.copy(end = KeyExchangeRequestEnd.AlreadySent, waitsForSync = false)
            } else {
                Ended(request.copy(isRetry = false), KeyExchangeRequestEnd.Landed, last?.number ?: 0)
            }
            state.copy(unsettled = state.unsettled - key, ended = state.ended + (key to end))
        }
    }

    /** [request] to [key] may have gone out with nobody to see it ([State.unseen]). */
    fun mayHaveSent(key: Key, request: Request) = _state.update { it.copy(unseen = it.unseen + (key to request)) }

    /** The wallet could say of the unseen request of [key] whether the contact has it ([hasLanded]). */
    fun unseenSettled(key: Key, hasLanded: Boolean) = _state.update { current ->
        val request = current.unseen[key] ?: return@update current
        val landed = Ended(request, KeyExchangeRequestEnd.Landed, current.ended[key]?.number ?: 0)
        current.copy(
            unseen = current.unseen - key,
            ended = if (hasLanded) current.ended + (key to landed) else current.ended,
        )
    }

    /**
     * The requests of [identityIdHex] could be read, or how [contactIdHex] alone is
     * reached. So what the user has seen of one that stopped because that could not
     * be read is over.
     */
    fun forgetFailedReads(identityIdHex: String, contactIdHex: String? = null) = _state.update { current ->
        current.copy(
            ended = current.ended.filterNot { (key, ended) ->
                key.identityIdHex == identityIdHex && (contactIdHex == null || key.contactIdHex == contactIdHex) &&
                    ended.isTold && ended.wasUnread && !ended.waitsForSync
            },
        )
    }

    /**
     * Another wallet manager took over. What the one before refused or could not read
     * is over where the user has seen it; of a rotation the contact's page says it, which
     * is read anew. All that the contact has, or that may be paid for, stays: the new
     * manager knows less of it, and only a read of its requests ends it. So does a request
     * that still runs.
     */
    fun forgetRefusals() = _state.update { current ->
        current.copy(
            ended = current.ended.filterNot { (_, ended) ->
                (ended.isTold || ended.request.kind == Kind.ROTATION) && !ended.end.isWithContact && !ended.waitsForSync
            },
        )
    }

    /**
     * Forget how the requests of [keys] ended, as the wallet's requests were
     * read since. One that is unsettled stays: that read says nothing about it.
     * So does that one landed, until the user has seen it.
     */
    fun forget(keys: Collection<Key>) = _state.update { current ->
        current.copy(
            ended = current.ended.filterNot { (key, ended) ->
                key in keys && !ended.end.isUnsettled && !ended.saysLanded
            },
        )
    }

    /**
     * All requests were read since the last rotation of [key], and then the wallet's
     * answer whether another one can follow ([rotation]), null when that could not be
     * read. One that may have been paid for is the wallet's to judge from then on: it
     * allows none while that one may still land, and gives it as the answer to the
     * next one, with nothing paid, when it did.
     */
    fun rotationReadBack(key: Key, rotation: KeyExchangeRotation?) = _state.update { current ->
        val isKnown = rotation != null && rotation != KeyExchangeRotation.NOT_READ_YET
        if (!isKnown || key !in current.unsettledRotations) return@update current
        current.copy(
            unsettledRotations = current.unsettledRotations - key,
            ended = current.ended.filterNot { it.key == key && it.value.request.kind == Kind.ROTATION },
        )
    }
}
