package org.dashfoundation.dashsdk.wallet

import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.persistence.DashDatabase
import org.dashfoundation.dashsdk.persistence.PlatformWalletPersistenceHandler
import org.dashfoundation.dashsdk.persistence.hexToByteArray
import org.dashfoundation.dashsdk.persistence.toBase58String
import org.dashfoundation.dashsdk.persistence.toHex
import org.dashfoundation.dashsdk.security.WalletStorage

/**
 * Held by [PlatformWalletManager.createWallet] and by [removeWalletFromDevice]
 * for their whole run, on every manager of the process, so a removal's
 * ownership check and its deletions never interleave with another manager
 * creating a wallet. Without it a removal could find no row for an id, and
 * then delete the rows, keys and mnemonic that the id's own network's manager
 * writes while creating that wallet. One lock for all wallets, not one per
 * wallet id: a create learns its wallet id only from the native create, after
 * that create has written the wallet's rows.
 */
internal val walletLifecycleLock = Mutex()

/**
 * Remove [walletId] from this device: refuse it unless no row is stored for it
 * or its row names [network], then [unregister], then its identity keys and
 * Room rows, then its mnemonic. Backs [PlatformWalletManager.removeWallet],
 * whose KDoc gives the order and why, and is a free function so the
 * Robolectric tests can run it without a native manager, like
 * [deleteIdentityFromDevice]. Runs under [walletLifecycleLock].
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
): Unit = walletLifecycleLock.withLock {
    removeWalletLocked(walletId, network, persistenceHandler, database, walletStorage, unregister)
}

/** [removeWalletFromDevice]'s body; the caller holds [walletLifecycleLock]. */
private suspend fun removeWalletLocked(
    walletId: ByteArray,
    network: Network,
    persistenceHandler: PlatformWalletPersistenceHandler,
    database: DashDatabase,
    walletStorage: WalletStorage,
    unregister: suspend () -> Unit,
) {
    // 0. Nothing is removed for a wallet this manager cannot show is its own.
    requireNoWalletOfAnotherNetwork(walletId, network, database)

    // 1-2. Native unregistration and the manager's own state.
    unregister()

    // A mnemonic the host handed over was held for the loaded wallet, which
    // is gone now. It is wiped here and not with the stored one in step 4: a
    // removal that fails below must not leave a phrase in memory that no
    // loaded wallet owns, where a manager's close would not find it. Nothing
    // below derives from it.
    walletStorage.forgetHeldMnemonic(walletId)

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
    //    The wallet's metadata and key exchange wrapping key go first, as in
    //    Swift `deleteWallet`, so a failed delete leaves the mnemonic for a
    //    retry.
    walletStorage.deleteMetadata(walletId)
    walletStorage.deleteKeyExchangeWrappingKey(walletId)
    walletStorage.deleteMnemonic(walletId)
}

/**
 * Throws [IllegalArgumentException] unless no row is stored for [walletId] or
 * its stored row names [network]. A wallet id belongs to one network (Rust
 * folds the network into it), and every removal step after this goes by the id
 * alone, so without the check a manager given another network's wallet id
 * would delete that wallet's rows, identity keys and mnemonic and report
 * success. A row whose network is not recorded is refused too: nothing shows
 * it is this network's. Only a missing row passes without a network: that is
 * a wallet already gone, or the retry of an interrupted removal.
 *
 * Read under [walletLifecycleLock], which every wallet create also holds, so no
 * manager can store this id's first row between this read and the deletions.
 */
private suspend fun requireNoWalletOfAnotherNetwork(
    walletId: ByteArray,
    network: Network,
    database: DashDatabase,
) {
    val row = database.walletDao().getByWalletId(walletId) ?: return
    val storedNetworkRaw = requireNotNull(row.networkRaw) {
        "walletId names a stored wallet whose network is not recorded, so this " +
            "${network.networkName} manager cannot tell it is its own; nothing was removed"
    }
    require(storedNetworkRaw == network.ffiValue) {
        val stored = Network.entries.firstOrNull { it.ffiValue == storedNetworkRaw }?.networkName
            ?: "network $storedNetworkRaw"
        "walletId names a wallet of $stored, not of this ${network.networkName} manager; " +
            "remove it with that network's manager"
    }
}
