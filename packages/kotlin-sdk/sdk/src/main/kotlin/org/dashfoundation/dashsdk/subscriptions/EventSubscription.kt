package org.dashfoundation.dashsdk.subscriptions

import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withContext
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.ffi.NativeCleaner
import org.dashfoundation.dashsdk.ffi.SubscriptionEventData
import org.dashfoundation.dashsdk.ffi.SubscriptionNative
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.ThreadPoolExecutor
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong

/**
 * A subscription to committed state transitions (`subscribeToEvents`, protocol version 16),
 * made by [org.dashfoundation.dashsdk.Sdk.subscribeToEvents]. A thin owner of one
 * `rs-sdk-ffi` subscription handle (`dash_sdk_subscription_*`): the Rust SDK decides the
 * filter rules, the sources, reconnects, proofs, checkpoints and when the subscription is
 * interrupted.
 *
 * Collect [events] once. Collecting opens the subscription, pulls one event from Rust per
 * emission (a slow collector slows the read; nothing is buffered) and closes it when the
 * collection ends:
 * - **cancel** ([cancel], [close], or cancelling the collecting coroutine): the read in
 *   progress returns at once. After [cancel] or [close] the flow completes normally; a
 *   cancelled collector ends with its own `CancellationException`, as any flow does.
 * - **an SDK error** ends the flow with that [DashSdkError], its native code kept
 *   ([DashSdkError.nativeResultCode]): for example the request refused before the network is
 *   proven at protocol version 16, an invalid parameter for filters no node takes, or the
 *   SDK's configuration error for settings it does not take. The SDK's errors are terminal:
 *   open a new subscription from [resumeHeight].
 *
 * [resumeHeight] is the height to open the next subscription from: the highest checkpoint
 * + 1, at first the height the subscription started at. It is read from Rust after every
 * event and once more as the collection ends, also after a cancel or an error, and it stays
 * readable afterwards. Save it to continue after a restart.
 *
 * Threads: opening and every read block one thread of this subscription's own for as long
 * as they run, never a thread of [kotlinx.coroutines.Dispatchers.Main],
 * [kotlinx.coroutines.Dispatchers.Default] or [kotlinx.coroutines.Dispatchers.IO]. A
 * subscription can stay blocked in a read for hours, so it takes no thread from a shared
 * pool that other SDK work needs. The thread ends with the collection (and after a minute
 * idle while a collector is slow).
 *
 * Cancelling the collector while the subscription opens waits for the open to return: it
 * cannot be interrupted, and it uses the SDK handle, which [org.dashfoundation.dashsdk.Sdk]
 * keeps alive until it returns. Once open, the subscription keeps its own share of the SDK,
 * so closing the [org.dashfoundation.dashsdk.Sdk] does not end it.
 *
 * Swift counterpart: `PlatformEventSubscription`
 * (`Sources/SwiftDashSDK/Subscriptions/PlatformEventSubscription.swift`), over the same C
 * functions.
 */
class EventSubscription internal constructor(
    private val filtersJson: String,
    private val fromBlockHeight: ULong?,
    private val config: SubscriptionConfig?,
    private val lease: SdkLease,
    private val native: SubscriptionNativeApi,
) : AutoCloseable {

    private val collected = AtomicBoolean(false)

    @Volatile
    private var cancelled = false

    /** The session of the collection in progress, so [cancel] reaches its read. */
    @Volatile
    private var active: Session? = null

    private val _resumeHeight = MutableStateFlow<ULong?>(null)

    /**
     * The height to open the next subscription from; null until the subscription opened.
     * Only rises. Readable during and after collection.
     */
    val resumeHeight: StateFlow<ULong?> = _resumeHeight.asStateFlow()

    /**
     * The subscription's events, in the order Rust gives them. Cold: nothing is opened until
     * it is collected. It can be collected once; a second collection throws
     * [IllegalStateException]. After [cancel] or [close] a collection completes at once.
     */
    val events: Flow<SubscriptionEvent> = flow {
        check(collected.compareAndSet(false, true)) {
            "an EventSubscription's events can be collected once; subscribe again to read again"
        }
        if (cancelled) return@flow
        val thread = SubscriptionThread()
        val session = Session(native, _resumeHeight)
        active = session
        // A cancel between the check above and publishing the session reaches it here.
        if (cancelled) session.cancel()
        try {
            lease.withSdkHandle { sdkHandle ->
                // The open holds the SDK lease and its handle must reach the session, so it
                // is waited for even when the collector is cancelled meanwhile.
                withContext(NonCancellable) {
                    thread.run(onCancel = {}) {
                        session.open(sdkHandle, filtersJson, fromBlockHeight, config)
                    }
                }
            }
            while (true) {
                currentCoroutineContext().ensureActive()
                val event = thread.run(onCancel = session::cancel) { session.next() } ?: break
                emit(event)
            }
        } finally {
            // Queued behind any read still running on the subscription's thread, so the
            // handle is destroyed only after that read returned.
            withContext(NonCancellable) {
                thread.run(onCancel = {}) { session.close() }
            }
            thread.shutdown()
            active = null
        }
    }

    /**
     * Stop the subscription: a read in progress returns at once and the collection of
     * [events] completes normally, destroying the native handle. Idempotent, from any thread.
     */
    fun cancel() {
        cancelled = true
        active?.cancel()
    }

    /** [cancel]: the handle is destroyed as the collection ends, never under a read. */
    override fun close() = cancel()
}

/** Runs a block with the SDK's handle, kept alive until the block returns. */
internal fun interface SdkLease {
    suspend fun withSdkHandle(block: suspend (sdkHandle: Long) -> Unit)
}

/**
 * The JNI calls behind an [EventSubscription], as one seam so unit tests can stand in for
 * the native library, which the JVM tests cannot load. Production uses [Jni]. Unsigned values
 * are typed here; [Jni] passes their bits.
 */
internal interface SubscriptionNativeApi {
    fun open(sdk: Long, filtersJson: String, fromBlockHeight: ULong?, config: NativeSubscriptionConfig): Long
    fun next(subscription: Long): SubscriptionEventData?
    fun cancel(subscription: Long)
    fun resumeHeight(subscription: Long): ULong
    fun destroy(subscription: Long)

    /** [SubscriptionNative]'s exports. */
    object Jni : SubscriptionNativeApi {
        override fun open(
            sdk: Long,
            filtersJson: String,
            fromBlockHeight: ULong?,
            config: NativeSubscriptionConfig,
        ): Long = SubscriptionNative.open(
            sdk,
            filtersJson,
            fromBlockHeight != null,
            fromBlockHeight?.toLong() ?: 0L,
            config.hasConfig,
            config.hasSources,
            config.sources,
            config.hasIdleTimeoutMs,
            config.idleTimeoutMs,
            config.hasMaxBackoffMs,
            config.maxBackoffMs,
            config.hasInterruptedAfterFailures,
            config.interruptedAfterFailures,
        )

        override fun next(subscription: Long): SubscriptionEventData? = SubscriptionNative.next(subscription)

        override fun cancel(subscription: Long) = SubscriptionNative.cancel(subscription)

        override fun resumeHeight(subscription: Long): ULong =
            SubscriptionNative.resumeHeight(subscription).toULong()

        override fun destroy(subscription: Long) = SubscriptionNative.destroy(subscription)
    }
}

/**
 * The native handle of one collection, and the only caller of [SubscriptionNativeApi] for
 * it. [open], [next] and [close] run on the collection's [SubscriptionThread], one after the
 * other; [cancel] runs on any thread and is held off [close] by [lock], so no call starts on
 * the handle after it was destroyed. The handle is destroyed exactly once: by [close], or by
 * [NativeCleaner] if a collection is abandoned without reaching it.
 */
private class Session(
    private val native: SubscriptionNativeApi,
    private val resumeHeight: MutableStateFlow<ULong?>,
) {
    private val lock = Any()
    private val handleRef = AtomicLong(0L)
    private val cleanable = NativeCleaner.register(this, HandleCleanup(handleRef, native))

    /** Guarded by [lock]. */
    private var cancelled = false

    /** Guarded by [lock]. */
    private var closed = false

    fun open(sdkHandle: Long, filtersJson: String, fromBlockHeight: ULong?, config: SubscriptionConfig?) {
        val handle = mapNativeErrors {
            native.open(sdkHandle, filtersJson, fromBlockHeight, config.toNative())
        }
        synchronized(lock) {
            handleRef.set(handle)
            if (cancelled) native.cancel(handle)
        }
        resumeHeight.value = mapNativeErrors { native.resumeHeight(handle) }
    }

    /** The next event, or null once the subscription is cancelled. */
    fun next(): SubscriptionEvent? {
        val handle = handleRef.get()
        val data = mapNativeErrors { native.next(handle) }
            ?: throw DashSdkError.InternalError("dash_sdk_subscription_next returned no event")
        resumeHeight.value = mapNativeErrors { native.resumeHeight(handle) }
        return data.toEvent()
    }

    fun cancel() {
        synchronized(lock) {
            cancelled = true
            if (closed) return
            val handle = handleRef.get()
            if (handle != 0L) native.cancel(handle)
        }
    }

    /**
     * Read the resume height a last time, then destroy the handle. Runs after the last
     * [open] or [next] returned. A failed read keeps the last height read and does not hide
     * the error that ended the collection.
     */
    fun close() {
        synchronized(lock) {
            if (closed) return
            closed = true
        }
        val handle = handleRef.get()
        if (handle != 0L) {
            runCatching { native.resumeHeight(handle) }.onSuccess { resumeHeight.value = it }
        }
        cleanable.clean()
    }

    /** Runs on [NativeCleaner] or [close]; destroys the handle exactly once. */
    private class HandleCleanup(
        private val handleRef: AtomicLong,
        private val native: SubscriptionNativeApi,
    ) : Runnable {
        override fun run() {
            val handle = handleRef.getAndSet(0L)
            if (handle != 0L) native.destroy(handle)
        }
    }
}

/**
 * The one thread a collection blocks in Rust on, so a subscription never holds a thread of a
 * shared dispatcher. Tasks run in the order they are given. The thread ends after a minute
 * idle and is made again for the next task.
 */
private class SubscriptionThread {
    private val executor = ThreadPoolExecutor(
        1,
        1,
        IDLE_SECONDS,
        TimeUnit.SECONDS,
        LinkedBlockingQueue(),
    ) { task ->
        Thread(task, "dash-sdk-subscription-${threadIds.incrementAndGet()}").apply { isDaemon = true }
    }.apply { allowCoreThreadTimeOut(true) }

    /**
     * [block]'s result, run on this thread. A cancelled caller resumes at once, after
     * [onCancel] runs (it must return quickly), while [block] goes on to its end here.
     */
    suspend fun <T> run(onCancel: () -> Unit, block: () -> T): T =
        suspendCancellableCoroutine { continuation ->
            continuation.invokeOnCancellation { runCatching(onCancel) }
            executor.execute { continuation.resumeWith(runCatching(block)) }
        }

    /** Ends the thread once the tasks given run. */
    fun shutdown() = executor.shutdown()

    private companion object {
        const val IDLE_SECONDS = 60L
        val threadIds = AtomicInteger(0)
    }
}
