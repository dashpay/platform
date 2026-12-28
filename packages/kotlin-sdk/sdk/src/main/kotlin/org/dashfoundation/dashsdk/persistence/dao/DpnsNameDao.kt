package org.dashfoundation.dashsdk.persistence.dao

import androidx.room.Dao
import androidx.room.Delete
import androidx.room.Query
import androidx.room.Upsert
import kotlinx.coroutines.flow.Flow
import org.dashfoundation.dashsdk.persistence.entities.DpnsNameEntity
import org.dashfoundation.dashsdk.persistence.entities.IdentityEntity
import org.dashfoundation.dashsdk.persistence.normalizeDpnsLabel

/**
 * Queries over [DpnsNameEntity], mirroring
 * `PersistentDPNSName.predicate(identityId:network:)` and the persister's
 * upsert by `(networkRaw, normalizedParentDomainName, normalizedLabel, identityId)`.
 */
@Dao
interface DpnsNameDao {

    /**
     * Mirror of Swift `PersistentDPNSName.predicate(identityId:network:)`: the labels one identity owns on one
     * network. The database is shared by the managers of every network, and an identity row
     * can be shared across them, so a caller passes its manager's `network.ffiValue` and
     * never sees rows another network stored.
     */
    @Query(
        "SELECT * FROM dpns_names WHERE identityId = :identityId AND networkRaw = :networkRaw " +
            "AND isOwned = 1"
    )
    fun observeByIdentity(identityId: ByteArray, networkRaw: Int): Flow<List<DpnsNameEntity>>

    /**
     * Marketplace rows of one identity on one network, including retained sold/transferred
     * history. Scoped to [networkRaw] as [observeByIdentity] is.
     */
    @Query(
        "SELECT * FROM dpns_names WHERE identityId = :identityId AND networkRaw = :networkRaw " +
            "ORDER BY normalizedLabel"
    )
    fun observeMarketplaceByIdentity(identityId: ByteArray, networkRaw: Int): Flow<List<DpnsNameEntity>>

    @Query("SELECT * FROM dpns_names WHERE identityId = :identityId")
    suspend fun getAllByIdentity(identityId: ByteArray): List<DpnsNameEntity>

    /**
     * Every row of one identity on one network, owned or retained as history. The
     * persister's identity sweep reads this: a snapshot describes one network's names, so it
     * must never touch the rows another network stored for an identity both share.
     */
    @Query("SELECT * FROM dpns_names WHERE identityId = :identityId AND networkRaw = :networkRaw")
    suspend fun getAllByIdentityOnNetwork(identityId: ByteArray, networkRaw: Int): List<DpnsNameEntity>

    /**
     * The current row of a domain document: the owner's when an identity on this device owns
     * the name, else the departed row written last.
     */
    @Query(
        "SELECT * FROM dpns_names WHERE documentId = :documentId " +
            "ORDER BY isOwned DESC, marketplaceUpdatedAt DESC LIMIT 1"
    )
    suspend fun getByDocumentId(documentId: ByteArray): DpnsNameEntity?

    /**
     * Clear the fields owned by marketplace reconciliation on one identity's row for the
     * document, without deleting the identity snapshot's label-cache row.
     */
    @Query(
        "UPDATE dpns_names SET documentId = NULL, priceCredits = NULL, " +
            "saleStatusRaw = 0, counterpartyIdentityId = NULL, " +
            "documentCreatedAtMs = 0, documentUpdatedAtMs = 0, " +
            "documentTransferredAtMs = 0, marketplaceUpdatedAt = 0, " +
            "lastUpdated = :lastUpdated WHERE documentId = :documentId AND identityId = :identityId"
    )
    suspend fun clearMarketplace(
        documentId: ByteArray,
        identityId: ByteArray,
        lastUpdated: java.util.Date,
    )

    /** Persister upsert key (the Swift `#Unique` columns). */
    @Query(
        "SELECT * FROM dpns_names WHERE networkRaw = :networkRaw " +
            "AND normalizedParentDomainName = :normalizedParentDomainName " +
            "AND normalizedLabel = :normalizedLabel AND identityId = :identityId"
    )
    suspend fun getByUniqueKey(
        networkRaw: Int,
        normalizedParentDomainName: String,
        normalizedLabel: String,
        identityId: ByteArray,
    ): DpnsNameEntity?

    /** Whether any identity on this device owns the name on [networkRaw]. */
    @Query(
        "SELECT EXISTS(SELECT 1 FROM dpns_names WHERE networkRaw = :networkRaw " +
            "AND normalizedParentDomainName = 'dash' AND normalizedLabel = :normalizedLabel " +
            "AND isOwned = 1)"
    )
    suspend fun isOwnedOnThisDevice(networkRaw: Int, normalizedLabel: String): Boolean

    /**
     * The main-name pick of [identity] while it owns the name, else null: the stored pick outlives
     * a sale. With no name rows yet the pick is trusted, unless another identity on this device
     * owns the name. Mirror of Swift `PersistentIdentity.ownedMainDpnsName`.
     */
    suspend fun ownedMainName(identity: IdentityEntity): String? {
        val pick = identity.mainDpnsName?.takeIf { it.isNotEmpty() } ?: return null
        val normalized = normalizeDpnsLabel(pick)
        val names = getAllByIdentityOnNetwork(identity.identityId, identity.networkRaw)
        val owned = if (names.isEmpty()) {
            !isOwnedOnThisDevice(identity.networkRaw, normalized)
        } else {
            names.any { it.isOwned && it.normalizedLabel == normalized }
        }
        return pick.takeIf { owned }
    }

    @Query("SELECT * FROM dpns_names WHERE networkRaw = :networkRaw")
    fun observeByNetwork(networkRaw: Int): Flow<List<DpnsNameEntity>>

    @Upsert
    suspend fun upsert(name: DpnsNameEntity)

    @Delete
    suspend fun delete(name: DpnsNameEntity)

    @Query("DELETE FROM dpns_names")
    suspend fun deleteAll()

    /** StorageExplorer row count. */
    @Query("SELECT COUNT(*) FROM dpns_names")
    fun count(): Flow<Long>

    /** StorageExplorer network-scoped row count. */
    @Query("SELECT COUNT(*) FROM dpns_names WHERE networkRaw = :networkRaw")
    fun countByNetwork(networkRaw: Int): Flow<Long>
}
