package org.dashfoundation.dashsdk.subscriptions

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.flow.toList
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.NativeResultCode
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.ffi.SubscriptionEventData
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong

private fun event(kind: Int, height: Long = 0) =
    SubscriptionEventData(kind, height, 0, 16, ByteArray(32), ByteArray(0), IntArray(0), IntArray(0))

private fun cancelledData() = event(SubscriptionEventData.KIND_CANCELLED)

/**
 * [EventSubscription]'s flow over a fake of the native calls that behaves as the C functions
 * document: `next` blocks until an event or a cancel, a cancelled subscription answers
 * Cancelled now and on every later call, and no call may start after `destroy`.
 */
class EventSubscriptionTest {

    private val beyondDouble: ULong = (1uL shl 53) + 1uL

    /** The C functions' behaviour, recorded. */
    private class FakeNative(private val openError: DashSDKException? = null) : SubscriptionNativeApi {
        val calls = CopyOnWriteArrayList<String>()
        val nextThreads = CopyOnWriteArrayList<String>()
        val callsAfterDestroy = CopyOnWriteArrayList<String>()
        val destroyed = AtomicInteger(0)
        val resume = AtomicLong(100)
        var openedWith: Pair<Long, String>? = null
        val nextEntered = LinkedBlockingQueue<Unit>()

        private val outcomes = LinkedBlockingQueue<() -> SubscriptionEventData>()

        @Volatile
        private var cancelled = false

        fun deliver(data: SubscriptionEventData, resumeAfter: Long? = null) {
            outcomes.put {
                resumeAfter?.let(resume::set)
                data
            }
        }

        fun fail(error: DashSDKException) {
            outcomes.put { throw error }
        }

        private fun record(call: String) {
            if (destroyed.get() > 0) callsAfterDestroy += call
            calls += call
        }

        override fun open(sdk: Long, filtersJson: String, fromBlockHeight: ULong?, config: NativeSubscriptionConfig): Long {
            record("open")
            openError?.let { throw it }
            openedWith = sdk to filtersJson
            return HANDLE
        }

        override fun next(subscription: Long): SubscriptionEventData {
            record("next")
            nextThreads += Thread.currentThread().name
            if (cancelled) return cancelledData()
            nextEntered.put(Unit)
            val outcome = outcomes.take()
            return if (cancelled) cancelledData() else outcome()
        }

        override fun cancel(subscription: Long) {
            record("cancel")
            cancelled = true
            outcomes.put { cancelledData() }
        }

        override fun resumeHeight(subscription: Long): ULong {
            record("resumeHeight")
            return resume.get().toULong()
        }

        override fun destroy(subscription: Long) {
            record("destroy")
            destroyed.incrementAndGet()
        }

        companion object {
            const val HANDLE = 0x5151L
        }
    }

    private fun subscription(native: FakeNative, filtersJson: String = "[]") = EventSubscription(
        filtersJson = filtersJson,
        fromBlockHeight = null,
        config = null,
        lease = { block -> block(SDK_HANDLE) },
        native = native,
    )

    private fun FakeNative.awaitBlockedInNext() {
        if (nextEntered.poll(5, TimeUnit.SECONDS) == null) fail("next was never called")
        // The fake now waits for an outcome.
    }

    private fun assertDestroyedOnceAndNothingAfter(native: FakeNative) {
        assertEquals(1, native.destroyed.get())
        assertEquals(emptyList<String>(), native.callsAfterDestroy)
        assertEquals("destroy", native.calls.last())
    }

    @Test
    fun shouldEmitEventsInOrderAndCompleteNormallyOnCancel() = runBlocking {
        val native = FakeNative()
        native.deliver(
            SubscriptionEventData(
                SubscriptionEventData.KIND_STATE_TRANSITION, 7, 9, 16, ByteArray(32) { 1 },
                byteArrayOf(2), intArrayOf(0), IntArray(0),
            ),
        )
        native.deliver(event(SubscriptionEventData.KIND_CHECKPOINT, 7), resumeAfter = 8)
        native.deliver(event(SubscriptionEventData.KIND_INTERRUPTED))
        native.deliver(event(SubscriptionEventData.KIND_RESUMED))
        val subscription = subscription(native, filtersJson = """[{"addresses":{"addresses":["a"]}}]""")
        val received = mutableListOf<SubscriptionEvent>()

        withTimeout(10_000) {
            subscription.events.collect { event ->
                received += event
                if (received.size == 4) subscription.cancel()
            }
        }

        assertEquals(
            listOf(
                SubscriptionEvent.StateTransition(7u, 9u, 16u, ByteArray(32) { 1 }, byteArrayOf(2), listOf(0u), emptyList()),
                SubscriptionEvent.Checkpoint(7u),
                SubscriptionEvent.Interrupted,
                SubscriptionEvent.Resumed,
            ),
            received,
        )
        assertEquals(SDK_HANDLE to """[{"addresses":{"addresses":["a"]}}]""", native.openedWith)
        // One native next per emission, then the one that reports the cancel.
        assertEquals(5, native.calls.count { it == "next" })
        assertEquals(8uL, subscription.resumeHeight.value)
        assertDestroyedOnceAndNothingAfter(native)
    }

    @Test
    fun shouldPublishTheResumeHeightBeforeTheEventItFollows() = runBlocking {
        val native = FakeNative()
        native.deliver(event(SubscriptionEventData.KIND_CHECKPOINT, beyondDouble.toLong()), resumeAfter = (beyondDouble + 1uL).toLong())
        val subscription = subscription(native)
        assertNull(subscription.resumeHeight.value)

        withTimeout(10_000) {
            subscription.events.collect { event ->
                assertEquals(SubscriptionEvent.Checkpoint(beyondDouble), event)
                assertEquals(beyondDouble + 1uL, subscription.resumeHeight.value)
                subscription.cancel()
            }
        }
        assertEquals(beyondDouble + 1uL, subscription.resumeHeight.value)
    }

    @Test
    fun shouldReturnABlockedReadWhenCancelledAndCompleteNormally() = runBlocking {
        val native = FakeNative()
        val subscription = subscription(native)
        val collected = async(Dispatchers.Default) { subscription.events.toList() }

        native.awaitBlockedInNext()
        subscription.cancel()

        assertEquals(emptyList<SubscriptionEvent>(), withTimeout(10_000) { collected.await() })
        assertTrue(native.calls.contains("cancel"))
        assertEquals(100uL, subscription.resumeHeight.value)
        assertDestroyedOnceAndNothingAfter(native)
    }

    @Test
    fun shouldCancelTheNativeReadWhenTheCollectorIsCancelled() = runBlocking {
        val native = FakeNative()
        val subscription = subscription(native)
        val job = launch(Dispatchers.Default) { subscription.events.collect { } }

        native.awaitBlockedInNext()
        withTimeout(10_000) { job.cancelAndJoin() }

        assertTrue(job.isCancelled)
        assertTrue(native.calls.contains("cancel"))
        // The flow ends only after the read returned and the handle was destroyed.
        assertDestroyedOnceAndNothingAfter(native)
    }

    @Test
    fun shouldFailWithTheSdkErrorAndItsCode() = runBlocking {
        val native = FakeNative()
        native.deliver(event(SubscriptionEventData.KIND_CHECKPOINT, 41), resumeAfter = 42)
        native.fail(DashSDKException(5, "protocol version 16 is not active"))
        val subscription = subscription(native)
        val received = mutableListOf<SubscriptionEvent>()

        val error = withTimeout(10_000) {
            runCatching { subscription.events.collect { received += it } }.exceptionOrNull()
        }

        assertTrue("$error", error is DashSdkError.ProtocolError)
        assertEquals(NativeResultCode(NativeResultCode.Family.SDK, 5), (error as DashSdkError).nativeResultCode)
        assertEquals(listOf<SubscriptionEvent>(SubscriptionEvent.Checkpoint(41u)), received)
        // Readable after the error, as the collection ended.
        assertEquals(42uL, subscription.resumeHeight.value)
        assertDestroyedOnceAndNothingAfter(native)
    }

    @Test
    fun shouldFailWithoutAHandleToDestroyWhenTheOpenIsRefused() = runBlocking {
        val native = FakeNative(openError = DashSDKException(1, "filters_json is not a JSON array"))
        val subscription = subscription(native)

        val error = withTimeout(10_000) { runCatching { subscription.events.collect { } }.exceptionOrNull() }

        assertTrue("$error", error is DashSdkError.InvalidParameter)
        assertEquals(listOf("open"), native.calls)
        assertEquals(0, native.destroyed.get())
        assertNull(subscription.resumeHeight.value)
    }

    @Test
    fun shouldBlockOnlyTheSubscriptionsOwnThread() = runBlocking {
        val native = FakeNative()
        native.deliver(event(SubscriptionEventData.KIND_RESUMED))
        val subscription = subscription(native)

        withTimeout(10_000) { subscription.events.collect { subscription.cancel() } }

        assertTrue(native.nextThreads.toString(), native.nextThreads.all { it.startsWith("dash-sdk-subscription-") })
    }

    @Test
    fun shouldCompleteAtOnceWithoutOpeningWhenCancelledBeforeCollection() = runBlocking {
        val native = FakeNative()
        val subscription = subscription(native)
        subscription.close()

        assertEquals(emptyList<SubscriptionEvent>(), withTimeout(10_000) { subscription.events.toList() })
        assertEquals(emptyList<String>(), native.calls)
    }

    /** A cancel while the subscription opens reaches it as soon as its handle exists. */
    @Test
    fun shouldCancelASubscriptionCancelledWhileItOpens() = runBlocking {
        val opening = CountDownLatch(1)
        val release = CompletableDeferred<Unit>()
        val native = FakeNative()
        val subscription = EventSubscription(
            filtersJson = "[]",
            fromBlockHeight = 5uL,
            config = null,
            lease = { block ->
                opening.countDown()
                release.await()
                block(SDK_HANDLE)
            },
            native = native,
        )
        val collected = async(Dispatchers.Default) { subscription.events.toList() }
        assertTrue(opening.await(5, TimeUnit.SECONDS))
        subscription.cancel()
        release.complete(Unit)

        assertEquals(emptyList<SubscriptionEvent>(), withTimeout(10_000) { collected.await() })
        assertTrue(native.calls.indexOf("cancel") > native.calls.indexOf("open"))
        assertDestroyedOnceAndNothingAfter(native)
    }

    @Test
    fun shouldRefuseASecondCollection() = runBlocking {
        val native = FakeNative()
        native.deliver(event(SubscriptionEventData.KIND_RESUMED))
        val subscription = subscription(native)
        withTimeout(10_000) { subscription.events.collect { subscription.cancel() } }

        assertThrows(IllegalStateException::class.java) {
            runBlocking { subscription.events.collect { } }
        }
        assertEquals(1, native.calls.count { it == "open" })
    }

    private companion object {
        const val SDK_HANDLE = 0x77L
    }
}
