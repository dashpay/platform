package org.dashfoundation.dashsdk.reactnative

import java.util.Collections
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class EventGateTest {

    private val delivered: MutableList<String> = Collections.synchronizedList(mutableListOf())
    private val reports: MutableList<String> = Collections.synchronizedList(mutableListOf())

    private fun gate(deliver: (String) -> Unit = { delivered += it }) = EventGate(
        convert = { event: Map<String, Any?> -> event["type"].toString() },
        deliver = deliver,
        report = { message, _ -> reports += message },
    )

    @Test
    fun shouldDeliverUntilClosedAndNeverAfter() {
        val gate = gate()
        gate.emit(mapOf("type" to "shieldedSyncProgress"))
        gate.close()
        gate.emit(mapOf("type" to "shieldedBalance"))
        assertEquals(listOf("shieldedSyncProgress"), delivered)
        assertTrue(gate.isClosed)
    }

    /**
     * close() returns only once a delivery in progress has ended: after it,
     * React Native frees the emitter's native side.
     */
    @Test
    fun shouldWaitForADeliveryInProgressBeforeClosing() {
        val entered = CountDownLatch(1)
        val release = CountDownLatch(1)
        val gate = gate { value ->
            entered.countDown()
            release.await(5, TimeUnit.SECONDS)
            delivered += value
        }
        val emitter = Thread { gate.emit(mapOf("type" to "dashPaySyncing")) }.also { it.start() }
        assertTrue(entered.await(5, TimeUnit.SECONDS))

        val closed = CountDownLatch(1)
        Thread {
            gate.close()
            closed.countDown()
        }.start()
        assertFalse("close() must wait for the delivery", closed.await(200, TimeUnit.MILLISECONDS))

        release.countDown()
        assertTrue(closed.await(5, TimeUnit.SECONDS))
        emitter.join(5_000)
        assertEquals(listOf("dashPaySyncing"), delivered)
    }

    /** A conversion or delivery that throws is reported and dropped; emit never throws. */
    @Test
    fun shouldReportAndDropWhatFails() {
        val failing = EventGate(
            convert = { _: Map<String, Any?> -> throw IllegalArgumentException("Could not convert") },
            deliver = { _: Unit -> },
            report = { message, _ -> reports += message },
        )
        failing.emit(mapOf("type" to "shieldedBalance"))
        gate { throw IllegalStateException("no emitter") }.emit(mapOf("type" to "shieldedTreeProgress"))
        assertEquals(listOf("Dropped a shieldedBalance event", "Dropped a shieldedTreeProgress event"), reports)
    }
}
