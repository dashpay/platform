package org.dashfoundation.example.services.assetlock

import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet.AssetLockBuiltOutPoint
import org.dashfoundation.dashsdk.wallet.TrackedAssetLock
import org.dashfoundation.dashsdk.wallet.UnfinishedAssetLock
import org.dashfoundation.dashsdk.wallet.UnfinishedAssetLock.Action
import org.dashfoundation.example.services.assetlock.UnfinishedLockRefusal.Payment
import org.dashfoundation.example.util.PaymentFailure
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

class UnfinishedLockRefusalTest {

    private val first = outPoint(1)
    private val second = outPoint(2)
    private val refusal = UnfinishedLockRefusal(Payment.REGISTRATION, listOf(first, second))

    private val used = DashSdkError.PlatformWallet.AssetLockAlreadyConsumed("used", null)
    private val gone = DashSdkError.PlatformWallet.AssetLockNotTracked("gone", null)

    @Test
    fun `should recognise only the refusal beside unfinished locks`() {
        val error = DashSdkError.PlatformWallet.UnfinishedAssetLocks(listOf(first, second))
        assertEquals(refusal, UnfinishedLockRefusal.of(error, Payment.REGISTRATION))
        assertNull(UnfinishedLockRefusal.of(used, Payment.REGISTRATION))
    }

    @Test
    fun `should acknowledge every lock the refusal named`() = runTest {
        val asked = mutableListOf<Any>()
        UnfinishedLockRefusal.acknowledge(refusal.outPoints, emptySet()) { asked += it }
        assertEquals(listOf<Any>(first, second), asked)
    }

    @Test
    fun `should pass over a lock that is gone and go on with the others`() = runTest {
        val recorded = mutableListOf<Any>()
        UnfinishedLockRefusal.acknowledge(refusal.outPoints, emptySet()) {
            if (it == first) throw gone
            recorded += it
        }
        assertEquals(listOf<Any>(second), recorded)
    }

    @Test
    fun `should stop at a lock used since the warning and pass over one shown as finished`() = runTest {
        val recorded = mutableListOf<Any>()
        val acknowledge: suspend (Any) -> Unit = {
            if (it == first) throw used
            recorded += it
        }

        val stopped = runCatching { UnfinishedLockRefusal.acknowledge(refusal.outPoints, emptySet(), acknowledge) }
        assertTrue("$stopped", stopped.exceptionOrNull() is UnfinishedLockRefusal.UsedMeanwhile)
        assertEquals("nothing after it is agreed to", emptyList<Any>(), recorded)

        UnfinishedLockRefusal.acknowledge(refusal.outPoints, setOf(first), acknowledge)
        assertEquals(listOf<Any>(second), recorded)
    }

    @Test
    fun `should stop at any other failure`() = runTest {
        val failure = IllegalStateException("closed")
        val stopped = runCatching { UnfinishedLockRefusal.acknowledge(refusal.outPoints, setOf(first)) { throw failure } }
        assertSame(failure, stopped.exceptionOrNull())
    }

    @Test
    fun `should offer to pay anyway after a failed resume of a named lock but not over another hold`() {
        fun failed(delivery: Int, held: AssetLockBuiltOutPoint? = null) = PaymentFailure.of(
            DashSdkError.fromNative(
                DashSDKException(
                    DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 6, "boom", 0, 0, delivery, false,
                    held?.let { it.txid + byteArrayOf(it.vout.toByte(), 0, 0, 0) },
                ),
            ),
        )
        assertTrue(refusal.permitsPayAnyway(null))
        assertTrue("not sent", refusal.permitsPayAnyway(failed(delivery = 1)))
        assertTrue("holds a named lock", refusal.permitsPayAnyway(failed(delivery = 3, held = second)))
        assertFalse("holds another lock", refusal.permitsPayAnyway(failed(delivery = 3, held = outPoint(3))))
        assertFalse("may have been sent", refusal.permitsPayAnyway(failed(delivery = 2)))
    }

    @Test
    fun `should offer a resume only where Rust says that one takes the lock further`() {
        val resumable = mapOf(
            Action.RegisterIdentity(3) to true,
            Action.RegistrationSlotTaken(3) to false,
            Action.TopUpIdentity(ByteArray(32) { 9 }) to true,
            Action.LoadIdentity(3) to false,
            Action.AssignRecipient to false,
        )
        for ((action, expected) in resumable) {
            val warning = UnfinishedLockWarning.of(refusal, listOf(lock(action))).first()
            assertEquals("$action", expected, warning.canResume)
            assertFalse("$action", warning.saysFinished)
        }
        val taken = UnfinishedLockWarning.of(refusal, listOf(lock(Action.RegistrationSlotTaken(3)))).first()
        assertTrue(taken.explanation, taken.explanation.startsWith("Cannot be resumed: slot #3"))
    }

    @Test
    fun `should call a lock finished only when the list was read without it`() {
        val listed = UnfinishedLockWarning.of(refusal, listOf(lock(Action.RegisterIdentity(3))))
        assertEquals(listOf(false, true), listed.map { it.saysFinished })
        assertFalse(UnfinishedLockWarning.allFinished(listed))

        assertTrue(UnfinishedLockWarning.allFinished(UnfinishedLockWarning.of(refusal, emptyList())))

        val unread = UnfinishedLockWarning.of(refusal, null)
        assertFalse(UnfinishedLockWarning.allFinished(unread))
        assertTrue(unread.all { it.explanation == "What it is for could not be read. It may still go through." })
    }

    @Test
    fun `should say that a lock found on the chain may be used already`() {
        val recovered = lock(Action.RegisterIdentity(3)).copy(status = TrackedAssetLock.Status.RECOVERED_FROM_CHAIN)
        val warning = UnfinishedLockWarning.of(refusal, listOf(recovered)).first()
        assertEquals(
            "Registers the identity at slot #3. Found on the chain: Platform may already have used it.",
            warning.explanation,
        )
    }

    private fun outPoint(byte: Int) = PaymentFailure.outPoint(ByteArray(32) { byte.toByte() }, byte)

    private fun lock(action: Action) = UnfinishedAssetLock(
        outPoint = first,
        fundingType = TrackedAssetLock.FundingType.IDENTITY_REGISTRATION,
        status = TrackedAssetLock.Status.BROADCAST,
        amountDuffs = 50_000_000,
        action = action,
    )
}
