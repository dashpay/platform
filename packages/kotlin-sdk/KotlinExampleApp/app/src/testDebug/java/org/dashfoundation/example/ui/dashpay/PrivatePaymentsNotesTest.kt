package org.dashfoundation.example.ui.dashpay

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import org.dashfoundation.dashsdk.wallet.PaidShieldedAddress
import org.dashfoundation.dashsdk.wallet.ReceivedShieldedPayment
import org.dashfoundation.dashsdk.wallet.ReceivedShieldedPayments
import org.dashfoundation.example.ui.shielded.ReceivedPaymentsRead
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/** What a contact's page says of the private payments its list does not have (TEST_PLAN DP-69). */
@RunWith(RobolectricTestRunner::class)
class PrivatePaymentsNotesTest {

    @get:Rule
    val compose = createComposeRule()

    private var state by mutableStateOf<PayPrivatelyState?>(null)

    /** An earlier run can have paid the stored address, whether or not it was read again since. */
    @Test
    fun `should say where sent payments are also before the address was read since the start`() {
        compose.setContent {
            PrivatePaymentsNotes(ReceivedPaymentsRead(), state, ContactRequestReadState.NotRead, onRead = {})
        }
        val note = compose.onNodeWithTag("dashpay.detail.sentPrivatelyNote")
        for (shown in listOf(
            PayPrivatelyState.Payable("01"),
            PayPrivatelyState.NotRead(ContactRequestReadState.NotRead),
            PayPrivatelyState.NotRead(ContactRequestReadState.Reading),
        )) {
            state = shown
            compose.waitForIdle()
            note.assertIsDisplayed()
        }
        for (hidden in listOf(null, PayPrivatelyState.NoAddress)) {
            state = hidden
            compose.waitForIdle()
            note.assertDoesNotExist()
        }
    }

    /** The wallet knows only what its scan saw spent. A transfer that may have been sent can be spending the rest. */
    @Test
    fun `should say of a payment that it was spent, and never that it was not`() {
        var isSpent by mutableStateOf(false)
        compose.setContent {
            PrivatePaymentRow(
                ReceivedShieldedPayment(
                    ByteArray(32), PaidShieldedAddress.Other, 1_000_000_000, 77, null, isSpent, needsOthersToSpend = false,
                ),
            )
        }
        compose.onNodeWithText("0.01 DASH").assertIsDisplayed()
        compose.onNodeWithText("spent", substring = true, ignoreCase = true).assertDoesNotExist()
        isSpent = true
        compose.waitForIdle()
        compose.onNodeWithText("Spent").assertIsDisplayed()
    }

    /** The first read can find it busy too, and then nothing else says why there is no payment. */
    @Test
    fun `should say that the wallet is busy, before the first answer and beside the last one`() {
        var received by mutableStateOf(ReceivedPaymentsRead())
        compose.setContent { PrivatePaymentsNotes(received, null, ContactRequestReadState.Complete, onRead = {}) }
        val busy = compose.onNodeWithTag("dashpay.detail.privatePayments.busy")
        busy.assertDoesNotExist()
        for (answer in listOf(null, ReceivedShieldedPayments(true, true, true, 5, 0, 0, emptyList()))) {
            received = ReceivedPaymentsRead(answer, isBusy = true)
            compose.waitForIdle()
            busy.assertTextEquals("The shielded store is busy. Reading again shortly.")
        }
    }

    @Test
    fun `should offer the read of the requests only where it can name a contact`() {
        var isKnown by mutableStateOf(false)
        var requests by mutableStateOf<ContactRequestReadState>(ContactRequestReadState.NotRead)
        var reads = 0
        compose.setContent {
            val received = ReceivedShieldedPayments(true, false, isKnown, 5, 0, 0, emptyList())
            PrivatePaymentsNotes(ReceivedPaymentsRead(received), null, requests, onRead = { reads++ })
        }
        val note = compose.onNodeWithTag("dashpay.detail.privatePayments.note")
        val read = compose.onNodeWithTag("dashpay.detail.privatePayments.readRequests")
        note.assertIsDisplayed()
        read.assertTextEquals("Read now").performClick()
        assertEquals(1, reads)
        for (state in listOf(ContactRequestReadState.Reading, ContactRequestReadState.Complete)) {
            requests = state
            compose.waitForIdle()
            note.assertIsDisplayed()
            read.assertDoesNotExist()
        }
        requests = ContactRequestReadState.Incomplete("no node answered", hasFailed = true)
        compose.waitForIdle()
        read.assertTextEquals("Read again")
        isKnown = true
        compose.waitForIdle()
        note.assertDoesNotExist()
        read.assertDoesNotExist()
    }
}
