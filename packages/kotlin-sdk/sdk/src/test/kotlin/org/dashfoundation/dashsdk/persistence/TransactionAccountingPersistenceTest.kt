package org.dashfoundation.dashsdk.persistence

import android.content.Context
import android.database.sqlite.SQLiteDatabase
import androidx.test.core.app.ApplicationProvider
import java.io.File
import java.nio.ByteBuffer
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.test.runTest
import org.json.JSONObject
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * Room keeps the per-wallet accounting `rs-platform-wallet` emits and hands
 * it to one wallet at a time through [WalletTransaction]; it never derives
 * it. The rule itself is tested in Rust
 * (`platform_wallet::changeset::wallet_accounting`). Port of
 * `TransactionAccountingTests.swift`, with the upgrade of a version-24 store.
 */
@RunWith(RobolectricTestRunner::class)
class TransactionAccountingPersistenceTest {

    private val context: Context = ApplicationProvider.getApplicationContext()
    private lateinit var db: DashDatabase
    private lateinit var handler: PlatformWalletPersistenceHandler

    private val walletA = ByteArray(32) { 1 }
    private val walletB = ByteArray(32) { 2 }
    private val txid = ByteArray(32) { 3 }

    @Before
    fun setUp() {
        context.deleteDatabase(DashDatabase.DATABASE_NAME)
        use(DashDatabase.createInMemory(context))
        createWallets()
    }

    @After
    fun tearDown() {
        db.close()
        context.deleteDatabase(DashDatabase.DATABASE_NAME)
    }

    private fun use(database: DashDatabase) {
        db = database
        handler = PlatformWalletPersistenceHandler(database, Dispatchers.Unconfined, storeRules = GoldenStoreRules)
    }

    private fun createWallets() {
        for (id in listOf(walletA, walletB)) {
            assertEquals(0, handler.onPersistWalletMetadata(id, 1, ByteArray(32) { 9 }, 0))
        }
    }

    /** One accounting row, as Rust's `TransactionAccountingFFI`. */
    private class Row(val txid: ByteArray, val net: Long, val direction: Int, val fee: Long? = null)

    /**
     * Hand the handler [rows] the way Rust's extension slot does: inside a
     * round, optionally followed by the backfill's completion marker.
     */
    private fun account(
        walletId: ByteArray,
        vararg rows: Row,
        markBackfilled: Boolean = false,
        success: Boolean = true,
    ): Int {
        assertEquals(0, handler.onChangesetBegin(walletId))
        assertEquals(
            0,
            handler.onPersistTransactionAccounting(
                walletId = walletId,
                txids = rows.fold(ByteArray(0)) { packed, row -> packed + row.txid },
                netAmounts = LongArray(rows.size) { rows[it].net },
                directions = IntArray(rows.size) { rows[it].direction },
                fees = LongArray(rows.size) { rows[it].fee ?: 0 },
                hasFees = BooleanArray(rows.size) { rows[it].fee != null },
                count = rows.size,
            ),
        )
        if (markBackfilled) assertEquals(0, handler.onPersistCoreHistoryAccounted(walletId))
        return handler.onChangesetEnd(walletId, success)
    }

    /**
     * One round recording [txid] for [walletId] with its shared last-writer
     * values, paying the wallet [outputs] outputs and spending [inputs]. Rust
     * opens the account's slice first; without it ([accountSlice] false) no
     * involvement is stored, which leaves the coin rows as the only trace.
     */
    @Suppress("LongParameterList")
    private fun record(
        walletId: ByteArray,
        txid: ByteArray,
        body: ByteArray = byteArrayOf(1),
        net: Long = 0,
        direction: Int = 0,
        fee: Long? = null,
        context: Int = 2,
        firstSeen: Long = 100,
        inputs: List<ByteArray> = emptyList(),
        outputs: Int = 1,
        kind: Int = 0,
        accountType: Byte = 0,
        accountSlice: Boolean = true,
    ) {
        assertEquals(0, handler.onChangesetBegin(walletId))
        if (accountSlice) {
            assertEquals(
                0,
                handler.onWalletChangesetAccountBegin(
                    walletId, 0, accountType, 0, 0, 0, ByteArray(32), ByteArray(32), 0, false, 0, false,
                ),
            )
        }
        assertEquals(
            0,
            handler.onWalletChangesetTransaction(
                walletId = walletId, txid = txid, txData = body, context = context,
                blockHeight = 7, blockHash = ByteArray(32) { 4 }, blockTimestamp = 0,
                direction = direction, transactionType = "Standard", transactionTypeKind = kind,
                netAmount = net, fee = fee ?: 0, hasFee = fee != null, label = "",
                firstSeen = firstSeen,
                inputOutpoints = inputs.fold(ByteArray(0)) { packed, outpoint -> packed + outpoint },
                inputOutpointCount = inputs.size,
                accountTypeTag = accountType, accountStandardTag = 0, accountIndex = 0,
                accountRegistrationIndex = 0, accountKeyClass = 0,
                accountUserIdentityId = ByteArray(32), accountFriendIdentityId = ByteArray(32),
                blockPosition = 0, hasBlockPosition = false,
            ),
        )
        repeat(outputs) { vout -> addOutput(walletId, txid, vout + walletId[0] * 10) }
        assertEquals(0, handler.onChangesetEnd(walletId, true))
    }

    private fun addOutput(walletId: ByteArray, txid: ByteArray, vout: Int) {
        assertEquals(
            0,
            handler.onWalletChangesetUtxoAdded(
                walletId, txid, vout, 1_000, "", ByteArray(0), 7, false, true, false, false,
            ),
        )
    }

    private suspend fun history(walletId: ByteArray): List<WalletTransaction> =
        db.transactionDao().observeWalletTransactions(walletId).first()

    private suspend fun one(walletId: ByteArray, txid: ByteArray = this.txid): WalletTransaction? =
        db.transactionDao().observeWalletTransaction(walletId, txid).first()

    private fun id(tag: Int): ByteArray = ByteBuffer.allocate(32).putInt(tag).array()

    // ── Two wallets, one txid ─────────────────────────────────────────

    /** The issue: a payment from A to B, whichever wallet was stored last. */
    @Test
    fun shouldKeepBothSidesOfAPaymentAcrossAReopenInEitherWriteOrder() = runTest {
        for (order in listOf(listOf(walletA, walletB), listOf(walletB, walletA))) {
            db.close()
            context.deleteDatabase(DashDatabase.DATABASE_NAME)
            use(DashDatabase.create(context))
            createWallets()
            for (walletId in order) {
                val row = if (walletId === walletA) {
                    Row(txid, net = -1_022_600, direction = 1, fee = 22_600)
                } else {
                    Row(txid, net = 1_000_000, direction = 0)
                }
                record(walletId, txid, net = row.net, direction = row.direction, fee = row.fee)
                assertEquals(0, account(walletId, row))
            }
            db.close()
            use(DashDatabase.create(context))

            val sender = history(walletA).single()
            assertArrayEquals(txid, sender.record.txid)
            assertEquals(-1_022_600L, sender.netAmount)
            assertEquals(WalletTransaction.DIRECTION_OUTGOING, sender.direction)
            assertEquals(22_600L, sender.fee)
            val receiver = history(walletB).single()
            assertArrayEquals(txid, receiver.record.txid)
            assertEquals(1_000_000L, receiver.netAmount)
            assertEquals(WalletTransaction.DIRECTION_INCOMING, receiver.direction)
            assertNull("only the wallet that funded it knows the fee", receiver.fee)

            // Every read of one wallet's side agrees with its history.
            assertEquals(-1_022_600L, one(walletA)?.netAmount)
            assertEquals(1_000_000L, one(walletB)?.netAmount)
            val read = db.transactionDao().getWalletTransactions(walletA, listOf(txid)).single()
            assertEquals(-1_022_600L, read.netAmount)
            assertEquals(1, db.transactionDao().countWalletTransactions(walletA).first())
        }
    }

    @Test
    fun shouldReadAMissingRowAsUnknownNeverAsTheOtherWalletsValues() = runTest {
        record(walletA, txid, net = -100, direction = 1, fee = 10)
        record(walletB, txid, net = 90)
        assertEquals(0, account(walletB, Row(txid, net = 90, direction = 0)))

        val pending = history(walletA).single()
        assertNull(pending.netAmount)
        assertNull(pending.direction)
        assertNull(pending.fee)
        assertNull(one(walletA)?.netAmount)

        // A known zero is not "unknown".
        assertEquals(0, account(walletA, Row(txid, net = 0, direction = 2)))
        assertEquals(0L, history(walletA).single().netAmount)
        assertEquals(WalletTransaction.DIRECTION_INTERNAL, history(walletA).single().direction)
    }

    @Test
    fun shouldLeaveOutTransactionsTheWalletHasNoPartIn() = runTest {
        val foreign = id(50)
        record(walletA, txid)
        record(walletB, foreign)
        assertEquals(0, account(walletB, Row(foreign, net = 5, direction = 0)))

        assertEquals(1, history(walletA).size)
        assertNull(one(walletA, foreign))
        val read = db.transactionDao().getWalletTransactions(walletA, listOf(foreign, txid, id(51)))
        assertArrayEquals(txid, read.single().record.txid)
        assertEquals(1, db.transactionDao().countWalletTransactions(walletA).first())
    }

    /** Each way of having a part in a transaction, on its own. */
    @Test
    fun shouldListATransactionSeenOnlyThroughAnOutputAnInputAPendingInputOrAnAccount() = runTest {
        val funding = id(60)
        val spend = id(61)
        val pending = id(62)
        val involved = id(63)
        record(walletA, funding, firstSeen = 10, accountSlice = false)
        val coin = makeOutpoint(funding, walletA[0] * 10)
        record(walletA, spend, firstSeen = 20, inputs = listOf(coin), outputs = 0, accountSlice = false)
        val unknownCoin = listOf(makeOutpoint(id(64), 0))
        record(walletA, pending, firstSeen = 30, inputs = unknownCoin, outputs = 0, accountSlice = false)
        record(walletA, involved, firstSeen = 40, outputs = 0)

        val all = listOf(involved, pending, spend, funding)
        assertEquals(all.map { it.toHex() }, history(walletA).map { it.record.txid.toHex() })
        assertEquals(4, db.transactionDao().countWalletTransactions(walletA).first())
        for (txid in all) assertNotNull(one(walletA, txid))
        assertEquals(4, db.transactionDao().getWalletTransactions(walletA, all).size)
        assertEquals(4, handler.onLoadCoreHistoryForAccounting(walletA)?.size)
        assertTrue(history(walletB).isEmpty())
        assertTrue(db.transactionDao().getWalletTransactions(walletB, all).isEmpty())
    }

    /**
     * A funds an asset lock for B's identity registration key. B holds no coin
     * in it, Rust sends B no accounting, and the coin it spends is already
     * stored as A's: the account Rust attributed it to is B's only trace.
     */
    @Test
    fun shouldListAnAssetLockAnotherWalletFundedForOneOfThisWalletsKeys() = runTest {
        val funding = id(65)
        val lock = id(66)
        record(walletA, funding, firstSeen = 10)
        val coin = listOf(makeOutpoint(funding, walletA[0] * 10))
        record(walletA, lock, firstSeen = 20, inputs = coin, outputs = 0, kind = 6)
        assertEquals(0, account(walletA, Row(lock, net = -100_200, direction = 2, fee = 200)))
        record(
            walletB, lock, firstSeen = 20, inputs = coin, outputs = 0, kind = 6,
            accountType = IDENTITY_REGISTRATION,
        )

        val entry = history(walletB).single()
        assertArrayEquals(lock, entry.record.txid)
        assertNull("nothing of B's moved, so Rust sends no amount", entry.netAmount)
        assertNull(entry.fee)
        assertNotNull(one(walletB, lock))
        assertEquals(1, db.transactionDao().getWalletTransactions(walletB, listOf(lock)).size)
        assertEquals(1, db.transactionDao().countWalletTransactions(walletB).first())
        assertEquals(-100_200L, one(walletA, lock)?.netAmount)

        handler.deleteWalletData(walletA)
        assertEquals("the lock stays for B", 1, history(walletB).size)
    }

    @Test
    fun shouldListMempoolTransactionsFirstThenTheNewest() = runTest {
        record(walletA, id(1), context = 2, firstSeen = 300)
        record(walletA, id(2), context = 0, firstSeen = 100)
        record(walletA, id(3), context = 3, firstSeen = 400)
        record(walletA, id(4), context = 0, firstSeen = 200)

        val order = listOf(4, 2, 3, 1).map { id(it).toHex() }
        assertEquals(order, history(walletA).map { it.record.txid.toHex() })
        // The same order when the ids span several batches.
        val asked = (1..2).map(::id) + (2_000 until 3_000).map(::id) + (3..4).map(::id)
        val read = db.transactionDao().getWalletTransactions(walletA, asked)
        assertEquals(order, read.map { it.record.txid.toHex() })
    }

    // ── Writes ────────────────────────────────────────────────────────

    @Test
    fun shouldReplaceTheWalletsRowInsteadOfAddingAnother() = runTest {
        record(walletA, txid)
        assertEquals(0, account(walletA, Row(txid, net = 40, direction = 0, fee = 1)))
        assertEquals(0, account(walletA, Row(txid, net = -60, direction = 1)))

        val entry = history(walletA).single()
        assertEquals(-60L, entry.netAmount)
        assertEquals(1, entry.direction)
        assertNull("a later row without a fee clears it", entry.fee)
        assertEquals(1L, db.storageCountsDao().countTransactionAccounting().first())
    }

    /**
     * A record Rust re-emits without accounting (an asset lock restored from
     * its bytes, promoted by a chain lock) overwrites only the shared values.
     */
    @Test
    fun shouldKeepTheWalletsRowWhenARecordArrivesWithoutAccounting() = runTest {
        record(walletA, txid, net = -100, direction = 2)
        assertEquals(0, account(walletA, Row(txid, net = -100, direction = 2)))
        record(walletA, txid, net = 0, direction = 1)

        assertEquals(-100L, history(walletA).single().netAmount)
        assertEquals(2, history(walletA).single().direction)
    }

    @Test
    fun shouldIgnoreAccountingForATransactionOrAWalletTheStoreDoesNotHold() = runTest {
        assertEquals(0, account(walletA, Row(txid, net = 5, direction = 0)))
        record(walletA, txid)
        assertEquals(0, account(ByteArray(32) { 8 }, Row(txid, net = 5, direction = 0)))

        assertEquals(0L, db.storageCountsDao().countTransactionAccounting().first())
    }

    @Test
    fun shouldRefuseColumnsThatDoNotMatchTheirCount() {
        fun persist(txids: Int = 2, nets: Int = 2, directions: Int = 2, fees: Int = 2, hasFees: Int = 2) =
            handler.onPersistTransactionAccounting(
                walletA, ByteArray(txids * 32), LongArray(nets), IntArray(directions),
                LongArray(fees), BooleanArray(hasFees), 2,
            )
        assertEquals(0, persist())
        assertNotEquals(0, persist(txids = 1))
        assertNotEquals(0, persist(nets = 1))
        assertNotEquals(0, persist(directions = 3))
        assertNotEquals(0, persist(fees = 1))
        assertNotEquals(0, persist(hasFees = 0))
    }

    /** One call can carry a whole history: more rows than SQLite binds variables. */
    @Test
    fun shouldStoreALongHistoryInOneRound() = runTest {
        val count = 1_200
        assertEquals(0, handler.onChangesetBegin(walletA))
        repeat(count) { addOutput(walletA, id(1_000 + it), 0) }
        assertEquals(0, handler.onChangesetEnd(walletA, true))
        assertEquals(count, handler.onLoadCoreHistoryForAccounting(walletA)?.size)

        val rows = Array(count) { Row(id(1_000 + it), net = it.toLong(), direction = 0) }
        assertEquals(0, account(walletA, *rows, markBackfilled = true))
        assertEquals(count.toLong(), db.storageCountsDao().countTransactionAccounting().first())
        assertEquals(1_199L, one(walletA, id(1_000 + 1_199))?.netAmount)

        // One list read takes them all, repeats included, each once.
        val txids = rows.map { it.txid }
        val read = db.transactionDao().getWalletTransactions(walletA, txids + txids.take(3))
        assertEquals(count, read.size)
        assertEquals((0L until count).toSet(), read.mapTo(HashSet()) { it.netAmount })
        assertTrue(db.transactionDao().getWalletTransactions(walletA, emptyList()).isEmpty())
    }

    // ── Backfill ──────────────────────────────────────────────────────

    @Test
    fun shouldCommitTheBackfillsRowsAndMarkerTogether() = runTest {
        record(walletA, txid)
        assertEquals(
            0,
            account(walletA, Row(txid, net = -60, direction = 1), markBackfilled = true),
        )

        assertEquals(-60L, history(walletA).single().netAmount)
        assertNull("backfilled", handler.onLoadCoreHistoryForAccounting(walletA))
        assertNotNull("the other wallet is not", handler.onLoadCoreHistoryForAccounting(walletB))
    }

    /** A failed backfill round leaves neither, so the next load offers it again. */
    @Test
    fun shouldOfferTheHistoryAgainWhenTheBackfillsRoundIsRolledBack() = runTest {
        record(walletA, txid, body = byteArrayOf(1, 2))
        val row = Row(txid, net = -60, direction = 1)
        assertEquals(0, account(walletA, row, markBackfilled = true, success = false))

        assertNull(history(walletA).single().netAmount)
        assertArrayEquals(
            byteArrayOf(1, 2),
            handler.onLoadCoreHistoryForAccounting(walletA)!!.single(),
        )

        assertEquals(0, account(walletA, row, markBackfilled = true))
        assertEquals(-60L, history(walletA).single().netAmount)
        assertNull(handler.onLoadCoreHistoryForAccounting(walletA))
    }

    @Test
    fun shouldOfferOnlyTheWalletsUnaccountedTransactionsStubsIncluded() {
        val other = id(70)
        val stub = id(71)
        record(walletA, txid, body = byteArrayOf(1, 2))
        record(walletA, other, body = byteArrayOf(7, 8, 9))
        record(walletB, id(72), body = byteArrayOf(5))
        assertEquals(0, account(walletA, Row(txid, net = 40, direction = 0)))
        assertEquals(0, handler.onChangesetBegin(walletA))
        addOutput(walletA, stub, 0)
        assertEquals(0, handler.onChangesetEnd(walletA, true))

        // The stub has no body yet: it crosses empty, which keeps Rust's
        // backfill open until the body arrives.
        val offered = handler.onLoadCoreHistoryForAccounting(walletA)!!.map { it.toHex() }.sorted()
        assertEquals(listOf("", "070809"), offered)

        assertEquals(
            0,
            account(walletA, Row(other, net = 1, direction = 0), Row(stub, net = 2, direction = 0)),
        )
        val rest = handler.onLoadCoreHistoryForAccounting(walletA)
        assertNotNull("Rust still has to record completion", rest)
        assertEquals(0, rest!!.size)
    }

    @Test
    fun shouldOfferNothingForAWalletTheStoreDoesNotHold() {
        assertNull(handler.onLoadCoreHistoryForAccounting(ByteArray(32) { 8 }))
    }

    /**
     * Rust fetches the funding transactions of what it was offered through
     * `onGetCoreTxRecord`. A read that fails must not look like "no such
     * transaction": the wallet's own input could then pass for a foreign one.
     */
    @Test
    fun shouldFailTheBackfillsReadsRatherThanReportAMiss() {
        record(walletA, txid)
        assertNull(handler.onGetCoreTxRecord(walletA, id(80)))
        assertNotNull(handler.onGetCoreTxRecord(walletA, txid))

        db.openHelper.writableDatabase.execSQL("ALTER TABLE transactions RENAME TO unreadable")

        assertThrows(Exception::class.java) { handler.onGetCoreTxRecord(walletA, txid) }
        assertThrows(Exception::class.java) { handler.onLoadCoreHistoryForAccounting(walletA) }
    }

    // ── Deletion ──────────────────────────────────────────────────────

    @Test
    fun shouldDeleteOnlyTheDepartingWalletsRows() = runTest {
        val onlyA = id(90)
        val coinOfA = id(91)
        record(walletA, txid)
        record(walletB, txid)
        record(walletA, onlyA)
        record(walletA, coinOfA)
        record(walletB, coinOfA, outputs = 0)
        assertEquals(
            0,
            account(walletA, Row(txid, net = -100, direction = 1), Row(onlyA, net = 3, direction = 0)),
        )
        assertEquals(
            0,
            account(
                walletB,
                Row(txid, net = 90, direction = 0),
                Row(coinOfA, net = 4, direction = 0),
            ),
        )

        handler.deleteWalletData(walletA)

        assertTrue(history(walletA).isEmpty())
        assertEquals(setOf(90L, 4L), history(walletB).mapTo(HashSet()) { it.netAmount })
        assertEquals(2L, db.storageCountsDao().countTransactionAccounting().first())
        assertNull("nothing else refers to it", db.transactionDao().getByTxid(onlyA))
    }

    // ── Upgrade ───────────────────────────────────────────────────────

    /**
     * A version-24 store holding one payment between two wallets, with the
     * receiver's values on the shared row. The upgrade copies them to
     * nobody: both sides read as unknown, the history is offered for each
     * wallet, and each backfill settles that wallet's own side. Opening the
     * database also validates the migrated tables against the entities.
     */
    @Test
    fun shouldOfferAnUpgradedStoresHistoryInsteadOfCopyingTheSharedValues() = runTest {
        db.close()
        createVersion24Store()
        use(DashDatabase.create(context))

        for (walletId in listOf(walletA, walletB)) {
            assertFalse(db.walletDao().getByWalletId(walletId)!!.transactionAccountingBackfilled)
            val entry = history(walletId).single()
            assertArrayEquals(txid, entry.record.txid)
            assertNull(entry.netAmount)
            assertNull(entry.direction)
            assertNull(entry.fee)
            assertArrayEquals(
                byteArrayOf(1, 2),
                handler.onLoadCoreHistoryForAccounting(walletId)!!.single(),
            )
        }

        assertEquals(
            0,
            account(walletA, Row(txid, net = -110, direction = 1, fee = 10), markBackfilled = true),
        )
        assertEquals(-110L, history(walletA).single().netAmount)
        assertNull("B waits for its own backfill", history(walletB).single().netAmount)
        assertEquals(0, account(walletB, Row(txid, net = 100, direction = 0), markBackfilled = true))
        assertEquals(100L, history(walletB).single().netAmount)
        assertNull(handler.onLoadCoreHistoryForAccounting(walletA))
        assertNull(handler.onLoadCoreHistoryForAccounting(walletB))
    }

    /** Built from the exported version-24 schema, as a released app left it. */
    private fun createVersion24Store() {
        val schema = JSONObject(
            File("schemas/org.dashfoundation.dashsdk.persistence.DashDatabase/24.json").readText(),
        ).getJSONObject("database")
        val file = context.getDatabasePath(DashDatabase.DATABASE_NAME)
        file.parentFile!!.mkdirs()
        SQLiteDatabase.openOrCreateDatabase(file, null).use { old ->
            val entities = schema.getJSONArray("entities")
            for (i in 0 until entities.length()) {
                val entity = entities.getJSONObject(i)
                val table = entity.getString("tableName")
                fun create(sql: String) = old.execSQL(sql.replace("\${TABLE_NAME}", table))
                create(entity.getString("createSql"))
                val indices = entity.optJSONArray("indices") ?: continue
                for (j in 0 until indices.length()) create(indices.getJSONObject(j).getString("createSql"))
            }
            val setup = schema.getJSONArray("setupQueries")
            for (i in 0 until setup.length()) old.execSQL(setup.getString(i))
            old.version = 24

            for (walletId in listOf(walletA, walletB)) {
                old.execSQL(
                    "INSERT INTO wallets (walletId, walletGroupId, birthHeight, syncedHeight, " +
                        "lastSynced, isImported, createdAt, lastUpdated) VALUES (?, x'', 0, 0, 0, 0, 0, 0)",
                    arrayOf(walletId),
                )
            }
            old.execSQL(
                "INSERT INTO transactions (txid, transactionData, context, blockHeight, " +
                    "blockTimestamp, blockPosition, hasBlockPosition, direction, transactionType, " +
                    "transactionTypeKind, netAmount, label, firstSeen, createdAt, lastUpdated) " +
                    "VALUES (?, x'0102', 2, 7, 0, 0, 0, 0, 'Standard', 0, 100, '', 5, 0, 0)",
                arrayOf(txid),
            )
            for ((vout, walletId) in listOf(walletA, walletB).withIndex()) {
                old.execSQL(
                    "INSERT INTO txos (outpoint, vout, amount, address, scriptPubKey, height, " +
                        "isCoinbase, isConfirmed, isInstantLocked, isLocked, isSpent, createdAt, " +
                        "lastUpdated, walletId, txid) " +
                        "VALUES (?, ?, 100, '', x'', 7, 0, 1, 0, 0, 0, 0, 0, ?, ?)",
                    arrayOf(makeOutpoint(txid, vout), vout, walletId, txid),
                )
            }
        }
    }

    private companion object {
        /** `AccountTypeTagFFI::IdentityRegistration`. */
        const val IDENTITY_REGISTRATION: Byte = 2
    }
}
