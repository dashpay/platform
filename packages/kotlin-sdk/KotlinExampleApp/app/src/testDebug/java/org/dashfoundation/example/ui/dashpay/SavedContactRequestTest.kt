package org.dashfoundation.example.ui.dashpay

import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.SaverScope
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.createComposeRule
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Key
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Kind
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Request
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Way
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.ParameterizedRobolectricTestRunner
import org.robolectric.ParameterizedRobolectricTestRunner.Parameters

/**
 * What a screen says that comes back while a request it started was still going out. The
 * request runs outside the screen, and an app that the system closes takes it along
 * ([ContactRequestLooksTest] has the look before it).
 */
@RunWith(ParameterizedRobolectricTestRunner::class)
class SavedContactRequestTest(private val path: Path) {

    /** Each way to a request from Add Contact and Requests: past a look, or from a dialog that asked. */
    enum class Path(internal val hasLook: Boolean, internal val request: Request) {
        SEND(true, Request(Kind.FIRST, "bob")),
        SCANNED_CODE(true, Request(Kind.FIRST, "bob", Way.PUBLIC)),
        SCANNED_CODE_CONFIRMED(false, Request(Kind.FIRST, "bob")),
        ACCEPT(true, Request(Kind.REPLY, "bob", Way.IN_KIND)),
        ACCEPT_CONFIRMED(false, Request(Kind.REPLY, "bob")),
        ACCEPT_IN_ADD_CONTACT(false, Request(Kind.REPLY, "bob", Way.PUBLIC)),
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
    private val free = PrivateRepliesPendingSnapshot().recorded(ContactRequestHolds(), listOf("01"))

    private lateinit var shown: SavedLooks
    private lateinit var screen: CoroutineScope
    private lateinit var restoration: StateRestorationTester

    @Before
    fun open() {
        restoration = StateRestorationTester(compose)
        restoration.setContent {
            screen = rememberCoroutineScope()
            val looks = rememberSavedLooks().also { shown = it }
            LaunchedEffect(Unit) { looks.cameBack(process.looks, process.coordinator, "aa") }
        }
    }

    private fun recreate() {
        restoration.emulateSavedInstanceStateRestore()
        compose.waitForIdle()
    }

    /** Android closed the app in the background, and the user opens it again from the recent ones. */
    private fun closeAndReturn() {
        process = Process()
        recreate()
    }

    private val end = CompletableDeferred<ContactRequestEnd>()

    /** The screen's `submit`. */
    private fun submit(): Boolean =
        shown.sending(process.looks, screen, process.coordinator, contact, path.request) {
            process.coordinator.start(contact, path.request) { end.await() }
        }

    private fun takeThePath() {
        compose.runOnIdle {
            if (path.hasLook) {
                shown.start(process.looks, screen, "01", path.request) {
                    shown.sends(it, "01")
                    assertTrue(submit())
                }
            } else {
                assertTrue(submit())
            }
        }
        compose.waitForIdle()
        assertTrue(contact in state.running)
    }

    private val state get() = process.coordinator.state.value
    private val offers get() = state.offers(contact, free, sentThroughKeyExchange = false)
    private val said get() = state.unsettledMessage(contact, free, sentThroughKeyExchange = false)

    private val mayHaveBeenSent =
        "The app was closed while your ${if (path.request.kind == Kind.REPLY) "reply" else "request"} to bob was being " +
            "prepared, so it may have been sent. Sync requests to check before you try again."

    @Test
    fun `should say that the app was closed and send nothing until all requests were read`() {
        takeThePath()
        closeAndReturn()
        repeat(2) {
            assertEquals(mayHaveBeenSent, said)
            assertEquals(ContactRequestOffers(submit = false, retry = false), offers)
            recreate()
        }
        val sync = { hasReadAll: Boolean ->
            runBlocking {
                process.coordinator.settleUnseen("aa", hasReadAll, isSent = { _, _ -> false }, isHeld = { false })
            }
            compose.waitForIdle()
        }
        sync(false)
        assertFalse("the sync left some", offers.submit)
        sync(true)
        assertNull(said)
        assertTrue(offers.submit)
        recreate()
        assertNull("nothing is asked again", said)
    }

    /** Turned while it runs: the request goes on, and only an app that is closed after that takes it along. */
    @Test
    fun `should leave a request that still runs to itself, and keep it saved`() {
        takeThePath()
        recreate()
        assertTrue(contact in state.running)
        assertNull(said)
        assertTrue(state.unseen.isEmpty() && shown.stopped.isEmpty())
        closeAndReturn()
        assertEquals(mayHaveBeenSent, said)
    }

    /** The case without a close: one request, and no text about it afterwards, whatever is closed then. */
    @Test
    fun `should not speak of a request that has ended`() {
        takeThePath()
        end.complete(ContactRequestEnd.Sent)
        compose.waitForIdle()
        for (comesBack in listOf(::recreate, ::closeAndReturn)) {
            comesBack()
            assertNull(said)
            assertTrue(state.unseen.isEmpty() && shown.stopped.isEmpty())
        }
        assertTrue("a closed app knows of none", offers.submit)
    }

    /** Another screen can say how it ended and forget that, before this one shows again as it was saved. */
    @Test
    fun `should not say that the app was closed where it was not`() {
        takeThePath()
        val whileItRan = compose.runOnIdle { with(SavedLooks.Saver) { SaverScope { true }.save(shown)!! } }
        end.complete(ContactRequestEnd.Sent)
        process.coordinator.told(contact)
        process.coordinator.forget(listOf(contact))
        assertNull(state.ended[contact])
        val next = SavedLooks.Saver.restore(whileItRan)!!
        CoroutineScope(Dispatchers.Unconfined).launch { next.cameBack(process.looks, process.coordinator, "aa") }
        assertTrue(state.unseen.isEmpty() && next.stopped.isEmpty())
        assertNull(said)
    }

    @Test
    fun `should save nothing of a request that did not start`() {
        process.coordinator.start(contact, Request(Kind.ROTATION, "bob")) { end.await() }
        compose.runOnIdle { assertFalse(submit()) }
        closeAndReturn()
        assertNull(said)
        assertTrue(state.unseen.isEmpty())
    }

    companion object {
        @JvmStatic
        @Parameters(name = "{0}")
        fun paths() = Path.entries.map { arrayOf<Any>(it) }
    }
}
