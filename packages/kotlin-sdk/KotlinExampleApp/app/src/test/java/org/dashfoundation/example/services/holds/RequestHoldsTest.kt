package org.dashfoundation.example.services.holds

import kotlinx.coroutines.test.runTest
import org.dashfoundation.example.services.shielded.InMemoryPreferences
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/** What the device remembers of a request whose outcome is not known. */
class RequestHoldsTest {

    private val preferences = InMemoryPreferences()

    @Test
    fun `should hold a place from before its request is sent until it ends, also for a later reader`() = runTest {
        val holds = RequestHolds(preferences, "a")
        assertNull(holds.begin("place"))
        assertEquals(mapOf("place" to RequestHolds.UNKNOWN_OUTCOME), RequestHolds(preferences, "a").all())
        assertEquals(RequestHolds.UNKNOWN_OUTCOME, holds.begin("place"))

        holds.keep("place", "why")
        assertEquals("why", holds.begin("place"))

        holds.end("place")
        assertNull(holds.begin("place"))
    }

    @Test
    fun `should keep the places of another scope apart`() = runTest {
        RequestHolds(preferences, "1.contract").begin("place")
        assertEquals(emptyMap<String, String>(), RequestHolds(preferences, "2.contract").all())
        assertNull(RequestHolds(preferences, "2.contract").begin("place"))
    }
}
