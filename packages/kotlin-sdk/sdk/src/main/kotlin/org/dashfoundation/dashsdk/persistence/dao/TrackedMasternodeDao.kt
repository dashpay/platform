package org.dashfoundation.dashsdk.persistence.dao

import androidx.room.Dao
import androidx.room.Insert
import androidx.room.Query
import androidx.room.Transaction
import org.dashfoundation.dashsdk.persistence.entities.TrackedMasternodeEntity

/**
 * The masternodes the user follows without owning them ([TrackedMasternodeEntity]).
 *
 * Written only by the persistence callback, which stores the whole set a
 * running manager holds. There is no delete for a host to call: a manager
 * would store its set again on its next change, so a masternode is removed
 * by untracking it (`PlatformWalletManager.untrackMasternode`).
 */
@Dao
interface TrackedMasternodeDao {
    /** The stored set of one network, in the order the masternodes were tracked. */
    @Query(
        "SELECT * FROM tracked_masternodes WHERE networkRaw = :networkRaw " +
            "ORDER BY addedAt, proTxHash",
    )
    suspend fun byNetwork(networkRaw: Int): List<TrackedMasternodeEntity>

    @Insert
    suspend fun insertAll(rows: List<TrackedMasternodeEntity>)

    @Query("DELETE FROM tracked_masternodes WHERE networkRaw = :networkRaw")
    suspend fun deleteByNetwork(networkRaw: Int)

    /**
     * Store [rows] as the whole set of [networkRaw] in place of the one
     * stored, in one transaction: Rust hands the full set over on every
     * change, as Swift's `persistTrackedMasternodes` takes it.
     */
    @Transaction
    suspend fun replaceForNetwork(networkRaw: Int, rows: List<TrackedMasternodeEntity>) {
        deleteByNetwork(networkRaw)
        if (rows.isNotEmpty()) insertAll(rows)
    }
}
