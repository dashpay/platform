package org.dashfoundation.example.services.shielded

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.awaitCancellation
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
import java.io.IOException

/** A shielded transfer runs once, and one that may have been sent holds its wallet until the user releases it. */
@OptIn(ExperimentalCoroutinesApi::class)
class ShieldedTransferCoordinatorTest {

    private val wallet = "aa"
    private val transfer = Transfer("bob", "tdash1z", amount = 5, startedAtMillis = 1_798_000_000_000)
    private val toCarol = Transfer("carol", "tdash1y", amount = 1, startedAtMillis = 1_798_000_000_001)

    /** What the device keeps past the app's process. */
    private val device = InMemoryPreferences()

    /** A second one on the same [device] is what a start of the app makes. */
    private fun TestScope.coordinator(device: InMemoryPreferences = this@ShieldedTransferCoordinatorTest.device) =
        ShieldedTransferCoordinator(
            TestScope(UnconfinedTestDispatcher(testScheduler)),
            ShieldedTransferStore(device),
        )

    private fun ShieldedTransferCoordinator.stateOf(walletIdHex: String) = states.value.orEmpty()[walletIdHex]

    private fun assertHeld(coordinator: ShieldedTransferCoordinator, why: String = "") {
        val held = coordinator.stateOf(wallet)
        assertTrue("$why: $held", held is State.Failed && held.failure.holdsSlot)
        assertTrue("$why: the user can release it", (held as State.Failed).failure.releasableAfterReconciliation)
        assertEquals(why, transfer, held.transfer)
        assertFalse(why, coordinator.start(wallet, transfer) { throw AssertionError("paid twice") })
        assertFalse("$why: to anybody", coordinator.start(wallet, toCarol) { throw AssertionError("paid twice") })
    }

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
        assertFalse("to anybody else", coordinator.start(wallet, toCarol) { paid++ })
        assertTrue("another wallet is its own", coordinator.start("bb", transfer) {})

        proof.complete(Unit)
        assertEquals(1, paid)
        assertEquals(State.Completed(transfer), coordinator.stateOf(wallet))
    }

    @Test
    fun `should be free again once a completed transfer was told`() = runTest {
        val coordinator = coordinator()
        coordinator.start(wallet, transfer) {}
        assertFalse("its message was not seen yet", coordinator.start(wallet, transfer) {})
        coordinator.told(wallet)
        assertNull(coordinator.stateOf(wallet))
        assertTrue(coordinator.start(wallet, transfer) {})
    }

    @Test
    fun `should be free again once a refused transfer was told`() = runTest {
        val coordinator = coordinator()
        coordinator.start(wallet, transfer) { throw walletError(PaymentDelivery.NOT_SENT) }
        coordinator.told(wallet)
        assertNull(coordinator.stateOf(wallet))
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
            val coordinator = coordinator(InMemoryPreferences())
            coordinator.start(wallet, transfer) { throw error }
            assertFalse("$error", coordinator.start(wallet, transfer) {})

            coordinator.told(wallet)
            val held = coordinator.stateOf(wallet)
            assertTrue("$error: closing its message ends nothing", held is State.Failed && held.isTold)
            assertFalse("$error", coordinator.start(wallet, transfer) {})
            assertFalse("$error: to anybody", coordinator.start(wallet, toCarol) {})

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
        assertEquals(State.InFlight(transfer), coordinator.stateOf(wallet))

        proof.complete(Unit)
        coordinator.release(wallet)
        assertEquals(State.Completed(transfer), coordinator.stateOf(wallet))
    }

    @Test
    fun `should still hold after the app was started again, until it is released`() = runTest {
        val first = coordinator()
        first.start(wallet, transfer) { throw walletError(PaymentDelivery.MAYBE_SENT) }
        first.told(wallet)
        assertHeld(first)

        repeat(2) { assertHeld(coordinator(), "start ${it + 1}") }
        val again = coordinator()
        assertTrue("another wallet is free", again.start("bb", transfer) {})
        val held = again.stateOf(wallet) as State.Failed
        assertTrue("it is not told a second time", held.isTold)
        assertEquals("bob at tdash1z", held.transfer.recipient)
        assertTrue(held.failure.message, held.failure.message.startsWith("The payment may have gone through."))

        again.release(wallet)
        assertNull(again.stateOf(wallet))
        assertNull("the record is gone", coordinator().stateOf(wallet))
        assertTrue(coordinator().start(wallet, transfer) {})
    }

    /** The app ended before anything said how the payment did. */
    @Test
    fun `should hold a transfer that ran, or whose end nobody saw, when the app ended`() = runTest {
        coordinator().start(wallet, transfer) { awaitCancellation() }
        assertHeld(coordinator(), "it ran")

        coordinator().release(wallet)
        val completed = coordinator()
        completed.start(wallet, transfer) {}
        assertHeld(coordinator(), "completed, not seen")
        completed.told(wallet)
        assertNull("completed and seen", coordinator().stateOf(wallet))
    }

    @Test
    fun `should have the transfer stored before it is paid`() = runTest {
        var atThePayment: Map<String, Transfer>? = null
        coordinator().start(wallet, transfer) { atThePayment = ShieldedTransferStore(device).transfers() }
        assertEquals(mapOf(wallet to transfer), atThePayment)
    }

    @Test
    fun `should keep nothing of a transfer that was not sent`() = runTest {
        coordinator().start(wallet, transfer) { throw walletError(PaymentDelivery.NOT_SENT) }
        assertNull(coordinator().stateOf(wallet))
        assertEquals(emptySet<String>(), device.names)
    }

    @Test
    fun `should pay nothing that it could not store`() = runTest {
        for (error in listOf(IOException("full"), OutOfMemoryError("full"))) {
            device.writeError = error
            val coordinator = coordinator()
            var paid = 0
            coordinator.start(wallet, transfer) { paid++ }
            assertEquals("$error", 0, paid)
            val failure = (coordinator.stateOf(wallet) as State.Failed).failure
            assertEquals(
                "Nothing was sent. You can try again. This device could not store the transfer first: full",
                failure.message,
            )
            assertFalse("$error", failure.holdsSlot)
        }
    }

    @Test
    fun `should start nothing until it could read what an earlier run left`() = runTest {
        coordinator().start(wallet, transfer) { throw walletError(PaymentDelivery.MAYBE_SENT) }
        for (error in listOf(IOException("not now"), OutOfMemoryError("not now"))) {
            device.readError = error
            val coordinator = coordinator()
            assertNull("$error", coordinator.states.value)
            assertEquals("not now", coordinator.readFailure.value)
            assertFalse("$error", coordinator.start("bb", transfer) { throw AssertionError("paid") })

            device.readError = null
            coordinator.read()
            assertNull("$error", coordinator.readFailure.value)
            assertHeld(coordinator, "$error")
        }
        assertTrue(coordinator().start("bb", transfer) {})
    }

    /** Else the reason would stay on the form for good, as nothing is read after a read that succeeded. */
    @Test
    fun `should not say that it could not read once another read succeeded`() = runTest {
        coordinator().start(wallet, transfer) { throw walletError(PaymentDelivery.MAYBE_SENT) }
        val slowRead = CompletableDeferred<Unit>()
        device.beforeRead = {
            device.beforeRead = {}
            slowRead.await()
        }
        val coordinator = coordinator()
        coordinator.read()
        slowRead.completeExceptionally(IOException("late"))

        assertNull(coordinator.readFailure.value)
        assertHeld(coordinator)
    }
}
