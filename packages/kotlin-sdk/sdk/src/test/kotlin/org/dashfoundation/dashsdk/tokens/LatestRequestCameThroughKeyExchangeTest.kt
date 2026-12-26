package org.dashfoundation.dashsdk.tokens

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Test

/** Which request the wallet is asked about, and that no handle is left open. */
class LatestRequestCameThroughKeyExchangeTest {

    private val calls = mutableListOf<String>()

    private fun ask(
        contact: Long = 0,
        ofContact: () -> Long = { 0 },
        unanswered: Long = 0,
        came: () -> Boolean = { true },
    ): Boolean? = latestRequestCameThroughKeyExchange(
        established = { contact },
        ofContact = { calls += "request of $it"; ofContact() },
        unanswered = { calls += "unanswered"; unanswered },
        came = { calls += "came $it"; came() },
        destroyContact = { calls += "destroy contact $it" },
        destroyRequest = { calls += "destroy request $it" },
    )

    @Test
    fun `should ask about the request an established contact keeps`() {
        assertEquals(true, ask(contact = 7, ofContact = { 8 }))
        assertEquals(listOf("request of 7", "destroy contact 7", "came 8", "destroy request 8"), calls)
    }

    @Test
    fun `should ask about the request that is not answered where there is no contact`() {
        assertEquals(false, ask(unanswered = 9, came = { false }))
        assertEquals(listOf("unanswered", "came 9", "destroy request 9"), calls)
    }

    @Test
    fun `should have no answer without a request`() {
        assertNull(ask())
        assertEquals(listOf("unanswered"), calls)
    }

    @Test
    fun `should release what it opened when a read fails`() {
        assertThrows(IllegalStateException::class.java) { ask(contact = 7, ofContact = { error("gone") }) }
        assertThrows(IllegalStateException::class.java) { ask(unanswered = 9, came = { error("gone") }) }
        assertEquals(
            listOf("request of 7", "destroy contact 7", "unanswered", "came 9", "destroy request 9"),
            calls,
        )
    }
}
