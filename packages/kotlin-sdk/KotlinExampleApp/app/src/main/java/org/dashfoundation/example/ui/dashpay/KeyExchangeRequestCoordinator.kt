package org.dashfoundation.example.ui.dashpay

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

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
     * [isRetry]: the user asked the wallet again about one that is held.
     */
    data class Request(val kind: Kind, val contactName: String, val isRetry: Boolean = false)

    /**
     * The last request of a pair that ended. [number] counts the ends, so that
     * a read of the wallet's holds can be told from one made before it.
     * [isTold]: the user has seen it.
     */
    data class Ended(
        val request: Request,
        val end: KeyExchangeRequestEnd,
        val number: Int,
        val isTold: Boolean = false,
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

        /**
         * The same, while the wallet held nothing for the contact. Nothing says
         * then when the earlier one is settled, so requests have to be synced
         * first, as the refusal asks for. Where it was held, that hold says it.
         */
        val waitsForSync: Boolean
            get() = wasRefusedForAnEarlierOne && end is KeyExchangeRequestEnd.Failed && !end.isHeld
    }

    data class State(
        val running: Map<Key, Request> = emptyMap(),
        val ended: Map<Key, Ended> = emptyMap(),
        /** How many ended since the app started. */
        val ends: Int = 0,
        /**
         * The pairs whose rotation may have been paid for while the wallet
         * holds nothing for it, so nothing will say when it is settled. A
         * repeated rotation pays again, so none starts there until the app is
         * restarted.
         */
        val unsettledRotations: Set<Key> = emptySet(),
        /**
         * The pairs whose first request or reply may have been paid for, until one
         * ended as arrived. A later attempt that sent nothing says nothing about
         * that payment, so it does not end this.
         */
        val unsettled: Set<Key> = emptySet(),
    ) {
        /**
         * Whether no rotation starts for [key]: one may be paid for already
         * ([unsettledRotations]), or the last one was refused for an earlier
         * request, which only a sync settles ([forget]).
         */
        fun refusesRotation(key: Key): Boolean = key in unsettledRotations ||
            ended[key]?.let { it.request.kind == Kind.ROTATION && it.waitsForSync } == true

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
     * Start [run] for [key], unless a request of the pair runs already or it is
     * a rotation that the state refuses ([State.refusesRotation]). Returns
     * whether it started. [run] says how it ended.
     */
    fun start(key: Key, request: Request, run: suspend () -> KeyExchangeRequestEnd): Boolean {
        // Launch only after this caller's own compare-and-set took the slot,
        // so two taps can never both pay.
        while (true) {
            val current = _state.value
            if (key in current.running) return false
            if (request.kind == Kind.ROTATION && current.refusesRotation(key)) return false
            val started = current.copy(running = current.running + (key to request), ended = current.ended - key)
            if (_state.compareAndSet(current, started)) break
        }
        scope.launch {
            // [run] maps what the request threw. Anything it still throws says
            // nothing about the payment.
            val end = runCatching { run() }.getOrElse {
                KeyExchangeRequestEnd.Failed(
                    outcome = ContactRequestSubmissionOutcome.MayHaveGoneThrough,
                    text = ContactRequestSubmissionOutcome.PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE,
                    isHeld = false,
                )
            }
            _state.update {
                val number = it.ends + 1
                val isUnsettledRotation = request.kind == Kind.ROTATION && end.isUnsettled
                it.copy(
                    running = it.running - key,
                    ended = it.ended + (key to Ended(request, end, number)),
                    ends = number,
                    unsettledRotations = if (isUnsettledRotation) it.unsettledRotations + key else it.unsettledRotations,
                    unsettled = when {
                        end.isDelivered -> it.unsettled - key
                        request.kind != Kind.ROTATION && end is KeyExchangeRequestEnd.Failed && end.mayHaveBeenSent ->
                            it.unsettled + key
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
     * Forget how the requests of [keys] ended, as the wallet's requests were
     * read since. One that is unsettled stays: that read says nothing about it.
     */
    fun forget(keys: Collection<Key>) = _state.update { current ->
        current.copy(ended = current.ended.filterNot { (key, ended) -> key in keys && !ended.end.isUnsettled })
    }
}
