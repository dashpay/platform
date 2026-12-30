package org.dashfoundation.dashsdk.persistence

import java.io.ByteArrayOutputStream
import java.util.Date
import org.dashfoundation.dashsdk.ffi.ChainForkRowsData
import org.dashfoundation.dashsdk.persistence.entities.PendingInputEntity
import org.dashfoundation.dashsdk.persistence.entities.TransactionEntity

/**
 * What a `transactions` row means to one of the wallets that share it, and how
 * the store takes one wallet's part out of its rows to follow a chain fork.
 *
 * This reads facts and writes answers. What a fact means is Rust's to say
 * ([StoreRules], and the plan of a fork).
 */
internal class SharedTransactionRows(
    private val rules: StoreRules,
    /** Whether a txid funds an asset lock that is InstantSend-locked or later. */
    private val fundsLockedAssetLock: suspend (DashDatabase, ByteArray) -> Boolean,
) {
    /**
     * The context the row of [txid], stored as [storedContext], has for
     * [walletId]. [recorded] says that the wallet is recording it right now.
     */
    suspend fun contextFor(
        db: DashDatabase,
        txid: ByteArray,
        storedContext: Int,
        walletId: ByteArray,
        recorded: Boolean = false,
    ): SharedTransactionContext {
        val hasPart = recorded || db.chainForkDao().isRecordedBy(txid, walletId)
        // A lock only ever settles what is not settled yet, so it is read for
        // nothing else.
        val unlocked = rules.sharedTransactionContext(storedContext, hasPart, false, false)
        if (unlocked.settled) return unlocked
        return rules.sharedTransactionContext(
            storedContext,
            hasPart,
            db.chainForkDao().isInstantLocked(txid),
            fundsLockedAssetLock(db, txid),
        )
    }

    /**
     * Whether [claim] counts for [walletId]'s coin when the coin arrives. One
     * that does not stays where it is: it is another wallet's, or it waits for
     * this wallet's own sweep.
     */
    suspend fun counts(db: DashDatabase, claim: PendingInputEntity, walletId: ByteArray): Boolean {
        if (claim.isDetached) return false
        val own = claim.walletId.contentEquals(walletId)
        if (claim.isSweptTombstone) {
            // Only a coin the winner took gets a tombstone.
            return winnerSettles(
                db, claim.spendingTxid, claim.winnerMinedHeight != null, tookCoin = true, walletId, own,
            )
        }
        val spender = factsOf(db, claim.spendingTxid, walletId)
        return rules.claimCounts(
            own, spender.context, spender.recorded, spender.instantLocked, spender.fundsLockedAssetLock,
        )
    }

    /**
     * Whether an input of a loser that [winner] beat is gone for [walletId].
     * [mined]: the sweep names its block. [tookCoin]: the sweep does not list
     * the input as released. [ownSweep]: it is this wallet's sweep.
     */
    @Suppress("LongParameterList")
    suspend fun winnerSettles(
        db: DashDatabase,
        winner: ByteArray,
        mined: Boolean,
        tookCoin: Boolean,
        walletId: ByteArray,
        ownSweep: Boolean,
    ): Boolean {
        val facts = factsOf(db, winner, walletId)
        return rules.sweepWinnerSettles(
            ownSweep, mined, tookCoin, facts.hasRow, facts.context, facts.recorded, facts.instantLocked,
            facts.fundsLockedAssetLock,
        )
    }

    /** What the store has of a transaction, as far as [StoreRules] ask. */
    private class Facts(
        val hasRow: Boolean,
        val context: Int,
        val recorded: Boolean,
        val instantLocked: Boolean,
        val fundsLockedAssetLock: Boolean,
    )

    private suspend fun factsOf(db: DashDatabase, txid: ByteArray, walletId: ByteArray): Facts {
        val row = db.transactionDao().getByTxid(txid)
        return Facts(
            hasRow = row != null,
            context = row?.context ?: 0,
            recorded = db.chainForkDao().isRecordedBy(txid, walletId),
            instantLocked = db.chainForkDao().isInstantLocked(txid),
            fundsLockedAssetLock = fundsLockedAssetLock(db, txid),
        )
    }

    /** The rows Rust plans a fork at [fork] from. A deleted wallet took its rows along. */
    suspend fun forkRows(
        db: DashDatabase,
        walletId: ByteArray,
        fork: Int,
        restoredOutpoints: List<ByteArray>,
    ): ChainForkRowsData {
        val dao = db.chainForkDao()
        val known = db.walletDao().getByWalletId(walletId) != null
        val locks = if (known) {
            dao.assetLocksFrom(PlatformWalletPersistenceHandler.ASSET_LOCK_STATUS_INSTANT_SEND_LOCKED)
                .mapNotNullTo(HashSet()) { outPoint -> decodeOutPointHex(outPoint)?.let { outpointTxid(it).toHex() } }
        } else {
            emptySet()
        }
        val replaced = if (known) dao.replacedRows(walletId, fork) else emptyList()
        val linkedCoins = if (known) {
            chunkedFlatMap(restoredOutpoints) { db.txoDao().getByOutpoints(it) }
                .filter { it.walletId.contentEquals(walletId) && it.spendingTxid != null }
                .groupBy({ it.spendingTxid!!.toHex() }, { it.outpoint })
        } else {
            emptyMap()
        }
        // Any of them can claim a restored coin that links another one.
        val spenders = if (known && restoredOutpoints.isNotEmpty()) dao.spenderRows(walletId) else emptyList()

        fun flags(txid: ByteArray, instantLocked: Boolean, recorded: Boolean = false): Byte {
            var flags = 0
            if (instantLocked) flags = flags or ChainForkRowsData.FLAG_INSTANT_LOCK
            if (txid.toHex() in locks) flags = flags or ChainForkRowsData.FLAG_LOCKED_ASSET_LOCK
            if (recorded) flags = flags or ChainForkRowsData.FLAG_WALLET_HAS_PART
            return flags.toByte()
        }
        val coins = spenders.map { linkedCoins[it.txid.toHex()].orEmpty() }
        return ChainForkRowsData(
            replacedTxids = pack(replaced.map { it.txid }),
            replacedFlags = ByteArray(replaced.size) { flags(replaced[it].txid, replaced[it].instantLocked) },
            spenderTxids = pack(spenders.map { it.txid }),
            spenderFlags = ByteArray(spenders.size) {
                flags(spenders[it].txid, spenders[it].instantLocked, spenders[it].recorded)
            },
            spenderContexts = IntArray(spenders.size) { spenders[it].context },
            spenderHeights = IntArray(spenders.size) { spenders[it].blockHeight },
            spenderCoinCounts = IntArray(spenders.size) { coins[it].size },
            spenderCoins = pack(coins.flatten()),
            spenderTxLengths = IntArray(spenders.size) { spenders[it].transactionData.size },
            spenderTxBytes = pack(spenders.map { it.transactionData }),
        )
    }

    /**
     * Write Rust's plan of a fork at [fork], inside the caller's transaction.
     *
     * Several wallets can share a transaction's row, and each follows the fork
     * in a round of its own. So only this wallet's part in it goes, and the row
     * with the last part.
     */
    suspend fun follow(
        db: DashDatabase,
        walletId: ByteArray,
        fork: Int,
        removed: List<ByteArray>,
        unconfirmed: List<ByteArray>,
        unspent: List<ByteArray>,
    ) {
        if (db.walletDao().getByWalletId(walletId) == null) return
        val dao = db.chainForkDao()
        val now = Date()
        val removedKeys = removed.mapTo(HashSet()) { it.toHex() }
        for (row in chunkedFlatMap(removed) { db.transactionDao().getByTxids(it) }) {
            removePart(db, walletId, row, removedKeys, fork, now)
        }
        for (txid in unconfirmed) {
            dao.takeOutOfItsBlock(txid, CONTEXT_INSTANT_SEND, now)
            dao.unconfirmCoins(txid, walletId, now)
        }
        chunked(removed) {
            dao.dropHolds(it, walletId, now)
            dao.deleteHoldsAndDetachedClaims(it, walletId)
        }
        chunked(unspent) {
            dao.unspend(it, walletId, now)
            dao.deleteHoldsAndDetachedClaimsOn(it, walletId)
        }
        chunked(removed.map { it.reversedArray().toHex() }) { txids ->
            val pending = dao.paymentsOf(txids, walletId).mapNotNull { payment ->
                val status = rules.dashpayPaymentStatusAfterFork(payment.directionRaw, payment.statusRaw)
                payment.takeIf { status != it.statusRaw }?.copy(statusRaw = status, lastUpdated = now)
            }
            if (pending.isNotEmpty()) db.dashpayDao().upsertPayments(pending)
        }
        dao.lowerSyncedHeight(walletId, fork, now)
    }

    /** Take [walletId]'s part out of [row], and the row with it when no other wallet is named there. */
    private suspend fun removePart(
        db: DashDatabase,
        walletId: ByteArray,
        row: TransactionEntity,
        removed: Set<String>,
        fork: Int,
        now: Date,
    ) {
        val dao = db.chainForkDao()
        // Read before the coins go, which can carry the only mark of the lock.
        val locked = dao.isInstantLocked(row.txid)
        val others = dao.walletsNamedBy(row.txid).filterNot { it.contentEquals(walletId) }
        // Only a wallet's own record makes a fork of that wallet reach the row.
        val othersHeight = others.filter { dao.isRecordedBy(row.txid, it) }
            .maxOfOrNull { db.walletDao().getByWalletId(it)?.syncedHeight ?: 0 } ?: 0

        for (coin in dao.coinsCreatedBy(row.txid, walletId)) {
            // A kept transaction that spends the coin still does when the coin
            // is mined again. So every wallet that recorded it gets the claim
            // that recording it without the coin would have left. Somebody
            // did: a row that names no account counts its links.
            val spender = coin.spendingTxid?.takeUnless { it.toHex() in removed } ?: continue
            for (recorder in dao.walletsNamedBy(spender).filter { dao.isRecordedBy(spender, it) }) {
                if (db.documentDao().getPendingInput(coin.outpoint, spender, recorder) != null) continue
                db.documentDao().upsertPendingInput(
                    PendingInputEntity(
                        outpoint = coin.outpoint,
                        inputIndex = coin.spendingInputIndex ?: 0,
                        spendingTxid = spender,
                        spendingTransactionTxid = spender,
                        walletId = recorder,
                    ),
                )
            }
        }
        dao.deleteCoinsCreatedBy(row.txid, walletId)
        dao.unlinkSpends(row.txid, walletId, now)
        dao.deleteClaims(row.txid, walletId)
        dao.deleteAccounting(row.txid, walletId)
        dao.deleteInvolvements(row.txid, walletId)

        if (others.isEmpty()) {
            db.transactionDao().deleteByTxid(row.txid)
        } else if (!rules.sharedTransactionKeepsBlock(row.context, row.blockHeight, fork, othersHeight)) {
            // The block is gone for everyone, so the row says what it says to a
            // wallet without a part.
            val left = rules.sharedTransactionContext(
                row.context, false, locked, fundsLockedAssetLock(db, row.txid),
            )
            dao.takeOutOfItsBlock(row.txid, left.context, now)
            // The coins it spent for the others were marked by that block.
            if (!left.settled) dao.unmarkSpendsOfOthers(row.txid, walletId, now)
        }
    }

    companion object {
        private const val CONTEXT_INSTANT_SEND = 1
        private const val CONTEXT_IN_BLOCK = 2

        /** Statement arity, as `PlatformWalletPersistenceHandler`'s `SWEEP_BIND_CHUNK`. */
        private const val BIND_CHUNK = 500

        /** Whether the row names a block at all, whoever it counts for. */
        fun isInBlock(row: TransactionEntity): Boolean = row.context >= CONTEXT_IN_BLOCK

        private fun pack(items: List<ByteArray>): ByteArray =
            ByteArrayOutputStream(items.sumOf { it.size }).also { out -> items.forEach(out::write) }.toByteArray()

        private suspend fun <T> chunked(items: List<T>, op: suspend (List<T>) -> Unit) {
            for (slice in items.chunked(BIND_CHUNK)) op(slice)
        }

        private suspend fun <T, R> chunkedFlatMap(items: List<T>, op: suspend (List<T>) -> List<R>): List<R> =
            items.chunked(BIND_CHUNK).flatMap { op(it) }
    }
}
