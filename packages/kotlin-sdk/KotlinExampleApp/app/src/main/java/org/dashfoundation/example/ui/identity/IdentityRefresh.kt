package org.dashfoundation.example.ui.identity

import androidx.room.withTransaction
import org.dashfoundation.dashsdk.persistence.DashDatabase
import org.dashfoundation.dashsdk.persistence.entities.IdentityEntity
import org.dashfoundation.dashsdk.persistence.fetchedIdentityPublicKeys
import org.dashfoundation.dashsdk.persistence.mergeFetchedPublicKeys

/**
 * Read [identity] from Platform again and store what changed (← Swift
 * `IdentityKeyRefresher.refreshBalanceAndKeys`).
 *
 * An identity a wallet holds goes through [refreshInWallet], the wallet's own proved refresh:
 * Rust takes in the balance, revision and keys, and its persister writes the rows. Null when
 * that wallet is not loaded. Any other identity is read with [fetch], whose JSON's balance,
 * revision and keys are stored here, together or not at all.
 *
 * @param fetchNetworkRaw the network [fetch] and [refreshInWallet] ask. The screen stays open
 *   over a network switch, and the same id can be another identity's state there.
 * @throws IllegalStateException when nothing can be asked, or a wallet took the identity over
 *   while it was fetched; its message is for the person.
 * @throws org.dashfoundation.dashsdk.errors.DashSdkError.SerializationError when the fetched
 *   keys cannot all be read; nothing is stored then.
 */
internal suspend fun refreshIdentityRow(
    identity: IdentityEntity,
    fetchNetworkRaw: Int,
    database: DashDatabase,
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
    val id = identity.identityId
    val keys = fetchedIdentityPublicKeys(json, id)
    database.withTransaction {
        val dao = database.identityDao()
        check(dao.getByIdentityId(id)?.walletId == null) {
            "A wallet took over this identity during the refresh. Refresh it again."
        }
        dao.updateFetchedBalance(id, fetchNetworkRaw, fetchedIdentityLong(json, "balance"), nowMillis)
        dao.raiseRevision(id, fetchNetworkRaw, fetchedIdentityLong(json, "revision"), nowMillis)
        database.mergeFetchedPublicKeys(id, fetchNetworkRaw, keys)
    }
}
