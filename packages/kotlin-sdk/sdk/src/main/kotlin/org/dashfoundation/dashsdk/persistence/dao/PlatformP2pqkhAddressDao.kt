package org.dashfoundation.dashsdk.persistence.dao

import androidx.room.Dao
import androidx.room.Query
import androidx.room.Upsert
import kotlinx.coroutines.flow.Flow
import org.dashfoundation.dashsdk.persistence.entities.PlatformP2pqkhAddressEntity

/** The wallets' own post-quantum (P2PQKH) Platform addresses ([PlatformP2pqkhAddressEntity]). */
@Dao
interface PlatformP2pqkhAddressDao {
    @Upsert
    suspend fun upsert(row: PlatformP2pqkhAddressEntity)

    @Query(
        "SELECT * FROM platform_p2pqkh_addresses WHERE walletId = :walletId " +
            "ORDER BY accountIndex, keyClass, keyType, addressIndex",
    )
    suspend fun byWallet(walletId: ByteArray): List<PlatformP2pqkhAddressEntity>

    /** The wallet's rows as they change, for a screen. */
    @Query(
        "SELECT * FROM platform_p2pqkh_addresses WHERE walletId = :walletId " +
            "ORDER BY accountIndex, keyClass, keyType, addressIndex",
    )
    fun observeByWallet(walletId: ByteArray): Flow<List<PlatformP2pqkhAddressEntity>>

    @Query("DELETE FROM platform_p2pqkh_addresses WHERE walletId = :walletId")
    suspend fun deleteByWallet(walletId: ByteArray)

    /** Every stored post-quantum address of every wallet ("Clear All Data"). */
    @Query("DELETE FROM platform_p2pqkh_addresses")
    suspend fun deleteAll()
}
