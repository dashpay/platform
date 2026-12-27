package org.dashfoundation.example.ui.dashpay

import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.createComposeRule
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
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
 * What the app says of a request that comes back after Android closed it: one that still
 * ran, or one of which it was not known how it ended ([KeepOpenRequests]). The request
 * runs outside the screens, and the app that is closed takes along what it knew
 * ([ContactRequestLooksTest] has the look before it).
 */
@RunWith(ParameterizedRobolectricTestRunner::class)
class SavedContactRequestTest(private val path: Path) {

    /** Each way to a request: from Add Contact, Requests and an invitation, past a look or from a dialog that asked. */
    enum class Path(internal val hasLook: Boolean, internal val request: Request) {
        SEND(true, Request(Kind.FIRST, "bob")),
        SCANNED_CODE(true, Request(Kind.FIRST, "bob", Way.PUBLIC)),
        SCANNED_CODE_CONFIRMED(false, Request(Kind.FIRST, "bob", code = "dash:?du=bob&dapk=x")),
        ACCEPT(true, Request(Kind.REPLY, "bob", Way.IN_KIND)),
        ACCEPT_CONFIRMED(false, Request(Kind.REPLY, "bob")),
        ACCEPT_IN_ADD_CONTACT(false, Request(Kind.REPLY, "bob", Way.PUBLIC)),
        INVITED(false, Request(Kind.FIRST, "bob", Way.PUBLIC)),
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

    /** Whether the user is on the screen that sends. It is saved with the app, as the app's way to it is. */
    private var isOnScreen by mutableStateOf(true)

    @Before
    fun open() {
        restoration = StateRestorationTester(compose)
        restoration.setContent {
            KeepOpenRequests(process.coordinator)
            if (isOnScreen) {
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

    /** Android closed the app in the background, and the user opens it again from the recent ones. */
    private fun closeAndReturn() {
        process = Process()
        recreate()
    }

    /** Back, or **Done** in the dialog that closes the screen. */
    private fun leaveScreen() {
        compose.runOnIdle { isOnScreen = false }
        compose.waitForIdle()
    }

    private fun openScreen() {
        compose.runOnIdle { isOnScreen = true }
        compose.waitForIdle()
    }

    private var end = CompletableDeferred<ContactRequestEnd>()

    /** The screen's `submit`. */
    private fun submit(): Boolean = process.coordinator.start(contact, path.request) { end.await() }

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

    private fun endsAs(how: ContactRequestEnd) {
        end.complete(how)
        compose.waitForIdle()
        assertEquals(how, state.ended[contact]?.end)
        // The screen shows how it ended.
        process.coordinator.told(contact)
    }

    private fun failed(outcome: ContactRequestSubmissionOutcome) =
        ContactRequestEnd.Failed(outcome, "How it ended.", isHeld = false)

    private val state get() = process.coordinator.state.value
    private val offers get() = state.offers(contact, free, sentThroughKeyExchange = false)
    private val said get() = state.unsettledMessage(contact, free, sentThroughKeyExchange = false)

    private val what = if (path.request.kind == Kind.REPLY) "reply" else "request"
    private val mayHaveBeenSent = "The app was closed before it was known whether your $what to bob was sent. " +
        "Sync requests to check before you try again."

    /** A sync of all requests, begun when [readAfter] had ended. The wallet does not find this one. */
    private fun sync(hasReadAll: Boolean, readAfter: Int = state.ends, isHeld: Boolean = false) {
        runBlocking {
            process.coordinator.settleUnseen(
                "aa",
                hasReadAll,
                readAfter,
                isSent = { _, _ -> false },
                isHeld = { isHeld },
            )
        }
        compose.waitForIdle()
    }

    private fun assertSendsNothingUntilAllWasRead() {
        repeat(2) {
            assertEquals(mayHaveBeenSent, said)
            assertEquals(ContactRequestOffers(submit = false, retry = false), offers)
            // Closed once more before a sync, or turned.
            if (it == 0) closeAndReturn() else recreate()
        }
        sync(hasReadAll = false)
        assertFalse("the sync left some", offers.submit)
        sync(hasReadAll = true, isHeld = true)
        assertFalse("the wallet holds it", offers.submit)
        sync(hasReadAll = true)
        assertNull(said)
        assertTrue(offers.submit)
        closeAndReturn()
        assertSaysNothing()
    }

    private fun assertSaysNothing() {
        assertNull(said)
        assertTrue(state.unseen.isEmpty())
        assertTrue(offers.submit)
    }

    @Test
    fun `should send nothing until all requests were read, where the app was closed while it ran`() {
        takeThePath()
        closeAndReturn()
        assertSendsNothingUntilAllWasRead()
    }

    /** It has a key in it. Without it no send from the code can be repeated, and none is offered. */
    @Test
    fun `should not keep the scanned code over the end of the app`() {
        takeThePath()
        endsAs(failed(ContactRequestSubmissionOutcome.MayHaveGoneThrough))
        assertEquals(path.request.code, state.open[contact]?.code)
        closeAndReturn()
        assertEquals(path.request.copy(code = null), state.unseen[contact])
        assertNull(state.retryOf(contact))
    }

    /** With the dialog that says so still open. */
    @Test
    fun `should send nothing until all requests were read, where it was not known how it had ended`() {
        takeThePath()
        endsAs(failed(ContactRequestSubmissionOutcome.MayHaveGoneThrough))
        assertTrue("this app says itself how it stands", state.unseen.isEmpty())
        closeAndReturn()
        assertSendsNothingUntilAllWasRead()
    }

    /** An error with no class says neither that it was sent nor that it was not. */
    @Test
    fun `should do the same after an error that does not say whether anything was sent`() {
        takeThePath()
        endsAs(failed(ContactRequestSubmissionOutcome.Failed("No.", sentNothing = false)))
        closeAndReturn()
        assertSendsNothingUntilAllWasRead()
    }

    @Test
    fun `should do the same where the user had closed that dialog, or left the screen before`() {
        for (leavesFirst in listOf(false, true)) {
            takeThePath()
            if (leavesFirst) leaveScreen()
            endsAs(failed(ContactRequestSubmissionOutcome.PaidNotReadBack))
            leaveScreen()
            closeAndReturn()
            openScreen()
            assertSendsNothingUntilAllWasRead()
            end = CompletableDeferred()
        }
    }

    @Test
    fun `should do the same where the screen was left while it ran`() {
        takeThePath()
        leaveScreen()
        closeAndReturn()
        openScreen()
        assertSendsNothingUntilAllWasRead()
    }

    /** That one sent nothing, which says nothing of the one before. */
    @Test
    fun `should not take a later attempt that sent nothing for the end of it`() {
        takeThePath()
        endsAs(failed(ContactRequestSubmissionOutcome.MayHaveGoneThrough))
        process.coordinator.start(contact, path.request) { ContactRequestEnd.NotSent("No.") }
        assertTrue(state.ended[contact]?.end is ContactRequestEnd.NotSent)
        closeAndReturn()
        assertSendsNothingUntilAllWasRead()
    }

    /** Turned while it runs, or after it ended so: this app has the request, and only one that is closed loses it. */
    @Test
    fun `should leave it to the request itself where the app was not closed`() {
        takeThePath()
        recreate()
        assertTrue(contact in state.running)
        assertNull(said)
        assertTrue(state.unseen.isEmpty() && shown.stopped.isEmpty())
        endsAs(failed(ContactRequestSubmissionOutcome.MayHaveGoneThrough))
        recreate()
        assertTrue(state.unseen.isEmpty() && shown.stopped.isEmpty())
        closeAndReturn()
        assertEquals(mayHaveBeenSent, said)
    }

    @Test
    fun `should not speak of a request that is known to have been sent, or not`() {
        val known = listOf(
            ContactRequestEnd.Sent,
            ContactRequestEnd.AlreadySent,
            ContactRequestEnd.NotSent("No."),
            failed(ContactRequestSubmissionOutcome.Failed("No.")),
        )
        for (how in known) {
            takeThePath()
            endsAs(how)
            recreate()
            assertTrue("$how", state.unseen.isEmpty() && shown.stopped.isEmpty())
            closeAndReturn()
            assertSaysNothing()
            end = CompletableDeferred()
        }
    }

    /** Settled before the app is closed: a sync that read all since it ended, or a contact that has it. */
    @Test
    fun `should not speak of one that was settled before the app was closed`() {
        for (hasLanded in listOf(false, true)) {
            takeThePath()
            val whileItRan = state.ends
            endsAs(failed(ContactRequestSubmissionOutcome.MayHaveGoneThrough))
            sync(hasReadAll = true, readAfter = whileItRan)
            assertTrue("that sync began before it ended", contact in state.unconfirmed)
            sync(hasReadAll = false)
            assertTrue("that sync left some", contact in state.unconfirmed)
            if (hasLanded) {
                process.coordinator.start(contact, path.request) { ContactRequestEnd.AlreadySent }
            } else {
                sync(hasReadAll = true)
            }
            assertTrue(state.unconfirmed.isEmpty())
            closeAndReturn()
            assertSaysNothing()
            end = CompletableDeferred()
        }
    }

    /** The wallet keeps those, and says whether another one can follow. */
    @Test
    fun `should never keep a rotation, nor lose a request over one`() {
        process.coordinator.start(contact, Request(Kind.ROTATION, "bob")) { end.await() }
        compose.runOnIdle { assertFalse(submit()) }
        closeAndReturn()
        assertSaysNothing()

        end = CompletableDeferred()
        takeThePath()
        endsAs(failed(ContactRequestSubmissionOutcome.MayHaveGoneThrough))
        val rotation = CompletableDeferred<ContactRequestEnd>()
        assertTrue(process.coordinator.start(contact, Request(Kind.ROTATION, "bob")) { rotation.await() })
        assertEquals(path.request, state.open[contact])
        rotation.complete(failed(ContactRequestSubmissionOutcome.MayHaveGoneThrough))
        assertEquals(path.request, state.open[contact])
        closeAndReturn()
        assertEquals(mayHaveBeenSent, said)
    }

    companion object {
        @JvmStatic
        @Parameters(name = "{0}")
        fun paths() = Path.entries.map { arrayOf<Any>(it) }
    }
}
