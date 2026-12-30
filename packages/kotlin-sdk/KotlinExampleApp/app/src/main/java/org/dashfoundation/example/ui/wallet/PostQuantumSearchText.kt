package org.dashfoundation.example.ui.wallet

import org.dashfoundation.dashsdk.wallet.P2pqkhDiscoveryEnd
import org.dashfoundation.example.services.P2pqkhSearch

/**
 * The wording of the address search on [PostQuantumAddressesScreen]
 * (ADDR-26). Whether a search found everything is Rust's answer
 * (`P2pqkhDiscovery.isComplete`); this only puts each answer into words.
 */
internal object PostQuantumSearchText {
    const val INCOMPLETE_BALANCE = "The post-quantum balance may be missing credits."

    /** The state of the wallet's search in a word or two; null is a wallet not searched for yet. */
    fun status(search: P2pqkhSearch?): String = when (search) {
        null -> "Not run yet"
        P2pqkhSearch.Running -> "Searching…"
        is P2pqkhSearch.Failed -> "Failed"
        is P2pqkhSearch.Ended -> if (search.discovery.isComplete) "Complete" else "Not complete"
    }

    /**
     * Why the balance shown may be missing credits, or null when the last
     * search was complete: only then is nothing missing.
     */
    fun incompleteReason(search: P2pqkhSearch?): String? = when (search) {
        null -> "This wallet's addresses have not been searched for since the app started."
        P2pqkhSearch.Running -> "The search for this wallet's addresses is still running."
        is P2pqkhSearch.Failed -> "The last search failed: ${search.reason}"
        is P2pqkhSearch.Ended -> when (search.discovery.end) {
            P2pqkhDiscoveryEnd.COMPLETE -> null
            P2pqkhDiscoveryEnd.NOT_ENDED -> "The last search did not say how it ended."
            P2pqkhDiscoveryEnd.NETWORK_WITHOUT_ADDRESS_TYPE ->
                "This network does not have post-quantum addresses yet, so the search looked at none."
            P2pqkhDiscoveryEnd.UNRESOLVED ->
                "Platform's answers left the state of an address unknown, so a further address may be used."
            P2pqkhDiscoveryEnd.PASS_LIMIT ->
                "The last search ran as long as one search may and was not done. Find All Addresses continues it."
            P2pqkhDiscoveryEnd.STOPPED -> "The last search was stopped before it was done."
            P2pqkhDiscoveryEnd.SYNC_CLOSED ->
                "The platform address sync was reset or was shutting down while the last search ran."
        }
    }

    /** The hint under the search's state: [INCOMPLETE_BALANCE] and the reason; null after a complete search. */
    fun incompleteHint(search: P2pqkhSearch?): String? = incompleteReason(search)?.let { "$INCOMPLETE_BALANCE $it" }

    /** What the last search that returned did, or null when none has. */
    fun lastSearch(search: P2pqkhSearch?): String? = (search as? P2pqkhSearch.Ended)?.discovery?.let {
        "${it.derived} derived, ${it.passes} balance " + if (it.passes == 1) "pass" else "passes"
    }
}
