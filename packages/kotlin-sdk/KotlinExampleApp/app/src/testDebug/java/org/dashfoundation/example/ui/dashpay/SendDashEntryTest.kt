package org.dashfoundation.example.ui.dashpay

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/** Whether a contact's page offers a Core payment (TEST_PLAN DP-03, DP-66). */
@RunWith(RobolectricTestRunner::class)
class SendDashEntryTest {

    @get:Rule
    val compose = createComposeRule()

    private var received by mutableStateOf<Boolean?>(null)
    private var payPrivately by mutableStateOf<PayPrivatelyState?>(null)
    private var isEnabled by mutableStateOf(true)
    private var opened = 0

    private val control get() = compose.onNodeWithTag("dashpay.detail.sendDash")
    private val line get() = compose.onNodeWithTag("dashpay.detail.sendDash.unavailable")

    private fun setContent() = compose.setContent {
        SendDashEntry(received, payPrivately, isEnabled, onSend = { opened++ })
    }

    @Test
    fun `should say before an amount is typed that the contact cannot be paid on the Core chain`() {
        received = true
        payPrivately = PayPrivatelyState.Payable("01")
        setContent()
        control.assertDoesNotExist()
        line.assertTextEquals(
            "This contact cannot be paid on the Core chain yet: their request came through a key exchange and " +
                "gives no Core address. Pay privately instead.",
        )
    }

    /** Null is that the wallet cannot tell: it still refuses at Send then. */
    @Test
    fun `should keep the control where the wallet does not say that the contact has no Core address`() {
        setContent()
        for (answer in listOf(null, false)) {
            received = answer
            compose.waitForIdle()
            line.assertDoesNotExist()
            control.assertIsEnabled().performClick()
        }
        assertEquals(2, opened)

        isEnabled = false
        compose.waitForIdle()
        control.assertIsNotEnabled()
    }

    /** Only the page's own **Pay privately** is named: before a complete read nobody knows whether there will be one. */
    @Test
    fun `should not send the user to a private payment that the page does not offer`() {
        received = true
        setContent()
        val notOffered = listOf(
            null,
            PayPrivatelyState.NoAddress,
            PayPrivatelyState.NotRead(ContactRequestReadState.NotRead),
            PayPrivatelyState.NotRead(ContactRequestReadState.Reading),
            PayPrivatelyState.NotRead(ContactRequestReadState.Incomplete("no node answered", hasFailed = true)),
        )
        for (state in notOffered) {
            payPrivately = state
            compose.waitForIdle()
            line.assertTextEquals(NO_CORE_PAYMENT_MESSAGE)
        }
    }
}
