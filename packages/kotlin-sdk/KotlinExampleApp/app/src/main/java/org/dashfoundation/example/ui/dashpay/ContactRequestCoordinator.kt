package org.dashfoundation.example.ui.dashpay

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

/**
 * Owns the app's contact requests while they run: first requests, replies and
 * rotations, of DashPay's older types and through a key exchange. Each reads the
 * network for up to half a minute, and one that is paid for then proves for
 * about another: a screen that is left or made anew meanwhile must neither stop
 * it, nor start a second one, nor lose how it ended. So they run on the
 * application scope, one at a time for each pair whatever its kind, and every
 * screen that offers a send, an accept, a rotation or [HeldRequestRetryButton]
 * reads [state] ([PrivateRepliesPendingSnapshot.during]). It holds no rule about
 * sending: whether a request may go out is the wallet's to say.
 */
internal class ContactRequestCoordinator(private val scope: CoroutineScope) {

    /** The pair of one of this app's identities and a contact (lowercase hex ids). */
    data class Key(val identityIdHex: String, val contactIdHex: String)

    enum class Kind { FIRST, REPLY, ROTATION }

    /** How a request goes out. */
    enum class Way {
        /** Through a key exchange, paid from the shielded balance (protocol version 16). */
        KEY_EXCHANGE,

        /** A `privateContactRequest`, paid from the shielded balance. */
        PRIVATE,

        /** A `contactRequest` document. */
        PUBLIC,

        /** A reply the way the request came, private or public: the wallet decides. */
        IN_KIND,
        ;

        /** For one that may have gone through: which read shows it. */
        val mayHaveGoneThroughMessage: String
            get() = when (this) {
                KEY_EXCHANGE, PRIVATE -> ContactRequestSubmissionOutcome.PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE
                PUBLIC -> ContactRequestSubmissionOutcome.MAY_HAVE_GONE_THROUGH_MESSAGE
                IN_KIND -> ContactRequestSubmissionOutcome.IN_KIND_MAY_HAVE_GONE_THROUGH_MESSAGE
            }
    }

    /**
     * What was asked for. [contactName] is what a text calls the contact.
     * [isRetry]: the user asked the wallet again about one that is held.
     */
    data class Request(
        val kind: Kind,
        val contactName: String,
        val way: Way = Way.KEY_EXCHANGE,
        val isRetry: Boolean = false,
    )

    /**
     * The last request of a pair that ended. [number] counts the ends, so that
     * a read of the wallet's holds can be told from one made before it.
     * [isTold]: the user has seen it.
     */
    data class Ended(
        val request: Request,
        val end: ContactRequestEnd,
        val number: Int,
        val isTold: Boolean = false,
    ) {
        /**
         * Whether a payment through a key exchange may have gone out while the
         * wallet holds nothing for it, so that nothing will say when it is
         * settled. The contact stays held here then. For an older request the
         * wallet's next read decides alone, as it keeps that hold itself.
         */
        val isUnsettled: Boolean
            get() = request.way == Way.KEY_EXCHANGE && end is ContactRequestEnd.Failed &&
                end.mayHaveBeenSent && !end.isHeld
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
         * The pairs whose first request or reply through a key exchange may have
         * been paid for, until one ended as arrived. A later attempt that sent
         * nothing says nothing about that payment, so it does not end this. An
         * older request is not among them, as for [Ended.isUnsettled].
         */
        val unsettled: Set<Key> = emptySet(),
    ) {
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
     * a rotation after an unsettled one. Returns whether it started. [run] says
     * how it ended.
     */
    fun start(key: Key, request: Request, run: suspend () -> ContactRequestEnd): Boolean {
        // Launch only after this caller's own compare-and-set took the slot,
        // so two taps can never both pay.
        while (true) {
            val current = _state.value
            if (key in current.running) return false
            if (request.kind == Kind.ROTATION && key in current.unsettledRotations) return false
            val started = current.copy(running = current.running + (key to request), ended = current.ended - key)
            if (_state.compareAndSet(current, started)) break
        }
        scope.launch {
            // [run] maps what the request threw. Anything it still throws says
            // nothing about whether it went out.
            val end = runCatching { run() }.getOrElse {
                ContactRequestEnd.Failed(
                    outcome = ContactRequestSubmissionOutcome.MayHaveGoneThrough,
                    text = request.way.mayHaveGoneThroughMessage,
                    isHeld = false,
                )
            }
            _state.update {
                val ended = Ended(request, end, number = it.ends + 1)
                val isUnsettledRotation = request.kind == Kind.ROTATION && ended.isUnsettled
                it.copy(
                    running = it.running - key,
                    ended = it.ended + (key to ended),
                    ends = ended.number,
                    unsettledRotations = if (isUnsettledRotation) it.unsettledRotations + key else it.unsettledRotations,
                    unsettled = when {
                        end.isDelivered -> it.unsettled - key
                        request.kind != Kind.ROTATION && request.way == Way.KEY_EXCHANGE &&
                            end is ContactRequestEnd.Failed && end.mayHaveBeenSent -> it.unsettled + key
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
        current.copy(ended = current.ended.filterNot { (key, ended) -> key in keys && !ended.isUnsettled })
    }
}
