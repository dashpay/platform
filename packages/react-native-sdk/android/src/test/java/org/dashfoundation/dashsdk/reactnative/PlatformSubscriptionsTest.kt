package org.dashfoundation.dashsdk.reactnative

import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.async
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.subscriptions.SubscriptionEvent
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

/**
 * The Android module's event subscription registry (`PlatformSubscriptions`)
 * over a fake of the Kotlin SDK's subscription: one event in flight until
 * JavaScript acknowledges it, and every way a subscription ends, with what
 * it reports.
 */
class PlatformSubscriptionsTest {

    /**
     * Stands in for the Kotlin SDK's `EventSubscription`: it opens at
     * [opensAt] (after [openGate], when given), then gives what [push] queued,
     * one read per item, a checkpoint moving the resume height past it. A
     * [Throwable] pushed ends the collection with it. [cancel] ends it
     * normally at the next read.
     */
    private class FakeSource(
        private val opensAt: ULong,
        private val failOpen: Throwable? = null,
        private val openGate: CompletableDeferred<Unit>? = null,
    ) : SubscriptionSource {
        private val items = Channel<Any>(Channel.UNLIMITED)
        private val height = MutableStateFlow<ULong?>(null)
        val reads = AtomicInteger(0)
        val cancels = AtomicInteger(0)

        @Volatile
        private var cancelled = false

        override val resumeHeight: StateFlow<ULong?> = height

        override val events: Flow<SubscriptionEvent> = flow {
            openGate?.await()
            failOpen?.let { throw it }
            if (cancelled) return@flow
            height.value = opensAt
            while (true) {
                if (cancelled) return@flow
                val item = items.receiveCatching().getOrNull() ?: return@flow
                if (cancelled) return@flow
                reads.incrementAndGet()
                when (item) {
                    is Throwable -> throw item
                    is SubscriptionEvent -> {
                        if (item is SubscriptionEvent.Checkpoint) height.value = item.blockHeight + 1u
                        emit(item)
                    }
                }
            }
        }

        fun push(item: Any) {
            items.trySend(item)
        }

        override fun cancel() {
            cancels.incrementAndGet()
            cancelled = true
            items.close()
        }
    }

    private val delivered = Channel<Map<String, Any?>>(Channel.UNLIMITED)
    private val reports = mutableListOf<String>()
    private val subscriptions = PlatformSubscriptions({ delivered.trySend(it) }, { message, _ -> reports += message })

    /** The close hooks registered per manager, as `ManagerEntry.onClose` would hold them. */
    private val hooks = mutableMapOf<String, MutableList<() -> Unit>>()

    private fun hookOf(managerId: String): (() -> Unit) -> Unit = { hook ->
        hooks.getOrPut(managerId) { mutableListOf() } += hook
    }

    private suspend fun next(): Map<String, Any?> = withTimeout(5_000) { delivered.receive() }

    /** No event arrives within a short wait. */
    private suspend fun nothingMore() {
        delay(150)
        assertTrue(delivered.tryReceive().isFailure)
    }

    private fun checkpoint(height: ULong) = SubscriptionEvent.Checkpoint(height)

    @Test
    fun `should resolve the first resume height and read the next event only after the last was acknowledged`() =
        runBlocking {
            val source = FakeSource(opensAt = 9_007_199_254_740_993uL)

            val height = subscriptions.open("s1", "m1", hookOf("m1"), source)
            assertEquals("9007199254740993", height)
            source.push(checkpoint(9_007_199_254_740_993uL))
            source.push(SubscriptionEvent.Interrupted)
            source.push(SubscriptionEvent.Resumed)

            val first = next()
            assertEquals("checkpoint", first["type"])
            assertEquals("9007199254740994", first["resumeHeight"])
            nothingMore()
            assertEquals(1, source.reads.get())

            subscriptions.acknowledge("s1")
            assertEquals("interrupted", next()["type"])
            nothingMore()
            assertEquals(2, source.reads.get())

            subscriptions.acknowledge("s1")
            assertEquals("resumed", next()["type"])
            assertEquals(3, source.reads.get())
        }

    @Test
    fun `should count an acknowledgement given twice once`() = runBlocking {
        val source = FakeSource(opensAt = 1uL)
        source.push(checkpoint(1uL))
        source.push(checkpoint(2uL))
        source.push(checkpoint(3uL))
        subscriptions.open("s1", "m1", hookOf("m1"), source)

        next()
        subscriptions.acknowledge("s1")
        subscriptions.acknowledge("s1")
        next()
        nothingMore()
        assertEquals(2, source.reads.get())
    }

    @Test
    fun `should end removed after cancel, with the final resume height, and forget the subscription`() =
        runBlocking {
            val source = FakeSource(opensAt = 10uL)
            source.push(checkpoint(10uL))
            subscriptions.open("s1", "m1", hookOf("m1"), source)
            next()

            subscriptions.cancel("s1", PlatformSubscriptions.REMOVED)
            val end = next()

            assertEquals(
                mapOf("type" to "ended", "subscriptionId" to "s1", "resumeHeight" to "11", "reason" to "removed"),
                end,
            )
            subscriptions.cancel("s1", PlatformSubscriptions.REMOVED)
            subscriptions.acknowledge("s1")
            nothingMore()
            assertEquals(1, source.cancels.get())
        }

    @Test
    fun `should end failed with the SDK error's fields and the resume height reached`() = runBlocking {
        val source = FakeSource(opensAt = 10uL)
        source.push(checkpoint(10uL))
        source.push(DashSdkError.InvalidParameter("every source failed"))
        subscriptions.open("s1", "m1", hookOf("m1"), source)
        next()

        subscriptions.acknowledge("s1")
        val end = next()

        assertEquals("ended", end["type"])
        assertEquals("failed", end["reason"])
        assertEquals("11", end["resumeHeight"])
        @Suppress("UNCHECKED_CAST")
        val error = end["error"] as Map<String, Any?>
        assertEquals("sdk", error["domain"])
        assertEquals("every source failed", error["message"])
    }

    @Test
    fun `should throw a refused open as it came, and report no end`() = runBlocking {
        val refusal = DashSdkError.InvalidParameter("protocol version 16 is not active")
        val source = FakeSource(opensAt = 1uL, failOpen = refusal)

        try {
            subscriptions.open("s1", "m1", hookOf("m1"), source)
            fail("expected the open to be refused")
        } catch (error: DashSdkError.InvalidParameter) {
            assertEquals("protocol version 16 is not active", error.message)
        }
        nothingMore()
        // The id is free again.
        val again = FakeSource(opensAt = 5uL)
        assertEquals("5", subscriptions.open("s1", "m1", hookOf("m1"), again))
    }

    @Test
    fun `should refuse an id that is open already`() = runBlocking {
        subscriptions.open("s1", "m1", hookOf("m1"), FakeSource(opensAt = 1uL))
        try {
            subscriptions.open("s1", "m1", hookOf("m1"), FakeSource(opensAt = 1uL))
            fail("expected a refusal")
        } catch (error: BridgeException) {
            assertEquals("subscriptionId names a subscription that is already open", error.message)
        }
    }

    @Test
    fun `should end every subscription of a manager managerClosed when it closes, with one hook per manager`() =
        runBlocking {
            val first = FakeSource(opensAt = 1uL)
            val second = FakeSource(opensAt = 2uL)
            val other = FakeSource(opensAt = 3uL)
            subscriptions.open("s1", "m1", hookOf("m1"), first)
            subscriptions.open("s2", "m1", hookOf("m1"), second)
            subscriptions.open("s3", "m2", hookOf("m2"), other)
            assertEquals(1, hooks.getValue("m1").size)

            hooks.getValue("m1").forEach { it() }
            val ends = listOf(next(), next()).sortedBy { it["subscriptionId"] as String }

            assertEquals(listOf("s1", "s2"), ends.map { it["subscriptionId"] })
            assertEquals(listOf("managerClosed", "managerClosed"), ends.map { it["reason"] })
            assertEquals(listOf("1", "2"), ends.map { it["resumeHeight"] })
            nothingMore()
            assertEquals(0, other.cancels.get())
        }

    @Test
    fun `should refuse the open when the manager closes before the open is reported`() = runBlocking {
        val gate = CompletableDeferred<Unit>()
        val source = FakeSource(opensAt = 1uL, openGate = gate)
        val opening = async { runCatching { subscriptions.open("s1", "m1", hookOf("m1"), source) } }
        while (hooks["m1"] == null) delay(5)

        hooks.getValue("m1").forEach { it() }
        gate.complete(Unit)
        val outcome = withTimeout(5_000) { opening.await() }

        val error = outcome.exceptionOrNull()
        assertTrue(error is BridgeException)
        assertEquals("the subscription's manager closed while it opened", error?.message)
        nothingMore()
    }

    @Test
    fun `should cancel every subscription on close, report nothing, and refuse later opens`() = runBlocking {
        val source = FakeSource(opensAt = 1uL)
        source.push(checkpoint(1uL))
        subscriptions.open("s1", "m1", hookOf("m1"), source)
        next()

        subscriptions.close()

        assertEquals(1, source.cancels.get())
        nothingMore()
        try {
            subscriptions.open("s2", "m1", hookOf("m1"), FakeSource(opensAt = 1uL))
            fail("expected a refusal")
        } catch (error: BridgeException) {
            assertEquals("the module was invalidated; no subscription is opened", error.message)
        }
        assertEquals(emptyList<String>(), reports)
    }
}
