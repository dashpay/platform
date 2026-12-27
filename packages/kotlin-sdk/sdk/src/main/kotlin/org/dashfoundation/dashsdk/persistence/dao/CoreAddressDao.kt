package org.dashfoundation.dashsdk.persistence.dao

import androidx.room.Dao
import androidx.room.Delete
import androidx.room.Query
import androidx.room.Upsert
import kotlinx.coroutines.flow.Flow
import org.dashfoundation.dashsdk.persistence.entities.CoreAddressEntity

/**
 * Queries over [CoreAddressEntity]: the persister's upsert, lookups by
 * address within one wallet, and the per-account pool views. There is no
 * lookup by address alone: two wallets can hold the same one.
 */
@Dao
interface CoreAddressDao {

    @Query("SELECT * FROM core_addresses WHERE walletId = :walletId AND address = :address")
    fun observeByAddress(walletId: ByteArray, address: String): Flow<CoreAddressEntity?>

    @Query("SELECT * FROM core_addresses WHERE walletId = :walletId AND address = :address")
    suspend fun getByAddress(walletId: ByteArray, address: String): CoreAddressEntity?

    /** The wallet's saved rows of [addresses] (absent ones are left out).
     *  Callers chunk the list under the 999-variable ceiling. */
    @Query("SELECT * FROM core_addresses WHERE walletId = :walletId AND address IN (:addresses)")
    suspend fun getByAddresses(walletId: ByteArray, addresses: List<String>): List<CoreAddressEntity>

    @Query("SELECT * FROM core_addresses WHERE accountId = :accountId ORDER BY poolTypeTag, addressIndex")
    fun observeByAccount(accountId: Long): Flow<List<CoreAddressEntity>>

    @Upsert
    suspend fun upsert(address: CoreAddressEntity)

    @Delete
    suspend fun delete(address: CoreAddressEntity)

    @Query("DELETE FROM core_addresses WHERE accountId = :accountId")
    suspend fun deleteByAccount(accountId: Long)

    @Query("DELETE FROM core_addresses")
    suspend fun deleteAll()

    /** StorageExplorer row count. */
    @Query("SELECT COUNT(*) FROM core_addresses")
    fun count(): Flow<Long>
}
