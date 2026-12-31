package org.dashfoundation.dashsdk.persistence.dao

import androidx.room.Dao
import androidx.room.Delete
import androidx.room.Query
import androidx.room.Upsert
import kotlinx.coroutines.flow.Flow
import org.dashfoundation.dashsdk.persistence.entities.PlatformAddressEntity
import org.dashfoundation.dashsdk.persistence.entities.PlatformAddressesSyncStateEntity

/**
 * Queries over [PlatformAddressEntity] and
 * [PlatformAddressesSyncStateEntity], mirroring
 * `PersistentPlatformAddress.predicate(walletId:)`,
 * `nonZeroBalancesPredicate`, the BLAST upsert-by-`addressHash` lookups
 * (KeychainSigner / SendViewModel / persistence handler), and each
 * wallet's sync-state row.
 */
@Dao
interface PlatformAddressDao {

    // MARK: Addresses

    /** Mirror of `predicate(walletId:)`. */
    @Query("SELECT * FROM platform_addresses WHERE walletId = :walletId")
    fun observeByWallet(walletId: ByteArray): Flow<List<PlatformAddressEntity>>

    /** Mirror of `nonZeroBalancesPredicate`: every stored wallet's, of all networks. */
    @Query("SELECT * FROM platform_addresses WHERE balance > 0")
    fun observeNonZeroBalances(): Flow<List<PlatformAddressEntity>>

    /**
     * [observeNonZeroBalances] of one network's wallets. An address row stores no network of its
     * own: its wallet does, and a wallet whose network is not known yet belongs to none.
     */
    @Query(
        "SELECT * FROM platform_addresses WHERE balance > 0 " +
            "AND walletId IN (SELECT walletId FROM wallets WHERE networkRaw = :networkRaw)",
    )
    fun observeNonZeroBalancesByNetwork(networkRaw: Int): Flow<List<PlatformAddressEntity>>

    /**
     * Credits proven at the stored classical and post-quantum (P2PQKH) addresses of one network's
     * wallets, read in one statement, so a write that moves credits between the two tables in
     * one transaction is seen before or after, never half applied.
     */
    @Query(
        "SELECT (SELECT COALESCE(SUM(balance), 0) FROM platform_addresses WHERE balance > 0 " +
            "AND walletId IN (SELECT walletId FROM wallets WHERE networkRaw = :networkRaw)) + " +
            "(SELECT COALESCE(SUM(balance), 0) FROM platform_p2pqkh_addresses " +
            "WHERE balance IS NOT NULL AND balance != 0 " +
            "AND walletId IN (SELECT walletId FROM wallets WHERE networkRaw = :networkRaw))",
    )
    fun observeTotalBalanceByNetwork(networkRaw: Int): Flow<Long>

    /** The addresses of [observeTotalBalanceByNetwork] that hold credits, counted in one read. */
    @Query(
        "SELECT (SELECT COUNT(*) FROM platform_addresses WHERE balance > 0 " +
            "AND walletId IN (SELECT walletId FROM wallets WHERE networkRaw = :networkRaw)) + " +
            "(SELECT COUNT(*) FROM platform_p2pqkh_addresses " +
            "WHERE balance IS NOT NULL AND balance != 0 " +
            "AND walletId IN (SELECT walletId FROM wallets WHERE networkRaw = :networkRaw))",
    )
    fun observeActiveAddressCountByNetwork(networkRaw: Int): Flow<Int>

    /**
     * Persister upsert key — the composite row identity `(walletId,
     * address)`. An address-only lookup could return another wallet's row
     * (same seed imported twice derives identical addresses) and the
     * pool-emit upsert would then reassign that row's `walletId`/
     * `accountId`, corrupting the other wallet's balances.
     */
    @Query(
        "SELECT * FROM platform_addresses WHERE walletId = :walletId AND address = :address",
    )
    suspend fun getByWalletAndAddress(
        walletId: ByteArray,
        address: String,
    ): PlatformAddressEntity?

    /**
     * Every row carrying [addressHash], across wallets, in deterministic
     * order. The signer callback arrives with the 20-byte hash only (no
     * wallet context), and with per-wallet uniqueness several wallets may
     * hold the hash — the caller scans for a row it can actually sign
     * with (non-empty derivation path + stored mnemonic; any such row
     * derives the same private key, since the hash pins the key).
     */
    @Query(
        "SELECT * FROM platform_addresses WHERE addressHash = :addressHash ORDER BY walletId",
    )
    suspend fun getAllByAddressHash(addressHash: ByteArray): List<PlatformAddressEntity>

    /**
     * Wallet-scoped BLAST balance lookup — the balance-callback upsert key
     * after the multi-wallet-collision fix (`$0.walletId == walletId &&
     * $0.addressHash == addressHash`). A hash-only predicate can match
     * another wallet's row in a multi-wallet store (same seed imported on
     * coin-type-sharing networks, watch-only duplicates), so the balance
     * persister must narrow by walletId too. Mirror of the Swift
     * `PlatformWalletPersistenceHandler.persistAddressBalances` fix.
     */
    @Query(
        "SELECT * FROM platform_addresses WHERE walletId = :walletId AND addressHash = :addressHash",
    )
    suspend fun getByWalletAndAddressHash(
        walletId: ByteArray,
        addressHash: ByteArray,
    ): PlatformAddressEntity?

    @Upsert
    suspend fun upsert(address: PlatformAddressEntity)

    @Delete
    suspend fun delete(address: PlatformAddressEntity)

    @Query("DELETE FROM platform_addresses WHERE walletId = :walletId")
    suspend fun deleteByWallet(walletId: ByteArray)

    @Query("DELETE FROM platform_addresses")
    suspend fun deleteAll()

    /** StorageExplorer row count. */
    @Query("SELECT COUNT(*) FROM platform_addresses")
    fun count(): Flow<Long>

    @Query("SELECT COUNT(*) FROM platform_addresses WHERE walletId = :walletId")
    fun countByWallet(walletId: ByteArray): Flow<Long>

    // MARK: Sync state

    /** A wallet's watermark row. */
    @Query("SELECT * FROM platform_addresses_sync_states WHERE walletId = :walletId")
    suspend fun getSyncState(walletId: ByteArray): PlatformAddressesSyncStateEntity?

    /** The furthest watermark of the network's wallets, not of the per-network row of earlier versions. */
    @Query(
        "SELECT * FROM platform_addresses_sync_states WHERE networkRaw = :networkRaw " +
            "AND walletId IN (SELECT walletId FROM wallets) " +
            "ORDER BY syncHeight DESC LIMIT 1",
    )
    suspend fun getFurthestSyncState(networkRaw: Int): PlatformAddressesSyncStateEntity?

    @Upsert
    suspend fun upsertSyncState(state: PlatformAddressesSyncStateEntity)

    @Query("DELETE FROM platform_addresses_sync_states WHERE walletId = :walletId")
    suspend fun deleteSyncState(walletId: ByteArray)

    @Query("DELETE FROM platform_addresses_sync_states")
    suspend fun deleteAllSyncStates()

    /** StorageExplorer row count. */
    @Query("SELECT COUNT(*) FROM platform_addresses_sync_states")
    fun countSyncStates(): Flow<Long>

    /** StorageExplorer network-scoped row count. */
    @Query("SELECT COUNT(*) FROM platform_addresses_sync_states WHERE networkRaw = :networkRaw")
    fun countSyncStatesByNetwork(networkRaw: Int): Flow<Long>
}
