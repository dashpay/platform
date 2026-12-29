package org.dashfoundation.dashsdk.persistence.dao

import androidx.room.Dao
import androidx.room.Delete
import androidx.room.Query
import androidx.room.Upsert
import java.nio.ByteBuffer
import kotlinx.coroutines.flow.Flow
import org.dashfoundation.dashsdk.persistence.WalletTransaction
import org.dashfoundation.dashsdk.persistence.entities.TransactionEntity
import org.dashfoundation.dashsdk.persistence.entities.TransactionAccountInvolvementEntity
import org.dashfoundation.dashsdk.persistence.entities.TransactionAccountingEntity

/**
 * Whether the wallet `:walletId` has a part in a `transactions` row: the rule
 * of Swift's `walletOwnsTransaction`, and the only place it is written. A
 * transaction belongs to every wallet with an output, an input, a pending
 * input or an account involvement in it. Accounting is deliberately not part
 * of the rule: a missing row must never hide a transaction.
 *
 * Correlated, so a lookup by txid reads only that transaction's rows. The
 * unary `+` keeps SQLite off the `walletId` indexes: through them each
 * transaction would walk all of the wallet's rows.
 */
private const val WALLET_HAS_PART =
    "(EXISTS (SELECT 1 FROM txos " +
        "WHERE txos.txid = transactions.txid AND +txos.walletId = :walletId) " +
        "OR EXISTS (SELECT 1 FROM txos " +
        "WHERE txos.spendingTxid = transactions.txid AND +txos.walletId = :walletId) " +
        "OR EXISTS (SELECT 1 FROM pending_inputs pending " +
        "WHERE pending.spendingTransactionTxid = transactions.txid AND +pending.walletId = :walletId) " +
        "OR EXISTS (SELECT 1 FROM transaction_account_involvements involvement " +
        "INNER JOIN accounts ON accounts.id = involvement.accountId " +
        "WHERE involvement.transactionTxid = transactions.txid AND +accounts.walletId = :walletId))"

/**
 * A `transactions` row in no block (mempool or InstantSend-locked) whose bytes
 * the store has; a stub row has none.
 */
private const val UNCONFIRMED_WITH_BODY =
    "transactions.context < 2 AND transactions.blockHeight = 0 " +
        "AND length(transactions.txid) = 32 AND length(transactions.transactionData) > 0"

/** [WalletTransaction] rows of `:walletId`: each shared row with that wallet's accounting, if any. */
private const val WALLET_TRANSACTIONS =
    "SELECT transactions.*, accounting.netAmount AS walletNetAmount, " +
        "accounting.direction AS walletDirection, accounting.fee AS walletFee " +
        "FROM transactions LEFT JOIN transaction_accounting accounting " +
        "ON accounting.txid = transactions.txid AND accounting.walletId = :walletId " +
        "WHERE " + WALLET_HAS_PART

/** The order of `WalletTransaction.history`: mempool first, then the newest. */
private const val HISTORY_ORDER = " ORDER BY transactions.context != 0, transactions.firstSeen DESC"

/** [HISTORY_ORDER] across the batches of one list read. */
private val historyOrder =
    compareBy<WalletTransaction> { it.record.context != 0 }.thenByDescending { it.record.firstSeen }

/**
 * Txids one `IN (...)` read binds: API 29's framework SQLite refuses a
 * statement with more than 999 variables.
 */
private const val TXID_BATCH = 500

/**
 * Queries over [TransactionEntity]. Point lookups by txid mirror the
 * persister's `#Predicate { $0.txid == txidData }`. A wallet's timeline
 * (`TransactionListView.swift`) is [observeWalletTransactions], which also
 * carries that wallet's own amounts.
 */
@Dao
interface TransactionDao {

    @Query("SELECT * FROM transactions ORDER BY firstSeen DESC")
    fun observeAll(): Flow<List<TransactionEntity>>

    @Query("SELECT * FROM transactions WHERE txid = :txid")
    fun observeByTxid(txid: ByteArray): Flow<TransactionEntity?>

    @Query("SELECT * FROM transactions WHERE txid = :txid")
    suspend fun getByTxid(txid: ByteArray): TransactionEntity?

    /**
     * Transaction-label resolver probe for the withdraw/unshield case,
     * which has NO `asset_locks` row and is identified solely by
     * `transactionTypeKind == 7` (AssetUnlock).
     *
     * [txidWire] is the raw little-endian WIRE txid — the exact
     * [TransactionEntity.txid] PK form (a BLOB), i.e. the explorer display
     * hex reversed then hex-decoded. When the caller holds the display hex
     * (as the resolver does), prefer [transactionKindForDisplayTxid], which
     * does the reversal. Returns null when no such tx is stored;
     * `transactionTypeKind == 0xFF` (255) means "not yet populated".
     */
    @Query("SELECT transactionTypeKind FROM transactions WHERE txid = :txidWire LIMIT 1")
    suspend fun transactionKindForTxid(txidWire: ByteArray): Int?

    /**
     * Convenience over [transactionKindForTxid] keyed by the explorer
     * DISPLAY txid hex (64 lowercase chars, wire order reversed) the
     * resolver already holds — the same display form used by
     * [AssetLockDao.fundingTypeForTxid]. Reverses to wire order before the
     * BLOB PK match. Returns null for malformed hex (not 64 hex chars) or
     * when no such tx is stored. Not a Room query — a plain default method
     * delegating to [transactionKindForTxid].
     */
    suspend fun transactionKindForDisplayTxid(txidDisplayHex: String): Int? {
        val wire = displayHexToWireTxid(txidDisplayHex) ?: return null
        return transactionKindForTxid(wire)
    }

    /** Timeline join helper — parents of a wallet's TXO set. */
    @Query("SELECT * FROM transactions WHERE txid IN (:txids) ORDER BY firstSeen DESC")
    fun observeByTxids(txids: List<ByteArray>): Flow<List<TransactionEntity>>

    /**
     * The wallet's Core history, each transaction once with this wallet's
     * own amount, direction and fee: mempool first, then the newest.
     */
    @Query(WALLET_TRANSACTIONS + HISTORY_ORDER)
    fun observeWalletTransactions(walletId: ByteArray): Flow<List<WalletTransaction>>

    /** One transaction as the wallet sees it; null when the wallet has no part in it. */
    @Query("$WALLET_TRANSACTIONS AND transactions.txid = :txid")
    fun observeWalletTransaction(walletId: ByteArray, txid: ByteArray): Flow<WalletTransaction?>

    /**
     * Which of [txids] the wallet has a part in, as [observeWalletTransactions]
     * gives them and in its order, each once. The list may be of any length
     * and hold repeats: it is read in batches SQLite can bind.
     */
    suspend fun getWalletTransactions(walletId: ByteArray, txids: List<ByteArray>): List<WalletTransaction> =
        txids.distinctBy { ByteBuffer.wrap(it) }
            .chunked(TXID_BATCH)
            .flatMap { getWalletTransactionBatch(walletId, it) }
            .sortedWith(historyOrder)

    /** One batch of [getWalletTransactions], which callers use instead. */
    @Query("$WALLET_TRANSACTIONS AND transactions.txid IN (:txids)")
    suspend fun getWalletTransactionBatch(walletId: ByteArray, txids: List<ByteArray>): List<WalletTransaction>

    /** How many transactions [observeWalletTransactions] lists. */
    @Query("SELECT COUNT(*) FROM transactions WHERE $WALLET_HAS_PART")
    fun countWalletTransactions(walletId: ByteArray): Flow<Int>

    /**
     * How many transactions one account of the wallet has a part in: those
     * Rust filed under it, and those that created or spent one of its outputs
     * (AccountDetailView's `distinctTransactions`).
     */
    @Query(
        "SELECT COUNT(*) FROM transactions WHERE txid IN (" +
            "SELECT transactionTxid FROM transaction_account_involvements WHERE accountId = :accountId " +
            "UNION SELECT txid FROM txos WHERE $ACCOUNT_OWNS_TXO " +
            "UNION SELECT spendingTxid FROM txos WHERE $ACCOUNT_OWNS_TXO)",
    )
    fun countAccountTransactions(walletId: ByteArray, accountId: Long): Flow<Int>

    /**
     * The stored bodies of the wallet's transactions without its accounting
     * row, for Rust's load-time backfill. Empty for a stub row.
     */
    @Query(
        "SELECT transactionData FROM transactions WHERE $WALLET_HAS_PART " +
            "AND NOT EXISTS (SELECT 1 FROM transaction_accounting accounting " +
            "WHERE accounting.walletId = :walletId AND accounting.txid = transactions.txid)",
    )
    suspend fun getUnaccountedBodies(walletId: ByteArray): List<ByteArray>

    /**
     * The wallet's unconfirmed sends, oldest first: transactions with a body
     * that no block holds, each found through a coin of the wallet that is
     * still unspent and linked to it. A send that lost only some of its coins
     * to another transaction is still listed; the caller leaves it out.
     */
    @Query(
        "SELECT * FROM transactions WHERE $UNCONFIRMED_WITH_BODY AND txid IN " +
            "(SELECT spendingTxid FROM txos WHERE walletId = :walletId AND isSpent = 0) " +
            "ORDER BY firstSeen",
    )
    suspend fun getUnconfirmedSends(walletId: ByteArray): List<TransactionEntity>

    /** Every transaction the wallet has a part in that has a body and is in no block, received ones too. */
    @Query("SELECT * FROM transactions WHERE $UNCONFIRMED_WITH_BODY AND $WALLET_HAS_PART")
    suspend fun getUnconfirmedByWallet(walletId: ByteArray): List<TransactionEntity>

    /** Which of [txids] have a row. Chunked by the caller like [getByTxids]. */
    @Query("SELECT txid FROM transactions WHERE txid IN (:txids)")
    suspend fun getExistingTxids(txids: List<ByteArray>): List<ByteArray>

    @Upsert
    suspend fun upsertAccounting(rows: List<TransactionAccountingEntity>)

    @Upsert
    suspend fun upsert(transaction: TransactionEntity)

    @Upsert
    suspend fun upsertInvolvement(involvement: TransactionAccountInvolvementEntity)

    /**
     * Provider kinds 2…5 scoped through explicit account membership. The
     * ordering preserves Core's same-block transaction order when present.

     */
    @Query(
        "SELECT DISTINCT transactions.* FROM transactions " +
            "INNER JOIN transaction_account_involvements involvement " +
            "ON involvement.transactionTxid = transactions.txid " +
            "INNER JOIN accounts ON accounts.id = involvement.accountId " +
            "WHERE accounts.walletId = :walletId " +
            "AND accounts.accountType BETWEEN 8 AND 11 " +
            "AND transactions.transactionTypeKind BETWEEN 2 AND 5 " +
            "ORDER BY transactions.blockHeight ASC, " +
            "transactions.hasBlockPosition DESC, transactions.blockPosition ASC, " +
            "transactions.firstSeen ASC"
    )
    suspend fun getProviderSpecialTransactionsByWallet(walletId: ByteArray): List<TransactionEntity>

    @Query("SELECT COUNT(*) FROM transaction_account_involvements WHERE transactionTxid = :txid")
    suspend fun countInvolvements(txid: ByteArray): Int

    @Delete
    suspend fun delete(transaction: TransactionEntity)

    @Query("DELETE FROM transactions WHERE txid = :txid")
    suspend fun deleteByTxid(txid: ByteArray)

    /**
     * Point lookups for one sweep batch's losers in one statement; chunked
     * by the caller (`SWEEP_BIND_CHUNK`) to stay under the 999-variable
     * ceiling API 29's framework SQLite still carries.
     */
    @Query("SELECT * FROM transactions WHERE txid IN (:txids)")
    suspend fun getByTxids(txids: List<ByteArray>): List<TransactionEntity>

    /**
     * The confirmation columns of the given transactions, without their
     * raw bytes — what the wallet load needs for each coin's creating
     * transaction. Chunked by the caller like [getByTxids].
     */
    @Query("SELECT txid, context, blockHeight FROM transactions WHERE txid IN (:txids)")
    suspend fun getConfirmationsByTxids(txids: List<ByteArray>): List<TransactionConfirmation>

    /**
     * Delete a sweep batch's losers in one statement, after every hold on
     * their inputs is in place: the FK cascade takes any still-attached
     * pending row and any remaining own output with it, and `SET NULL`
     * clears any link still pointing at a loser. Chunked by the caller.
     */
    @Query("DELETE FROM transactions WHERE txid IN (:txids)")
    suspend fun deleteByTxids(txids: List<ByteArray>)

    /**
     * Orphan sweep run after a wallet wipe (Swift `deleteWalletData`'s
     * post-delete pass): drop transactions no longer referenced by any
     * TXO (as creating `txid` or spending `spendingTxid`), pending input or
     * account involvement (the deleted wallet's went with its accounts).
     * Transactions are not wallet-scoped: the same on-chain tx can
     * land in several wallets — so this deletes only rows nothing points at
     * anymore, never a tx a surviving wallet still references.
     */
    @Query(
        "DELETE FROM transactions WHERE txid NOT IN " +
            "(SELECT txid FROM txos WHERE txid IS NOT NULL) " +
            "AND txid NOT IN (SELECT spendingTxid FROM txos WHERE spendingTxid IS NOT NULL) " +
            "AND txid NOT IN " +
            "(SELECT spendingTransactionTxid FROM pending_inputs " +
            "WHERE spendingTransactionTxid IS NOT NULL) " +
            "AND txid NOT IN (SELECT transactionTxid FROM transaction_account_involvements)"
    )
    suspend fun deleteOrphanTransactions()

    @Query("DELETE FROM transactions")
    suspend fun deleteAll()

    /** StorageExplorer row count. */
    @Query("SELECT COUNT(*) FROM transactions")
    fun count(): Flow<Long>

    companion object {
        /**
         * Explorer DISPLAY txid hex (wire order reversed, 64 lowercase
         * chars) → raw little-endian WIRE txid, the [TransactionEntity.txid]
         * PK form. Mirrors the txid half of [decodeOutPointHex]. Returns
         * null for any non-64-char or non-hex input.
         */
        private fun displayHexToWireTxid(displayHex: String): ByteArray? {
            if (displayHex.length != 64) return null
            val display = ByteArray(32)
            for (i in 0 until 32) {
                val hi = Character.digit(displayHex[i * 2], 16)
                val lo = Character.digit(displayHex[i * 2 + 1], 16)
                if (hi < 0 || lo < 0) return null
                display[i] = ((hi shl 4) or lo).toByte()
            }
            val wire = ByteArray(32)
            for (i in 0 until 32) wire[i] = display[31 - i]
            return wire
        }
    }
}

/** The confirmation columns of one [TransactionEntity] row. */
class TransactionConfirmation(
    val txid: ByteArray,
    /** 0=mempool, 1=instantSend, 2=inBlock, 3=inChainLockedBlock. */
    val context: Int,
    val blockHeight: Int,
)
