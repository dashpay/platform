package org.dashfoundation.example.services.shielded

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.example.services.shielded.ShieldedTransferCoordinator.State
import org.dashfoundation.example.services.shielded.ShieldedTransferCoordinator.Transfer
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** A shielded transfer runs once, and one that may have been sent holds its wallet until the user releases it. */
@OptIn(ExperimentalCoroutinesApi::class)
class ShieldedTransferCoordinatorTest {

    private val wallet = "aa"
    private val transfer = Transfer(recipient = "bob", amount = 5)

    private fun TestScope.coordinator() =
        ShieldedTransferCoordinator(TestScope(UnconfinedTestDispatcher(testScheduler)))

    private fun walletError(delivery: PaymentDelivery?) = DashSdkError.PlatformWallet.WalletOperation(
        "detail",
        DashSDKException(1006, "detail", null, paymentDelivery = delivery),
    )

    @Test
    fun `should pay once for two taps, also from another screen`() = runTest {
        val coordinator = coordinator()
        val proof = CompletableDeferred<Unit>()
        var paid = 0

        assertTrue(coordinator.start(wallet, transfer) { paid++; proof.await() })
        assertFalse(coordinator.start(wallet, transfer) { paid++ })
        assertFalse("to anybody else", coordinator.start(wallet, Transfer("carol", 1)) { paid++ })
        assertTrue("another wallet is its own", coordinator.start("bb", transfer) {})

        proof.complete(Unit)
        assertEquals(1, paid)
        assertEquals(State.Completed(transfer), coordinator.states.value[wallet])
    }

    @Test
    fun `should be free again once a completed transfer was told`() = runTest {
        val coordinator = coordinator()
        coordinator.start(wallet, transfer) {}
        assertFalse("its message was not seen yet", coordinator.start(wallet, transfer) {})
        coordinator.told(wallet)
        assertNull(coordinator.states.value[wallet])
        assertTrue(coordinator.start(wallet, transfer) {})
    }

    @Test
    fun `should be free again once a refused transfer was told`() = runTest {
        val coordinator = coordinator()
        coordinator.start(wallet, transfer) { throw walletError(PaymentDelivery.NOT_SENT) }
        coordinator.told(wallet)
        assertNull(coordinator.states.value[wallet])
    }

    /** Whatever raised it: from the call on, only the wallet can say that nothing was sent. */
    @Test
    fun `should hold after every failure that may have been sent, until it is released`() = runTest {
        for (error in listOf(
            walletError(PaymentDelivery.MAYBE_SENT),
            walletError(null),
            RuntimeException("Rust panic in dash_sdk_jni"),
            CancellationException("gone"),
            OutOfMemoryError("heap"),
        )) {
            val coordinator = coordinator()
            coordinator.start(wallet, transfer) { throw error }
            assertFalse("$error", coordinator.start(wallet, transfer) {})

            coordinator.told(wallet)
            val held = coordinator.states.value[wallet]
            assertTrue("$error: closing its message ends nothing", held is State.Failed && held.isTold)
            assertFalse("$error", coordinator.start(wallet, transfer) {})
            assertFalse("$error: to anybody", coordinator.start(wallet, Transfer("carol", 1)) {})

            coordinator.release(wallet)
            assertTrue("$error", coordinator.start(wallet, transfer) {})
        }
    }

    @Test
    fun `should release nothing that runs or ended for certain`() = runTest {
        val coordinator = coordinator()
        val proof = CompletableDeferred<Unit>()
        coordinator.start(wallet, transfer) { proof.await() }
        coordinator.release(wallet)
        coordinator.told(wallet)
        assertEquals(State.InFlight(transfer), coordinator.states.value[wallet])

        proof.complete(Unit)
        coordinator.release(wallet)
        assertEquals(State.Completed(transfer), coordinator.states.value[wallet])
    }
}
