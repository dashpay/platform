package org.dashfoundation.example.ui.dashpay

import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.saveable.SaverScope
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
import org.dashfoundation.dashsdk.tokens.ShieldedAddressChoice
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Key
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Kind
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Request
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Way
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotSame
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

    /** [isClosed]: Android closed the app meanwhile, and with it all that it only had in memory. */
    private fun recreated(isClosed: Boolean = false, change: AddContactForm.() -> Unit): AddContactForm {
        val restoration = StateRestorationTester(compose)
        var shown: AddContactForm? = null
        var memory = mutableMapOf<String, String>()
        restoration.setContent { shown = rememberAddContactForm(memory) }
        val before = shown!!
        compose.runOnIdle { before.change() }
        if (isClosed) {
            val saved = AddContactForm.saver(memory).run { SaverScope { true }.save(before) }
            assertFalse("$saved", saved.toString().contains("dapk"))
            memory = mutableMapOf()
        }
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
            noShieldedAddress = true
            ownerToConfirm = ScannedOwner("carol", "0a", "dash:?du=carol&dapk=x")
            collision = ContactRequestSubmission(
                recipient,
                KEY_EXCHANGE,
                false,
                "Main",
                "bob",
                repliesPrivately = true,
                shieldedAddress = ShieldedAddressChoice.LEAVE_OUT,
            )
            submitted("0b", fromQr = true)
        }
        assertEquals(AddMode.IDENTITY_ID, form.mode)
        assertEquals("bob", form.searchText)
        assertEquals(DpnsSearchResult("bob", recipient), form.selectedResult)
        assertEquals("id", form.idText)
        assertEquals("Main", form.accountLabel)
        assertTrue(form.sendPrivately)
        assertTrue(form.noShieldedAddress)
        assertEquals(ScannedOwner("carol", "0a", "dash:?du=carol&dapk=x"), form.ownerToConfirm)
        assertEquals("0b", form.submittedTo)
        assertTrue(form.submittedFromQr)
        assertArrayEquals(recipient, form.collision!!.recipient)
        assertEquals(KEY_EXCHANGE, form.collision!!.route)
        assertEquals(ShieldedAddressChoice.LEAVE_OUT, form.collision!!.shieldedAddress)
        assertEquals("bob", form.collision!!.dpnsLabel)
        assertTrue("the question still says that it costs", form.collision!!.repliesPrivately)
    }

    /** The code has a key in it. The rest of the form comes back, and the code is scanned again. */
    @Test
    fun `should not ask about a scanned code any more once the app was closed`() {
        val form = recreated(isClosed = true) {
            search("bob")
            ownerToConfirm = ScannedOwner("carol", "0a", "dash:?du=carol&dapk=x")
        }
        assertEquals(null, form.ownerToConfirm)
        assertEquals("bob", form.searchText)
    }

    @Test
    fun `should keep an empty form as it is, and end a choice when the text changes`() {
        val form = recreated {}
        assertEquals(null, form.selectedResult ?: form.collision ?: form.ownerToConfirm ?: form.submittedTo)
        form.selectedResult = DpnsSearchResult("bob", recipient)
        form.search("bo")
        assertEquals(null, form.selectedResult)
    }

    /** Of every kind: through a key exchange, the older private and public ones, and a public reply. */
    @Test
    fun `should still show a request that runs, and send it once`() {
        val texts = mapOf(
            Request(Kind.FIRST, "bob") to "Your private request to bob was sent.",
            Request(Kind.FIRST, "bob", Way.PRIVATE) to "Your private request to bob was sent.",
            Request(Kind.FIRST, "bob", Way.PUBLIC) to "Your request to bob was sent.",
            Request(Kind.REPLY, "bob", Way.PUBLIC) to "Your reply to bob was sent.",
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
