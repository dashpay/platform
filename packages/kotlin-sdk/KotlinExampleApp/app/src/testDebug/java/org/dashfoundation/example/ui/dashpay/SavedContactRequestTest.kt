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
import org.dashfoundation.dashsdk.wallet.KeyExchangeRotation.NOTHING_TO_FOLLOW
import org.dashfoundation.dashsdk.wallet.LatestContactRequest
import org.dashfoundation.dashsdk.wallet.LatestContactRequests
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Key
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Kind
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Request
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Way
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.ParameterizedRobolectricTestRunner
import org.robolectric.ParameterizedRobolectricTestRunner.Parameters

/**
 * What the app says after Android closed it of a request that still ran, or of which it was
 * not known how it ended ([KeepPublicRequests]). The request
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
        ACCEPT(true, Request(Kind.REPLY, "bob", Way.PUBLIC)),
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

    private lateinit var shown: SavedLooks
    private lateinit var screen: CoroutineScope
    private lateinit var restoration: StateRestorationTester

    /** Whether the user is on the screen that sends. It is saved with the app, as the app's way to it is. */
    private var isOnScreen by mutableStateOf(true)

    @Before
    fun open() {
        restoration = StateRestorationTester(compose)
        restoration.setContent {
            KeepPublicRequests(process.coordinator)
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

    private fun failed(outcome: ContactRequestSubmissionOutcome) = ContactRequestEnd.Failed(outcome, "How it ended.")

    private val state get() = process.coordinator.state.value
    private val told get() = state.notices(setOf("aa")).map { it.text }
    private val isPublic = path.request.way == Way.PUBLIC

    private val what = if (path.request.kind == Kind.REPLY) "reply" else "request"
    private val notKnown = "It is not known whether your $what to bob was sent. If it was, it shows once requests are " +
        "synced. Check that before you try again."

    /** A public one is told of until all requests were read, and holds nobody. The wallet says how a private one stands. */
    private fun assertTellsOfAPublicOneAlone() {
        repeat(2) {
            assertEquals(if (isPublic) listOf(notKnown) else emptyList(), told)
            assertTrue("nothing is held for it", state.running.isEmpty() && state.unsettledKeys(setOf("aa")).isEmpty())
            // Closed once more before a sync, or turned.
            if (it == 0) closeAndReturn() else recreate()
        }
        process.coordinator.forgetInterrupted("aa")
        assertTrue(told.isEmpty())
        closeAndReturn()
        assertTrue(told.isEmpty())
    }

    @Test
    fun `should say that it is not known how a public request ended that ran when the app was closed`() {
        takeThePath()
        closeAndReturn()
        assertTellsOfAPublicOneAlone()
    }

    /** The user has seen that it is not known, and Android closes the app once more. */
    @Test
    fun `should not say again what the user has dismissed`() {
        takeThePath()
        endsAs(failed(ContactRequestSubmissionOutcome.MayHaveGoneThrough))
        assertEquals("seen, and not settled", isPublic, contact in state.publicInDoubt)
        closeAndReturn()
        assertEquals(isPublic, told.isNotEmpty())
        process.coordinator.told(contact)
        assertTrue(told.isEmpty() && state.publicInDoubt.isEmpty())
        repeat(2) {
            closeAndReturn()
            assertTrue(told.isEmpty())
        }
    }

    /** With the dialog that says so still open, or closed, or the screen left before. */
    @Test
    fun `should do the same where it was not known how it had ended`() {
        val ends = listOf(
            failed(ContactRequestSubmissionOutcome.MayHaveGoneThrough),
            failed(ContactRequestSubmissionOutcome.PublicRequestUnconfirmed),
        )
        for (how in if (isPublic) ends else ends.take(1)) for (leaves in listOf(false, true)) {
            takeThePath()
            if (leaves) leaveScreen()
            endsAs(how)
            assertTrue("this app says itself how it stands", state.ended.getValue(contact).isUnsettled)
            closeAndReturn()
            if (leaves) openScreen()
            assertTellsOfAPublicOneAlone()
            end = CompletableDeferred()
        }
    }

    /** It has a key in it. */
    @Test
    fun `should not keep a scanned code over the end of the app`() {
        takeThePath()
        endsAs(failed(ContactRequestSubmissionOutcome.MayHaveGoneThrough))
        assertTrue(state.publicInDoubt.values.all { it.code == null })
        closeAndReturn()
        assertTrue(state.ended.values.all { it.request.code == null })
    }

    @Test
    fun `should not speak of a request that is known to have been sent, or not`() {
        val settled = LatestContactRequests(LatestContactRequest.NONE, LatestContactRequest.NONE, NOTHING_TO_FOLLOW)
        for (how in listOf(
            ContactRequestEnd.Sent,
            ContactRequestEnd.AlreadySent,
            ContactRequestEnd.NotSent("No."),
            failed(ContactRequestSubmissionOutcome.Failed("No.")),
            // Settled by the wallet before the app was closed.
            failed(ContactRequestSubmissionOutcome.MayHaveGoneThrough),
        )) {
            takeThePath()
            endsAs(how)
            process.coordinator.settle(contact, settled, askedAt = state.moment)
            closeAndReturn()
            assertTrue("$how", told.isEmpty() && shown.stopped.isEmpty())
            end = CompletableDeferred()
        }
    }

    /** Turned while it runs, or after it ended so: this app has the request, and only one that is closed loses it. */
    @Test
    fun `should leave it to the request itself where the app was not closed`() {
        takeThePath()
        recreate()
        assertTrue(contact in state.running)
        assertTrue(shown.stopped.isEmpty())
        endsAs(failed(ContactRequestSubmissionOutcome.MayHaveGoneThrough))
        recreate()
        assertTrue(state.ended.getValue(contact).isUnsettled && shown.stopped.isEmpty())
    }

    /** Once the wallet has a request to the contact, the lists show it. That says nothing of another one. */
    @Test
    fun `should end with a request that the wallet has`() {
        val has = LatestContactRequests(LatestContactRequest.OLDER_TYPE, LatestContactRequest.NONE, NOTHING_TO_FOLLOW)
        val none = has.copy(sent = LatestContactRequest.NONE)
        for (isAgain in listOf(false, true)) {
            val request = Request(path.request.kind, "bob", Way.PUBLIC, isAgain = isAgain)
            process = Process()
            process.coordinator.interrupted(contact, request)
            process.coordinator.settle(contact, none, askedAt = state.moment)
            assertEquals("it knows nothing of it", 1, told.size)
            process.coordinator.settle(contact, has, askedAt = state.moment)
            assertEquals(isAgain, told.isNotEmpty())
        }
    }

    companion object {
        @JvmStatic
        @Parameters(name = "{0}")
        fun paths() = Path.entries.map { arrayOf<Any>(it) }
    }
}
