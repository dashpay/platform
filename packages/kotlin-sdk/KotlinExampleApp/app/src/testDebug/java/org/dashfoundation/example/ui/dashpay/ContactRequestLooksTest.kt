package org.dashfoundation.example.ui.dashpay

import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.SaverScope
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Key
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Kind
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Request
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Way
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.ParameterizedRobolectricTestRunner
import org.robolectric.ParameterizedRobolectricTestRunner.Parameters

/**
 * What a screen says that comes back, of a look before a send that ran when the screen
 * before was saved. Android saves it when the user leaves the app, and the look goes on
 * after that. For each of the three places that look: **Send Request**, a scanned code,
 * and **Accept** on a Requests row.
 */
@RunWith(ParameterizedRobolectricTestRunner::class)
class ContactRequestLooksTest(private val place: Place) {

    enum class Place(val contactIdHex: String?, internal val request: Request) {
        SEND("01", Request(Kind.FIRST, "bob")),
        SCAN(null, Request(Kind.FIRST, "bob", Way.PUBLIC)),
        ACCEPT("01", Request(Kind.REPLY, "bob", Way.IN_KIND)),
    }

    @get:Rule
    val compose = createComposeRule()

    /** What lives as long as the app's process does. */
    private class Process {
        val looks = ContactRequestLooks()
        val coordinator = ContactRequestCoordinator(CoroutineScope(Dispatchers.Unconfined))
    }

    private var process = Process()
    private val contact = Key("aa", "01")
    private val other = Key("aa", "02")
    private val free = PrivateRepliesPendingSnapshot().recorded(ContactRequestHolds(), listOf("01", "02"))

    private var shown: SavedLooks? = null
    private var screen: CoroutineScope? = null
    private val restoration by lazy {
        StateRestorationTester(compose).apply {
            setContent {
                screen = rememberCoroutineScope()
                val looks = rememberSavedLooks().also { shown = it }
                LaunchedEffect(Unit) { looks.cameBack(process.looks, process.coordinator, "aa") }
            }
        }
    }

    private fun recreate() {
        restoration.emulateSavedInstanceStateRestore()
        compose.waitForIdle()
    }

    private fun look(run: suspend SavedLooks.(ContactRequestLooks.Look) -> Unit) {
        restoration
        compose.runOnIdle {
            val looks = shown!!
            looks.start(process.looks, screen!!, place.contactIdHex, place.request) { looks.run(it) }
        }
        compose.waitForIdle()
    }

    private val state get() = process.coordinator.state.value
    private fun offersSend(key: Key = contact) = state.offers(key, free, sentThroughKeyExchange = false).submit
    private fun said(key: Key = contact) = state.unsettledMessage(key, free, sentThroughKeyExchange = false)

    private val what = if (place == Place.ACCEPT) "reply" else "request"
    private val mayHaveBeenSent = "The app was closed while your $what to bob was being prepared, so it may have been " +
        "sent. Sync requests to check before you try again."

    /** What a refresh does once it ended. */
    private fun refreshed(hasReadAll: Boolean, isSent: Boolean? = false, isHeld: Boolean? = false) = runBlocking {
        process.coordinator.settleUnseen("aa", hasReadAll, isSent = { _, _ -> isSent }, isHeld = { isHeld })
    }.also { compose.waitForIdle() }

    /** Turned: the look ended with its screen, and this process knows it. It is said until the user goes on. */
    @Test
    fun `should say that nothing was sent where the look is known to have ended with its screen`() {
        look { CompletableDeferred<Unit>().await() }
        assertTrue(shown!!.isRunning)
        repeat(2) {
            recreate()
            assertFalse("the screen can be used again", shown!!.isRunning)
            assertEquals("also when turned once more", setOf(place.contactIdHex ?: UNKNOWN_CONTACT), shown!!.stopped)
            assertTrue(offersSend())
            assertNull(said())
        }
        compose.runOnIdle { shown!!.seen(place.contactIdHex) }
        recreate()
        assertTrue(shown!!.stopped.isEmpty())
    }

    /** A native read cannot be stopped, so the look is not over yet when the next screen asks. */
    @Test
    fun `should know at once that a look was ended whose read still runs`() {
        val read = CompletableDeferred<Unit>()
        var hasGoneOn = false
        look {
            withContext(NonCancellable) { read.await() }
            withContext(Dispatchers.Unconfined) { hasGoneOn = true }
        }
        recreate()
        assertEquals(setOf(place.contactIdHex ?: UNKNOWN_CONTACT), shown!!.stopped)
        read.complete(Unit)
        compose.waitForIdle()
        assertFalse(hasGoneOn)
    }

    /** Closed in the background, after the look had gone on to a send that nobody saw. */
    @Test
    fun `should not say that nothing was sent once the app was closed, and send nothing until it was read`() {
        look { CompletableDeferred<Unit>().await() }
        process = Process()
        repeat(2) {
            recreate()
            assertTrue("$place", shown!!.stopped.isEmpty())
            assertFalse(offersSend())
            assertEquals(mayHaveBeenSent, said())
            assertFalse(process.coordinator.start(contact, Request(Kind.FIRST, "bob")) { error("must not be sent") })
            assertEquals("not known whom it was for", place != Place.SCAN, offersSend(other))
        }
        assertEquals(listOf(mayHaveBeenSent), state.unseenMessages("aa"))
        assertEquals(emptyList<String>(), state.unseenMessages("bb"))

        refreshed(hasReadAll = false)
        assertEquals("the read left some", mayHaveBeenSent, said())
        if (place == Place.SCAN) {
            refreshed(hasReadAll = true)
            assertNull("the lists show whether it was", said())
            assertTrue(offersSend())
        } else {
            refreshed(hasReadAll = true, isSent = null)
            assertEquals("the wallet could not say", mayHaveBeenSent, said())
            refreshed(hasReadAll = true, isHeld = true)
            assertFalse("it may still land", offersSend())
            refreshed(hasReadAll = false, isSent = true)
            assertNull(said())
            val kind = if (place == Place.SEND) "private request" else "reply"
            assertEquals("Your $kind to bob was sent.", state.landedNotice(contact)?.text)
            assertFalse("the user is told first", offersSend())
        }
        recreate()
        assertTrue("nothing is asked again", state.unseen.isEmpty() && shown!!.stopped.isEmpty())
    }

    @Test
    fun `should send again once a read shows that nothing was sent before the app was closed`() {
        look { CompletableDeferred<Unit>().await() }
        process = Process()
        recreate()
        assertFalse(offersSend())
        refreshed(hasReadAll = true)
        assertTrue(offersSend())
        assertNull(said())
        assertNull(state.landedNotice(contact))
        recreate()
        assertTrue("no text is left", state.unseen.isEmpty() && shown!!.stopped.isEmpty())
    }

    /** Android can end the screen and not the app: the look went on to a send in the background, and this app has it. */
    @Test
    fun `should leave it to the request itself where the look went on to one in the background`() {
        val goOn = CompletableDeferred<Unit>()
        val sent = CompletableDeferred<ContactRequestEnd>()
        look {
            goOn.await()
            sends(it, "01")
            process.coordinator.start(contact, Request(Kind.FIRST, "bob")) { sent.await() }
        }
        val before = saveNow()
        goOn.complete(Unit)
        compose.waitForIdle()
        for (end in listOf(null, ContactRequestEnd.Sent)) {
            end?.let(sent::complete)
            val next = SavedLooks.Saver.restore(before)!!
            CoroutineScope(Dispatchers.Unconfined).launch { next.cameBack(process.looks, process.coordinator, "aa") }
            assertTrue("$end", next.stopped.isEmpty() && state.unseen.isEmpty())
            assertNotNull(state.running[contact] ?: state.ended[contact])
        }
    }

    /** Then nothing here can say how it ended. */
    @Test
    fun `should not say that nothing was sent where the look went on to a request that this app does not keep`() {
        val goOn = CompletableDeferred<Unit>()
        look {
            goOn.await()
            sends(it, "01")
            CompletableDeferred<Unit>().await()
        }
        val before = saveNow()
        goOn.complete(Unit)
        compose.waitForIdle()
        val next = SavedLooks.Saver.restore(before)!!
        CoroutineScope(Dispatchers.Unconfined).launch { next.cameBack(process.looks, process.coordinator, "aa") }
        assertTrue(next.stopped.isEmpty())
        assertEquals(mayHaveBeenSent, said())
    }

    /** What Android keeps of the screen when the user leaves the app: the look goes on after that. */
    private fun saveNow(): Any = compose.runOnIdle {
        with(SavedLooks.Saver) { SaverScope { true }.save(shown!!)!! }
    }

    /** A code whose owner is not on the form has no other place for the text, and the sync stands with it. */
    @Test
    fun `should show the text with the sync that tells`() {
        var syncs = 0
        compose.setContent { UnseenRequestNotes(listOf(mayHaveBeenSent), isSyncing = false, onSync = { syncs++ }) }
        compose.onNodeWithTag("dashpay.unseenRequest").assertIsDisplayed()
        compose.onNodeWithTag("dashpay.unseenRequest.sync").performClick()
        assertEquals(1, syncs)
    }

    companion object {
        @JvmStatic
        @Parameters(name = "{0}")
        fun places() = Place.entries.map { arrayOf<Any>(it) }
    }
}
