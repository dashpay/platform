package org.dashfoundation.dashsdk.persistence.entities

import androidx.room.Entity

/**
 * Port of `PersistentTrackedMasternode.swift`: a masternode the user follows
 * that belongs to no wallet (a "tracked" masternode).
 *
 * Not a wallet row: it is keyed by `(networkRaw, proTxHash)`, survives
 * deleting any wallet, and is removed only by untracking or by clearing the
 * stored data.
 *
 * The row is storage for the Rust tracked-masternode registry
 * (`platform_wallet::masternode::tracked`), written whole per network by
 * `onPersistTrackedMasternodes` and read back by `onLoadTrackedMasternodes`.
 * [snapshotJson] is the versioned document Rust produces of everything it
 * learned about the masternode (its list entry, the key hashes of its
 * Platform identities, its registration details): public material only,
 * stored as given and decoded by Rust alone. No key of any kind is stored
 * here.
 */
@Entity(
    tableName = "tracked_masternodes",
    primaryKeys = ["networkRaw", "proTxHash"],
)
data class TrackedMasternodeEntity(
    /** `Network.ffiValue` of the network the masternode is on. */
    val networkRaw: Int,
    /** proTxHash, 32 bytes in wire order, as `PlatformMasternode.proTxHash`. */
    val proTxHash: ByteArray,
    /** The label the user gave it, or null. */
    val label: String? = null,
    /** Unix seconds when the user tracked it, a `u64` bit pattern. */
    val addedAt: Long,
    /** Rust's snapshot document, handed back as stored. */
    val snapshotJson: String,
) {
    override fun equals(other: Any?): Boolean =
        other is TrackedMasternodeEntity &&
            networkRaw == other.networkRaw &&
            proTxHash.contentEquals(other.proTxHash) &&
            label == other.label &&
            addedAt == other.addedAt &&
            snapshotJson == other.snapshotJson

    override fun hashCode(): Int = 31 * networkRaw + proTxHash.contentHashCode()
}
