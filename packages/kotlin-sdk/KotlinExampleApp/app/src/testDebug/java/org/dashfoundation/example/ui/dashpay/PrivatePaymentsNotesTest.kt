package org.dashfoundation.example.ui.dashpay

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import org.dashfoundation.example.ui.shielded.ReceivedPaymentsRead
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
        compose.setContent { PrivatePaymentsNotes(ReceivedPaymentsRead(), state) }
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
}
