package org.dashfoundation.example.ui.identity

import org.dashfoundation.dashsdk.persistence.dao.IdentityDao
import org.dashfoundation.dashsdk.persistence.entities.IdentityEntity

/**
 * Read [identity] from Platform again and store what changed (← Swift
 * `IdentityKeyRefresher.refreshBalanceAndKeys`).
 *
 * An identity a wallet holds goes through [refreshInWallet], the wallet's own proved refresh:
 * Rust takes in the balance, revision and keys, and its persister writes the rows. Null when
 * that wallet is not loaded. Any other identity is read with [fetch], whose JSON's balance and
 * revision are stored here.
 *
 * @param fetchNetworkRaw the network [fetch] and [refreshInWallet] ask. The screen stays open
 *   over a network switch, and the same id can be another identity's state there.
 * @throws IllegalStateException when nothing can be asked; its message is for the person.
 */
internal suspend fun refreshIdentityRow(
    identity: IdentityEntity,
    fetchNetworkRaw: Int,
    dao: IdentityDao,
    refreshInWallet: (suspend () -> Unit)?,
    fetch: suspend () -> String?,
    nowMillis: Long = System.currentTimeMillis(),
) {
    check(identity.networkRaw == fetchNetworkRaw) {
        "This identity belongs to another network. Switch back to refresh it."
    }
    if (identity.walletId != null) {
        checkNotNull(refreshInWallet) {
            "The wallet holding this identity is not loaded; open the wallet and refresh again."
        }()
        return
    }
    val json = fetch() ?: return
    dao.updateFetchedBalance(
        identity.identityId, fetchNetworkRaw, fetchedIdentityLong(json, "balance"), nowMillis,
    )
    dao.raiseRevision(identity.identityId, fetchNetworkRaw, fetchedIdentityLong(json, "revision"), nowMillis)
}
