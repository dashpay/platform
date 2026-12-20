package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.persistence.DashDatabase
import org.dashfoundation.dashsdk.persistence.PlatformWalletPersistenceHandler
import org.dashfoundation.dashsdk.persistence.hexToByteArray
import org.dashfoundation.dashsdk.persistence.toBase58String
import org.dashfoundation.dashsdk.persistence.toHex
import org.dashfoundation.dashsdk.security.WalletStorage

/**
 * Remove [walletId] from this device: refuse it if its stored row names
 * another network, then [unregister], then its identity keys and Room rows,
 * then its mnemonic. Backs [PlatformWalletManager.removeWallet], whose KDoc
 * gives the order and why, and is a free function so the Robolectric tests can
 * run it without a native manager, like [deleteIdentityFromDevice].
 *
 * @param network the network of the manager doing the removal.
 * @param unregister removes the wallet from the native manager and drops the
 *   manager's own state for it. Runs after the network check and before the
 *   exclusion section, never inside it (see [PlatformWalletManager.removeWallet]).
 */
internal suspend fun removeWalletFromDevice(
    walletId: ByteArray,
    network: Network,
    persistenceHandler: PlatformWalletPersistenceHandler,
    database: DashDatabase,
    walletStorage: WalletStorage,
    unregister: suspend () -> Unit,
) {
    // 0. Nothing is removed for a wallet another network stores.
    requireWalletNotOfAnotherNetwork(walletId, network, database)

    // 1-2. Native unregistration and the manager's own state.
    unregister()

    // 3. Snapshot → atomic secret delete → Room cascade, with both
    //    persistence callbacks and app-side key writers excluded.
    persistenceHandler.withCallbackExclusion {
        walletStorage.withPrivateKeyExclusion {
            val ownedIdentityIds = persistenceHandler.identityIdsForWallet(walletId)
                .map { it.toBase58String() }
            val keysByPubkeyHex = LinkedHashMap<String, ByteArray>()
            for (identityId in ownedIdentityIds) {
                for (dbKey in database.publicKeyDao().getByIdentityId(identityId)) {
                    keysByPubkeyHex.putIfAbsent(
                        dbKey.publicKeyData.toHex(),
                        dbKey.publicKeyData,
                    )
                }
            }
            // Union the aliases the deriver wrote during a still-open
            // changeset round: their rows are only buffered (invisible
            // to the Room enumeration above) and the cascade below
            // discards that buffer, so without this they would survive
            // as stranded ciphertext.
            for (pendingHex in persistenceHandler.pendingAliasesFor(walletId)) {
                keysByPubkeyHex.putIfAbsent(pendingHex, pendingHex.hexToByteArray())
            }
            // Union the DURABLE owner index: app-prestored keys whose
            // registration hasn't broadcast (no public_keys row exists
            // anywhere yet) and deriver writes orphaned by process
            // death (the in-memory fence above doesn't survive it) are
            // discoverable only here.
            for (ownedHex in walletStorage.ownedPrivateKeyAliases(walletId)) {
                keysByPubkeyHex.putIfAbsent(ownedHex, ownedHex.hexToByteArray())
            }
            val aliasesToDelete = buildList {
                for ((pubkeyHex, publicKeyData) in keysByPubkeyHex) {
                    val referencedElsewhere = database.publicKeyDao()
                        .countReferencesOutsideIdentities(publicKeyData, ownedIdentityIds) > 0
                    // A sibling wallet (same mnemonic, non-mainnet DIP-9
                    // path shared across Testnet/Devnet/Regtest) can
                    // already own this alias through ITS durable owner
                    // index while its own registration/add-key row is
                    // still uncommitted — a committed-`public_keys`-row
                    // check alone would miss that and delete the
                    // sibling's key out from under it.
                    val ownedElsewhere = isOwnedByAnotherWallet(pubkeyHex, walletId)
                    if (!referencedElsewhere && !ownedElsewhere) add(pubkeyHex)
                }
            }
            // ONE atomic DataStore commit; propagates on failure with
            // nothing deleted and the cascade below not run. The same
            // commit drops the deleted hexes from every owner index;
            // this wallet's index entry is then removed outright (any
            // alias it retained as shared stays discoverable through
            // the surviving wallet's own index / Room rows).
            deletePrivateKeys(aliasesToDelete)
            deleteOwnerIndex(walletId)
            // Reject any store that was already in flight (e.g. an
            // app-level identity-key preview/derive started before this
            // deletion) and would otherwise complete AFTER this atomic
            // commit, resurrecting this wallet's owner-index entry with
            // fresh ciphertext. Cleared on the next createWallet for the
            // same (deterministic, seed-derived) id — see there.
            tombstoneWallet(walletId)

            // Room cascade (explicit, matching Swift — the native
            // remove fires no wallet-level persistence callback).
            persistenceHandler.deleteWalletDataLocked(walletId)
        }
    }

    // 4. Keystore mnemonic last (retry can still re-derive until now).
    //    Propagates on failure — the orphan-mnemonic recovery flow can
    //    still surface the leftover phrase, but the caller must not be
    //    told the wallet was fully wiped when the seed is still stored.
    walletStorage.deleteMnemonic(walletId)
}

/**
 * Throws [IllegalArgumentException] when the stored row of [walletId] names a
 * network other than [network]. A wallet id belongs to one network (Rust folds
 * the network into it), and every removal step after this goes by the id
 * alone, so without the check a manager given another network's wallet id
 * would delete that wallet's rows, identity keys and mnemonic and report
 * success. No row, or a row whose network is not recorded yet, passes: that is
 * a wallet already gone, or the retry of an interrupted removal.
 *
 * The row is read once, before anything is removed. Nothing this manager runs
 * can store a row of another network under this id in the meantime: only the
 * manager of that network holds the wallet. A row that manager stores while
 * the removal runs is not seen.
 */
private suspend fun requireWalletNotOfAnotherNetwork(
    walletId: ByteArray,
    network: Network,
    database: DashDatabase,
) {
    val storedNetworkRaw = database.walletDao().getByWalletId(walletId)?.networkRaw ?: return
    require(storedNetworkRaw == network.ffiValue) {
        val stored = Network.entries.firstOrNull { it.ffiValue == storedNetworkRaw }?.networkName
            ?: "network $storedNetworkRaw"
        "walletId names a wallet of $stored, not of this ${network.networkName} manager; " +
            "remove it with that network's manager"
    }
}
