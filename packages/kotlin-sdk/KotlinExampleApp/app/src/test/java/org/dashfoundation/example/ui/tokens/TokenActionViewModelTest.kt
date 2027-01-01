package org.dashfoundation.example.ui.tokens

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.setMain
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.example.testing.broadcastUnconfirmed
import org.dashfoundation.example.testing.nativeWalletError
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

/** What a token action form does after success, a refusal and an unknown outcome. */
@OptIn(ExperimentalCoroutinesApi::class)
class TokenActionViewModelTest {

    private val viewModel = TokenActionViewModel()

    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    @After
    fun tearDown() = Dispatchers.resetMain()

    @Test
    fun `should close the form once an update is applied`() {
        viewModel.submit {}
        assertTrue(viewModel.completed)
        assertNull(viewModel.error)
    }

    @Test
    fun `should keep the form open until the notice of an applied update is read`() {
        val notice = configNotStoredNotice("Configuration updated", "trade mode", "disk full")
        viewModel.submit { viewModel.showNoticeUntilDismissed(notice) }
        assertEquals(notice, viewModel.notice)
        assertFalse(viewModel.completed)
        assertTrue(notice.message.contains("old trade mode"))

        viewModel.dismissNotice()
        assertNull(viewModel.notice)
        assertTrue(viewModel.completed)
    }

    @Test
    fun `should offer another submission after a refusal that sent nothing`() {
        viewModel.submit { throw nativeWalletError(99, "no key", PaymentDelivery.NOT_SENT) }
        assertFalse(viewModel.held)
        assertFalse(viewModel.completed)
        assertEquals("no key", viewModel.error)

        viewModel.submit {}
        assertTrue(viewModel.completed)
    }

    @Test
    fun `should offer no second submission while the outcome of the first is unknown`() {
        viewModel.submit { throw broadcastUnconfirmed("no answer") }
        assertTrue(viewModel.held)
        assertNotNull(viewModel.error)

        var ran = false
        viewModel.submit { ran = true }
        assertFalse(ran)
        assertFalse(viewModel.completed)
    }
}
