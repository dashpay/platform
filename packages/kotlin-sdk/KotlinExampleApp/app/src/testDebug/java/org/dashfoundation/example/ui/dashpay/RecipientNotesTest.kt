package org.dashfoundation.example.ui.dashpay

import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/** What Add Contact says of its recipient above **Send Request** (TEST_PLAN DP-65). */
@RunWith(RobolectricTestRunner::class)
class RecipientNotesTest {

    @get:Rule
    val compose = createComposeRule()

    private val scroll = ScrollState(0)
    private val settling = ContactRequestSubmissionOutcome.KEY_EXCHANGE_REQUEST_PENDING_MESSAGE
    private val held = ContactRequestWait(settling, ContactRequestSync.SYNC_PRIVATE)
    private val mayHaveBeenSent = AttemptAnswer(
        ContactRequestSubmissionOutcome.PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE,
        isError = true,
        offersSync = true,
    )
    private var notes by mutableStateOf(AddContactNotes())
    private var isSyncing by mutableStateOf(false)
    private var syncs = 0

    /** The form as on a phone: the notes stand below what fills the page. */
    private fun show() = compose.setContent {
        Column(Modifier.height(300.dp).verticalScroll(scroll)) {
            Spacer(Modifier.height(280.dp))
            RecipientNotes(
                notes = notes,
                isSyncing = isSyncing,
                onSync = { syncs++ },
                route = ContactRequestRouteState.Failed("Your contact requests could not be read. Try again."),
                onRetryRoute = {},
            )
            Spacer(Modifier.height(600.dp))
        }
    }

    private fun node(tag: String) = compose.onNodeWithTag(tag)

    private fun assertSeen(tag: String) =
        assertEquals(tag, node(tag).getUnclippedBoundsInRoot(), node(tag).getBoundsInRoot())

    private fun assertAbove(upper: String, lower: String) = assertTrue(
        "$upper above $lower",
        node(upper).getUnclippedBoundsInRoot().bottom <= node(lower).getUnclippedBoundsInRoot().top,
    )

    /** The case of the device: the form opened again without a network, right after a request was paid for. */
    @Test
    fun `should show a request that is not settled first, and in view, when the form opens`() {
        val failure = AttemptAnswer("no node answered", isError = true, offersSync = true)
        notes = AddContactNotes(held, failure, error = "Search failed: no node answered")
        show()
        compose.waitForIdle()
        node("dashpay.addContact.pending").assertTextEquals(settling)
        assertAbove("dashpay.addContact.pending", "dashpay.addContact.syncPrivate")
        assertAbove("dashpay.addContact.syncPrivate", "dashpay.addContact.route.error")
        val errors = compose.onAllNodesWithTag("dashpay.addContact.error")
        errors[0].assertTextEquals("no node answered")
        errors[1].assertTextEquals("Search failed: no node answered")
        compose.onAllNodesWithTag("dashpay.addContact.syncPrivate").assertCountEquals(1)
    }

    @Test
    fun `should bring into view what is said of the request when it changes`() {
        show()
        compose.waitForIdle()
        assertEquals("a failed read alone moves nothing", 0, scroll.value)
        notes = AddContactNotes(answer = AddContactNotes.hasOurRequest)
        compose.waitForIdle()
        assertEquals("nor that the contact has a request", 0, scroll.value)
        node("dashpay.addContact.arrived").assertTextEquals("This contact already has a request from you.")

        notes = AddContactNotes(ContactStanding.Unknown.wait)
        compose.waitForIdle()
        assertEquals("nor a wallet that could not say", 0, scroll.value)
        for ((next, tag) in listOf(
            AddContactNotes(held) to "dashpay.addContact.pending",
            AddContactNotes(answer = mayHaveBeenSent) to "dashpay.addContact.error",
            AddContactNotes(answer = AttemptAnswer("Your request to bob was sent.", isError = false)) to
                "dashpay.addContact.arrived",
            AddContactNotes(error = "No wallet.") to "dashpay.addContact.error",
        )) {
            compose.runOnIdle { scroll.dispatchRawDelta(-10_000f) }
            notes = next
            compose.waitForIdle()
            assertSeen(tag)
            assertAbove(tag, "dashpay.addContact.route.error")
        }
    }

    @Test
    fun `should offer the sync that settles it, once`() {
        notes = AddContactNotes(held, mayHaveBeenSent)
        show()
        node("dashpay.addContact.syncPrivate").assertTextEquals("Sync private requests").performClick()
        assertEquals(1, syncs)
        isSyncing = true
        compose.waitForIdle()
        node("dashpay.addContact.syncPrivate").assertIsNotEnabled()

        isSyncing = false
        notes = AddContactNotes(ContactStanding.Unsettled(UnsettledContactRequest.PUBLIC).wait)
        compose.waitForIdle()
        node("dashpay.addContact.checkPublic").assertTextEquals("Check again").performClick()
        assertEquals(2, syncs)

        notes = AddContactNotes(answer = mayHaveBeenSent)
        compose.waitForIdle()
        node("dashpay.addContact.syncPrivate").performClick()
        assertEquals("beside the text alone too", 3, syncs)

        notes = AddContactNotes(ContactStanding.Restoring("Setting up").wait)
        compose.waitForIdle()
        node("dashpay.addContact.syncPrivate").assertDoesNotExist()
    }

    /** A code whose owner is not on the form has the same texts, with the sync for the owner. */
    @Test
    fun `should offer the sync with what a scanned code came to`() {
        compose.setContent {
            AddContactNoteTexts(AddContactNotes(held), "dashpay.qr", isSyncing = false, onSync = { syncs++ })
        }
        node("dashpay.qr.pending").assertTextEquals(settling)
        node("dashpay.qr.syncPrivate").performClick()
        assertEquals(1, syncs)
    }
}
