package org.dashfoundation.example.ui.voting

import androidx.lifecycle.SavedStateHandle
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.setMain
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.example.testing.broadcastUnconfirmed
import org.dashfoundation.example.testing.nativeWalletError
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

/** One vote at a time, and none after one that may have been recorded until it is released. */
@OptIn(ExperimentalCoroutinesApi::class)
class HeldVoteViewModelTest {
    private val saved = SavedStateHandle()
    private val vote = HeldVoteViewModel(saved)

    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    @After
    fun tearDown() = Dispatchers.resetMain()

    @Test
    fun `should show a recorded vote and allow another`() {
        vote.submit { "accepted" }
        assertEquals("accepted", vote.message)
        assertFalse(vote.messageIsError)
        assertEquals(1, vote.recorded)
        assertTrue(vote.permitsVote)
        assertFalse(HeldVoteViewModel(saved).isHeld)
    }

    @Test
    fun `should keep a second vote out while one runs`() {
        val running = CompletableDeferred<String>()
        vote.submit { running.await() }
        vote.submit { error("a second vote ran") }
        assertTrue(vote.isBusy)
        running.complete("accepted")
        assertEquals("accepted", vote.message)
        assertEquals(1, vote.ended)
    }

    @Test
    fun `should call a refused vote rejected and allow another`() {
        vote.submit { throw nativeWalletError(98, "no voting key", PaymentDelivery.NOT_SENT) }
        assertTrue(vote.message!!.startsWith("Vote rejected"))
        assertTrue(vote.message!!.contains("no voting key"))
        assertTrue(vote.messageIsError)
        assertEquals(0, vote.recorded)
        assertTrue(vote.permitsVote)
        assertFalse(HeldVoteViewModel(saved).isHeld)
    }

    @Test
    fun `should hold a vote that may have been recorded until the person releases it`() {
        vote.submit { throw broadcastUnconfirmed("no answer") }
        assertTrue(vote.isHeld)
        assertTrue(vote.message!!.startsWith(HeldVoteViewModel.UNCONFIRMED_NOTE))
        assertEquals("the tallies are read again", 1, vote.recorded)
        vote.submit { error("voted again") }
        assertTrue("nothing ran", vote.message!!.contains("no answer"))

        assertTrue("a new process holds it too", HeldVoteViewModel(saved).isHeld)
        vote.release()
        assertTrue(vote.permitsVote)
        assertNull(vote.message)
        assertFalse(HeldVoteViewModel(saved).isHeld)
    }

    @Test
    fun `should hold a vote after an SDK failure that reached no verdict`() {
        vote.submit { throw DashSdkError.Timeout("timed out") }
        assertTrue(vote.isHeld)
    }

    @Test
    fun `should hold a vote the process ended in`() {
        vote.submit { CompletableDeferred<String>().await() }
        val restored = HeldVoteViewModel(saved)
        assertTrue(restored.isHeld)
        assertEquals(HeldVoteViewModel.CLOSED_NOTE, restored.message)
        assertFalse(restored.permitsVote)
    }
}
