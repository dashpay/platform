package org.dashfoundation.example.ui.credits

import androidx.lifecycle.SavedStateHandle
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.setMain
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet.AssetLockBuiltOutPoint
import org.dashfoundation.example.testing.broadcastUnconfirmed
import org.dashfoundation.example.testing.nativeWalletError
import org.dashfoundation.example.util.PaymentFailure
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

/** The payment of a form: one at a time, and none after one that went or may have gone through. */
@OptIn(ExperimentalCoroutinesApi::class)
class PaymentFormViewModelTest {
    private val saved = SavedStateHandle()
    private val form = PaymentFormViewModel(saved)

    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    @After
    fun tearDown() = Dispatchers.resetMain()

    @Test
    fun `should keep a second payment out while one runs`() {
        val running = CompletableDeferred<Unit>()
        form.submit { running.await() }
        assertTrue(form.isSubmitting)
        assertFalse(form.permitsPayment)
        form.submit { error("a second payment ran") }
        running.complete(Unit)
        assertTrue(form.isDone)
        assertNull(form.error)
    }

    @Test
    fun `should pay once, also after the form was restored`() {
        form.submit { }
        assertFalse(form.permitsPayment)
        form.submit { error("paid twice") }
        assertNull("nothing ran", form.error)

        val restored = PaymentFormViewModel(saved)
        assertTrue("it still says that it went through", restored.isDone)
        assertNull(restored.failure)
        assertFalse(restored.permitsPayment)
    }

    @Test
    fun `should hold a payment that may have gone through until the user releases it`() {
        form.submit { throw broadcastUnconfirmed("no answer") }
        assertFalse(form.permitsPayment)
        assertTrue(form.error!!.contains("no answer"))
        form.dismissError()
        form.submit { error("paid again") }
        assertNull("nothing ran", form.error)
        form.release()
        assertTrue(form.permitsPayment)
        // The release is kept over a process death too.
        assertTrue(PaymentFormViewModel(saved).permitsPayment)
    }

    @Test
    fun `should allow a corrected payment after one that was not sent`() {
        form.submit { throw nativeWalletError(6, "refused", PaymentDelivery.NOT_SENT) }
        assertTrue(form.permitsPayment)
        assertFalse(form.isDone)
        assertEquals(1, form.attempts)
        form.submit { }
        assertTrue(form.isDone)
        assertNull(form.failure)
    }

    @Test
    fun `should pay nothing when the check refuses`() {
        form.submit(check = { "the fee changed" }) { error("paid") }
        assertEquals("the fee changed", form.error)
        assertTrue(form.permitsPayment)
        assertEquals("the figures shown are read again", 1, form.attempts)
    }

    @Test
    fun `should hold a payment the process died in or after`() {
        form.submit { CompletableDeferred<Unit>().await() }
        val restored = PaymentFormViewModel(saved)
        assertFalse("its outcome is not known", restored.permitsPayment)
        assertTrue(restored.failure!!.releasableAfterReconciliation)

        val other = SavedStateHandle()
        PaymentFormViewModel(other).submit { throw broadcastUnconfirmed("no answer") }
        assertFalse(PaymentFormViewModel(other).permitsPayment)

        val refused = SavedStateHandle()
        PaymentFormViewModel(refused).submit { throw nativeWalletError(6, "refused", PaymentDelivery.NOT_SENT) }
        assertTrue("nothing was sent", PaymentFormViewModel(refused).permitsPayment)
    }

    @Test
    fun `should know of a payment in a state saved while its check still ran`() {
        val check = CompletableDeferred<String?>()
        form.submit(check = { check.await() }) { }
        // What Android saved now, whatever this process does after it.
        assertFalse(PaymentFormViewModel(saved).permitsPayment)
        check.complete("the fee changed")
        assertTrue("the check refused: nothing was sent", PaymentFormViewModel(saved).permitsPayment)
    }

    @Test
    fun `should run only the resume of the lock a failed payment holds`() {
        val held = lock(1)
        form.submit { throw lockHeld(held) }
        assertEquals(held, form.failure!!.heldLock)
        form.submit { error("paid again") }
        form.submit(resuming = lock(2)) { error("resumed another lock") }
        assertEquals("nothing ran", held, form.failure!!.heldLock)
        form.submit(resuming = held) { }
        assertTrue(form.isDone)
        assertNull(form.failure)
    }

    @Test
    fun `should keep holding the lock after a resume that was not sent`() {
        val held = lock(1)
        form.submit { throw lockHeld(held) }
        form.submit(resuming = held) { throw nativeWalletError(6, "refused", PaymentDelivery.NOT_SENT) }
        assertEquals("the lock is still there", held, form.failure!!.heldLock)
        assertFalse(form.permitsPayment)
        form.submit(resuming = held) { error("the wallet does not list it") }
        assertEquals(held, form.failure!!.heldLock)
        assertFalse(PaymentFormViewModel(saved).permitsPayment)
    }

    @Test
    fun `should stop offering a lock the wallet no longer lists`() {
        val held = lock(1)
        form.submit { throw lockHeld(held) }
        form.submit(resuming = held, stillListed = { false }) {
            throw nativeWalletError(6, "superseded", PaymentDelivery.NOT_SENT)
        }
        assertNull("there is nothing to resume", form.failure!!.heldLock)
        assertFalse("nor is it known that nothing was paid", form.permitsPayment)
        assertTrue(form.failure!!.releasableAfterReconciliation)
        assertTrue(form.failure!!.message.contains("superseded"))
        form.release()
        assertTrue(form.permitsPayment)
    }

    @Test
    fun `should keep the lock when the wallet cannot say whether it lists it`() {
        val held = lock(1)
        form.submit { throw lockHeld(held) }
        form.submit(resuming = held, stillListed = { error("the wallet is closed") }) {
            throw nativeWalletError(6, "refused", PaymentDelivery.NOT_SENT)
        }
        assertEquals(held, form.failure!!.heldLock)
    }

    @Test
    fun `should say what the payment came to, also after the form was restored`() {
        form.submitWithNote { "Unshield complete" }
        assertEquals("Unshield complete", form.doneNote)
        val restored = PaymentFormViewModel(saved)
        assertTrue(restored.isDone)
        assertEquals("Unshield complete", restored.doneNote)
    }

    @Test
    fun `should keep the failure a form words itself`() {
        form.submit(failureOf = { PaymentFailure.of(it).copy(detail = "its own words") }) {
            throw broadcastUnconfirmed("no answer")
        }
        assertEquals("its own words", form.failure!!.detail)
        assertTrue(form.error!!.contains("its own words"))
    }

    private fun lock(fill: Int) = PaymentFailure.outPoint(ByteArray(32) { fill.toByte() }, 0)

    private fun lockHeld(outPoint: AssetLockBuiltOutPoint): DashSdkError = DashSdkError.fromNative(
        DashSDKException(
            code = DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 6,
            message = "the lock is held",
            consensusError = null,
            paymentDelivery = PaymentDelivery.LOCK_HELD,
            heldAssetLock = outPoint,
        ),
    )
}
