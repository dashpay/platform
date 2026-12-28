package org.dashfoundation.example.ui.dashpay

import java.io.IOException
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.tokens.Dashpay
import org.dashfoundation.dashsdk.tokens.Dashpay.ContactRequestRoute.CLASSICAL
import org.dashfoundation.dashsdk.tokens.Dashpay.ContactRequestRoute.KEY_EXCHANGE
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

/** Nothing goes out past the look for a request the recipient sent, which is answered instead of crossed. */
class AddContactFormTest {

    private val sent = mutableListOf<ContactRequestSubmission>()

    private fun submission(route: Dashpay.ContactRequestRoute = KEY_EXCHANGE) =
        ContactRequestSubmission.of(byteArrayOf(1), route, sendPrivately = false, accountLabel = "", dpnsLabel = null)

    /**
     * Left, or turned, right after the tap: a send runs on without its screen,
     * so one started now would pay for a first request although theirs waits.
     */
    @Test
    fun `should send nothing when the screen goes before the look is over`() = runTest {
        for (route in listOf(KEY_EXCHANGE, CLASSICAL)) {
            val form = AddContactForm()
            val look = CompletableDeferred<Boolean>()
            val screen = launch(start = CoroutineStart.UNDISPATCHED) {
                form.submit(submission(route), theirRequestWaits = { look.await() }, repliesPrivately = { false }, send = { sent += it })
            }
            screen.cancelAndJoin()

            assertEquals("$route", emptyList<ContactRequestSubmission>(), sent)
            assertNull(form.collision)
        }
    }

    /** A look that failed says nothing about their request. */
    @Test
    fun `should send nothing when it cannot tell whether theirs waits`() = runTest {
        for (failure in listOf(IOException("disk"), CancellationException("the database closed"))) {
            val form = AddContactForm()
            val messages = listOf(
                form.submit(submission(), { throw failure }, repliesPrivately = { false }, send = { sent += it }),
                form.submit(submission(), { true }, repliesPrivately = { throw failure }, send = { sent += it }),
            )

            assertEquals("$failure", emptyList<ContactRequestSubmission>(), sent)
            assertNull("nor is the user asked without the cost", form.collision)
            for (message in messages) assertTrue("$message", message!!.contains("nothing was sent"))
        }
    }

    /**
     * A changed text ends the choice and the results of the text before at
     * once, not only once the next search starts: one picked in between would
     * be sent to under a text that does not name it.
     */
    @Test
    fun `should drop what was found and picked for the text before`() {
        val bob = DpnsSearchResult("bob", byteArrayOf(2))
        val form = AddContactForm().apply {
            search("bob")
            searchState = SearchState.Found(listOf(bob))
            selectedResult = bob
        }
        form.search("bob")
        assertEquals("the same text changes nothing", bob, form.shownResult)
        assertEquals(SearchState.Found(listOf(bob)), form.searchState)

        form.search("bo")
        assertNull(form.shownResult)
        assertEquals(SearchState.Idle, form.searchState)
    }

    /** The preview names whom the request goes to: a pasted id is not the name picked before. */
    @Test
    fun `should not show the picked name for a pasted id`() {
        val bob = DpnsSearchResult("bob", byteArrayOf(2))
        val form = AddContactForm().apply { selectedResult = bob }
        assertEquals(bob, form.shownResult)
        form.mode = AddMode.IDENTITY_ID
        assertNull(form.shownResult)
        form.mode = AddMode.DPNS
        assertEquals("the search is shown again", bob, form.shownResult)
    }

    @Test
    fun `should ask where theirs waits, and send where none does`() = runTest {
        val form = AddContactForm()
        val asked = submission()
        assertNull(form.submit(asked, theirRequestWaits = { true }, repliesPrivately = { false }, send = { sent += it }))
        assertSame(asked.recipient, form.collision!!.recipient)
        assertEquals(emptyList<ContactRequestSubmission>(), sent)

        val free = AddContactForm()
        assertNull(free.submit(asked, theirRequestWaits = { false }, repliesPrivately = { error("nothing waits") }, send = { sent += it }))
        assertNull(free.collision)
        assertSame(asked, sent.single())
    }

    /** Theirs came privately: the one question says that the answer is paid for, with "Send privately" off too. */
    @Test
    fun `should say in the question whether the answer is paid for`() = runTest {
        for (repliesPrivately in listOf(true, false)) {
            val form = AddContactForm()
            form.submit(submission(CLASSICAL), { true }, repliesPrivately = { repliesPrivately }, send = { sent += it })
            val accept = form.collision!!.collisionAccept
            assertEquals(repliesPrivately, accept.isPaidFromShieldedBalance)
            assertEquals(repliesPrivately, "shielded balance" in accept.message)
            assertFalse("a new request is still the user's choice", form.collision!!.sendPrivately)
        }
        assertEquals(emptyList<ContactRequestSubmission>(), sent)
    }
}
