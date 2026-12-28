package org.dashfoundation.example.ui.dashpay

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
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
