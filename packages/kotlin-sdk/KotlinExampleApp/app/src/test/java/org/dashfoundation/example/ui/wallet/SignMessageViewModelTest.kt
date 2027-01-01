package org.dashfoundation.example.ui.wallet

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.setMain
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.example.testing.nativeWalletError
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

/** The signature shown is always the one of the address and message shown. */
@OptIn(ExperimentalCoroutinesApi::class)
class SignMessageViewModelTest {
    private val model = SignMessageViewModel("yAddress")

    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    @After
    fun tearDown() = Dispatchers.resetMain()

    @Test
    fun `should sign the message as typed with the trimmed address`() {
        model.onAddressChange(" yOther ")
        model.onMessageChange(" two  words \n")
        model.sign { address, message -> "$address|$message" }
        assertEquals("yOther| two  words \n", model.signature)
        assertFalse(model.isSigning)
    }

    @Test
    fun `should clear the signature when an input changes`() {
        model.sign { _, _ -> "signature" }
        model.onMessageChange("x")
        assertNull(model.signature)
        model.sign { _, _ -> "signature" }
        model.onAddressChange("yOther")
        assertNull(model.signature)
    }

    @Test
    fun `should drop the signature of a message edited while it was signed`() {
        val running = CompletableDeferred<String>()
        model.sign { _, _ -> running.await() }
        model.onMessageChange("edited")
        running.complete("signature of the old message")
        assertNull(model.signature)
        assertFalse(model.isSigning)
    }

    @Test
    fun `should show the wallet's refusal and no signature`() {
        model.sign { _, _ -> throw nativeWalletError(2, "not a P2PKH address", PaymentDelivery.NOT_SENT) }
        assertTrue(model.error!!.contains("not a P2PKH address"))
        assertNull(model.signature)
    }

    @Test
    fun `should not sign without an address`() {
        model.onAddressChange("  ")
        model.sign { _, _ -> error("signed") }
        assertNull(model.error)
    }
}
