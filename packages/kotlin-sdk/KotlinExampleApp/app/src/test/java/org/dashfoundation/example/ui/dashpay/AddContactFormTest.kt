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
            val form = AddContactForm().apply { isChecking = true }
            val look = CompletableDeferred<Boolean>()
            val screen = launch(start = CoroutineStart.UNDISPATCHED) {
                form.submit(submission(route), theirRequestWaits = { look.await() }, send = { sent += it })
            }
            screen.cancelAndJoin()

            assertEquals("$route", emptyList<ContactRequestSubmission>(), sent)
            assertNull(form.collision)
            assertTrue("the next screen says that nothing was sent", form.isChecking)
        }
    }

    /** A look that failed says nothing about their request. */
    @Test
    fun `should send nothing when it cannot tell whether theirs waits`() = runTest {
        for (failure in listOf(IOException("disk"), CancellationException("the database closed"))) {
            val form = AddContactForm().apply { isChecking = true }
            val message = form.submit(submission(), theirRequestWaits = { throw failure }, send = { sent += it })

            assertEquals("$failure", emptyList<ContactRequestSubmission>(), sent)
            assertTrue("$message", message!!.contains("nothing was sent"))
            assertFalse("the form can be used again", form.isChecking)
        }
    }

    @Test
    fun `should ask where theirs waits, and send where none does`() = runTest {
        val form = AddContactForm().apply { isChecking = true }
        val asked = submission()
        assertNull(form.submit(asked, theirRequestWaits = { true }, send = { sent += it }))
        assertSame(asked, form.collision)
        assertEquals(emptyList<ContactRequestSubmission>(), sent)
        assertFalse(form.isChecking)

        val free = AddContactForm().apply { isChecking = true }
        assertNull(free.submit(asked, theirRequestWaits = { false }, send = { sent += it }))
        assertNull(free.collision)
        assertSame(asked, sent.single())
        assertFalse(free.isChecking)
    }
}
