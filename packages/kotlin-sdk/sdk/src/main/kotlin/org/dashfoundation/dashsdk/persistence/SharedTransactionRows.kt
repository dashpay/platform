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
     * Whether the winner or spender of [claim] counts for [walletId]'s coin.
     * Another wallet's can stand on a block a fork took from this one, or that
     * this one has yet to reach. Such a claim stays that wallet's: a spend this
     * wallet sees arrives with its own record.
     */
    suspend fun counts(db: DashDatabase, claim: PendingInputEntity, walletId: ByteArray): Boolean {
        if (claim.walletId.contentEquals(walletId)) return true
        val spender = db.transactionDao().getByTxid(claim.spendingTxid) ?: return true
        return !isInBlock(spender) || contextFor(db, spender.txid, spender.context, walletId).settled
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
            dao.deleteTombstonesOf(it, walletId)
        }
        chunked(unspent) {
            dao.unspend(it, walletId, now)
            db.documentDao().deleteWalletSweptTombstonesByOutpoints(walletId, it)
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
            // is mined again. Without a coin to link, a pending input says so,
            // for a wallet that recorded the spender: it counts as that
            // wallet's own claim.
            val spender = coin.spendingTxid?.takeUnless { it.toHex() in removed } ?: continue
            db.documentDao().upsertPendingInput(
                PendingInputEntity(
                    outpoint = coin.outpoint,
                    inputIndex = coin.spendingInputIndex ?: 0,
                    spendingTxid = spender,
                    spendingTransactionTxid = spender,
                    walletId = recorderOf(db, spender, walletId),
                ),
            )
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

    /** [walletId] when it recorded [txid], else a wallet that did. */
    private suspend fun recorderOf(db: DashDatabase, txid: ByteArray, walletId: ByteArray): ByteArray {
        val dao = db.chainForkDao()
        if (dao.isRecordedBy(txid, walletId)) return walletId
        return dao.walletsNamedBy(txid).firstOrNull { dao.isRecordedBy(txid, it) } ?: walletId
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
