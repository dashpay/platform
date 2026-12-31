package org.dashfoundation.dashsdk.credits

import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.withTimeout
import org.dashfoundation.dashsdk.wallet.PlatformAddressDestination
import org.dashfoundation.dashsdk.wallet.PlatformAddressDestinationCredit
import org.dashfoundation.dashsdk.wallet.TeardownGate
import org.dashfoundation.dashsdk.wallet.encodeDestinationCredits
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class IdentityTransferToDestinationsTest {

    private val p2pqkh = PlatformAddressDestination(byteArrayOf(0x02) + ByteArray(32) { 0x33 })

    /**
     * The typed transfer hands its arguments, the destinations encoded, to
     * its JNI bridge and returns the balance it reports. An empty list is
     * not refused here: how many recipients a transfer needs is the Rust
     * payment API's rule, so it goes over as a zero-row blob.
     */
    @Test
    fun `typed transfer marshals every list to its bridge, an empty one included`() = runTest {
        val blobs = mutableListOf<ByteArray>()
        val credits = IdentityCredits(
            destinationTransferNative = DestinationTransferNativeCall { wallet, from, blob, signer, _ ->
                assertEquals(42L, wallet)
                assertEquals(5L, signer)
                assertEquals(32, from.size)
                blobs += blob
                777L
            },
        )
        val from = ByteArray(32) { 9 }
        val one = listOf(PlatformAddressDestinationCredit(p2pqkh, 1_000))

        assertEquals(777L, credits.transferToDestinations(42, from, one, 5))
        assertEquals(777L, credits.transferToDestinations(42, from, emptyList(), 5))

        assertEquals(2, blobs.size)
        assertArrayEquals(encodeDestinationCredits(one), blobs[0])
        assertArrayEquals(byteArrayOf(0, 0, 0, 0), blobs[1])
    }

    /**
     * A transfer that completed natively after its caller was cancelled
     * still hands the balance back, so the caller can tell the credits moved
     * and does not retry the payment with a fresh nonce.
     */
    @Test
    fun `a cancelled caller still receives a completed transfer's balance`() = runBlocking {
        for (gate in listOf(TeardownGate(), null)) {
            val entered = CountDownLatch(1)
            val release = CountDownLatch(1)
            val received = CompletableDeferred<Long>()
            val credits = IdentityCredits(
                gate = gate,
                destinationTransferNative = DestinationTransferNativeCall { _, _, _, _, _ ->
                    entered.countDown()
                    // The blocking JNI call does not observe cancellation; it
                    // completes only after the caller has been cancelled.
                    release.await()
                    777L
                },
            )
            val destinations = listOf(PlatformAddressDestinationCredit(p2pqkh, 1_000))

            val op = launch(Dispatchers.Default) {
                received.complete(
                    credits.transferToDestinations(42, ByteArray(32) { 9 }, destinations, 5),
                )
            }
            try {
                assertTrue("native transfer never started", entered.await(5, TimeUnit.SECONDS))
            } finally {
                // Always release the simulated native call: a failed start
                // assertion would otherwise leave it blocked and hang runBlocking.
                op.cancel()
                release.countDown()
            }
            withTimeout(5_000) { op.join() }

            assertTrue(op.isCancelled)
            assertTrue("completed transfer balance was dropped", received.isCompleted)
            assertEquals(777L, received.await())
            gate?.let { withTimeout(5_000) { it.closeAndAwait() } }
        }
    }
}
