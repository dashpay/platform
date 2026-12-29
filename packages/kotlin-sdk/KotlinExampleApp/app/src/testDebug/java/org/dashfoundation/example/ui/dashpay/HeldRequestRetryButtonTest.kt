package org.dashfoundation.example.ui.dashpay

import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/** The one way to ask the wallet again about a held request (TEST_PLAN DP-65): never without saying what it does. */
@RunWith(RobolectricTestRunner::class)
class HeldRequestRetryButtonTest {

    @get:Rule
    val compose = createComposeRule()

    @Test
    fun `should ask the wallet again only after the user read what it does`() {
        var asked = 0
        compose.setContent { HeldRequestRetryButton(testTag = "held", onConfirm = { asked++ }) }

        compose.onNodeWithTag("held").assertTextEquals("Ask the wallet again").performClick()
        compose.onNodeWithText(HELD_REQUEST_RETRY_EXPLANATION).assertIsDisplayed()
        assertEquals("the button alone asks nothing", 0, asked)
        compose.onNodeWithTag("held.cancel").performClick()
        assertEquals(0, asked)

        compose.onNodeWithTag("held").performClick()
        compose.onNodeWithTag("held.confirm").assertTextEquals("Check, and send if needed").performClick()
        assertEquals(1, asked)
        compose.onNodeWithText(HELD_REQUEST_RETRY_EXPLANATION).assertDoesNotExist()
    }

    @Test
    fun `should say when it pays and that it never pays twice`() {
        assertTrue(HELD_REQUEST_RETRY_EXPLANATION.contains("Only if it cannot go through any more"))
        assertTrue(HELD_REQUEST_RETRY_EXPLANATION.contains("never pays twice for one request"))
    }
}
