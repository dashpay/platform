package org.dashfoundation.example.ui.dashpay

import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.material3.Text
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/** What stands at the top of Requests and Contacts, and when the list may call itself empty (TEST_PLAN DP-43). */
@RunWith(RobolectricTestRunner::class)
class ContactRequestReadItemsTest {

    @get:Rule
    val compose = createComposeRule()

    private var state by mutableStateOf<ContactRequestReadState?>(null)
    private var isListEmpty by mutableStateOf(true)
    private var reads = 0

    private fun show() = compose.setContent {
        LazyColumn {
            contactRequestReadItems(state, isListEmpty, onRead = { reads++ }) { Text("Nothing here") }
        }
    }

    private fun show(state: ContactRequestReadState?) {
        this.state = state
        compose.waitForIdle()
    }

    private fun assertEmptyRow(stands: Boolean) = compose.onNodeWithText("Nothing here").run {
        if (stands) assertIsDisplayed() else assertDoesNotExist()
    }

    @Test
    fun `should call a list empty only once it was read to the end`() {
        show()
        for (state in listOf(
            null,
            ContactRequestReadState.NotRead,
            ContactRequestReadState.Reading,
            ContactRequestReadState.Incomplete("why"),
        )) {
            show(state)
            assertEmptyRow(stands = false)
        }
        show(ContactRequestReadState.Complete)
        assertEmptyRow(stands = true)
        compose.onAllNodesWithTag("dashpay.requests.read").fetchSemanticsNodes().let { assertEquals(0, it.size) }

        isListEmpty = false
        compose.waitForIdle()
        assertEmptyRow(stands = false)
    }

    @Test
    fun `should offer the read where nothing or not everything was read`() {
        show()
        show(ContactRequestReadState.NotRead)
        compose.onNodeWithTag("dashpay.requests.notRead").assertIsDisplayed()
        compose.onNodeWithTag("dashpay.requests.read").assertTextEquals("Read now").performClick()
        assertEquals(1, reads)

        show(ContactRequestReadState.Reading)
        compose.onNodeWithTag("dashpay.requests.reading").assertIsDisplayed()
        compose.onNodeWithTag("dashpay.requests.read").assertDoesNotExist()

        show(ContactRequestReadState.Incomplete("why"))
        compose.onNodeWithTag("dashpay.requests.reading").assertDoesNotExist()
        compose.onNodeWithTag("dashpay.requests.privateRefreshNotice").assertTextEquals("why")
        compose.onNodeWithTag("dashpay.requests.read").assertTextEquals("Read again").performClick()
        assertEquals(2, reads)
    }

    /** In the place of an empty list, and above one with rows, until a later read succeeds. */
    @Test
    fun `should say that a read failed until one succeeds`() {
        show()
        for (empty in listOf(true, false)) {
            isListEmpty = empty
            show(ContactRequestReadState.Incomplete("could not be read", hasFailed = true))
            compose.onNodeWithTag("dashpay.requests.readFailed").assertTextEquals("could not be read")
            compose.onNodeWithTag("dashpay.requests.privateRefreshNotice").assertDoesNotExist()
            compose.onNodeWithTag("dashpay.requests.read").assertTextEquals("Read again")
            assertEmptyRow(stands = false)

            show(ContactRequestReadState.Complete)
            compose.onNodeWithTag("dashpay.requests.readFailed").assertDoesNotExist()
        }
    }
}
