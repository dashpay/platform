package org.dashfoundation.example.ui.wallet

import org.dashfoundation.dashsdk.wallet.P2pqkhDiscovery
import org.dashfoundation.dashsdk.wallet.P2pqkhDiscoveryEnd
import org.dashfoundation.example.services.P2pqkhSearch
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** The wording of the address search on [PostQuantumAddressesScreen] (ADDR-26). */
class PostQuantumSearchTextTest {

    private fun ended(end: P2pqkhDiscoveryEnd, derived: Long = 0, passes: Int = 0) =
        P2pqkhSearch.Ended(P2pqkhDiscovery(end, derived, passes))

    @Test
    fun shouldCallOnlyACompleteSearchComplete() {
        val complete = ended(P2pqkhDiscoveryEnd.COMPLETE, derived = 20, passes = 2)
        assertEquals("Complete", PostQuantumSearchText.status(complete))
        assertNull(PostQuantumSearchText.incompleteHint(complete))
        assertEquals("20 derived, 2 balance passes", PostQuantumSearchText.lastSearch(complete))
    }

    @Test
    fun shouldSayThatTheBalanceMayBeMissingCreditsAfterEveryOtherEnd() {
        val reasons = P2pqkhDiscoveryEnd.entries.filter { it != P2pqkhDiscoveryEnd.COMPLETE }.map { end ->
            val search = ended(end)
            assertEquals("$end", "Not complete", PostQuantumSearchText.status(search))
            val hint = PostQuantumSearchText.incompleteHint(search)
            assertNotNull("$end", hint)
            assertTrue("$end", hint!!.startsWith(PostQuantumSearchText.INCOMPLETE_BALANCE))
            assertTrue("$end", hint.length > PostQuantumSearchText.INCOMPLETE_BALANCE.length + 1)
            hint
        }
        // Each end has its own reason.
        assertEquals(reasons.size, reasons.toSet().size)
    }

    @Test
    fun shouldGiveTheReasonOfASearchThatFailed() {
        val failed = P2pqkhSearch.Failed("the recovery phrase could not be read")
        assertEquals("Failed", PostQuantumSearchText.status(failed))
        assertEquals(
            "The post-quantum balance may be missing credits. " +
                "The last search failed: the recovery phrase could not be read",
            PostQuantumSearchText.incompleteHint(failed),
        )
        assertNull(PostQuantumSearchText.lastSearch(failed))
    }

    @Test
    fun shouldNotClaimACompleteBalanceBeforeASearchEnded() {
        assertEquals("Not run yet", PostQuantumSearchText.status(null))
        assertNotNull(PostQuantumSearchText.incompleteHint(null))
        assertEquals("Searching…", PostQuantumSearchText.status(P2pqkhSearch.Running))
        assertNotNull(PostQuantumSearchText.incompleteHint(P2pqkhSearch.Running))
        assertNull(PostQuantumSearchText.lastSearch(P2pqkhSearch.Running))
    }

    @Test
    fun shouldCountOnePassInTheSingular() {
        assertEquals(
            "0 derived, 1 balance pass",
            PostQuantumSearchText.lastSearch(ended(P2pqkhDiscoveryEnd.COMPLETE, passes = 1)),
        )
    }
}
