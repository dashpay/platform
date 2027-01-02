package org.dashfoundation.example.ui.voting

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.setMain
import org.dashfoundation.dashsdk.voting.EmergencySwitchFlip
import org.dashfoundation.dashsdk.voting.EmergencySwitchStatus
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

/** The switches to vote on, and the pages of the evonodes that flipped one. */
@OptIn(ExperimentalCoroutinesApi::class)
class EmergencySwitchVoteViewModelTest {
    private class FakeReads(var names: List<String> = listOf("stopA", "stopB")) : EmergencySwitchReads {
        val asked = mutableListOf<Pair<String, ByteArray?>>()
        var answer: suspend (String, ByteArray?) -> List<EmergencySwitchFlip> = { _, _ -> emptyList() }
        var switchFailure: Exception? = null

        override suspend fun switches(): List<EmergencySwitchStatus> {
            switchFailure?.let { throw it }
            return names.mapIndexed { id, name ->
                EmergencySwitchStatus(name, id, 0, 0, 0, null, null, off = false, paused = false)
            }
        }

        override suspend fun flips(emergencySwitch: String, startAfter: ByteArray?, limit: Int): List<EmergencySwitchFlip> {
            asked += emergencySwitch to startAfter
            return answer(emergencySwitch, startAfter)
        }
    }

    private val model = EmergencySwitchVoteViewModel()

    private fun flip(number: Int) = EmergencySwitchFlip("%064x".format(number), flipped = true, changes = 1)

    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    @After
    fun tearDown() = Dispatchers.resetMain()

    @Test
    fun `should pick the first switch and read its flips`() {
        val reads = FakeReads().apply { answer = { _, _ -> listOf(flip(1)) } }
        model.bind(reads, reads)
        assertEquals("stopA", model.selected)
        assertEquals(listOf(flip(1)), model.flips)
        assertFalse("a short page is the last", model.hasMoreFlips)
    }

    @Test
    fun `should page after the last flip shown`() {
        val first = (1..EmergencySwitchVoteViewModel.FLIPS_PAGE).map(::flip)
        val reads = FakeReads().apply { answer = { _, after -> if (after == null) first else listOf(flip(99)) } }
        model.bind(reads, reads)
        assertTrue(model.hasMoreFlips)
        model.loadMoreFlips()
        assertEquals(first + flip(99), model.flips)
        assertTrue(first.last().proTxHashBytes!!.contentEquals(reads.asked.last().second))
        assertFalse(model.hasMoreFlips)
    }

    @Test
    fun `should drop the flips of a switch no longer picked`() {
        val slow = CompletableDeferred<List<EmergencySwitchFlip>>()
        val reads = FakeReads().apply {
            answer = { name, _ -> if (name == "stopA") slow.await() else listOf(flip(2)) }
        }
        model.bind(reads, reads)
        model.select("stopB")
        slow.complete(listOf(flip(1)))
        assertEquals(listOf(flip(2)), model.flips)
        assertFalse(model.flipsLoading)
    }

    @Test
    fun `should keep the picked switch when the switches are read again`() {
        val reads = FakeReads()
        model.bind(reads, reads)
        model.select("stopB")
        model.refresh()
        assertEquals("stopB", model.selected)
        reads.names = listOf("stopA")
        model.refresh()
        assertEquals("one that is gone is not kept", "stopA", model.selected)
    }

    @Test
    fun `should show a failed read and start over on another network`() {
        val old = FakeReads().apply { switchFailure = IllegalStateException("below version 16") }
        model.bind(old, old)
        assertNotNull(model.switchesError)
        assertNull(model.selected)
        val new = FakeReads(listOf("stopC"))
        model.bind(new, new)
        assertNull(model.switchesError)
        assertEquals("stopC", model.selected)
    }

    @Test
    fun `should name what each vote does`() {
        assertTrue(emergencySwitchVoteEffect(true, "Stop A").contains("paused for the whole network"))
        assertTrue(emergencySwitchVoteEffect(false, "Stop A").contains("takes back its flip"))
        assertEquals("Flipped · 1 change", emergencySwitchFlipText(flip(1)))
        assertEquals("Withdrawn · 2 changes", emergencySwitchFlipText(EmergencySwitchFlip("00", false, 2)))
    }
}
