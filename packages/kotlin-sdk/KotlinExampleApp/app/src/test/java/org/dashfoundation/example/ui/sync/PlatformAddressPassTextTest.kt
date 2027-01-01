package org.dashfoundation.example.ui.sync

import org.junit.Assert.assertEquals
import org.junit.Test

/** What one Platform address sync pass answered, in words. */
class PlatformAddressPassTextTest {
    @Test
    fun `should name the pass that ended and when the last one completed`() {
        assertEquals("Pass 3 ended. Last completed pass: just now.", platformAddressPassText(3, false, "just now"))
    }

    @Test
    fun `should say that no pass ran when one was in flight`() {
        assertEquals(
            "No new pass: one is already running. No pass has completed yet.",
            platformAddressPassText(0, true, null),
        )
        assertEquals(
            "No new pass: one was already running or the sync was being reset. Last completed pass: 5s ago.",
            platformAddressPassText(0, false, "5s ago"),
        )
    }
}
