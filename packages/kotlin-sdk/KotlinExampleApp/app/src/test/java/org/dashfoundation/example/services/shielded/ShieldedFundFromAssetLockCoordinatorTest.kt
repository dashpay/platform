package org.dashfoundation.example.services.shielded

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.dashfoundation.example.services.shielded.ShieldedFundFromAssetLockController.Phase
import org.dashfoundation.example.services.shielded.ShieldedFundFromAssetLockCoordinator.StartFundingResult
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotSame
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.example.ui.wallet.ShieldedTransferHoldText
import org.dashfoundation.example.util.PaymentFailure
import org.junit.Test

/**
 * State-machine tests for [ShieldedFundFromAssetLockCoordinator] +
 * [ShieldedFundFromAssetLockController] (← the phase model in
 * `ShieldedFundFromAssetLockCoordinator.swift` /
 * `ShieldedFundFromAssetLockController.swift`).
 *
 * Same fake-backend + virtual-clock harness as the registration and
 * address-funding tests. Adds coverage for the shielded coordinator's
 * per-wallet serialization gate (a different recipient in flight on the
 * same wallet is blocked, mirroring the Rust `shield_guard` mutex).
 */
@OptIn(ExperimentalCoroutinesApi::class)
class ShieldedFundFromAssetLockCoordinatorTest {

    /** A wallet error carrying the native class (delivery discriminant, retry, held lock). */
    private fun walletError(delivery: Int, retryable: Boolean, held: ByteArray? = null) =
        DashSdkError.fromNative(
            DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 6, "boom", 0, 0, delivery, retryable, held),
        )

    private val heldRaw = ByteArray(32) { 7 } + byteArrayOf(1, 0, 0, 0)


    private val walletA = ByteArray(32) { 0xAA.toByte() }
    private val walletB = ByteArray(32) { 0xBB.toByte() }
    private val recipientX = ByteArray(43) { 0x20 }
    private val recipientY = ByteArray(43) { 0x21 }

    private fun TestScope.coordinator(
        retentionMillis: Long = 30_000L,
        pollMillis: Long = 1_000L,
    ): ShieldedFundFromAssetLockCoordinator =
        ShieldedFundFromAssetLockCoordinator(
            scope = this,
            retentionMillis = retentionMillis,
            pollMillis = pollMillis,
            now = { testScheduler.currentTime },
        )

    private fun StartFundingResult.controller(): ShieldedFundFromAssetLockController =
        (this as StartFundingResult.Started).controller

    @Test
    fun `happy path walks idle to inFlight to completed`() = runTest {
        val coordinator = coordinator()
        val gate = CompletableDeferred<Unit>()

        val controller = coordinator.startFunding(walletA, recipientX, "shield") { gate.await() }.controller()
        assertEquals(Phase.InFlight, controller.phase.value)
        assertTrue(controller.phase.value.isActive)

        gate.complete(Unit)
        advanceUntilIdle()

        assertEquals(Phase.Completed, controller.phase.value)
        assertFalse(controller.phase.value.isActive)
    }

    @Test
    fun `failure body transitions to failed`() = runTest {
        val coordinator = coordinator()
        val gate = CompletableDeferred<Unit>()

        val controller = coordinator.startFunding(walletA, recipientX, "shield") { gate.await() }.controller()
        gate.completeExceptionally(RuntimeException("proof build failed"))
        advanceUntilIdle()

        val phase = controller.phase.value
        assertTrue(phase is Phase.Failed)
        assertEquals("proof build failed", (phase as Phase.Failed).failure.detail)
        assertEquals(PaymentFailure.Action.Wait, phase.failure.action)
        assertFalse(phase.isActive)
    }

    /**
     * The wallet refuses a shield for the recipient of a shielded transfer whose outcome is not
     * known (code 133), with nothing built or sent. It is not sent, and never "may have gone through".
     */
    @Test
    fun `should report a shield the wallet refused for an unsettled transfer to its recipient as not sent`() = runTest {
        val coordinator = coordinator()
        val controller = coordinator.startFunding(walletA, recipientX, "shield") {
            throw DashSdkError.fromNative(
                DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 133, "held", 0, 0, 1, false, null),
            )
        }.controller()
        advanceUntilIdle()

        val failure = (controller.phase.value as Phase.Failed).failure
        assertEquals("Not sent", failure.title)
        assertEquals(ShieldedTransferHoldText.POOL_PAYMENT_REFUSED, failure.detail)
        assertFalse(failure.message.contains("may have gone through"))
        assertFalse("nothing left the wallet, so the slot is free", failure.holdsSlot)
    }

    @Test
    fun `single-flight returns the same controller for an in-flight slot`() = runTest {
        val coordinator = coordinator()
        val gate = CompletableDeferred<Unit>()
        var invocations = 0

        val first = coordinator.startFunding(walletA, recipientX, "shield") { invocations++; gate.await() }.controller()
        val second = coordinator.startFunding(walletA, recipientX, "shield") { invocations++; gate.await() }.controller()

        assertSame(first, second)
        assertEquals(1, coordinator.controllers.value.size)
        runCurrent()
        assertEquals(1, invocations)

        gate.complete(Unit)
        advanceUntilIdle()
    }

    @Test
    fun `different recipient on the same wallet is blocked while one is in flight`() = runTest {
        val coordinator = coordinator()
        val gate = CompletableDeferred<Unit>()

        val started = coordinator.startFunding(walletA, recipientX, "shield") { gate.await() }
        assertTrue(started is StartFundingResult.Started)

        val blocked = coordinator.startFunding(walletA, recipientY, "shield") { gate.await() }
        assertTrue(blocked is StartFundingResult.BlockedByOtherWalletFunding)
        assertSame(
            started.controller(),
            (blocked as StartFundingResult.BlockedByOtherWalletFunding).blocker,
        )
        // The blocked start added no controller.
        assertEquals(1, coordinator.controllers.value.size)

        gate.complete(Unit)
        advanceUntilIdle()
    }

    @Test
    fun `different recipient on a different wallet is allowed concurrently`() = runTest {
        val coordinator = coordinator()
        val gate = CompletableDeferred<Unit>()

        val a = coordinator.startFunding(walletA, recipientX, "shield") { gate.await() }
        val b = coordinator.startFunding(walletB, recipientY, "shield") { gate.await() }
        assertTrue(a is StartFundingResult.Started)
        assertTrue(b is StartFundingResult.Started)
        assertEquals(2, coordinator.controllers.value.size)

        gate.complete(Unit)
        advanceUntilIdle()
    }

    @Test
    fun `different recipient allowed once the first slot completes`() = runTest {
        val coordinator = coordinator()
        val firstGate = CompletableDeferred<Unit>()
        val secondGate = CompletableDeferred<Unit>()

        coordinator.startFunding(walletA, recipientX, "shield") { firstGate.await() }
        firstGate.complete(Unit)
        runCurrent() // first → Completed (not active)

        val second = coordinator.startFunding(walletA, recipientY, "shield") { secondGate.await() }
        assertTrue(second is StartFundingResult.Started)

        secondGate.complete(Unit)
        advanceUntilIdle()
    }

    @Test
    fun `completed controller is swept ~30s after success`() = runTest {
        val coordinator = coordinator(retentionMillis = 30_000L, pollMillis = 1_000L)
        val gate = CompletableDeferred<Unit>()

        val controller = coordinator.startFunding(walletA, recipientX, "shield") { gate.await() }.controller()
        gate.complete(Unit)
        runCurrent()
        assertTrue(controller.phase.value is Phase.Completed)

        advanceTimeBy(5_000L)
        runCurrent()
        assertEquals(1, coordinator.controllers.value.size)

        advanceTimeBy(30_000L)
        runCurrent()
        assertTrue(coordinator.controllers.value.isEmpty())
    }

    @Test
    fun `a failure restarts only as its payment class allows`() = runTest {
        val coordinator = coordinator()
        var invocations = 0
        val controller = coordinator.startFunding(walletA, recipientX, "shield:1") {
            invocations++; throw walletError(delivery = 3, retryable = false, held = heldRaw)
        }.controller()
        advanceUntilIdle()
        val outPoint = PaymentFailure.outPoint(ByteArray(32) { 7 }, 1)
        assertEquals(
            PaymentFailure.Action.Resume(outPoint),
            (controller.phase.value as Phase.Failed).failure.action,
        )

        val refused = coordinator.startFunding(walletA, recipientX, "shield:2") { invocations++ }
        advanceUntilIdle()
        assertEquals("no fresh shield while a lock is held", 1, invocations)
        // A caller that counts its running attempts undoes the count only
        // for a body that was not scheduled.
        assertFalse(
            "a refused start reports its body as not scheduled",
            (refused as StartFundingResult.Started).bodyScheduled,
        )

        coordinator.startFunding(walletA, recipientX, "resume:held", resuming = outPoint) { invocations++ }
        advanceUntilIdle()
        assertEquals(2, invocations)
        assertEquals(Phase.Completed, controller.phase.value)
    }

    /**
     * Dismiss drops a failed controller only when its failure releases the
     * slot (any NOT_SENT); a failure that may have left, holds a lock, or
     * has no class keeps it, and a fresh shield to the recipient does not
     * run (← Swift `testShieldedFundingFailureIsDismissedOnlyWhenNothingWasSent`).
     */
    @Test
    fun `dismiss removes a failed controller only when its payment was not sent`() = runTest {
        val coordinator = coordinator()
        listOf<Pair<Throwable, Boolean>>(
            walletError(delivery = 1, retryable = true) to true,
            walletError(delivery = 1, retryable = false) to true,
            walletError(delivery = 3, retryable = false, held = heldRaw) to false,
            walletError(delivery = 2, retryable = false) to false,
            RuntimeException("unclassified") to false,
        ).forEachIndexed { index, (error, dismissable) ->
            val recipient = ByteArray(43) { index.toByte() }
            val controller = coordinator.startFunding(walletA, recipient, "shield:$index") { throw error }.controller()
            advanceUntilIdle()
            assertTrue(controller.phase.value is Phase.Failed)

            assertEquals(error.toString(), dismissable, coordinator.dismiss(walletA, recipient))
            assertEquals(dismissable, coordinator.controller(walletA, recipient) == null)

            var ran = false
            coordinator.startFunding(walletA, recipient, "shield:$index:2") { ran = true }
            advanceUntilIdle()
            assertEquals("a fresh shield runs only after a released slot", dismissable, ran)
        }
    }

    /**
     * Release drops a failed controller only when its failure holds the slot
     * without a lock (may have left, or no class), after which a fresh
     * payment runs; it refuses a held lock (resumed instead) and a NOT_SENT
     * failure, keeping the controller (← Swift
     * `testCoordinatorsReleaseOnlyAHoldWithoutALock`).
     */
    @Test
    fun `release removes a failed controller only when it holds its slot without a lock`() = runTest {
        val coordinator = coordinator()
        listOf<Pair<Throwable, Boolean>>(
            walletError(delivery = 1, retryable = true) to false,
            walletError(delivery = 3, retryable = false, held = heldRaw) to false,
            walletError(delivery = 2, retryable = false) to true,
            RuntimeException("unclassified") to true,
        ).forEachIndexed { index, (error, releasable) ->
            val recipient = ByteArray(43) { index.toByte() }
            val controller = coordinator.startFunding(walletA, recipient, "release:$index") { throw error }.controller()
            advanceUntilIdle()
            assertTrue(controller.phase.value is Phase.Failed)

            assertEquals(error.toString(), releasable, coordinator.release(walletA, recipient))
            if (!releasable) {
                assertSame(controller, coordinator.controller(walletA, recipient))
                return@forEachIndexed
            }
            assertNull(coordinator.controller(walletA, recipient))
            var ran = false
            coordinator.startFunding(walletA, recipient, "release:$index:2") { ran = true }
            advanceUntilIdle()
            assertTrue("a fresh shield runs after a release", ran)
        }
    }

    // ------------------------------------------------------------------
    // Operation identity: two resumable locks share the default recipient
    // ------------------------------------------------------------------

    @Test
    fun `re-tapping the same resumable lock reuses the in-flight controller`() = runTest {
        val coordinator = coordinator()
        val gate = CompletableDeferred<Unit>()
        var invocations = 0

        val first = coordinator
            .startFunding(walletA, recipientX, "resume:aa:0") { invocations++; gate.await() }
            .controller()
        val second = coordinator.startFunding(walletA, recipientX, "resume:aa:0") {
            invocations++
            gate.await()
        }

        assertTrue(second is StartFundingResult.Started)
        assertSame(first, second.controller())
        runCurrent()
        assertEquals(1, invocations)

        gate.complete(Unit)
        advanceUntilIdle()
    }

    @Test
    fun `a second resumable lock on the same recipient is blocked while the first is in flight`() = runTest {
        val coordinator = coordinator()
        val gate = CompletableDeferred<Unit>()
        var secondInvocations = 0

        val first = coordinator.startFunding(walletA, recipientX, "resume:aa:0") { gate.await() }
        assertTrue(first is StartFundingResult.Started)

        // Same wallet, same (default) recipient, DIFFERENT lock: reusing
        // the first controller would silently drop this body. The caller
        // must see the wallet-serialization verdict instead.
        val second = coordinator.startFunding(walletA, recipientX, "resume:bb:0") {
            secondInvocations++
        }
        assertTrue(second is StartFundingResult.BlockedByOtherWalletFunding)
        assertSame(
            first.controller(),
            (second as StartFundingResult.BlockedByOtherWalletFunding).blocker,
        )
        assertEquals(1, coordinator.controllers.value.size)
        runCurrent()
        assertEquals(0, secondInvocations)

        gate.complete(Unit)
        advanceUntilIdle()
    }

    @Test
    fun `a second resumable lock starts during the first's completed retention window`() = runTest {
        val coordinator = coordinator(retentionMillis = 30_000L, pollMillis = 1_000L)
        val firstGate = CompletableDeferred<Unit>()
        val secondGate = CompletableDeferred<Unit>()
        var secondInvocations = 0

        val first = coordinator
            .startFunding(walletA, recipientX, "resume:aa:0") { firstGate.await() }
            .controller()
        firstGate.complete(Unit)
        runCurrent()
        assertTrue(first.phase.value is Phase.Completed)

        // Within the 30s retention window, resume a DIFFERENT lock on the
        // same recipient: a fresh controller must actually run its body —
        // the retained completed controller may show first's terminal
        // state to a re-tap of first only.
        val second = coordinator.startFunding(walletA, recipientX, "resume:bb:0") {
            secondInvocations++
            secondGate.await()
        }
        assertTrue(second is StartFundingResult.Started)
        val secondController = second.controller()
        assertNotSame(first, secondController)
        runCurrent()
        assertEquals(1, secondInvocations)
        assertEquals(Phase.InFlight, secondController.phase.value)

        // The FIRST controller's retention sweep expires while the second
        // operation is still in flight — it must not evict the
        // replacement occupying its old slot.
        advanceTimeBy(31_000L)
        runCurrent()
        assertSame(secondController, coordinator.controller(walletA, recipientX))
        assertEquals(Phase.InFlight, secondController.phase.value)

        secondGate.complete(Unit)
        advanceUntilIdle()
        assertEquals(Phase.Completed, secondController.phase.value)
    }

    // ------------------------------------------------------------------
    // Operation identity: fresh shields mint a unique id per submission
    // ------------------------------------------------------------------

    @Test
    fun `a second fresh shield with a distinct id replaces the retained completed controller`() = runTest {
        val coordinator = coordinator(retentionMillis = 30_000L, pollMillis = 1_000L)
        val firstGate = CompletableDeferred<Unit>()
        val secondGate = CompletableDeferred<Unit>()
        var secondInvocations = 0

        // The call sites mint "shield:<uuid>" at submission time; a
        // FIXED marker here would rebind to the first controller's
        // retained Completed state and never run the second body.
        val first = coordinator
            .startFunding(walletA, recipientX, "shield:attempt-1") { firstGate.await() }
            .controller()
        firstGate.complete(Unit)
        runCurrent()
        assertTrue(first.phase.value is Phase.Completed)

        // Within the retention window, a SECOND fresh shield to the
        // same recipient must replace the retained controller and
        // execute its own body.
        val second = coordinator.startFunding(walletA, recipientX, "shield:attempt-2") {
            secondInvocations++
            secondGate.await()
        }
        assertTrue(second is StartFundingResult.Started)
        val secondController = second.controller()
        assertNotSame(first, secondController)
        runCurrent()
        assertEquals(1, secondInvocations)
        assertEquals(Phase.InFlight, secondController.phase.value)

        secondGate.complete(Unit)
        runCurrent()
        assertEquals(Phase.Completed, secondController.phase.value)
        // The replacement owns the slot until its own retention sweep
        // retires it as usual.
        assertSame(secondController, coordinator.controller(walletA, recipientX))
        advanceUntilIdle()
        assertNull(coordinator.controller(walletA, recipientX))
    }

    @Test
    fun `a second fresh shield is blocked while the first is still in flight`() = runTest {
        val coordinator = coordinator()
        val gate = CompletableDeferred<Unit>()
        var secondInvocations = 0

        val first = coordinator.startFunding(walletA, recipientX, "shield:attempt-1") { gate.await() }
        assertTrue(first is StartFundingResult.Started)

        // Distinct per-submission ids mean a second fresh shield during
        // the first's flight is a DIFFERENT operation: it must surface
        // the wallet-serialization verdict, not silently rebind.
        val second = coordinator.startFunding(walletA, recipientX, "shield:attempt-2") {
            secondInvocations++
        }
        assertTrue(second is StartFundingResult.BlockedByOtherWalletFunding)
        assertSame(
            first.controller(),
            (second as StartFundingResult.BlockedByOtherWalletFunding).blocker,
        )
        assertEquals(1, coordinator.controllers.value.size)
        runCurrent()
        assertEquals(0, secondInvocations)

        gate.complete(Unit)
        advanceUntilIdle()
    }
}
