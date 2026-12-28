package org.dashfoundation.example.services.assetlock

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.dashfoundation.example.services.assetlock.AddressFundFromAssetLockController.Phase
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.example.util.PaymentFailure
import org.junit.Test

/**
 * State-machine tests for [AddressFundFromAssetLockCoordinator] +
 * [AddressFundFromAssetLockController] (← the phase model in
 * `AddressFundFromAssetLockCoordinator.swift` /
 * `AddressFundFromAssetLockController.swift`).
 *
 * A fake funding backend (a [CompletableDeferred] resolved by the test)
 * stands in for the FFI body, so phase reduction, single-flight, and the
 * 30s retention sweep are exercised deterministically. Time is driven off
 * the test scheduler — the coordinator/controller read a `now` clock bound
 * to `testScheduler.currentTime`, so `advanceTimeBy` moves both the
 * `delay`-based poll loop AND the wall-clock comparison together.
 */
@OptIn(ExperimentalCoroutinesApi::class)
class AddressFundFromAssetLockCoordinatorTest {

    /** A wallet error carrying the native class (delivery discriminant, retry, held lock). */
    private fun walletError(delivery: Int, retryable: Boolean, held: ByteArray? = null) =
        DashSdkError.fromNative(
            DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 6, "boom", 0, 0, delivery, retryable, held),
        )

    private val heldRaw = ByteArray(32) { 7 } + byteArrayOf(1, 0, 0, 0)


    private val walletA = ByteArray(32) { 0xAA.toByte() }
    private val walletB = ByteArray(32) { 0xBB.toByte() }
    private val recipient0 = ByteArray(20) { 0x10 }
    private val recipient1 = ByteArray(20) { 0x11 }

    private fun TestScope.coordinator(
        retentionMillis: Long = 30_000L,
        pollMillis: Long = 1_000L,
    ): AddressFundFromAssetLockCoordinator =
        AddressFundFromAssetLockCoordinator(
            scope = this,
            retentionMillis = retentionMillis,
            pollMillis = pollMillis,
            now = { testScheduler.currentTime },
        )

    @Test
    fun `happy path walks idle to inFlight to completed`() = runTest {
        val coordinator = coordinator()
        val gate = CompletableDeferred<Long>()

        val controller = coordinator.startFunding(
            walletId = walletA,
            platformAccountIndex = 0,
            recipientHash = recipient0,
            recipientType = 0,
            body = { gate.await() },
        )
        assertEquals(Phase.InFlight, controller.phase.value)
        assertTrue(controller.phase.value.isActive)

        gate.complete(123_456L)
        advanceUntilIdle()

        assertEquals(Phase.Completed(123_456L), controller.phase.value)
        assertFalse(controller.phase.value.isActive)
    }

    @Test
    fun `failure body transitions to failed and is not active`() = runTest {
        val coordinator = coordinator()
        val gate = CompletableDeferred<Long>()

        val controller = coordinator.startFunding(walletA, 0, recipient0, 0) { gate.await() }
        gate.completeExceptionally(IllegalStateException("asset lock rejected"))
        advanceUntilIdle()

        val phase = controller.phase.value
        assertTrue(phase is Phase.Failed)
        assertEquals("asset lock rejected", (phase as Phase.Failed).failure.detail)
        assertEquals(PaymentFailure.Action.Wait, phase.failure.action)
        assertFalse(phase.isActive)
    }

    @Test
    fun `single-flight returns the same controller for an in-flight slot`() = runTest {
        val coordinator = coordinator()
        val gate = CompletableDeferred<Long>()
        var invocations = 0

        val first = coordinator.startFunding(walletA, 0, recipient0, 0) { invocations++; gate.await() }
        val second = coordinator.startFunding(walletA, 0, recipient0, 0) { invocations++; gate.await() }

        assertSame(first, second)
        assertEquals(1, coordinator.controllers.value.size)
        runCurrent()
        assertEquals(1, invocations)

        gate.complete(1L)
        advanceUntilIdle()
    }

    @Test
    fun `distinct slots on the same wallet get distinct controllers`() = runTest {
        val coordinator = coordinator()
        val gate = CompletableDeferred<Long>()

        val a0 = coordinator.startFunding(walletA, 0, recipient0, 0) { gate.await() }
        val a0acct1 = coordinator.startFunding(walletA, 1, recipient0, 0) { gate.await() }
        val a1 = coordinator.startFunding(walletA, 0, recipient1, 0) { gate.await() }

        assertEquals(3, coordinator.controllers.value.size)
        assertTrue(a0 !== a0acct1 && a0 !== a1 && a0acct1 !== a1)
        assertTrue(coordinator.hasInFlightFundings)

        gate.complete(1L)
        advanceUntilIdle()
    }

    @Test
    fun `a failure that may have left or holds a lock runs no fresh funding`() = runTest {
        val coordinator = coordinator()
        var invocations = 0
        val maybe = coordinator.startFunding(walletA, 0, recipient0, 0) {
            invocations++; throw walletError(delivery = 2, retryable = false)
        }
        advanceUntilIdle()
        coordinator.startFunding(walletA, 0, recipient0, 0) { invocations++; 1L }
        advanceUntilIdle()
        assertEquals(1, invocations)
        assertTrue(maybe.phase.value is Phase.Failed)

        val held = coordinator.startFunding(walletA, 1, recipient0, 0) {
            invocations++; throw walletError(delivery = 3, retryable = false, held = heldRaw)
        }
        advanceUntilIdle()
        val outPoint = PaymentFailure.outPoint(ByteArray(32) { 7 }, 1)
        assertEquals(
            PaymentFailure.Action.Resume(outPoint),
            (held.phase.value as Phase.Failed).failure.action,
        )
        coordinator.startFunding(walletA, 1, recipient0, 0) { invocations++; 1L }
        advanceUntilIdle()
        assertEquals("no fresh funding while a lock is held", 2, invocations)
        coordinator.startFunding(walletA, 1, recipient0, 0, resuming = outPoint) { invocations++; 5L }
        advanceUntilIdle()
        assertEquals(3, invocations)
        assertEquals(Phase.Completed(5L), held.phase.value)
    }

    @Test
    fun `retry after failure re-fires the body`() = runTest {
        val coordinator = coordinator()
        val retryGate = CompletableDeferred<Long>()
        var invocations = 0

        // Any NOT_SENT allows running it again (here a retryable one). Thrown from the
        // body itself: a deferred's await would rethrow a recovered copy
        // without the native cause that carries the class.
        val controller = coordinator.startFunding(walletA, 0, recipient0, 0) {
            invocations++; throw walletError(delivery = 1, retryable = true)
        }
        advanceUntilIdle()
        assertTrue(controller.phase.value is Phase.Failed)

        val retried = coordinator.startFunding(walletA, 0, recipient0, 0) { invocations++; retryGate.await() }
        assertSame(controller, retried)
        assertEquals(Phase.InFlight, controller.phase.value)
        runCurrent()
        assertEquals(2, invocations)

        retryGate.complete(9L)
        advanceUntilIdle()
        assertTrue(controller.phase.value is Phase.Completed)
    }

    @Test
    fun `completed controller is swept ~30s after success`() = runTest {
        val coordinator = coordinator(retentionMillis = 30_000L, pollMillis = 1_000L)
        val gate = CompletableDeferred<Long>()

        val controller = coordinator.startFunding(walletA, 0, recipient0, 0) { gate.await() }
        gate.complete(1L)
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
    fun `failed controller is retained indefinitely`() = runTest {
        val coordinator = coordinator()
        val gate = CompletableDeferred<Long>()

        coordinator.startFunding(walletA, 0, recipient0, 0) { gate.await() }
        gate.completeExceptionally(RuntimeException("nope"))
        advanceUntilIdle()

        advanceTimeBy(120_000L)
        advanceUntilIdle()
        assertEquals(1, coordinator.controllers.value.size)
    }

    /**
     * Dismiss drops a failed controller only when its failure releases the
     * slot (any NOT_SENT); a failure that may have left, holds a lock, or
     * has no class keeps it, and a fresh funding of the recipient does not
     * run (← Swift `testAddressFundingFailureIsDismissedOnlyWhenNothingWasSent`).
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
            val recipient = ByteArray(20) { index.toByte() }
            val controller = coordinator.startFunding(walletA, 0, recipient, 0) { throw error }
            advanceUntilIdle()
            assertTrue(controller.phase.value is Phase.Failed)

            assertEquals(error.toString(), dismissable, coordinator.dismiss(walletA, 0, recipient))
            assertEquals(dismissable, coordinator.controller(walletA, 0, recipient) == null)

            var ran = false
            val again = coordinator.startFunding(walletA, 0, recipient, 0) { ran = true; 1L }
            advanceUntilIdle()
            assertEquals("a fresh funding runs only after a released slot", dismissable, ran)
            if (!dismissable) assertSame(controller, again)
        }
    }

    /**
     * A Dismiss tapped on the failure, but handled once a retry runs, must
     * not free the slot: a second funding could then run beside the first
     * (← Swift `testShouldNotDismissAFundingInFlight`).
     */
    @Test
    fun `dismiss keeps a funding that is in flight again`() = runTest {
        val coordinator = coordinator()
        val recipient = ByteArray(20) { 9 }
        val controller = coordinator.startFunding(walletA, 0, recipient, 0) {
            throw walletError(delivery = 1, retryable = true)
        }
        advanceUntilIdle()
        assertTrue(controller.phase.value is Phase.Failed)

        val finish = CompletableDeferred<Long>()
        assertSame(controller, coordinator.startFunding(walletA, 0, recipient, 0) { finish.await() })
        runCurrent()
        assertTrue(controller.phase.value is Phase.InFlight)
        assertFalse(coordinator.dismiss(walletA, 0, recipient))
        assertSame(controller, coordinator.controller(walletA, 0, recipient))

        finish.complete(1L)
        advanceUntilIdle()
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
            val recipient = ByteArray(20) { index.toByte() }
            val controller = coordinator.startFunding(walletA, 0, recipient, 0) { throw error }
            advanceUntilIdle()
            assertTrue(controller.phase.value is Phase.Failed)

            assertEquals(error.toString(), releasable, coordinator.release(walletA, 0, recipient))
            if (!releasable) {
                assertSame(controller, coordinator.controller(walletA, 0, recipient))
                return@forEachIndexed
            }
            assertNull(coordinator.controller(walletA, 0, recipient))
            var ran = false
            coordinator.startFunding(walletA, 0, recipient, 0) { ran = true; 1L }
            advanceUntilIdle()
            assertTrue("a fresh funding runs after a release", ran)
        }
    }

    /**
     * A payment to someone else picks no address of this wallet, so it is
     * keyed by its lock: two locks are two payments, a second tap on one
     * pays once, and neither takes the slot of a funding of this wallet.
     */
    @Test
    fun `payments to someone else are keyed by their lock and pick no address`() = runTest {
        val coordinator = coordinator()
        val lockA = PaymentFailure.outPoint(ByteArray(32) { 7 }, 0)
        val lockB = PaymentFailure.outPoint(ByteArray(32) { 7 }, 1)
        val gateB = CompletableDeferred<Unit>()
        var paidA = 0

        val a = coordinator.completeRecordedPayment(walletA, lockA) { paidA++ }
        runCurrent()
        assertEquals("no payee's balance is reported", Phase.Completed(null), a.phase.value)
        assertNull(a.recipientHash)
        assertNull(a.platformAccountIndex)
        assertSame(a, coordinator.completeRecordedPayment(walletA, lockA) { paidA++ })
        runCurrent()
        assertEquals(1, paidA)

        val b = coordinator.completeRecordedPayment(walletA, lockB) { gateB.await() }
        val own = coordinator.startFunding(walletA, 0, recipient0, 0) { 9L }
        runCurrent()
        assertEquals(Phase.InFlight, b.phase.value)
        assertEquals(Phase.Completed(9L), own.phase.value)
        assertEquals(3, coordinator.controllers.value.keys.size)
        assertEquals(3, setOf(a.slotRowId, b.slotRowId, own.slotRowId).size)
        assertSame(a, coordinator.recordedPayment(walletA, lockA.outPointHex))
        assertSame(b, coordinator.recordedPayment(walletA, lockB.outPointHex))
        assertNull(coordinator.recordedPayment(walletB, lockA.outPointHex))

        gateB.complete(Unit)
        advanceUntilIdle()
    }

    /**
     * A payment to someone else whose outcome is unknown is not sent again by
     * a tap: it stays failed until the user reconciled it. One the wallet
     * says still holds its lock is resumed with that very lock, and one that
     * was not sent may simply run again.
     */
    @Test
    fun `an unknown outcome never pays someone else again`() = runTest {
        val coordinator = coordinator()
        val held = PaymentFailure.outPoint(ByteArray(32) { 7 }, 1)
        for ((index, case) in listOf(
            walletError(delivery = 2, retryable = false) to false,
            RuntimeException("unclassified") to false,
            walletError(delivery = 3, retryable = false, held = heldRaw) to true,
            walletError(delivery = 1, retryable = false) to true,
        ).withIndex()) {
            val (error, runsAgain) = case
            val wallet = ByteArray(32) { index.toByte() }
            var runs = 0
            val first = coordinator.completeRecordedPayment(wallet, held) { runs++; throw error }
            advanceUntilIdle()
            assertTrue(first.phase.value is Phase.Failed)

            coordinator.completeRecordedPayment(wallet, held) { runs++ }
            advanceUntilIdle()
            assertEquals(error.toString(), if (runsAgain) 2 else 1, runs)
            if (runsAgain) continue

            assertTrue(coordinator.releaseRecordedPayment(wallet, held.outPointHex))
            assertNull(coordinator.recordedPayment(wallet, held.outPointHex))
            coordinator.completeRecordedPayment(wallet, held) { runs++ }
            advanceUntilIdle()
            assertEquals("runs only once released", 2, runs)
        }
    }

    /** One slot per lock: the payment and its refund never run at the same time, in either order. */
    @Test
    fun `a payment and its refund share one slot`() = runTest {
        val coordinator = coordinator()
        val lock = PaymentFailure.outPoint(ByteArray(32) { 7 }, 0)
        for ((index, refundFirst) in listOf(true, false).withIndex()) {
            val wallet = ByteArray(32) { index.toByte() }
            val gate = CompletableDeferred<Unit>()
            var second = 0
            val refund: (suspend () -> Unit) -> AddressFundFromAssetLockController =
                { coordinator.refundRecordedPayment(wallet, lock, it) }
            val pay: (suspend () -> Unit) -> AddressFundFromAssetLockController =
                { coordinator.completeRecordedPayment(wallet, lock, it) }
            val (first, other) = if (refundFirst) refund to pay else pay to refund

            val running = first { gate.await() }
            runCurrent()
            assertSame(running, other { second++ })
            assertEquals(Phase.InFlight, running.phase.value)
            gate.complete(Unit)
            runCurrent()
            assertEquals(Phase.Completed(null), running.phase.value)
            assertSame("done is done", running, other { second++ })
            runCurrent()

            assertEquals(0, second)
            assertEquals(
                if (refundFirst) FundingPurpose.Refund else FundingPurpose.ExternalPayment,
                running.purpose,
            )
            assertSame(running, coordinator.recordedPayment(wallet, lock.outPointHex))
        }
        advanceUntilIdle()
    }

    /**
     * After an unknown outcome a refund runs again and a payment does not:
     * neither the payment itself nor a refund tried in between unlocks it.
     */
    @Test
    fun `an unknown outcome lets a refund run again but never a payment`() = runTest {
        val coordinator = coordinator()
        val lock = PaymentFailure.outPoint(ByteArray(32) { 7 }, 1)
        val unknown = walletError(delivery = 2, retryable = false)
        var paid = 0
        var refunds = 0

        coordinator.completeRecordedPayment(walletA, lock) { paid++; throw unknown }
        advanceUntilIdle()
        // A refund refused while the lock is still held would let a payment
        // run, had the payment before it not been left unknown.
        val held = walletError(delivery = 3, retryable = false, held = heldRaw)
        val refund = coordinator.refundRecordedPayment(walletA, lock) { refunds++; throw held }
        advanceUntilIdle()
        assertEquals(FundingPurpose.Refund, refund.purpose)
        assertEquals("Nothing was sent", (refund.phase.value as Phase.Failed).title)
        coordinator.completeRecordedPayment(walletA, lock) { paid++ }
        advanceUntilIdle()
        assertEquals("the unknown payment is not sent again", 1, paid)

        coordinator.refundRecordedPayment(walletA, lock) { refunds++; throw unknown }
        advanceUntilIdle()
        assertFalse("its slot keeps offering it", coordinator.releaseRecordedPayment(walletA, lock.outPointHex))
        assertSame(refund, coordinator.refundRecordedPayment(walletA, lock) { refunds++ })
        advanceUntilIdle()
        assertEquals(3, refunds)
        assertEquals(1, paid)
        assertEquals(Phase.Completed(null), refund.phase.value)
    }

    private val used = DashSdkError.fromNative(
        DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 24, "used", 0, 0, 2, false, null),
    )
    private val notStarted = RefundNotStartedException("no mnemonic")

    /**
     * An attempt of either kind that may have gone through is not settled by a
     * later refund that sent nothing: the payment stays blocked and the entry
     * stays listed.
     */
    @Test
    fun `a refund that sent nothing does not settle an unknown attempt before it`() = runTest {
        val coordinator = coordinator()
        val lock = PaymentFailure.outPoint(ByteArray(32) { 7 }, 1)
        val unknown = walletError(delivery = 2, retryable = false)
        val held = walletError(delivery = 3, retryable = false, held = heldRaw)
        for ((index, paymentFirst) in listOf(true, false).withIndex()) {
            val wallet = ByteArray(32) { index.toByte() }
            if (paymentFirst) {
                coordinator.completeRecordedPayment(wallet, lock) { throw unknown }
            } else {
                coordinator.refundRecordedPayment(wallet, lock) { throw unknown }
            }
            advanceUntilIdle()
            for (sentNothing in listOf(notStarted, held, notStarted)) {
                val refund = coordinator.refundRecordedPayment(wallet, lock) { throw sentNothing }
                advanceUntilIdle()
                assertEquals("Nothing was sent", (refund.phase.value as Phase.Failed).title)
                assertFalse(refund.isRefundDismissible)
                assertFalse(coordinator.dismissRefund(refund))
                assertSame(refund, coordinator.recordedPayment(wallet, lock.outPointHex))

                var paid = false
                assertSame(refund, coordinator.completeRecordedPayment(wallet, lock) { paid = true })
                advanceUntilIdle()
                assertFalse("payment first: $paymentFirst, after $sentNothing", paid)
            }
        }
    }

    /** Try Again asks for the very same refund, in the same slot, until it is done. */
    @Test
    fun `a failed refund runs again as it was`() = runTest {
        val coordinator = coordinator()
        val lock = PaymentFailure.outPoint(ByteArray(32) { 7 }, 1)
        val outcomes = ArrayDeque(listOf(notStarted, walletError(delivery = 2, retryable = false), used, null))
        val finish = CompletableDeferred<Unit>()
        var runs = 0
        val refund = coordinator.refundRecordedPayment(walletA, lock) {
            runs++
            outcomes.removeFirst()?.let { throw it }
            finish.await()
        }
        repeat(3) {
            advanceUntilIdle()
            assertTrue(refund.phase.value is Phase.Failed)
            assertTrue(coordinator.retryRefund(refund))
            assertEquals(Phase.InFlight, refund.phase.value)
        }
        runCurrent()
        assertEquals(4, runs)
        assertFalse("already running", coordinator.retryRefund(refund))
        assertFalse("nor cleared while it runs", coordinator.dismissRefund(refund))
        finish.complete(Unit)
        runCurrent()
        assertEquals(Phase.Completed(null), refund.phase.value)
        assertFalse(coordinator.retryRefund(refund))
        advanceUntilIdle()
        assertNull("a retry that succeeds is swept too", coordinator.recordedPayment(walletA, lock.outPointHex))
    }

    @Test
    fun `dismiss clears a failed refund that sent nothing and frees the slot`() = runTest {
        val coordinator = coordinator()
        val lock = PaymentFailure.outPoint(ByteArray(32) { 7 }, 1)
        val refund = coordinator.refundRecordedPayment(walletA, lock) { throw notStarted }
        advanceUntilIdle()
        assertTrue(coordinator.dismissRefund(refund))
        assertNull(coordinator.recordedPayment(walletA, lock.outPointHex))

        val next = coordinator.refundRecordedPayment(walletA, lock) { throw notStarted }
        advanceUntilIdle()
        assertTrue(next !== refund)
        assertFalse("a stale screen touches nothing", coordinator.dismissRefund(refund))
        assertFalse(coordinator.retryRefund(refund))
        assertSame(next, coordinator.recordedPayment(walletA, lock.outPointHex))

        val payment = coordinator.completeRecordedPayment(walletB, lock) { throw notStarted }
        advanceUntilIdle()
        assertFalse("a payment has its own rules", coordinator.dismissRefund(payment))
        assertFalse(coordinator.retryRefund(payment))
    }

    /**
     * The report that a lock is used lets the entry be cleared, also after an
     * unknown attempt, but it proves nothing: the payment stays blocked while
     * the entry exists, and a later unknown attempt keeps the entry again.
     */
    @Test
    fun `a lock reported as used can be cleared but not paid`() = runTest {
        val coordinator = coordinator()
        val lock = PaymentFailure.outPoint(ByteArray(32) { 7 }, 1)
        val unknown = walletError(delivery = 2, retryable = false)
        var paid = false
        fun attempt(error: Throwable): AddressFundFromAssetLockController {
            val refund = coordinator.refundRecordedPayment(walletA, lock) { throw error }
            advanceUntilIdle()
            assertSame(refund, coordinator.completeRecordedPayment(walletA, lock) { paid = true })
            advanceUntilIdle()
            assertFalse("after $error", paid)
            return refund
        }
        assertFalse(attempt(unknown).isRefundDismissible)
        assertTrue(attempt(used).isRefundDismissible)
        assertTrue("nothing newer is unknown", attempt(notStarted).isRefundDismissible)
        assertFalse(attempt(unknown).isRefundDismissible)
        assertTrue(coordinator.dismissRefund(attempt(used)))
        assertNull(coordinator.recordedPayment(walletA, lock.outPointHex))
    }

    /** A refund refused because the payment can still be made leaves the payment available. */
    @Test
    fun `a payment runs after a refund that sent nothing`() = runTest {
        val coordinator = coordinator()
        val lock = PaymentFailure.outPoint(ByteArray(32) { 7 }, 1)
        for ((index, error) in listOf(
            walletError(delivery = 3, retryable = false, held = heldRaw),
            RefundNotStartedException("no mnemonic"),
        ).withIndex()) {
            val wallet = ByteArray(32) { index.toByte() }
            var paid = 0
            coordinator.refundRecordedPayment(wallet, lock) { throw error }
            advanceUntilIdle()
            val payment = coordinator.completeRecordedPayment(wallet, lock) { paid++ }
            runCurrent()
            assertEquals(error.toString(), 1, paid)
            assertEquals(FundingPurpose.ExternalPayment, payment.purpose)
            assertSame(payment, coordinator.recordedPayment(wallet, lock.outPointHex))
        }
        advanceUntilIdle()
    }

    /**
     * A result without an update for the picked address (a sync already
     * applied it) completes without a balance instead of a false 0.
     */
    @Test
    fun `the reported balance is the picked address update or none`() = runTest {
        val picked = ManagedPlatformWallet.UpdatedBalance(0, recipient0, 5_000L)
        val other = ManagedPlatformWallet.UpdatedBalance(0, recipient1, 7L)
        fun reported(vararg updates: ManagedPlatformWallet.UpdatedBalance) =
            AddressFundFromAssetLockController.reportedBalance(recipient0, updates.toList())
        assertEquals(5_000L, reported(other, picked))
        assertNull(reported(other))

        val coordinator = coordinator()
        val controller = coordinator.startFunding(walletA, 0, recipient0, 0) { reported() }
        advanceUntilIdle()
        assertEquals(Phase.Completed(null), controller.phase.value)
    }

    @Test
    fun `activeControllers sorts newest submit first`() = runTest {
        val coordinator = coordinator()
        val gate = CompletableDeferred<Long>()

        coordinator.startFunding(walletA, 0, recipient0, 0) { gate.await() }
        advanceTimeBy(1_000L)
        coordinator.startFunding(walletB, 0, recipient0, 0) { gate.await() }

        val active = coordinator.activeControllers()
        assertEquals(2, active.size)
        assertEquals(walletB.toList(), active.first().walletId.toList())

        gate.complete(1L)
        advanceUntilIdle()
    }
}
