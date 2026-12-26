package org.dashfoundation.dashsdk.persistence

import android.content.Context
import android.database.sqlite.SQLiteDatabase
import androidx.room.Room
import androidx.test.core.app.ApplicationProvider
import java.io.File
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.ffi.NativePersistenceBridge
import org.dashfoundation.dashsdk.ffi.TrackedMasternodeData
import org.dashfoundation.dashsdk.persistence.entities.TrackedMasternodeEntity
import org.dashfoundation.dashsdk.wallet.PlatformWalletPersistenceCapabilities
import org.json.JSONObject
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * The masternodes a person tracks without owning them round-trip through
 * Room as the JNI trampolines exchange them, with the rules of Swift's
 * `persistTrackedMasternodes` and `loadTrackedMasternodes`: each write is the
 * whole set of one network and replaces the one stored, the other networks'
 * sets are left alone, and a network this build does not know fails. Checked
 * against the `PersistTrackedMasternodesFn` / `LoadTrackedMasternodesFn`
 * contract in `packages/rs-platform-wallet-ffi/src/persistence.rs`.
 */
@RunWith(RobolectricTestRunner::class)
class TrackedMasternodePersistenceTest {

    private lateinit var db: DashDatabase
    private lateinit var handler: PlatformWalletPersistenceHandler

    private class Row(val hash: Int, val label: String?, val addedAt: Long, val snapshot: String)

    @Before
    fun setUp() {
        db = DashDatabase.createInMemory(ApplicationProvider.getApplicationContext())
        handler = PlatformWalletPersistenceHandler(db, Dispatchers.Unconfined)
    }

    @After
    fun tearDown() {
        db.close()
    }

    private fun hash(fill: Int) = ByteArray(32) { fill.toByte() }

    /** One whole-set write for [network], as the trampoline delivers it. */
    private fun persist(network: String, vararg rows: Row): Int = handler.onPersistTrackedMasternodes(
        network,
        rows.fold(ByteArray(0)) { packed, row -> packed + hash(row.hash) },
        Array(rows.size) { rows[it].label },
        LongArray(rows.size) { rows[it].addedAt },
        Array(rows.size) { rows[it].snapshot },
    )

    private fun loaded(network: String): List<TrackedMasternodeData> =
        handler.onLoadTrackedMasternodes(network).toList()

    @Test
    fun shouldDeclareTheCapabilityAndMirrorItInTheDiagnostics() {
        val bit = NativePersistenceBridge.CAPABILITY_TRACKED_MASTERNODES
        assertEquals(1L shl 10, bit)
        assertEquals(bit, handler.persistenceCapabilitiesBits() and bit)
        assertEquals(bit, PlatformWalletPersistenceCapabilities.TRACKED_MASTERNODES)
        // A bridge that overrides nothing declares nothing.
        assertEquals(0L, object : NativePersistenceBridge() {}.persistenceCapabilitiesBits() and bit)
    }

    @Test
    fun shouldStoreTheSetAndHandItBackAsStoredInTrackedOrder() {
        assertEquals(
            0,
            persist(
                "testnet",
                Row(2, "second", 200, "{\"v\":1,\"n\":2}"),
                Row(1, null, 100, "{\"v\":1,\"n\":1}"),
            ),
        )

        val rows = loaded("testnet")
        assertEquals(listOf(100L, 200L), rows.map { it.addedAt })
        assertArrayEquals(hash(1), rows[0].proTxHash)
        assertNull(rows[0].label)
        assertEquals("{\"v\":1,\"n\":1}", rows[0].snapshotJson)
        assertArrayEquals(hash(2), rows[1].proTxHash)
        assertEquals("second", rows[1].label)
        assertEquals("{\"v\":1,\"n\":2}", rows[1].snapshotJson)
    }

    /** Unix seconds are a `u64` bit pattern: the top bit survives. */
    @Test
    fun shouldKeepTheTrackedAtBitPattern() {
        assertEquals(0, persist("testnet", Row(1, null, -1L, "{}")))
        assertEquals(-1L, loaded("testnet").single().addedAt)
    }

    @Test
    fun shouldReplaceTheWholeSetOfTheNetworkOnEachWrite() {
        assertEquals(0, persist("testnet", Row(1, "a", 100, "{}"), Row(2, "b", 200, "{}")))
        // The next write is the set after one was untracked, one renamed and one added.
        assertEquals(0, persist("testnet", Row(2, "renamed", 200, "{\"r\":1}"), Row(3, null, 300, "{}")))

        val rows = loaded("testnet")
        assertEquals(2, rows.size)
        assertArrayEquals(hash(2), rows[0].proTxHash)
        assertEquals("renamed", rows[0].label)
        assertEquals("{\"r\":1}", rows[0].snapshotJson)
        assertArrayEquals(hash(3), rows[1].proTxHash)

        // An empty set clears the network.
        assertEquals(0, persist("testnet"))
        assertTrue(loaded("testnet").isEmpty())
    }

    @Test
    fun shouldKeepEachNetworksSetApart() = runTest {
        assertEquals(0, persist("testnet", Row(1, "testnet node", 100, "{}")))
        // The same proTxHash may be tracked on another network.
        assertEquals(0, persist("mainnet", Row(1, "mainnet node", 150, "{}"), Row(4, null, 160, "{}")))
        assertEquals(0, persist("devnet", Row(5, null, 170, "{}")))

        assertEquals(listOf("testnet node"), loaded("testnet").map { it.label })
        assertEquals(listOf("mainnet node", null), loaded("mainnet").map { it.label })
        assertTrue(loaded("regtest").isEmpty())

        // Clearing one network leaves the others.
        assertEquals(0, persist("mainnet"))
        assertTrue(loaded("mainnet").isEmpty())
        assertEquals(1, loaded("testnet").size)
        assertEquals(1, loaded("devnet").size)
        assertEquals(
            listOf(1, 2),
            listOf(1, 2).filter { db.trackedMasternodeDao().byNetwork(it).isNotEmpty() },
        )
    }

    @Test
    fun shouldFailAWriteItCannotFileAndLeaveTheStoredSet() {
        assertEquals(0, persist("testnet", Row(1, "kept", 100, "{}")))

        // A network this build does not know: never filed under another one.
        assertNotEquals(0, persist("signet", Row(9, null, 1, "{}")))
        // Arrays that do not describe the same rows.
        assertNotEquals(
            0,
            handler.onPersistTrackedMasternodes("testnet", ByteArray(31), arrayOf(null), longArrayOf(1), arrayOf("{}")),
        )
        assertNotEquals(
            0,
            handler.onPersistTrackedMasternodes("testnet", hash(9), arrayOf(), longArrayOf(1), arrayOf("{}")),
        )
        assertNotEquals(
            0,
            handler.onPersistTrackedMasternodes("testnet", hash(9), arrayOf(null), longArrayOf(1), arrayOf()),
        )

        assertEquals(listOf("kept"), loaded("testnet").map { it.label })
    }

    /** A failed load throws: an empty answer would read as nothing tracked. */
    @Test
    fun shouldFailTheLoadOfAnUnknownNetwork() {
        assertThrows(IllegalArgumentException::class.java) { handler.onLoadTrackedMasternodes("signet") }
    }

    @Test
    fun shouldLeaveOutAStoredRowWhoseHashNamesNoMasternode() = runTest {
        db.trackedMasternodeDao().insertAll(
            listOf(
                TrackedMasternodeEntity(1, ByteArray(31), null, 50, "{}"),
                TrackedMasternodeEntity(1, hash(1), "good", 100, "{}"),
            ),
        )
        assertEquals(listOf("good"), loaded("testnet").map { it.label })
    }

    /** The write belongs to no wallet: a wallet's rolled-back round does not undo it. */
    @Test
    fun shouldCommitOutsideAnyWalletRound() {
        val walletId = ByteArray(32) { 42 }
        assertEquals(0, handler.onChangesetBegin(walletId))
        assertEquals(0, persist("testnet", Row(1, "tracked mid-round", 100, "{}")))
        assertEquals(listOf("tracked mid-round"), loaded("testnet").map { it.label })
        assertEquals(0, handler.onChangesetEnd(walletId, false))
        assertEquals(listOf("tracked mid-round"), loaded("testnet").map { it.label })
    }

    /** What a restart reads: another handler on the same store. */
    @Test
    fun shouldHandTheSetToAHandlerBuiltLaterOnTheSameStore() {
        assertEquals(0, persist("testnet", Row(7, "restart", 100, "{\"v\":1}")))
        val later = PlatformWalletPersistenceHandler(db, Dispatchers.Unconfined)
        val row = later.onLoadTrackedMasternodes("testnet").single()
        assertArrayEquals(hash(7), row.proTxHash)
        assertEquals("restart", row.label)
        assertEquals("{\"v\":1}", row.snapshotJson)
    }

    /**
     * A version 28 store, built from its exported schema, opens at the
     * current version with an empty tracked-masternode table that takes a set.
     * Version 29 adds that table; the step after it only adds tables. Room
     * checks the migrated schema against the current version when it opens.
     * `DashDatabaseMigrationTest` covers the 28 to 29 step alone on a device.
     */
    @Test
    fun shouldOpenAVersion28StoreWithAnEmptyTrackedMasternodeTable() = runTest {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val file = File.createTempFile("version28", ".db").also { it.delete() }
        val walletId = ByteArray(32) { 3 }
        try {
            SQLiteDatabase.openOrCreateDatabase(file, null).use { old ->
                val schema = JSONObject(
                    File("schemas/${DashDatabase::class.java.name}/28.json").readText(),
                ).getJSONObject("database")
                val entities = schema.getJSONArray("entities")
                for (i in 0 until entities.length()) {
                    val entity = entities.getJSONObject(i)
                    val table = entity.getString("tableName")
                    val indices = entity.optJSONArray("indices")
                    val statements = listOf(entity.getString("createSql")) +
                        List(indices?.length() ?: 0) { indices!!.getJSONObject(it).getString("createSql") }
                    for (sql in statements) old.execSQL(sql.replace("\${TABLE_NAME}", table))
                }
                val setup = schema.getJSONArray("setupQueries")
                for (i in 0 until setup.length()) old.execSQL(setup.getString(i))
                old.execSQL(
                    "INSERT INTO wallet_manager_metadata (networkRaw, combinedSyncHeight, walletCount, " +
                        "createdAt, lastUpdated) VALUES (1, 7, 2, 5, 6)",
                )
                old.execSQL(
                    "INSERT INTO platform_p2pqkh_addresses (walletId, accountIndex, keyClass, keyType, " +
                        "addressIndex, addressHash, isUsed, createdAtMillis, lastUpdatedMillis) " +
                        "VALUES (?, 0, 0, 12, 0, ?, 1, 1, 1)",
                    arrayOf(walletId, ByteArray(32) { 9 }),
                )
                old.version = 28
            }

            val migrated = Room.databaseBuilder(context, DashDatabase::class.java, file.absolutePath)
                .allowMainThreadQueries()
                .addMigrations(DashDatabase.MIGRATION_28_29, DashDatabase.MIGRATION_29_30)
                .build()
            try {
                assertEquals(30, migrated.openHelper.readableDatabase.version)
                // What the store held is still there.
                assertEquals(1, migrated.platformP2pqkhAddressDao().byWallet(walletId).size)
                // The new table is empty and takes a set.
                val reader = PlatformWalletPersistenceHandler(migrated, Dispatchers.Unconfined)
                assertTrue(reader.onLoadTrackedMasternodes("testnet").isEmpty())
                assertEquals(
                    0,
                    reader.onPersistTrackedMasternodes(
                        "testnet", hash(1), arrayOf("after migration"), longArrayOf(100), arrayOf("{}"),
                    ),
                )
                assertEquals("after migration", reader.onLoadTrackedMasternodes("testnet").single().label)
            } finally {
                migrated.close()
            }
        } finally {
            for (suffix in listOf("", "-wal", "-shm", "-journal")) File(file.absolutePath + suffix).delete()
        }
    }
}
