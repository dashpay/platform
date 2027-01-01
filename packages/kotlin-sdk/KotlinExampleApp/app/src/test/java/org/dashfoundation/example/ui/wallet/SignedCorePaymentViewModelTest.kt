package org.dashfoundation.example.ui.wallet

import androidx.lifecycle.SavedStateHandle
import androidx.lifecycle.ViewModelStore
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.setMain
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.example.testing.broadcastUnconfirmed
import org.dashfoundation.example.testing.nativeWalletError
import org.dashfoundation.example.ui.credits.PaymentFormViewModel
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

/** A payment that is signed first and then sent or released. */
@OptIn(ExperimentalCoroutinesApi::class)
class SignedCorePaymentViewModelTest {
    private class FakePayment(val send: suspend () -> String = { "txid" }) : SignedCorePaymentHandle {
        override val txid = "txid"
        override val feeDuffs = 226L
        override val rawTxHex = "00"
        override val deliverableDuffs = 100L
        var releases = 0
        override suspend fun broadcast(): String = send()
        override suspend fun release() {
            releases++
        }
    }

    private val model = SignedCorePaymentViewModel(CoroutineScope(UnconfinedTestDispatcher()))
    private val sending = PaymentFormViewModel(SavedStateHandle())

    private fun signed(payment: FakePayment): FakePayment {
        model.address = "yAddress"
        model.amountText = "0.5"
        model.build { payment }
        return payment
    }

    private fun send() = sending.submit(pay = model.broadcast()!!)

    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    @After
    fun tearDown() = Dispatchers.resetMain()

    @Test
    fun `should ask for what the form says`() {
        assertNull(model.request)
        model.address = " yAddress "
        assertNull("no amount", model.request)
        model.amountText = "0.5"
        model.opReturnText = "memo"
        model.preserveOutputOrder = true
        assertEquals(
            SignedCorePaymentRequest("yAddress", 50_000_000L, false, "memo", true, false),
            model.request,
        )
        model.sendAll = true
        assertEquals("Rust works the amount out", 0L, model.request!!.amountDuffs)
    }

    @Test
    fun `should sign one payment at a time`() {
        signed(FakePayment())
        assertNotNull(model.payment)
        model.build { error("signed a second one") }
        assertFalse(model.statusIsError)
    }

    @Test
    fun `should show why a payment could not be built`() {
        model.address = "yAddress"
        model.amountText = "0.5"
        model.build { throw nativeWalletError(22, "insufficient funds", PaymentDelivery.NOT_SENT) }
        assertNull(model.payment)
        assertTrue(model.statusIsError)
        assertTrue(model.status!!.contains("insufficient funds"))
    }

    @Test
    fun `should release a payment without sending it`() {
        val payment = signed(FakePayment { error("sent") })
        model.release()
        assertEquals(1, payment.releases)
        assertNull(model.payment)
        assertNull("nothing is left to send", model.broadcast())
    }

    @Test
    fun `should say the txid of a payment that was sent`() {
        signed(FakePayment())
        send()
        assertTrue(sending.isDone)
        assertNull(model.payment)
        assertTrue(model.status!!.contains("txid"))
    }

    @Test
    fun `should hold the form after a broadcast that may have gone out`() {
        signed(FakePayment { throw broadcastUnconfirmed("no answer") })
        send()
        assertNull("the same payment is not sent twice", model.payment)
        assertFalse(sending.permitsPayment)
        assertTrue(sending.failure!!.releasableAfterReconciliation)
    }

    @Test
    fun `should allow another payment after one that was not sent`() {
        val payment = signed(FakePayment { throw nativeWalletError(26, "rejected", PaymentDelivery.NOT_SENT) })
        send()
        assertEquals("its inputs are given back", 1, payment.releases)
        assertTrue(sending.permitsPayment)
        signed(FakePayment())
        assertNotNull(model.payment)
    }

    @Test
    fun `should give the inputs back when the screen is left`() {
        val payment = signed(FakePayment())
        ViewModelStore().apply { put("model", model) }.clear()
        assertEquals(1, payment.releases)
    }
}
