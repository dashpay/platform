package org.dashfoundation.dashsdk.tokens

import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.cancel
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.dashfoundation.dashsdk.wallet.TeardownGate
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * [Dashpay.sendPayment] under coroutine cancellation. The blocking JNI call
 * cannot observe cancellation, so a payment can go out after its caller was
 * cancelled; the caller must still get the result, or it cannot tell the
 * payment was sent and may send it again. A cancellation that lands before
 * the call is dispatched must still throw without sending anything.
 *
 * Real dispatchers, as in `TeardownGateTest`: the contract is about a
 * blocking call on another thread finishing after the cancel.
 */
class DashpaySendPaymentCancellationTest {

    private val txid = ByteArray(32) { (it + 1).toByte() }
    private val feeDuffs = 0x0102_0304_0506L

    /** The native `txid[32] || feeDuffs(u64 LE)` shape. */
    private fun packed(): ByteArray =
        txid + ByteArray(8) { i -> ((feeDuffs ushr (8 * i)) and 0xFF).toByte() }

    @Test
    fun `should return a payment that completed after its caller was cancelled`() = runBlocking {
        for (gate in listOf(TeardownGate(), null)) {
            val entered = CountDownLatch(1)
            val release = CountDownLatch(1)
            val received = CompletableDeferred<Dashpay.SendPaymentResult?>()
            val dashpay = Dashpay(
                walletHandle = 42,
                gate = gate,
                paymentNative = DashPayPaymentNativeCall { wallet, from, to, amount, memo, signer ->
                    assertEquals(42L, wallet)
                    assertEquals(32, from.size)
                    assertEquals(32, to.size)
                    assertEquals(50_000L, amount)
                    assertEquals("rent", memo)
                    assertEquals(7L, signer)
                    entered.countDown()
                    // The blocking JNI call does not observe cancellation; it
                    // completes only after the caller has been cancelled.
                    release.await()
                    packed()
                },
            )

            val op = launch(Dispatchers.Default) {
                val result = dashpay.sendPayment(
                    ByteArray(32) { 1 }, ByteArray(32) { 2 }, 50_000, 7, memo = "rent",
                )
                // No suspension between the call and here: the cancelled
                // caller still sees the completed payment.
                received.complete(result)
            }
            try {
                assertTrue("native payment never started", entered.await(5, TimeUnit.SECONDS))
            } finally {
                // Always release the simulated native call: a failed start
                // assertion would otherwise leave it blocked and hang runBlocking.
                op.cancel()
                release.countDown()
            }
            withTimeout(5_000) { op.join() }

            assertTrue(op.isCancelled)
            assertTrue("completed payment result was dropped", received.isCompleted)
            val result = received.await()
            assertNotNull("a completed payment came back as null", result)
            assertArrayEquals(txid, result!!.txid)
            assertEquals(feeDuffs, result.feeDuffs)
            // The gate's slot was released on that path too.
            gate?.let { withTimeout(5_000) { it.closeAndAwait() } }
        }
    }

    @Test
    fun `should throw and send nothing when cancelled before the call is dispatched`() = runBlocking {
        for (gate in listOf(TeardownGate(), null)) {
            val nativeCalls = AtomicInteger(0)
            val outcome = CompletableDeferred<Throwable?>()
            val dashpay = Dashpay(
                walletHandle = 42,
                gate = gate,
                paymentNative = DashPayPaymentNativeCall { _, _, _, _, _, _ ->
                    nativeCalls.incrementAndGet()
                    packed()
                },
            )

            val op = launch(Dispatchers.Default) {
                outcome.complete(
                    runCatching {
                        // Cancelled before the gate dispatches to IO.
                        currentCoroutineContext().cancel()
                        dashpay.sendPayment(ByteArray(32) { 1 }, ByteArray(32) { 2 }, 50_000, 7)
                    }.exceptionOrNull(),
                )
            }
            withTimeout(5_000) { op.join() }

            assertTrue(outcome.await() is CancellationException)
            assertEquals("the payment was sent", 0, nativeCalls.get())
            gate?.let { withTimeout(5_000) { it.closeAndAwait() } }
        }
    }

    @Test
    fun `should refuse a payment once the gate is closing and send nothing`() = runBlocking {
        val gate = TeardownGate()
        val nativeCalls = AtomicInteger(0)
        val dashpay = Dashpay(
            walletHandle = 42,
            gate = gate,
            paymentNative = DashPayPaymentNativeCall { _, _, _, _, _, _ ->
                nativeCalls.incrementAndGet()
                packed()
            },
        )
        gate.closeAndAwait()

        val error = runCatching {
            dashpay.sendPayment(ByteArray(32) { 1 }, ByteArray(32) { 2 }, 50_000, 7)
        }.exceptionOrNull()

        assertTrue(error is IllegalStateException)
        assertEquals(TeardownGate.CLOSED_MESSAGE, error?.message)
        assertEquals("the payment was sent", 0, nativeCalls.get())
    }
}
