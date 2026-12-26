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
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.unit.dp
import org.dashfoundation.example.ui.dashpay.KeyExchangeRequestCoordinator.Key
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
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
    private var hold by mutableStateOf<RecipientHold?>(null)
    private var landed by mutableStateOf<KeyExchangeRequestNotice?>(null)
    private var readError by mutableStateOf<String?>(null)
    private var isSettling by mutableStateOf(false)
    private val settled = mutableListOf<RecipientHold.Control>()

    private val held = PrivateRepliesPendingSnapshot().recorded(
        ContactRequestHolds(privatelyHeld = setOf("01"), throughKeyExchange = setOf("01")),
        listOf("01"),
    )
    private val free = PrivateRepliesPendingSnapshot().recorded(ContactRequestHolds(), listOf("01"))

    private fun holdOf(holds: PrivateRepliesPendingSnapshot, leftToSay: String? = null) =
        RecipientHold.of("01", holds, shieldedStoreFailure = null, leftToSay = leftToSay)

    /** The form as on a phone: the notes stand below what fills the page. */
    private fun show() = compose.setContent {
        Column(Modifier.height(300.dp).verticalScroll(scroll)) {
            Spacer(Modifier.height(280.dp))
            RecipientNotes(
                landed = landed,
                onDismiss = {},
                hold = hold,
                isSettling = isSettling,
                onSettle = { settled += it },
                readError = readError,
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
        hold = holdOf(held)
        readError = "Private requests could not be read: no node answered"
        show()
        compose.waitForIdle()
        node("dashpay.addContact.pending").assertTextEquals(settling)
        assertSeen("dashpay.addContact.pending")
        assertAbove("dashpay.addContact.pending", "dashpay.addContact.readError")
        assertAbove("dashpay.addContact.readError", "dashpay.addContact.route.error")
    }

    @Test
    fun `should bring into view what is said of the request when it changes`() {
        show()
        compose.waitForIdle()
        assertEquals("a failed read alone moves nothing", 0, scroll.value)

        for (next in listOf(holdOf(held), holdOf(free, ContactRequestSubmissionOutcome.PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE))) {
            hold = next
            compose.waitForIdle()
            assertSeen("dashpay.addContact.pending")
            compose.runOnIdle { scroll.dispatchRawDelta(-10_000f) }
        }
        hold = null
        landed = KeyExchangeRequestNotice(Key("aa", "01"), "Your private request to bob was sent.", isRunning = false)
        compose.waitForIdle()
        assertSeen("dashpay.privateRequest.notice")
        assertAbove("dashpay.privateRequest.notice", "dashpay.addContact.route.error")
    }

    @Test
    fun `should offer the sync that settles it`() {
        hold = holdOf(held)
        show()
        node("dashpay.addContact.syncPrivate").assertTextEquals("Sync private requests").performClick()
        isSettling = true
        compose.waitForIdle()
        node("dashpay.addContact.syncPrivate").assertIsNotEnabled()

        isSettling = false
        hold = holdOf(PrivateRepliesPendingSnapshot().recorded(ContactRequestHolds(publicUnconfirmed = setOf("01")), listOf("01")))
        compose.waitForIdle()
        node("dashpay.addContact.checkPublic").performClick()
        assertEquals(listOf(RecipientHold.Control.SYNC_PRIVATE, RecipientHold.Control.CHECK_PUBLIC), settled)
    }

    /** That the wallet could not be read says nothing of a request, so the page does not move for it. */
    @Test
    fun `should tell a request that is not settled from a wallet that could not be read`() {
        assertNull(holdOf(free))
        assertTrue(holdOf(held)!!.isForARequest)
        assertTrue(holdOf(free, leftToSay = "may have gone through")!!.isForARequest)
        val unavailable = holdOf(free.recorded(null, listOf("01")))!!
        assertEquals(PrivateRepliesPendingSnapshot.UNAVAILABLE_MESSAGE, unavailable.text)
        assertFalse(unavailable.isForARequest)
        assertNull("no read restores them", holdOf(free.withRestoringRefusal())!!.control)
    }

    /** A code whose owner the wallet holds leaves nobody on the form, whose own note would have the sync. */
    @Test
    fun `should offer the sync with what a scanned code came to`() {
        var syncs = 0
        var offersSync by mutableStateOf(true)
        compose.setContent { ScanAnswer("held", offersSync, isSyncing = false, onSync = { syncs++ }) }
        compose.onNodeWithTag("dashpay.qr.error").assertTextEquals("held")
        compose.onNodeWithTag("dashpay.qr.sync").performClick()
        assertEquals(1, syncs)
        offersSync = false
        compose.onNodeWithTag("dashpay.qr.sync").assertDoesNotExist()
    }
}
