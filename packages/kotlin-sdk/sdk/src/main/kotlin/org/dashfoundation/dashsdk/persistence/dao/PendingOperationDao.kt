package org.dashfoundation.dashsdk.persistence.dao

import androidx.room.Dao
import androidx.room.Insert
import androidx.room.OnConflictStrategy
import androidx.room.Query
import kotlinx.coroutines.flow.Flow
import org.dashfoundation.dashsdk.persistence.entities.PendingOperationEntity
import org.dashfoundation.dashsdk.persistence.entities.PendingOperationGateEntity

/**
 * Rows of pending operations ([PendingOperationEntity]) and the keys they
 * hold ([PendingOperationGateEntity]).
 *
 * Every query that Rust's store callbacks use takes the network: a manager
 * sees the rows of its own network only.
 */
@Dao
interface PendingOperationDao {

    @Insert(onConflict = OnConflictStrategy.ABORT)
    suspend fun insert(operation: PendingOperationEntity)

    @Insert(onConflict = OnConflictStrategy.ABORT)
    suspend fun insertGates(gates: List<PendingOperationGateEntity>)

    /** The open row of the wallet that holds [intentKey], if any. */
    @Query(
        "SELECT operationId FROM pending_operations " +
            "WHERE networkRaw = :networkRaw AND walletId = :walletId AND isOpen = 1 " +
            "AND intentKey = :intentKey LIMIT 1",
    )
    suspend fun openHolderOfIntent(networkRaw: Int, walletId: ByteArray, intentKey: String): ByteArray?

    /** The open row of the wallet that holds the gate [key], if any. */
    @Query(
        "SELECT o.operationId FROM pending_operation_gates g " +
            "JOIN pending_operations o ON o.operationId = g.operationId " +
            "WHERE o.networkRaw = :networkRaw AND o.walletId = :walletId AND o.isOpen = 1 " +
            "AND g.`key` = :key LIMIT 1",
    )
    suspend fun openHolderOfGate(networkRaw: Int, walletId: ByteArray, key: ByteArray): ByteArray?

    /**
     * Replace the plain fields and the body of a row. An `UPDATE`, not a
     * `REPLACE`: a replace deletes the row first, and its gates with it.
     * The wallet a row belongs to never changes.
     *
     * @return rows changed: 0 when the network has no row with this id.
     */
    @Query(
        "UPDATE pending_operations SET intentKey = :intentKey, isOpen = :isOpen, " +
            "createdAt = :createdAt, closedAt = :closedAt, body = :body " +
            "WHERE operationId = :operationId AND networkRaw = :networkRaw",
    )
    @Suppress("LongParameterList")
    suspend fun update(
        networkRaw: Int,
        operationId: ByteArray,
        intentKey: String,
        isOpen: Boolean,
        createdAt: Long,
        closedAt: Long?,
        body: ByteArray,
    ): Int

    /** The keys a row holds, in the order they were stored. */
    @Query("SELECT `key` FROM pending_operation_gates WHERE operationId = :operationId ORDER BY id")
    suspend fun gateKeys(operationId: ByteArray): List<ByteArray>

    @Query("DELETE FROM pending_operation_gates WHERE operationId = :operationId")
    suspend fun deleteGates(operationId: ByteArray)

    @Query("DELETE FROM pending_operations WHERE operationId = :operationId AND networkRaw = :networkRaw")
    suspend fun delete(networkRaw: Int, operationId: ByteArray): Int

    @Query("SELECT body FROM pending_operations WHERE operationId = :operationId AND networkRaw = :networkRaw")
    suspend fun body(networkRaw: Int, operationId: ByteArray): ByteArray?

    @Query(
        "SELECT body FROM pending_operations WHERE networkRaw = :networkRaw " +
            "AND (:walletId IS NULL OR walletId = :walletId) " +
            "AND (:openOnly = 0 OR isOpen = 1) ORDER BY createdAt, operationId",
    )
    suspend fun bodies(networkRaw: Int, walletId: ByteArray?, openOnly: Boolean): List<ByteArray>

    /** Remove a wallet's rows on one network; how many there were. */
    @Query("DELETE FROM pending_operations WHERE networkRaw = :networkRaw AND walletId = :walletId")
    suspend fun deleteByWalletOnNetwork(networkRaw: Int, walletId: ByteArray): Int

    /** Remove a wallet's rows on every network: the wallet-deletion pass. */
    @Query("DELETE FROM pending_operations WHERE walletId = :walletId")
    suspend fun deleteByWallet(walletId: ByteArray)

    /**
     * Remove the closed rows of every wallet and network: a host's bulk
     * clear. An open row stays: it is how Rust learns the outcome of an
     * operation it sent, and it holds that operation's keys until then.
     */
    @Query("DELETE FROM pending_operations WHERE isOpen = 0")
    suspend fun deleteClosed()

    /** Every row, for a host's storage browser. */
    @Query("SELECT * FROM pending_operations ORDER BY createdAt, operationId")
    suspend fun getAll(): List<PendingOperationEntity>

    /**
     * How many rows a network has. Room runs the query again after every
     * write to the table, so a collector also hears of a row Rust replaced.
     */
    @Query("SELECT COUNT(*) FROM pending_operations WHERE networkRaw = :networkRaw")
    fun observeCount(networkRaw: Int): Flow<Long>
}
