package org.dashfoundation.dashsdk.reactnative

import java.util.concurrent.atomic.AtomicReference
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineExceptionHandler
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.subscriptions.EventSubscription
import org.dashfoundation.dashsdk.subscriptions.SubscriptionEvent

/**
 * What [PlatformSubscriptions] reads of one subscription: the Kotlin SDK's
 * [EventSubscription] in the module ([asSource]), a fake in the JVM tests,
 * which cannot load the SDK's native library.
 */
internal interface SubscriptionSource {
    /** Collected once: opens the subscription, then one event per emission. */
    val events: Flow<SubscriptionEvent>

    /** `null` until the subscription opened; readable during and after collection. */
    val resumeHeight: StateFlow<ULong?>

    /** Ends the collection normally; a read in progress returns at once. */
    fun cancel()
}

/** The Kotlin SDK's subscription as a [SubscriptionSource]. */
internal fun EventSubscription.asSource(): SubscriptionSource {
    val subscription = this
    return object : SubscriptionSource {
        override val events: Flow<SubscriptionEvent> = subscription.events
        override val resumeHeight: StateFlow<ULong?> = subscription.resumeHeight
        override fun cancel() = subscription.cancel()
    }
}

/**
 * The event subscriptions one `DashSdkPlatform` module opened, by the id
 * JavaScript gave each (`subscribeToEvents` in `src/platform.ts`). The same
 * as the iOS module's `DashSdkSubscriptions`.
 *
 * Each subscription is collected by its own coroutine, which takes one
 * event from the Kotlin SDK's [EventSubscription.events] (the SDK blocks a
 * thread of its own for the read, never one of this module's), emits it
 * with the resume height read right after it, and waits for JavaScript's
 * acknowledgement ([acknowledge]) before it asks for the next. The Kotlin
 * SDK reads Rust only when asked, so at most one event is between Rust and
 * the listener. When the collection ends it emits `ended`: `failed` with
 * the SDK's error, or the reason this module cancelled it.
 *
 * What cancels a subscription and releases its native handle (the Kotlin
 * SDK destroys it as the collection ends): `remove()` in JavaScript
 * ([cancel], `removed`), its manager's close ([ManagerEntry.onClose],
 * `managerClosed`), and the module's teardown ([close]: a JavaScript reload
 * or the bridge's teardown, which reports nothing, as the module's event
 * gate is closed first).
 *
 * @param deliver delivers one event; must not throw ([EventGate.emit]).
 */
internal class PlatformSubscriptions(
    private val deliver: (Map<String, Any?>) -> Unit,
    report: (String, Throwable) -> Unit,
) {
    private val scope = CoroutineScope(
        SupervisorJob() + Dispatchers.Default + CoroutineExceptionHandler { _, error ->
            report("Unexpected failure while reading an event subscription", error)
        },
    )

    private val lock = Any()

    /** Open subscriptions by id. Under [lock]. */
    private val records = HashMap<String, Record>()

    /** The managers whose close hook is registered, one hook each. Under [lock]. */
    private val watchedManagers = HashSet<String>()

    /** Set by [close], under [lock]: nothing more is opened or delivered. */
    @Volatile
    private var closed = false

    private class Record(val managerId: String, val source: SubscriptionSource) {
        /**
         * JavaScript's acknowledgements. One given while the collector is not
         * waiting is kept until it takes it; further ones meanwhile are not
         * counted.
         */
        val credit = Channel<Unit>(Channel.CONFLATED)

        /** Set by the first cancel. */
        val cancel = AtomicReference<String?>(null)

        fun cancel(reason: String) {
            cancel.compareAndSet(null, reason)
            source.cancel()
            credit.close()
        }
    }

    /**
     * Opens [subscription] as [id] and starts collecting it. Returns its first
     * resume height once it is open, as a decimal string; throws what the SDK
     * refused the open with. Refused when [id] is open already or the module
     * was closed. A cancel before the open is known to have succeeded (the
     * manager closing) refuses it as well, with a [BridgeException].
     *
     * @param onManagerClose registers a hook run when [managerId]'s manager
     *   begins to close ([ManagerEntry.onClose]).
     */
    suspend fun open(
        id: String,
        managerId: String,
        onManagerClose: (() -> Unit) -> Unit,
        subscription: SubscriptionSource,
    ): String {
        val record = Record(managerId, subscription)
        val firstHook = synchronized(lock) {
            if (closed) throw BridgeException("the module was invalidated; no subscription is opened")
            if (records.containsKey(id)) throw BridgeException("subscriptionId names a subscription that is already open")
            records[id] = record
            watchedManagers.add(managerId)
        }
        if (firstHook) {
            onManagerClose { cancelManager(managerId) }
        }
        val opened = CompletableDeferred<ULong>()
        scope.launch { readToEnd(id, record, opened) }
        return opened.await().toString()
    }

    /** JavaScript took the last event of [id]. An unknown id is ignored. */
    fun acknowledge(id: String) {
        synchronized(lock) { records[id] }?.credit?.trySend(Unit)
    }

    /**
     * Cancels [id] (an unknown id is ignored): a read in progress returns,
     * and the collection ends with [reason] unless an earlier cancel or an
     * error came first.
     */
    fun cancel(id: String, reason: String) {
        synchronized(lock) { records[id] }?.cancel(reason)
    }

    /**
     * Stops every collector and cancels every subscription; nothing is
     * delivered from then on, and later opens are refused. A collector that
     * is cancelled lets the Kotlin SDK destroy the native handle as its
     * collection ends.
     */
    fun close() {
        val all = synchronized(lock) {
            closed = true
            records.values.toList().also { records.clear() }
        }
        scope.cancel()
        all.forEach { it.cancel(REMOVED) }
    }

    private fun cancelManager(managerId: String) {
        val ofManager = synchronized(lock) {
            watchedManagers.remove(managerId)
            records.values.filter { it.managerId == managerId }
        }
        ofManager.forEach { it.cancel(MANAGER_CLOSED) }
    }

    /**
     * Collects [record]'s subscription to its end, one event per
     * acknowledgement, settles [opened] if nothing did, and delivers `ended`
     * for a subscription that opened.
     */
    private suspend fun readToEnd(id: String, record: Record, opened: CompletableDeferred<ULong>) {
        val source = record.source
        // Resolves the open as soon as the SDK reports it, before any event.
        val watcher = scope.launch(start = CoroutineStart.UNDISPATCHED) {
            opened.complete(source.resumeHeight.filterNotNull().first())
        }
        var failure: Throwable? = null
        try {
            source.events.collect { event ->
                val height = source.resumeHeight.value ?: 0uL
                opened.complete(height)
                if (!closed) deliver(SubscriptionArgs.event(id, event, height))
                // Returns on the acknowledgement, or at once once cancelled.
                record.credit.receiveCatching()
            }
        } catch (cancelled: CancellationException) {
            // The module was torn down: nothing is reported.
            opened.completeExceptionally(cancelled)
            throw cancelled
        } catch (error: Throwable) {
            failure = error
        } finally {
            watcher.cancel()
            synchronized(lock) {
                if (records[id] === record) records.remove(id)
            }
        }
        val height = source.resumeHeight.value
        val cancel = record.cancel.get()
        if (height == null) {
            // It never opened: the open's own outcome.
            opened.completeExceptionally(failure ?: BridgeException(cancelledWhileOpening(cancel)))
            return
        }
        if (cancel != null && failure == null &&
            opened.completeExceptionally(BridgeException(cancelledWhileOpening(cancel)))
        ) {
            // Cancelled before the open was reported: refused, as on iOS.
            return
        }
        opened.complete(height)
        if (closed) return
        val reason = if (failure != null) FAILED else cancel ?: REMOVED
        deliver(SubscriptionArgs.ended(id, reason, height, failure))
    }

    private fun cancelledWhileOpening(reason: String?) = if (reason == MANAGER_CLOSED) {
        "the subscription's manager closed while it opened"
    } else {
        "the subscription was cancelled while it opened"
    }

    companion object {
        /** `ended` reasons, as `NativeSubscriptionEvent.reason` names them. */
        const val REMOVED = "removed"
        const val MANAGER_CLOSED = "managerClosed"
        const val FAILED = "failed"
    }
}
