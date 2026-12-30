package org.dashfoundation.example.ui.wallet

import org.dashfoundation.dashsdk.wallet.P2pqkhDiscoveryEnd
import org.dashfoundation.example.services.P2pqkhSearch

/**
 * The wording of the address search on [PostQuantumAddressesScreen]
 * (ADDR-26).
 *
 * Whether the balance shown may be less than the wallet owns is Rust's
 * answer, `P2pqkhDiscovery.showsEveryCredit`: the warning is shown while the
 * app holds no search that says true, and never decided from a list of ends.
 * The end only chooses the words that say why.
 */
internal object PostQuantumSearchText {
    const val INCOMPLETE_BALANCE = "The post-quantum balance may be missing credits."

    /** The state of the wallet's search in a few words; null is a wallet not searched for yet. */
    fun status(search: P2pqkhSearch?): String = when (search) {
        null -> "Not run yet"
        P2pqkhSearch.Running -> "Searching…"
        is P2pqkhSearch.Failed -> "Failed"
        is P2pqkhSearch.Ended -> when (search.discovery.end) {
            P2pqkhDiscoveryEnd.COMPLETE -> "Complete"
            P2pqkhDiscoveryEnd.NETWORK_WITHOUT_ADDRESS_TYPE -> "Not on this network yet"
            else -> "Not complete"
        }
    }

    /**
     * Whether to warn that the balance may be missing credits: unless the
     * last search returned and Rust said that the wallet shows every credit.
     */
    fun mayMissCredits(search: P2pqkhSearch?): Boolean =
        (search as? P2pqkhSearch.Ended)?.discovery?.showsEveryCredit != true

    /** [INCOMPLETE_BALANCE] and why, or null when [mayMissCredits] is false. */
    fun missingCreditsWarning(search: P2pqkhSearch?): String? {
        if (!mayMissCredits(search)) return null
        val reason = when (search) {
            null -> "This wallet's addresses have not been searched for since the app started."
            P2pqkhSearch.Running -> "The search for this wallet's addresses is still running."
            is P2pqkhSearch.Failed -> "The last search failed: ${search.reason}"
            is P2pqkhSearch.Ended -> endText(search.discovery.end)
                ?: "The wallet did not confirm that it shows every credit."
        }
        return "$INCOMPLETE_BALANCE $reason"
    }

    /**
     * A plain note on a search that did not find every address although the
     * balance is missing nothing, as on a network without these addresses;
     * null after a complete search and whenever the warning is shown.
     */
    fun note(search: P2pqkhSearch?): String? {
        if (mayMissCredits(search)) return null
        return (search as? P2pqkhSearch.Ended)?.discovery?.end?.let(::endText)
    }

    /** How a search that was not complete ended, in a sentence; null for a complete one. */
    private fun endText(end: P2pqkhDiscoveryEnd): String? = when (end) {
        P2pqkhDiscoveryEnd.COMPLETE -> null
        P2pqkhDiscoveryEnd.NOT_ENDED -> "The last search did not say how it ended."
        P2pqkhDiscoveryEnd.NETWORK_WITHOUT_ADDRESS_TYPE ->
            "This network does not have post-quantum addresses yet. The wallet's addresses are ready for when it does."
        P2pqkhDiscoveryEnd.UNRESOLVED ->
            "Platform's answers left the state of an address unknown, so a further address may be used."
        P2pqkhDiscoveryEnd.PASS_LIMIT ->
            "The last search ran as long as one search may and was not done. Find All Addresses continues it."
        P2pqkhDiscoveryEnd.STOPPED -> "The last search was stopped before it was done."
        P2pqkhDiscoveryEnd.SYNC_CLOSED ->
            "The platform address sync was reset or was shutting down while the last search ran."
    }

    /** What the last search that returned did, or null when none has. */
    fun lastSearch(search: P2pqkhSearch?): String? = (search as? P2pqkhSearch.Ended)?.discovery?.let {
        "${it.derived} derived, ${it.passes} balance " + if (it.passes == 1) "pass" else "passes"
    }
}
