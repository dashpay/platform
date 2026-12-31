package org.dashfoundation.example.ui.dashpay

import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.SaverScope
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.createComposeRule
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.withContext
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Key
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Kind
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Request
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Way
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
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
        ACCEPT("01", Request(Kind.REPLY, "bob", Way.PUBLIC)),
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
    private val told get() = state.notices(setOf("aa")).map { it.text }

    private val what = if (place == Place.ACCEPT) "reply" else "request"
    private val notKnown = "It is not known whether your $what to bob was sent. If it was, it shows once requests are " +
        "synced. Check that before you try again."

    /** Turned: the look ended with its screen, and this process knows it. It is said until the user goes on. */
    @Test
    fun `should say that nothing was sent where the look is known to have ended with its screen`() {
        look { CompletableDeferred<Unit>().await() }
        assertTrue(shown!!.isRunning)
        repeat(2) {
            recreate()
            assertFalse("the screen can be used again", shown!!.isRunning)
            assertEquals("also when turned once more", setOf(place.contactIdHex ?: UNKNOWN_CONTACT), shown!!.stopped)
            assertTrue(state.ended.isEmpty())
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

    /**
     * Closed in the background, after the look may have gone on to a send that nobody saw. The
     * wallet saved the payment of a private one and says so itself. Of a public one it knows
     * nothing any more, so that is said. Neither turns anything off here.
     */
    @Test
    fun `should not say that nothing was sent once the app was closed`() {
        look { CompletableDeferred<Unit>().await() }
        process = Process()
        val expected = if (place.request.way == Way.PUBLIC) listOf(notKnown) else emptyList()
        repeat(2) {
            recreate()
            assertTrue("$place", shown!!.stopped.isEmpty())
            assertEquals("$place", expected, told)
        }
        process.coordinator.forgetInterrupted("bb")
        assertEquals("another identity's", expected, told)
        process.coordinator.forgetInterrupted("aa")
        assertTrue("the lists show whether it was", told.isEmpty())
        recreate()
        assertTrue("nothing is asked again", told.isEmpty() && shown!!.stopped.isEmpty())
        assertTrue("it holds nobody", process.coordinator.start(contact, place.request) { ContactRequestEnd.Sent })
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
            next.cameBack(process.looks, process.coordinator, "aa")
            assertTrue("$end", next.stopped.isEmpty() && state.ended[contact]?.end != ContactRequestEnd.Interrupted)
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
        next.cameBack(process.looks, process.coordinator, "aa")
        assertTrue(next.stopped.isEmpty())
        assertEquals(if (place.request.way == Way.PUBLIC) listOf(notKnown) else emptyList(), told)
    }

    /** What Android keeps of the screen when the user leaves the app: the look goes on after that. */
    private fun saveNow(): Any = compose.runOnIdle {
        with(SavedLooks.Saver) { SaverScope { true }.save(shown!!)!! }
    }

    companion object {
        @JvmStatic
        @Parameters(name = "{0}")
        fun places() = Place.entries.map { arrayOf<Any>(it) }
    }
}
