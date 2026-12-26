package org.dashfoundation.example.ui.dashpay

import androidx.compose.foundation.layout.Column
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import org.dashfoundation.dashsdk.tokens.Dashpay.ContactRequestRoute
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/** What the form says beside its send of how the contact is reached (TEST_PLAN DP-61, DP-65). */
@RunWith(RobolectricTestRunner::class)
class ContactRequestRouteNoteTest {

    @get:Rule
    val compose = createComposeRule()

    private var retries = 0

    private fun show(state: ContactRequestRouteState) = compose.setContent {
        Column { ContactRequestRouteNote(state, testTagPrefix = "form.route", onRetry = { retries++ }) }
    }

    @Test
    fun `should say that the request is private and paid for`() {
        show(ContactRequestRouteState.Loaded(ContactRequestRoute.KEY_EXCHANGE))
        compose.onNodeWithTag("form.route.note").assertIsDisplayed().assertTextEquals(PRIVATE_AND_PAID_NOTE)
        compose.onNodeWithTag("form.route.retry").assertDoesNotExist()
    }

    @Test
    fun `should point to the card that adds the missing keys`() {
        show(ContactRequestRouteState.Loaded(ContactRequestRoute.KEY_EXCHANGE_KEYS_MISSING))
        compose.onNodeWithTag("form.route.note")
            .assertTextEquals(MissingDashPayKeys.KEY_EXCHANGE.addFirstMessage)
    }

    @Test
    fun `should add nothing where the older requests go out as before`() {
        show(ContactRequestRouteState.Loaded(ContactRequestRoute.CLASSICAL))
        for (part in listOf("loading", "note", "error", "retry")) {
            compose.onNodeWithTag("form.route.$part").assertDoesNotExist()
        }
    }

    @Test
    fun `should say why the route could not be read and offer to read it again`() {
        show(ContactRequestRouteState.Failed("no node answered"))
        compose.onNodeWithTag("form.route.error").assertTextEquals("no node answered")
        compose.onNodeWithTag("form.route.retry").performClick()
        assertEquals(1, retries)
    }
}
