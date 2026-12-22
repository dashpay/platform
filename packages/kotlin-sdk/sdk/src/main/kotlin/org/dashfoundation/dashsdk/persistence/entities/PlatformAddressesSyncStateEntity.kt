package org.dashfoundation.dashsdk.persistence.entities

import androidx.room.Entity
import androidx.room.Index
import androidx.room.PrimaryKey
import java.util.Date

/**
 * Port of `PersistentPlatformAddressesSyncState.swift` — BLAST
 * incremental-sync watermark, one row per wallet.
 *
 * Swift `@Attribute(.unique)` on `walletId` → primary key. A row an earlier
 * version wrote holds a key naming the network instead of a wallet, and is
 * dropped the next time a wallet of that network stores its own — hence
 * deliberately NO foreign key to `wallets`.
 */
@Entity(
    tableName = "platform_addresses_sync_states",
    indices = [Index(value = ["networkRaw"])],
)
data class PlatformAddressesSyncStateEntity(
    /** The wallet this checkpoint belongs to. */
    @PrimaryKey val walletId: ByteArray,
    /** `Network.rawValue`; Swift `UInt32` → [Int]. */
    val networkRaw: Int,
    /** Swift `UInt64` → [Long] (unsigned semantics). */
    val syncHeight: Long,
    /** Unix seconds; Swift `UInt64` → [Long]. */
    val syncTimestamp: Long,
    /** Compaction marker; Swift `UInt64` → [Long]. */
    val lastKnownRecentBlock: Long,
    val lastUpdated: Date = Date(),
) {
    override fun equals(other: Any?): Boolean =
        other is PlatformAddressesSyncStateEntity && walletId.contentEquals(other.walletId)

    override fun hashCode(): Int = walletId.contentHashCode()
}
