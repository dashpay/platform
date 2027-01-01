package org.dashfoundation.example.ui.wallet

import org.dashfoundation.dashsdk.wallet.P2pqkhDiscovery
import org.dashfoundation.dashsdk.wallet.P2pqkhDiscoveryEnd
import org.dashfoundation.example.services.P2pqkhSearch
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** The wording of the address search on [PostQuantumAddressesScreen] (ADDR-26). */
class PostQuantumSearchTextTest {

    private fun ended(end: P2pqkhDiscoveryEnd, showsEveryCredit: Boolean, derived: Long = 0, passes: Int = 0) =
        P2pqkhSearch.Ended(P2pqkhDiscovery(end, derived, passes, showsEveryCredit))

    @Test
    fun shouldSayNothingAboutTheBalanceAfterACompleteSearchThatShowsEveryCredit() {
        val complete = ended(P2pqkhDiscoveryEnd.COMPLETE, showsEveryCredit = true, derived = 20, passes = 2)
        assertEquals("Complete", PostQuantumSearchText.status(complete))
        assertFalse(PostQuantumSearchText.mayMissCredits(complete))
        assertNull(PostQuantumSearchText.missingCreditsWarning(complete))
        assertNull(PostQuantumSearchText.note(complete))
        assertEquals("20 derived, 2 balance passes", PostQuantumSearchText.lastSearch(complete))
    }

    /** Testnet and mainnet today: Rust says no credit can be missing, so the app does not warn. */
    @Test
    fun shouldNoteANetworkWithoutTheseAddressesWithoutAWarning() {
        val search = ended(P2pqkhDiscoveryEnd.NETWORK_WITHOUT_ADDRESS_TYPE, showsEveryCredit = true, derived = 20)
        assertEquals("Not on this network yet", PostQuantumSearchText.status(search))
        assertFalse(PostQuantumSearchText.mayMissCredits(search))
        assertNull(PostQuantumSearchText.missingCreditsWarning(search))
        val note = PostQuantumSearchText.note(search)
        assertNotNull(note)
        assertTrue(note!!.startsWith("This network does not have post-quantum addresses yet."))
        assertFalse(note.contains("missing"))
        assertFalse(note.contains(PostQuantumSearchText.INCOMPLETE_BALANCE))
    }

    @Test
    fun shouldWarnThatTheBalanceMayBeMissingCreditsWheneverRustDoesNotSayItShowsEveryCredit() {
        val warnings = P2pqkhDiscoveryEnd.entries.map { end ->
            val search = ended(end, showsEveryCredit = false)
            assertTrue("$end", PostQuantumSearchText.mayMissCredits(search))
            val warning = PostQuantumSearchText.missingCreditsWarning(search)
            assertNotNull("$end", warning)
            assertTrue("$end", warning!!.startsWith(PostQuantumSearchText.INCOMPLETE_BALANCE))
            assertTrue("$end", warning.length > PostQuantumSearchText.INCOMPLETE_BALANCE.length + 1)
            assertNull("$end", PostQuantumSearchText.note(search))
            warning
        }
        // Each end has its own reason.
        assertEquals(warnings.size, warnings.toSet().size)
    }

    /** The warning follows Rust's answer and not the end, whichever end comes with it. */
    @Test
    fun shouldDecideTheWarningFromRustsAnswerAndNotFromTheEnd() {
        for (end in P2pqkhDiscoveryEnd.entries) {
            assertNull("$end", PostQuantumSearchText.missingCreditsWarning(ended(end, showsEveryCredit = true)))
            assertNotNull("$end", PostQuantumSearchText.missingCreditsWarning(ended(end, showsEveryCredit = false)))
        }
        // A complete search that an older native library gave no answer for.
        val unconfirmed = ended(P2pqkhDiscoveryEnd.COMPLETE, showsEveryCredit = false)
        assertEquals("Complete", PostQuantumSearchText.status(unconfirmed))
        assertEquals(
            "The post-quantum balance may be missing credits. The wallet did not confirm that it shows every credit.",
            PostQuantumSearchText.missingCreditsWarning(unconfirmed),
        )
    }

    @Test
    fun shouldCallEveryOtherEndNotComplete() {
        val others = P2pqkhDiscoveryEnd.entries -
            setOf(P2pqkhDiscoveryEnd.COMPLETE, P2pqkhDiscoveryEnd.NETWORK_WITHOUT_ADDRESS_TYPE)
        for (end in others) {
            assertEquals("$end", "Not complete", PostQuantumSearchText.status(ended(end, showsEveryCredit = false)))
        }
    }

    @Test
    fun shouldGiveTheReasonOfASearchThatFailed() {
        val failed = P2pqkhSearch.Failed("the recovery phrase could not be read")
        assertEquals("Failed", PostQuantumSearchText.status(failed))
        assertEquals(
            "The post-quantum balance may be missing credits. " +
                "The last search failed: the recovery phrase could not be read",
            PostQuantumSearchText.missingCreditsWarning(failed),
        )
        assertNull(PostQuantumSearchText.note(failed))
        assertNull(PostQuantumSearchText.lastSearch(failed))
    }

    @Test
    fun shouldNotClaimAWholeBalanceBeforeASearchEnded() {
        assertEquals("Not run yet", PostQuantumSearchText.status(null))
        assertNotNull(PostQuantumSearchText.missingCreditsWarning(null))
        assertNull(PostQuantumSearchText.note(null))
        assertEquals("Searching…", PostQuantumSearchText.status(P2pqkhSearch.Running))
        assertNotNull(PostQuantumSearchText.missingCreditsWarning(P2pqkhSearch.Running))
        assertNull(PostQuantumSearchText.note(P2pqkhSearch.Running))
        assertNull(PostQuantumSearchText.lastSearch(P2pqkhSearch.Running))
    }

    @Test
    fun shouldCountOnePassInTheSingular() {
        assertEquals(
            "0 derived, 1 balance pass",
            PostQuantumSearchText.lastSearch(ended(P2pqkhDiscoveryEnd.COMPLETE, showsEveryCredit = true, passes = 1)),
        )
    }
}
