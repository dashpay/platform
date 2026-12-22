package org.dashfoundation.dashsdk.persistence

import android.content.Context
import android.database.sqlite.SQLiteException
import androidx.room.Room
import androidx.sqlite.db.SupportSQLiteDatabase
import androidx.sqlite.db.SupportSQLiteOpenHelper
import androidx.sqlite.db.SupportSQLiteStatement
import androidx.sqlite.db.framework.FrameworkSQLiteOpenHelperFactory
import androidx.test.core.app.ApplicationProvider
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.ffi.NativePendingOperationStoreBridge.Companion.GATE_HELD
import org.dashfoundation.dashsdk.ffi.NativePendingOperationStoreBridge.Companion.INTENT_HELD
import org.dashfoundation.dashsdk.ffi.NativePendingOperationStoreBridge.Companion.NOT_FOUND
import org.dashfoundation.dashsdk.ffi.NativePendingOperationStoreBridge.Companion.OK
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * [PendingOperationRowStore] over an in-memory [DashDatabase]: what Rust's
 * store callbacks must find in Room. Rust's own check of a host store runs
 * against the same class on a device (`PendingOperationStoreConformanceTest`).
 */
@RunWith(RobolectricTestRunner::class)
class PendingOperationRowStoreTest {

    private lateinit var db: DashDatabase
    private lateinit var store: PendingOperationRowStore

    private val walletA = ByteArray(32) { 0xA1.toByte() }
    private val walletB = ByteArray(32) { 0xB2.toByte() }

    @Before
    fun setUp() {
        db = DashDatabase.createInMemory(ApplicationProvider.getApplicationContext())
        store = newStore(Network.TESTNET).also { it.activate() }
    }

    @After
    fun tearDown() {
        db.close()
    }

    private fun newStore(network: Network, database: DashDatabase = db) =
        PendingOperationRowStore(database, network, Dispatchers.Unconfined)

    private fun id(n: Int) = ByteArray(16) { n.toByte() }

    private fun key(n: Int) = byteArrayOf(0x70, n.toByte())

    private fun body(n: Int) = byteArrayOf(0x0B, n.toByte(), 0x0D)

    private class Insert(val answer: Int, val holder: ByteArray, val gateIndex: Int)

    @Suppress("LongParameterList")
    private fun PendingOperationRowStore.insert(
        n: Int,
        wallet: ByteArray = walletA,
        intent: String = "intent-$n",
        open: Boolean = true,
        gates: List<ByteArray> = emptyList(),
        body: ByteArray = body(n),
    ): Insert {
        val out = ByteArray(20)
        val answer = onInsert(
            id(n), wallet, intent, open, 1_000L + n, !open, if (open) 0 else 2_000L + n,
            gates.toTypedArray(), body, out,
        )
        val index = ((out[16].toInt() and 0xFF) shl 24) or ((out[17].toInt() and 0xFF) shl 16) or
            ((out[18].toInt() and 0xFF) shl 8) or (out[19].toInt() and 0xFF)
        return Insert(answer, out.copyOf(16), index)
    }

    @Suppress("LongParameterList")
    private fun PendingOperationRowStore.put(
        n: Int,
        wallet: ByteArray = walletA,
        intent: String = "intent-$n",
        open: Boolean = true,
        gates: List<ByteArray> = emptyList(),
        body: ByteArray = body(n),
    ): Int = onPut(
        id(n), wallet, intent, open, 1_000L + n, !open, if (open) 0 else 2_000L + n,
        gates.toTypedArray(), body,
    )

    @Test
    fun shouldStoreARowAndReturnItsBodyUntouched() = runTest {
        assertEquals(OK, store.insert(1, gates = listOf(key(1), key(2))).answer)

        assertArrayEquals(body(1), store.onGet(id(1)))
        val row = db.pendingOperationDao().getAll().single()
        assertArrayEquals(id(1), row.operationId)
        assertEquals(Network.TESTNET.ffiValue, row.networkRaw)
        assertArrayEquals(walletA, row.walletId)
        assertEquals("intent-1", row.intentKey)
        assertTrue(row.isOpen)
        assertEquals(1_001L, row.createdAt)
        assertNull(row.closedAt)
        assertEquals(listOf(key(1).toList(), key(2).toList()), db.pendingOperationDao().gateKeys(id(1)).map { it.toList() })
    }

    @Test
    fun shouldRefuseARowWhoseIntentAnOpenRowOfTheWalletHolds() = runTest {
        assertEquals(OK, store.insert(1, intent = "top-up").answer)

        val refused = store.insert(2, intent = "top-up")

        assertEquals(INTENT_HELD, refused.answer)
        assertArrayEquals(id(1), refused.holder)
        assertNull(store.onGet(id(2)))
        // Another wallet may hold the same intent.
        assertEquals(OK, store.insert(3, wallet = walletB, intent = "top-up").answer)
    }

    @Test
    fun shouldRefuseARowWhoseGateAnOpenRowOfTheWalletHoldsAndSayWhichOne() = runTest {
        assertEquals(OK, store.insert(1, gates = listOf(key(7), key(8))).answer)

        val refused = store.insert(2, gates = listOf(key(5), key(6), key(8), key(7)))

        // The first held key in the new row's own order.
        assertEquals(GATE_HELD, refused.answer)
        assertArrayEquals(id(1), refused.holder)
        assertEquals(2, refused.gateIndex)
        assertNull(store.onGet(id(2)))
        assertEquals(OK, store.insert(3, wallet = walletB, gates = listOf(key(8))).answer)
    }

    @Test
    fun shouldReportTheIntentBeforeAGate() = runTest {
        assertEquals(OK, store.insert(1, intent = "same", gates = listOf(key(1))).answer)

        assertEquals(INTENT_HELD, store.insert(2, intent = "same", gates = listOf(key(1))).answer)
    }

    @Test
    fun shouldLetAClosedRowHoldNothing() = runTest {
        assertEquals(OK, store.insert(1, intent = "same", open = false).answer)

        assertEquals(OK, store.insert(2, intent = "same").answer)
    }

    @Test
    fun shouldFreeAnIntentAndItsGatesWhenARowIsClosed() = runTest {
        assertEquals(OK, store.insert(1, intent = "same", gates = listOf(key(1))).answer)
        assertEquals(GATE_HELD, store.insert(2, gates = listOf(key(1))).answer)

        // Rust closes a row by replacing it: closed, with no gate keys.
        assertEquals(OK, store.put(1, intent = "same", open = false, body = body(9)))

        assertArrayEquals(body(9), store.onGet(id(1)))
        assertEquals(emptyList<ByteArray>(), db.pendingOperationDao().gateKeys(id(1)))
        val row = db.pendingOperationDao().getAll().single()
        assertFalse(row.isOpen)
        assertEquals(2_001L, row.closedAt)
        assertEquals(OK, store.insert(2, intent = "same", gates = listOf(key(1))).answer)
    }

    @Test
    fun shouldKeepTheGatesOfARowReplacedWithTheSameKeys() = runTest {
        assertEquals(OK, store.insert(1, gates = listOf(key(1), key(2))).answer)
        val before = db.openHelper.readableDatabase
            .query("SELECT id FROM pending_operation_gates ORDER BY id").use { c ->
                buildList { while (c.moveToNext()) add(c.getLong(0)) }
            }

        assertEquals(OK, store.put(1, gates = listOf(key(1), key(2)), body = body(5)))

        val after = db.openHelper.readableDatabase
            .query("SELECT id FROM pending_operation_gates ORDER BY id").use { c ->
                buildList { while (c.moveToNext()) add(c.getLong(0)) }
            }
        assertEquals("gate rows were not rewritten", before, after)
        assertArrayEquals(body(5), store.onGet(id(1)))
    }

    @Test
    fun shouldNeverMoveARowToAnotherWallet() = runTest {
        assertEquals(OK, store.insert(1).answer)

        assertEquals(OK, store.put(1, wallet = walletB))

        assertArrayEquals(walletA, db.pendingOperationDao().getAll().single().walletId)
    }

    @Test
    fun shouldSayWhenThereIsNoRowWithAnId() = runTest {
        assertEquals(NOT_FOUND, store.put(1))
        assertEquals(NOT_FOUND, store.onDelete(id(1)))
        assertNull(store.onGet(id(1)))
        assertEquals(0, db.pendingOperationDao().getAll().size)
    }

    @Test
    fun shouldDeleteARowWithItsGates() = runTest {
        assertEquals(OK, store.insert(1, gates = listOf(key(1))).answer)

        assertEquals(OK, store.onDelete(id(1)))

        assertNull(store.onGet(id(1)))
        assertEquals(emptyList<ByteArray>(), db.pendingOperationDao().gateKeys(id(1)))
        assertEquals(OK, store.insert(2, gates = listOf(key(1))).answer)
    }

    @Test
    fun shouldListByWalletAllAndOpenOnly() = runTest {
        store.insert(1)
        store.insert(2, open = false)
        store.insert(3, wallet = walletB)

        fun bodies(wallet: ByteArray?, openOnly: Boolean) =
            store.onList(wallet, openOnly).map { it.toList() }.toSet()

        assertEquals(setOf(body(1).toList(), body(2).toList()), bodies(walletA, false))
        assertEquals(setOf(body(1).toList()), bodies(walletA, true))
        assertEquals(setOf(body(1).toList(), body(2).toList(), body(3).toList()), bodies(null, false))
        assertEquals(setOf(body(1).toList(), body(3).toList()), bodies(null, true))
    }

    @Test
    fun shouldPurgeOneWalletAndSayHowManyRowsItHad() = runTest {
        store.insert(1, gates = listOf(key(1)))
        store.insert(2, open = false)
        store.insert(3, wallet = walletB)

        assertEquals(2L, store.onPurgeWallet(walletA))
        assertEquals(0L, store.onPurgeWallet(walletA))

        assertEquals(listOf(body(3).toList()), store.onList(null, false).map { it.toList() })
        assertEquals(emptyList<ByteArray>(), db.pendingOperationDao().gateKeys(id(1)))
    }

    @Test
    fun shouldHideTheRowsOfAnotherNetworkFromEveryCall() = runTest {
        val mainnet = newStore(Network.MAINNET).also { it.activate() }
        assertEquals(OK, mainnet.insert(1, intent = "same", gates = listOf(key(1))).answer)

        // Listing every wallet answers this network only: what Rust does
        // first with that list is to delete the rows it never dispatched.
        assertEquals(0, store.onList(null, false).size)
        assertEquals(0, store.onList(walletA, false).size)
        assertNull(store.onGet(id(1)))
        assertEquals(NOT_FOUND, store.put(1))
        assertEquals(NOT_FOUND, store.onDelete(id(1)))
        assertEquals(0L, store.onPurgeWallet(walletA))
        // Its intent and its gate are not held on this network.
        assertEquals(OK, store.insert(2, intent = "same", gates = listOf(key(1))).answer)

        assertArrayEquals(body(1), mainnet.onGet(id(1)))
        assertEquals(1, mainnet.onList(null, false).size)
    }

    @Test
    fun shouldThrowOnAnIdThatIsStoredAndKeepTheOldBody() = runTest {
        assertEquals(OK, store.insert(1).answer)

        assertThrows(Exception::class.java) { store.insert(1, intent = "another", body = body(9)) }

        assertArrayEquals(body(1), store.onGet(id(1)))
        assertEquals("intent-1", db.pendingOperationDao().getAll().single().intentKey)
    }

    @Test
    fun shouldStoreNothingWhenAWriteFails() = runTest {
        val faults = FailingStatements("INSERT OR ABORT INTO `pending_operation_gates`")
        db.close()
        db = Room.inMemoryDatabaseBuilder(
            ApplicationProvider.getApplicationContext<Context>(),
            DashDatabase::class.java,
        ).allowMainThreadQueries().openHelperFactory(faults).build()
        store = newStore(Network.TESTNET).also { it.activate() }
        faults.armed = true

        // The row itself is written before its gates: the failure of the
        // gates must take the row back with it.
        assertThrows(SQLiteException::class.java) { store.insert(1, gates = listOf(key(1))) }

        faults.armed = false
        assertNull(store.onGet(id(1)))
        assertEquals(0, db.pendingOperationDao().getAll().size)
    }

    @Test
    fun shouldAnswerOnlyWhileItIsActive() = runTest {
        val built = newStore(Network.MAINNET)
        assertFalse(built.isActive)
        assertThrows(IllegalStateException::class.java) { built.onList(null, false) }
        assertThrows(IllegalStateException::class.java) { built.insert(1) }

        built.activate()
        assertEquals(OK, built.insert(1).answer)

        built.retire()
        assertFalse(built.isActive)
        assertThrows(IllegalStateException::class.java) { built.onGet(id(1)) }
        assertThrows(IllegalStateException::class.java) { built.onDelete(id(1)) }
        assertThrows(IllegalStateException::class.java) { built.onPurgeWallet(walletA) }
        assertThrows(IllegalStateException::class.java) { built.put(1) }
        // The row it wrote stays for the next store of the network.
        assertEquals(1, db.pendingOperationDao().getAll().size)
    }

    @Test
    fun shouldRetireTheStoreItReplacesForTheSameNetwork() = runTest {
        val next = newStore(Network.TESTNET)

        // Built is not enough: a manager that was refused never activates.
        assertTrue(store.isActive)
        next.activate()

        assertFalse(store.isActive)
        assertTrue(next.isActive)
        assertThrows(IllegalStateException::class.java) { store.onList(null, false) }

        // A retired store does not evict the store that replaced it.
        store.retire()
        assertTrue(next.isActive)
        assertEquals(OK, next.insert(1).answer)
        assertSame(next, db.pendingOperationStoreOwners[Network.TESTNET.ffiValue])
    }

    @Test
    fun shouldLeaveTheStoreOfAnotherNetworkAlone() = runTest {
        val mainnet = newStore(Network.MAINNET)

        mainnet.activate()

        assertTrue(store.isActive)
        assertTrue(mainnet.isActive)
        mainnet.retire()
        assertTrue(store.isActive)
        assertNull(db.pendingOperationStoreOwners[Network.MAINNET.ffiValue])
    }

    @Test
    fun shouldNotSyncAWriteAheadLogAnInMemoryDatabaseDoesNotHave() = runTest {
        store.insert(1)
        store.put(1, body = body(2))
        store.onDelete(id(1))

        assertEquals(0L, store.walSyncCount)
        assertEquals(0L, store.failedWalSyncCount)
    }
}

/** Fails the compilation of one statement while [armed], as a full disk would fail its write. */
private class FailingStatements(private val failingSqlPrefix: String) : SupportSQLiteOpenHelper.Factory {
    private val real = FrameworkSQLiteOpenHelperFactory()

    var armed: Boolean = false

    override fun create(configuration: SupportSQLiteOpenHelper.Configuration): SupportSQLiteOpenHelper =
        Helper(real.create(configuration))

    private inner class Helper(private val delegate: SupportSQLiteOpenHelper) : SupportSQLiteOpenHelper by delegate {
        override val writableDatabase: SupportSQLiteDatabase get() = Db(delegate.writableDatabase)
        override val readableDatabase: SupportSQLiteDatabase get() = Db(delegate.readableDatabase)
    }

    private inner class Db(private val delegate: SupportSQLiteDatabase) : SupportSQLiteDatabase by delegate {
        override fun compileStatement(sql: String): SupportSQLiteStatement =
            if (armed && sql.startsWith(failingSqlPrefix)) throw SQLiteException("injected write failure")
            else delegate.compileStatement(sql)
    }
}
