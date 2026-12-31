package org.dashfoundation.example.services.shielded

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.example.services.shielded.ShieldedTransferCoordinator.State
import org.dashfoundation.example.testing.nativeWalletError
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * A shielded transfer of this session runs once and is told once. Nothing here holds a wallet
 * afterwards: that is the wallet's own hold.
 */
@OptIn(ExperimentalCoroutinesApi::class)
class ShieldedTransferCoordinatorTest {

    private val wallet = "aa"

    private fun TestScope.coordinator() =
        ShieldedTransferCoordinator(TestScope(UnconfinedTestDispatcher(testScheduler)))

    private fun ShieldedTransferCoordinator.stateOf(walletIdHex: String) = states.value[walletIdHex]

    @Test
    fun `should pay once for two taps, also from another screen`() = runTest {
        val coordinator = coordinator()
        val proof = CompletableDeferred<Unit>()
        var paid = 0

        assertTrue(coordinator.start(wallet) { paid++; proof.await() })
        assertFalse(coordinator.start(wallet) { paid++ })
        assertEquals(State.InFlight, coordinator.stateOf(wallet))
        assertTrue("another wallet is its own", coordinator.start("bb") {})

        proof.complete(Unit)
        assertEquals(1, paid)
        assertEquals(State.Completed, coordinator.stateOf(wallet))
    }

    @Test
    fun `should keep how a transfer ended until a form has told it`() = runTest {
        val coordinator = coordinator()
        coordinator.start(wallet) {}
        assertFalse("its message was not seen yet", coordinator.start(wallet) {})
        coordinator.told(wallet)
        assertNull(coordinator.stateOf(wallet))
        assertTrue(coordinator.start(wallet) {})
    }

    @Test
    fun `should not forget a transfer that runs when another form is told`() = runTest {
        val coordinator = coordinator()
        val proof = CompletableDeferred<Unit>()
        coordinator.start(wallet) { proof.await() }
        coordinator.told(wallet)
        assertEquals(State.InFlight, coordinator.stateOf(wallet))
        proof.complete(Unit)
    }

    /** What may be done after a failure is the wallet's class, shown and not acted on here. */
    @Test
    fun `should say how a failed transfer ended by the wallet's class`() = runTest {
        val coordinator = coordinator()
        coordinator.start(wallet) { throw nativeWalletError(18, "detail", PaymentDelivery.MAYBE_SENT) }
        val maybeSent = (coordinator.stateOf(wallet) as State.Failed).failure
        assertEquals("May have gone through", maybeSent.title)
        coordinator.told(wallet)

        coordinator.start(wallet) { throw nativeWalletError(133, "held", PaymentDelivery.NOT_SENT) }
        val refused = (coordinator.stateOf(wallet) as State.Failed).failure
        assertEquals("Not sent", refused.title)
        assertFalse(refused.holdsSlot)
    }

    /**
     * The hold after a transfer that may have been sent is the wallet's, read from the record it
     * saved before sending. Nothing of it is kept here, so once the failure was told the wallet
     * is asked again, and it refuses.
     */
    @Test
    fun `should keep no hold of its own after any failure`() = runTest {
        for (error in listOf(
            nativeWalletError(18, "detail", PaymentDelivery.MAYBE_SENT),
            nativeWalletError(6, "detail", null),
            RuntimeException("Rust panic in dash_sdk_jni"),
            CancellationException("gone"),
        )) {
            val coordinator = coordinator()
            coordinator.start(wallet) { throw error }
            assertTrue("$error", coordinator.stateOf(wallet) is State.Failed)
            assertFalse("$error: not before it was told", coordinator.start(wallet) {})
            coordinator.told(wallet)
            assertNull("$error", coordinator.stateOf(wallet))
            assertTrue("$error: the wallet decides", coordinator.start(wallet) {})
        }
    }

    @Test
    fun `should know nothing after the app was started again`() = runTest {
        coordinator().start(wallet) { throw nativeWalletError(18, "detail", PaymentDelivery.MAYBE_SENT) }
        assertEquals(emptyMap<String, State>(), coordinator().states.value)
    }
}
