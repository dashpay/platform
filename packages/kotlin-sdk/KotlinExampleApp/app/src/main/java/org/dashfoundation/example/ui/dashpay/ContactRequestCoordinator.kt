package org.dashfoundation.example.ui.dashpay

import java.util.UUID
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.tokens.ShieldedAddressChoice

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

    /** Tells this one, and with it this run of the app, from the one before ([KeepOpenRequests]). */
    val id: String = UUID.randomUUID().toString()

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
     * [isRetry]: the user asked the wallet again about one that is held
     * ([State.retryOf]). [accountLabel] went out with a first request; a reply
     * carries none. [code]: the scanned contact code that a first request through a key
     * exchange is sent from. It has a key in it, so it is neither logged nor kept over the
     * end of the app.
     */
    data class Request(
        val kind: Kind,
        val contactName: String,
        val way: Way = Way.KEY_EXCHANGE,
        val isRetry: Boolean = false,
        val accountLabel: String? = null,
        val code: String? = null,
        /** Of an older request that offers to be sent again: what the user chose for it. */
        val shieldedAddress: ShieldedAddressChoice = ShieldedAddressChoice.GIVE,
    ) {
        /** Without the [code]. */
        override fun toString(): String =
            "Request(kind=$kind, contactName=$contactName, way=$way, isRetry=$isRetry, accountLabel=$accountLabel)"
    }

    /**
     * The last request of a pair that ended. [number] counts the ends, so that
     * a read of the wallet's holds can be told from one made before it.
     * [isTold]: the user has seen it. [waitsForSync]: it, or the one before it,
     * was refused for an earlier request ([wasRefusedForAnEarlierOne]) while the
     * wallet held nothing for the contact. Nothing says then when the earlier
     * one is settled, so requests have to be synced first, as the refusal asks
     * for. Where it was held, that hold says it. [followsDelivered]: the contact had
     * a request through a key exchange before it. Whether that is the one it was refused for, the wallet says.
     * [mayBeEarlier]: the contact has a request, which need not be this one.
     */
    data class Ended(
        val request: Request,
        val end: ContactRequestEnd,
        val number: Int,
        val isTold: Boolean = false,
        val waitsForSync: Boolean = false,
        val followsDelivered: Boolean = false,
        val mayBeEarlier: Boolean = false,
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

        /**
         * Whether the wallet sent nothing because an earlier private request to
         * the contact is not settled. That one may be paid for, also where the
         * wallet's holds do not name it, as after a restart.
         */
        val wasRefusedForAnEarlierOne: Boolean
            get() = end is ContactRequestEnd.Failed && (
                end.outcome == ContactRequestSubmissionOutcome.PrivateRequestPending ||
                    end.outcome == ContactRequestSubmissionOutcome.KeyExchangePending
                )

        /** Whether it stopped before the send because the requests could not be read. */
        val wasUnread: Boolean
            get() = end is ContactRequestEnd.NotSent && end.route is ContactRequestRouteState.Failed

        /** The contact has it after all ([landed]). Nothing is offered until the user has seen that. */
        val saysLanded: Boolean get() = end == ContactRequestEnd.Landed && !isTold
    }

    data class State(
        val running: Map<Key, Request> = emptyMap(),
        val ended: Map<Key, Ended> = emptyMap(),
        /** How many ended since the app started. */
        val ends: Int = 0,
        /**
         * The pairs whose first request or reply through a key exchange may have
         * been paid for, until one ended as arrived. A later attempt that sent
         * nothing says nothing about that payment, so it does not end this. An
         * older request is not among them, as for [Ended.isUnsettled].
         */
        val unsettled: Map<Key, Request> = emptyMap(),
        /**
         * The first requests and replies of any kind that ended with nobody knowing whether
         * they were sent ([ContactRequestEnd.isUnconfirmed]), until the contact has one or
         * all requests were read since ([settleUnseen]). A later attempt that sent nothing
         * does not end this. While the app runs, the wallet's holds and [unsettled] say what
         * may be offered. This is for the one that comes back after it was closed
         * ([KeepOpenRequests]).
         */
        val unconfirmed: Map<Key, Ended> = emptyMap(),
        /**
         * What was being prepared ([SavedLooks.cameBack]), or [open], when the app was
         * closed. It may have gone out, and nobody saw it. Nothing is sent to the contact
         * until all requests were read and the wallet can say ([settleUnseen]), to no
         * contact of the identity where it was not known yet whom it was for
         * ([UNKNOWN_CONTACT]).
         */
        val unseen: Map<Key, Request> = emptyMap(),
    ) {
        /**
         * The first requests and replies of which it is not known now whether they went
         * out. The rotations are the wallet's to keep.
         */
        val open: Map<Key, Request>
            get() = unseen + unconfirmed.mapValues { it.value.request } +
                running.filterValues { it.kind != Kind.ROTATION }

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
         * The request that "Ask the wallet again" repeats for [key]: the one that this
         * app sent and that may be paid for, with all that went out with it, whatever a
         * form or a list shows now. Null where this app knows of none, as after a
         * restart or for one that the wallet refused: that tap sent nothing, so there is
         * nothing to ask about. Never a rotation, which pays each time, nor an older request.
         */
        fun retryOf(key: Key): Request? = unsettled[key]?.copy(isRetry = true)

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
     * Start [run] for [key], unless a request of the pair runs already or may have
     * gone out unseen ([State.unseen]). Whether a rotation can follow is the wallet's to
     * say ([offersRotation]). Returns whether it started. [run] says how it ended.
     */
    fun start(key: Key, request: Request, run: suspend () -> ContactRequestEnd): Boolean {
        // Launch only after this caller's own compare-and-set took the slot,
        // so two taps can never both pay.
        var hasWaitedForSync = false
        var wasWithContact = false
        while (true) {
            val current = _state.value
            if (key in current.running) return false
            if (request.kind != Kind.ROTATION && current.unseenFor(key) != null) return false
            hasWaitedForSync = request.kind != Kind.ROTATION && current.waitsForSync(key)
            wasWithContact = request.kind != Kind.ROTATION &&
                current.ended[key]?.let {
                    it.request.kind != Kind.ROTATION && it.request.way == Way.KEY_EXCHANGE && it.end.isDelivered
                } == true
            val started = current.copy(running = current.running + (key to request), ended = current.ended - key)
            if (_state.compareAndSet(current, started)) break
        }
        scope.launch {
            // [run] maps what the request threw. Anything it still throws says
            // nothing about whether it went out.
            val result = runCatching { run() }.getOrElse {
                ContactRequestEnd.Failed(
                    outcome = ContactRequestSubmissionOutcome.MayHaveGoneThrough,
                    text = request.way.mayHaveGoneThroughMessage,
                    isHeld = false,
                )
            }
            // The user asks again only about a request that this wallet may have paid
            // for. "Already sent" adds that nothing was paid, so what is found then is
            // said as sent.
            val end = if (request.isRetry && result == ContactRequestEnd.AlreadySent) {
                ContactRequestEnd.Landed
            } else {
                result
            }
            _state.update {
                val ended = Ended(request, end, number = it.ends + 1)
                val waitsForSync = when {
                    end.isDelivered || (end as? ContactRequestEnd.Failed)?.isHeld == true -> false
                    // An attempt that sent nothing says nothing about the earlier one either.
                    else -> ended.wasRefusedForAnEarlierOne || hasWaitedForSync
                }
                it.copy(
                    running = it.running - key,
                    ended = it.ended + (key to ended.copy(waitsForSync = waitsForSync, followsDelivered = wasWithContact)),
                    ends = ended.number,
                    unsettled = when {
                        end.isDelivered -> it.unsettled - key
                        request.kind != Kind.ROTATION && request.way == Way.KEY_EXCHANGE &&
                            end is ContactRequestEnd.Failed && end.mayHaveBeenSent -> it.unsettled + (key to request)
                        else -> it.unsettled
                    },
                    unconfirmed = when {
                        end.isDelivered -> it.unconfirmed - key
                        request.kind != Kind.ROTATION && end.isUnconfirmed -> it.unconfirmed + (key to ended)
                        else -> it.unconfirmed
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
     * The wallet has a request to each of [keys] that went through a key
     * exchange, so one that may have been sent was ([State.waitsToLand]). Said as
     * any request that was sent that way, also where an older one was refused for
     * it, or as one that the contact had already where the user knew that
     * ([Ended.followsDelivered]).
     */
    fun landed(keys: Collection<Key>) = _state.update { current ->
        keys.filter { it in current.waitsToLand }.fold(current) { state, key ->
            val last = state.ended[key]
            val request = state.unsettled[key] ?: last?.request ?: return@fold state
            val end = if (key !in state.unsettled && last?.followsDelivered == true) {
                // The user was told of that one, and this attempt only found it.
                last.copy(end = ContactRequestEnd.AlreadySent, waitsForSync = false)
            } else {
                Ended(
                    request.copy(way = Way.KEY_EXCHANGE, isRetry = false),
                    ContactRequestEnd.Landed,
                    last?.number ?: 0,
                )
            }
            state.copy(
                unsettled = state.unsettled - key,
                unconfirmed = state.unconfirmed - key,
                ended = state.ended + (key to end),
            )
        }
    }

    /** [request] to [key] may have gone out with nobody to see it ([State.unseen]). */
    fun mayHaveSent(key: Key, request: Request) = _state.update { it.copy(unseen = it.unseen + (key to request)) }

    /**
     * The wallet could say of the unseen request of [key] whether the contact has it
     * ([hasLanded]), or an earlier one ([Ended.mayBeEarlier]).
     */
    fun unseenSettled(key: Key, hasLanded: Boolean, mayBeEarlier: Boolean = false) = _state.update { current ->
        val request = current.unseen[key] ?: return@update current
        val number = current.ended[key]?.number ?: 0
        val landed = Ended(request, ContactRequestEnd.Landed, number, mayBeEarlier = mayBeEarlier)
        current.copy(
            unseen = current.unseen - key,
            ended = if (hasLanded) current.ended + (key to landed) else current.ended,
        )
    }

    /** The same of [ended], one of the [State.unconfirmed]. This app saw it end, so its screens say the rest. */
    fun confirmed(key: Key, ended: Ended) = _state.update { current ->
        if (current.unconfirmed[key] == ended) current.copy(unconfirmed = current.unconfirmed - key) else current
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
                key in keys && !ended.isUnsettled && !ended.saysLanded
            },
        )
    }
}
