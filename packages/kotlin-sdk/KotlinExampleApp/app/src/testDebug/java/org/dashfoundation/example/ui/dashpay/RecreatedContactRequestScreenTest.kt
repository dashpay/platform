package org.dashfoundation.example.ui.dashpay

import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import org.dashfoundation.dashsdk.tokens.Dashpay.ContactRequestRoute.KEY_EXCHANGE
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Key
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Kind
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Request
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Way
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotSame
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/** What Android makes anew when the device turns must neither lose a request that runs nor what the user typed. */
@RunWith(RobolectricTestRunner::class)
class RecreatedContactRequestScreenTest {

    @get:Rule
    val compose = createComposeRule()

    private val recipient = ByteArray(32) { it.toByte() }

    private fun recreated(change: AddContactForm.() -> Unit): AddContactForm {
        val restoration = StateRestorationTester(compose)
        var shown: AddContactForm? = null
        restoration.setContent { shown = rememberAddContactForm() }
        val before = shown!!
        compose.runOnIdle { before.change() }
        restoration.emulateSavedInstanceStateRestore()
        assertNotSame("the screen was made anew", before, shown)
        return shown!!
    }

    @Test
    fun `should keep the Add Contact form`() {
        val form = recreated {
            mode = AddMode.IDENTITY_ID
            search("bob")
            selectedResult = DpnsSearchResult("bob", recipient)
            idText = "id"
            accountLabel = "Main"
            sendPrivately = true
            ownerToConfirm = ScannedOwner("carol", "0a")
            collision = ContactRequestSubmission(recipient, KEY_EXCHANGE, false, "Main", "bob")
            submitted("0b", fromQr = true)
        }
        assertEquals(AddMode.IDENTITY_ID, form.mode)
        assertEquals("bob", form.searchText)
        assertEquals(DpnsSearchResult("bob", recipient), form.selectedResult)
        assertEquals("id", form.idText)
        assertEquals("Main", form.accountLabel)
        assertTrue(form.sendPrivately)
        assertEquals(ScannedOwner("carol", "0a"), form.ownerToConfirm)
        assertEquals("0b", form.submittedTo)
        assertTrue(form.submittedFromQr)
        assertArrayEquals(recipient, form.collision!!.recipient)
        assertEquals(KEY_EXCHANGE, form.collision!!.route)
        assertEquals("bob", form.collision!!.dpnsLabel)
    }

    @Test
    fun `should keep an empty form as it is, and end a choice when the text changes`() {
        val form = recreated {}
        assertEquals(null, form.selectedResult ?: form.collision ?: form.ownerToConfirm ?: form.submittedTo)
        form.selectedResult = DpnsSearchResult("bob", recipient)
        form.search("bo")
        assertEquals(null, form.selectedResult)
    }

    /** Also for a scanned code, with nobody on the form: turned while its owner is looked up. */
    @Test
    fun `should say that nothing was sent when the screen went during a check`() {
        val form = recreated { isChecking = true }
        assertEquals(
            "The screen was closed before the request was built, so nothing was sent. Try again.",
            form.stoppedWithScreen(),
        )
        assertFalse("the form can be used again", form.isChecking)
        assertNull("once", form.stoppedWithScreen())
        assertNull(AddContactForm().stoppedWithScreen())
    }

    /** Of every kind: through a key exchange, the older private and public ones, and a reply in kind. */
    @Test
    fun `should still show a request that runs, and send it once`() {
        val texts = mapOf(
            Request(Kind.FIRST, "bob") to "Your private request to bob was sent.",
            Request(Kind.FIRST, "bob", Way.PRIVATE) to "Your private request to bob was sent.",
            Request(Kind.FIRST, "bob", Way.PUBLIC) to "Your request to bob was sent.",
            Request(Kind.REPLY, "bob", Way.IN_KIND) to "Your reply to bob was sent.",
        )
        val coordinator = ContactRequestCoordinator(CoroutineScope(Dispatchers.Unconfined))
        val key = Key("aa", "01")
        val restoration = StateRestorationTester(compose)
        restoration.setContent {
            val state by coordinator.state.collectAsState()
            ContactRequestNotices(state.notices(setOf("aa")), onDismiss = coordinator::told)
        }
        for ((request, sent) in texts) {
            val result = CompletableDeferred<ContactRequestEnd>()
            var sends = 0
            coordinator.start(key, request) { sends++; result.await() }
            restoration.emulateSavedInstanceStateRestore()

            compose.onNodeWithTag("dashpay.privateRequest.busy").assertIsDisplayed()
            compose.onNodeWithTag("dashpay.privateRequest.notice").assertTextEquals(request.runningMessage)
            assertFalse(coordinator.start(key, request) { sends++; ContactRequestEnd.Sent })

            result.complete(ContactRequestEnd.Sent)
            compose.onNodeWithTag("dashpay.privateRequest.notice").assertTextEquals(sent)
            compose.onNodeWithTag("dashpay.privateRequest.dismiss").performClick()
            compose.onNodeWithTag("dashpay.privateRequest.notice").assertDoesNotExist()
            assertEquals(1, sends)
        }
    }
}
