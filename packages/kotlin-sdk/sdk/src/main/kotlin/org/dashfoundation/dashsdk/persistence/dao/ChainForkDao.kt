package org.dashfoundation.dashsdk.persistence.dao

import androidx.room.Dao
import androidx.room.Query
import java.util.Date
import org.dashfoundation.dashsdk.persistence.entities.DashpayPaymentEntity
import org.dashfoundation.dashsdk.persistence.entities.TxoEntity

/**
 * Whether the store has a `transactions` row from the wallet `:walletId`
 * itself: its own record, a coin it created there, or its own claim on an
 * input. A chain fork of that wallet takes these away.
 *
 * Narrower than `WALLET_HAS_PART`, which decides what a wallet shows. A spend
 * link alone is no record: any wallet's record links every stored coin it
 * spends, and the accounting backfill writes a row for every link. A row from
 * before accounts were recorded on it names none, and has only those two.
 *
 * The unary `+` is as in `WALLET_HAS_PART`.
 */
private const val WALLET_RECORDED =
    "(EXISTS (SELECT 1 FROM transaction_account_involvements involvement " +
        "INNER JOIN accounts ON accounts.id = involvement.accountId " +
        "WHERE involvement.transactionTxid = transactions.txid AND +accounts.walletId = :walletId) " +
        "OR EXISTS (SELECT 1 FROM txos " +
        "WHERE txos.txid = transactions.txid AND +txos.walletId = :walletId) " +
        "OR EXISTS (SELECT 1 FROM pending_inputs pending " +
        "WHERE pending.spendingTransactionTxid = transactions.txid AND +pending.walletId = :walletId) " +
        "OR (NOT EXISTS (SELECT 1 FROM transaction_account_involvements involvement " +
        "WHERE involvement.transactionTxid = transactions.txid) " +
        "AND (EXISTS (SELECT 1 FROM txos " +
        "WHERE txos.spendingTxid = transactions.txid AND +txos.walletId = :walletId) " +
        "OR EXISTS (SELECT 1 FROM transaction_accounting accounting " +
        "WHERE accounting.txid = transactions.txid AND accounting.walletId = :walletId))))"

/**
 * Whether the store holds a mark of an InstantSend lock of a `transactions`
 * row: the row itself while it is unconfirmed, and its coins for good.
 */
private const val INSTANT_LOCKED =
    "(transactions.context = 1 OR EXISTS (SELECT 1 FROM txos " +
        "WHERE txos.txid = transactions.txid AND txos.isInstantLocked = 1))"

/**
 * What following a chain fork reads and writes, and the facts about a shared
 * `transactions` row that say what it means to one wallet
 * (`SharedTransactionRows`). Lists are chunked by the caller.
 */
@Dao
interface ChainForkDao {

    @Query("SELECT EXISTS (SELECT 1 FROM transactions WHERE txid = :txid AND $WALLET_RECORDED)")
    suspend fun isRecordedBy(txid: ByteArray, walletId: ByteArray): Boolean

    @Query("SELECT EXISTS (SELECT 1 FROM transactions WHERE txid = :txid AND $INSTANT_LOCKED)")
    suspend fun isInstantLocked(txid: ByteArray): Boolean

    /** `outPointHex` of every wallet's asset locks at [status] or later. */
    @Query("SELECT outPointHex FROM asset_locks WHERE statusRaw >= :status")
    suspend fun assetLocksFrom(status: Int): List<String>

    /**
     * The transactions the store has above [fork] from the wallet. A row
     * without a block can have a coin of the wallet in one: a stub whose record
     * never followed, or a shared row that another wallet's fork took out of
     * its block first.
     */
    @Query(
        "SELECT txid, $INSTANT_LOCKED AS instantLocked FROM transactions " +
            "WHERE (blockHeight > :fork AND $WALLET_RECORDED) " +
            "OR (blockHeight = 0 AND EXISTS (SELECT 1 FROM txos " +
            "WHERE txos.txid = transactions.txid AND +txos.walletId = :walletId AND txos.height > :fork))",
    )
    suspend fun replacedRows(walletId: ByteArray, fork: Int): List<ReplacedRow>

    /** Every stored transaction, with what it says to the wallet. */
    @Query(
        "SELECT txid, transactionData, context, blockHeight, $INSTANT_LOCKED AS instantLocked, " +
            "$WALLET_RECORDED AS recorded FROM transactions",
    )
    suspend fun spenderRows(walletId: ByteArray): List<SpenderRow>

    /** Every wallet the row of [txid] names in any way, a mere spend link included. */
    @Query(
        "SELECT walletId FROM txos WHERE txid = :txid " +
            "UNION SELECT walletId FROM txos WHERE spendingTxid = :txid " +
            "UNION SELECT walletId FROM pending_inputs WHERE spendingTransactionTxid = :txid " +
            "UNION SELECT accounts.walletId FROM transaction_account_involvements involvement " +
            "INNER JOIN accounts ON accounts.id = involvement.accountId " +
            "WHERE involvement.transactionTxid = :txid " +
            "UNION SELECT walletId FROM transaction_accounting WHERE txid = :txid",
    )
    suspend fun walletsNamedBy(txid: ByteArray): List<ByteArray>

    /** The wallet's coins that [txid] created. */
    @Query("SELECT * FROM txos WHERE txid = :txid AND walletId = :walletId")
    suspend fun coinsCreatedBy(txid: ByteArray, walletId: ByteArray): List<TxoEntity>

    @Query("DELETE FROM txos WHERE txid = :txid AND walletId = :walletId")
    suspend fun deleteCoinsCreatedBy(txid: ByteArray, walletId: ByteArray)

    /**
     * Drop the wallet's spend links to [txid]. An unconfirmed spend is only a
     * link, so without it the coin would read unspent, which only the wallet
     * can say.
     */
    @Query(
        "UPDATE txos SET spendingTxid = NULL, spendingInputIndex = NULL, isSpent = 1, " +
            "lastUpdated = :now WHERE spendingTxid = :txid AND walletId = :walletId",
    )
    suspend fun unlinkSpends(txid: ByteArray, walletId: ByteArray, now: Date)

    @Query("DELETE FROM pending_inputs WHERE spendingTransactionTxid = :txid AND walletId = :walletId")
    suspend fun deleteClaims(txid: ByteArray, walletId: ByteArray)

    @Query("DELETE FROM transaction_accounting WHERE txid = :txid AND walletId = :walletId")
    suspend fun deleteAccounting(txid: ByteArray, walletId: ByteArray)

    @Query(
        "DELETE FROM transaction_account_involvements WHERE transactionTxid = :txid " +
            "AND accountId IN (SELECT id FROM accounts WHERE walletId = :walletId)",
    )
    suspend fun deleteInvolvements(txid: ByteArray, walletId: ByteArray)

    /** Store the row as unconfirmed in [context]. */
    @Query(
        "UPDATE transactions SET context = :context, blockHeight = 0, blockHash = NULL, " +
            "blockTimestamp = 0, blockPosition = 0, hasBlockPosition = 0, lastUpdated = :now " +
            "WHERE txid = :txid",
    )
    suspend fun takeOutOfItsBlock(txid: ByteArray, context: Int, now: Date)

    /**
     * Take back the spent mark [txid]'s block set on the coins of the wallets
     * other than [walletId]. A sweep's hold stays.
     */
    @Query(
        "UPDATE txos SET isSpent = 0, lastUpdated = :now WHERE spendingTxid = :txid " +
            "AND walletId != :walletId AND supersededByTxid IS NULL",
    )
    suspend fun unmarkSpendsOfOthers(txid: ByteArray, walletId: ByteArray, now: Date)

    /** The wallet's coins of a transaction that stays without its block. */
    @Query(
        "UPDATE txos SET isConfirmed = 0, isInstantLocked = 1, height = 0, lastUpdated = :now " +
            "WHERE txid = :txid AND walletId = :walletId",
    )
    suspend fun unconfirmCoins(txid: ByteArray, walletId: ByteArray, now: Date)

    /** Remember that [txids] are InstantSend-locked, on the wallet's coins of them. */
    @Query(
        "UPDATE txos SET isInstantLocked = 1, lastUpdated = :now " +
            "WHERE txid IN (:txids) AND walletId = :walletId AND isInstantLocked = 0",
    )
    suspend fun markInstantLocked(txids: List<ByteArray>, walletId: ByteArray, now: Date)

    /** A hold goes with the transaction it was for. The coin stays spent. */
    @Query(
        "UPDATE txos SET supersededByTxid = NULL, lastUpdated = :now " +
            "WHERE walletId = :walletId AND supersededByTxid IN (:winners)",
    )
    suspend fun dropHolds(winners: List<ByteArray>, walletId: ByteArray, now: Date)

    @Query(
        "UPDATE txos SET isSpent = 0, supersededByTxid = NULL, lastUpdated = :now " +
            "WHERE walletId = :walletId AND isSpent = 1 AND outpoint IN (:outpoints)",
    )
    suspend fun unspend(outpoints: List<ByteArray>, walletId: ByteArray, now: Date)

    /** The wallet's holds for [txids], and its detached claims of them. */
    @Query(
        "DELETE FROM pending_inputs WHERE walletId = :walletId AND spendingTransactionTxid IS NULL " +
            "AND spendingTxid IN (:txids)",
    )
    suspend fun deleteHoldsAndDetachedClaims(txids: List<ByteArray>, walletId: ByteArray)

    /** What is left of a spend on a coin the wallet has back. */
    @Query(
        "DELETE FROM pending_inputs WHERE walletId = :walletId AND spendingTransactionTxid IS NULL " +
            "AND outpoint IN (:outpoints)",
    )
    suspend fun deleteHoldsAndDetachedClaimsOn(outpoints: List<ByteArray>, walletId: ByteArray)

    /** The payments the wallet's identities store under [txids], the display hex Rust keys them by. */
    @Query(
        "SELECT payment.* FROM dashpay_payments payment " +
            "INNER JOIN identities ON identities.identityId = payment.ownerIdentityId " +
            "WHERE identities.walletId = :walletId AND payment.txid IN (:txids)",
    )
    suspend fun paymentsOf(txids: List<String>, walletId: ByteArray): List<DashpayPaymentEntity>

    /** Zero is a height that was never stored, and stays one. */
    @Query(
        "UPDATE wallets SET syncedHeight = :fork, lastUpdated = :now " +
            "WHERE walletId = :walletId AND syncedHeight > :fork",
    )
    suspend fun lowerSyncedHeight(walletId: ByteArray, fork: Int, now: Date)
}

/** A row of [ChainForkDao.replacedRows]. */
class ReplacedRow(val txid: ByteArray, val instantLocked: Boolean)

/** A row of [ChainForkDao.spenderRows]. */
class SpenderRow(
    val txid: ByteArray,
    val transactionData: ByteArray,
    val context: Int,
    val blockHeight: Int,
    val instantLocked: Boolean,
    val recorded: Boolean,
)
