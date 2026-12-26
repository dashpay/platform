package org.dashfoundation.dashsdk.persistence

import android.content.Context
import android.database.sqlite.SQLiteConstraintException
import android.database.sqlite.SQLiteDatabase
import androidx.room.Room
import androidx.test.core.app.ApplicationProvider
import java.io.File
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.ffi.NativePersistenceBridge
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
 * The Platform addresses an external Platform-address funding pays
 * (`TrackedAssetLock::platform_address_recipients`), which Rust hands to the
 * host through `onPersistAssetLockPlatformAddressRecipients` /
 * `onLoadAssetLockPlatformAddressRecipients` and which lets this store attest
 * `ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS` (dashpay/platform#5824): a resume
 * after a restart pays the recorded addresses and never this wallet. Checked
 * against the `PersistAssetLockPlatformAddressRecipientsFn` /
 * `LoadAssetLockPlatformAddressRecipientsFn` contract in
 * `packages/rs-platform-wallet-ffi/src/persistence.rs` and the SQLite store's
 * `schema::asset_locks` (`rs-platform-wallet-storage`).
 */
@RunWith(RobolectricTestRunner::class)
class AssetLockPlatformAddressRecipientsPersistenceTest {

    private lateinit var db: DashDatabase
    private lateinit var handler: PlatformWalletPersistenceHandler

    private val walletId = ByteArray(32) { 1 }
    private val otherWalletId = ByteArray(32) { 9 }

    /** Opaque to the store: bytes that are no text, zeros at both ends included. */
    private val recipients = ByteArray(300) { (it * 7).toByte() }.also { it[299] = 0 }
    private val otherRecipients = recipients.copyOf().also { it[150] = (it[150] + 1).toByte() }

    @Before
    fun setUp() {
        db = DashDatabase.createInMemory(ApplicationProvider.getApplicationContext())
        handler = PlatformWalletPersistenceHandler(db, Dispatchers.Unconfined)
    }

    @After
    fun tearDown() {
        db.close()
    }

    private fun outpoint(seed: Int) = makeOutpoint(ByteArray(32) { seed.toByte() }, 0)

    /** A Platform-address lock (funding type 4) at [status]. */
    private fun upsert(
        outPoint: ByteArray,
        status: Int = 1,
        into: PlatformWalletPersistenceHandler = handler,
    ): Int = into.onPersistAssetLockUpsert(
        walletId = walletId,
        outPoint = outPoint,
        transactionBytes = ByteArray(20) { 41 },
        accountIndex = 0,
        fundingType = 4,
        identityIndex = 0,
        amountDuffs = 100_000,
        status = status.toByte(),
        proofBytes = null,
    )

    /** One committed round: [body] runs between the begin and end callbacks. */
    private fun round(into: PlatformWalletPersistenceHandler = handler, body: () -> Unit): Int {
        into.onChangesetBegin(walletId)
        body()
        return into.onChangesetEnd(walletId, success = true)
    }

    /** One round: the lock at [status], then its recipients, as Rust sends them. */
    private fun storeLockWithRecipients(
        outPoint: ByteArray,
        status: Int,
        record: ByteArray = recipients,
        into: PlatformWalletPersistenceHandler = handler,
    ): Int = round(into) {
        upsert(outPoint, status, into)
        into.onPersistAssetLockPlatformAddressRecipients(walletId, outPoint, record)
    }

    private suspend fun row(outPoint: ByteArray) =
        requireNotNull(db.assetLockDao().getByOutPointHex(encodeOutPointHex(outPoint)))

    private fun load(outPoint: ByteArray): ByteArray? =
        handler.onLoadAssetLockPlatformAddressRecipients(walletId, outPoint)

    @Test
    fun shouldAttestThePlatformAddressRecipientsCapability() {
        val bit = NativePersistenceBridge.CAPABILITY_ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS
        assertEquals(0x80000L, bit)
        assertEquals(bit, handler.persistenceCapabilitiesBits() and bit)
        // Native accepts it only from a store whose rounds are atomic.
        assertTrue(
            PlatformWalletPersistenceCapabilities(1, handler.persistenceCapabilitiesBits()).contains(
                PlatformWalletPersistenceCapabilities.ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS or
                    PlatformWalletPersistenceCapabilities.ATOMIC_CHANGESETS,
            ),
        )
    }

    /** What a restart does: the store is closed and opened again from its file. */
    @Test
    fun shouldLoadTheRecipientsByteForByteAfterTheStoreIsReopened() {
        val file = File.createTempFile("recipients", ".db").also { it.delete() }
        fun open() = Room.databaseBuilder(
            ApplicationProvider.getApplicationContext(),
            DashDatabase::class.java,
            file.absolutePath,
        ).allowMainThreadQueries().build()
        val longest = ByteArray(NativePersistenceBridge.ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS_MAX_SIZE) {
            (it % 251).toByte()
        }
        val records = mapOf(1 to recipients, 2 to byteArrayOf(1), 3 to longest)
        try {
            open().also { first ->
                val writer = PlatformWalletPersistenceHandler(first, Dispatchers.Unconfined)
                for ((seed, record) in records) {
                    assertEquals(0, storeLockWithRecipients(outpoint(seed), 0, record, writer))
                }
                assertEquals(0, round(writer) { upsert(outpoint(4), into = writer) })
            }.close()

            open().also { second ->
                val reader = PlatformWalletPersistenceHandler(second, Dispatchers.Unconfined)
                for ((seed, record) in records) {
                    assertArrayEquals(
                        record,
                        reader.onLoadAssetLockPlatformAddressRecipients(walletId, outpoint(seed)),
                    )
                }
                assertNull(
                    "a lock without recipients loads as none",
                    reader.onLoadAssetLockPlatformAddressRecipients(walletId, outpoint(4)),
                )
            }.close()
        } finally {
            for (suffix in listOf("", "-wal", "-shm")) File(file.absolutePath + suffix).delete()
        }
    }

    /**
     * A version 27 store, built from its exported schema, opens at the
     * current version with its locks as they were, none of them recording
     * recipients, and under the same triggers a new store has. Version 28
     * adds the recipients column; the steps after it only add tables. Room
     * checks the migrated schema against the current version when it opens.
     * `DashDatabaseMigrationTest` covers the 27 to 28 step alone on a device.
     */
    @Test
    fun shouldKeepTheLocksOfAVersion27StoreAndRecordNoRecipientsForThem() = runTest {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val file = File.createTempFile("version27", ".db").also { it.delete() }
        val op = outpoint(20)
        val hex = encodeOutPointHex(op)
        val identity = ByteArray(32) { 0x0C }
        try {
            SQLiteDatabase.openOrCreateDatabase(file, null).use { old ->
                val schema = JSONObject(
                    File("schemas/${DashDatabase::class.java.name}/27.json").readText(),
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
                    "INSERT INTO asset_locks (outPointHex, walletId, transactionBytes, fundingTypeRaw, " +
                        "identityIndexRaw, accountIndexRaw, amountDuffs, statusRaw, identityRecipientId, " +
                        "createdAt, updatedAt) VALUES (?, ?, x'0102', 4, 0, 3, 100000, 1, ?, 5, 6)",
                    arrayOf(hex, walletId, identity),
                )
                old.version = 27
            }

            val migrated = Room.databaseBuilder(context, DashDatabase::class.java, file.absolutePath)
                .allowMainThreadQueries()
                .addMigrations(
                    DashDatabase.MIGRATION_27_28,
                    DashDatabase.MIGRATION_28_29,
                    DashDatabase.MIGRATION_29_30,
                )
                .build()
            try {
                val lock = requireNotNull(migrated.assetLockDao().getByOutPointHex(hex))
                assertEquals(30, migrated.openHelper.readableDatabase.version)
                assertArrayEquals(walletId, lock.walletId)
                assertArrayEquals(byteArrayOf(1, 2), lock.transactionBytes)
                assertEquals(
                    listOf(4L, 3L, 100_000L, 1L, 5L, 6L),
                    listOf(
                        lock.fundingTypeRaw.toLong(),
                        lock.accountIndexRaw.toLong(),
                        lock.amountDuffs,
                        lock.statusRaw.toLong(),
                        lock.createdAt.time,
                        lock.updatedAt.time,
                    ),
                )
                assertArrayEquals(identity, lock.identityRecipientId)
                val reader = PlatformWalletPersistenceHandler(migrated, Dispatchers.Unconfined)
                assertNull(reader.onLoadAssetLockPlatformAddressRecipients(walletId, op))

                assertEquals(1, migrated.assetLockDao().setPlatformAddressRecipients(hex, recipients))
                for (refused in listOf(otherRecipients, ByteArray(0))) {
                    assertThrows(SQLiteConstraintException::class.java) {
                        runBlocking { migrated.assetLockDao().setPlatformAddressRecipients(hex, refused) }
                    }
                }
            } finally {
                migrated.close()
            }
        } finally {
            for (suffix in listOf("", "-wal", "-shm", "-journal")) File(file.absolutePath + suffix).delete()
        }
    }

    @Test
    fun shouldLoadNoRecipientsForALockThatHasNone() {
        val op = outpoint(5)
        round { upsert(op) }
        assertNull(load(op))
    }

    @Test
    fun shouldFailTheLoadWhenTheLockIsNotStored() {
        val stored = outpoint(6)
        storeLockWithRecipients(stored, status = 1)

        // No such lock: not evidence that it pays this wallet.
        assertThrows(IllegalStateException::class.java) { load(outpoint(7)) }
        // The lock of another wallet is not this wallet's lock.
        assertThrows(IllegalStateException::class.java) {
            handler.onLoadAssetLockPlatformAddressRecipients(otherWalletId, stored)
        }
        assertThrows(IllegalArgumentException::class.java) { load(ByteArray(35)) }
    }

    @Test
    fun shouldKeepTheRecipientsThroughLaterUpsertsAndOnTheTerminalRow() = runTest {
        val op = outpoint(8)
        storeLockWithRecipients(op, status = 0)
        // Rust re-sends the recipients with every upsert of the lock.
        for (status in listOf(1, 2, 3)) {
            assertEquals(0, storeLockWithRecipients(op, status))
            assertEquals(status, row(op).statusRaw)
            assertArrayEquals(recipients, load(op))
        }
        // A status upsert that arrives without them keeps them too.
        assertEquals(0, round { upsert(op, status = 4) })
        assertEquals(4, row(op).statusRaw)
        assertArrayEquals(recipients, load(op))
    }

    /**
     * Refused before the snapshot's upsert writes anything: a stale snapshot
     * reporting the live lock consumed must not take a payment out of
     * recovery.
     */
    @Test
    fun shouldRefuseDifferentRecipientsForALiveLockAndRollTheRoundBack() = runTest {
        val op = outpoint(9)
        storeLockWithRecipients(op, status = 1)

        for (status in listOf(2, 4)) {
            assertNotEquals(0, storeLockWithRecipients(op, status, otherRecipients))
            assertArrayEquals("recorded recipients never change", recipients, load(op))
            assertEquals("the round's status upsert rolled back with it", 1, row(op).statusRaw)
        }
    }

    /**
     * A consumed lock pays no one again, so a snapshot naming others is stale:
     * skipped whole, as the SQLite store skips it, instead of failing the
     * round.
     */
    @Test
    fun shouldKeepTheRecipientsOfAConsumedLockAgainstAStaleSnapshot() = runTest {
        val op = outpoint(10)
        storeLockWithRecipients(op, status = 4)

        assertEquals(0, storeLockWithRecipients(op, status = 6, record = otherRecipients))

        assertArrayEquals(recipients, load(op))
        assertEquals(4, row(op).statusRaw)
    }

    /**
     * Rust's `is_completion_receipt` and `is_consumed` rules
     * (`rs-platform-wallet`, `wallet::asset_lock::tracked`), which
     * `AssetLockChangeSet::merge` applies: nothing replaces a receipt (6, 7),
     * and Consumed (4) only gives way to a terminal status.
     */
    @Test
    fun shouldLetNoLaterStatusReplaceARefundedLock() {
        val receipts = setOf(6, 7)
        val terminal = receipts + 4
        for (existing in 0..7) {
            for (incoming in 0..7) {
                val regresses = when (existing) {
                    in receipts -> incoming != existing
                    in terminal -> incoming !in terminal
                    else -> false
                }
                assertEquals(
                    "existing $existing, incoming $incoming",
                    regresses,
                    PlatformWalletPersistenceHandler.assetLockUpsertRegressesTerminal(existing, incoming),
                )
            }
            assertEquals(existing in terminal, PlatformWalletPersistenceHandler.isTerminalAssetLockStatus(existing))
        }
    }

    /**
     * A refunded lock keeps the payees that were not paid, and a stale
     * snapshot turns it neither into a payment (Consumed) nor into a lock that
     * can be resumed. A stale removal leaves it too.
     */
    @Test
    fun shouldKeepARefundedLockAndItsUnpaidRecipientsAgainstStaleWrites() = runTest {
        for ((seed, before) in listOf(30 to 3, 31 to 4)) {
            val op = outpoint(seed)
            storeLockWithRecipients(op, status = before)
            assertEquals(0, storeLockWithRecipients(op, status = 7))
            assertEquals("refunded after $before", 7, row(op).statusRaw)

            for (stale in listOf(0, 1, 2, 3, 4, 5, 6)) {
                assertEquals(0, storeLockWithRecipients(op, status = stale))
                assertEquals("after a stale $stale", 7, row(op).statusRaw)
            }
            // Naming other recipients, even at 7, is stale as well, not an error.
            for (status in listOf(4, 7)) {
                assertEquals(0, storeLockWithRecipients(op, status, otherRecipients))
            }
            assertEquals(0, round { handler.onPersistAssetLockRemoval(walletId, op) })

            assertEquals(7, row(op).statusRaw)
            assertArrayEquals(recipients, load(op))
        }
    }

    /** What a restart hands back to Rust: the lock at 7 with the payees it did not pay. */
    @Test
    fun shouldLoadARefundedLockAfterTheStoreIsReopened() = runTest {
        val file = File.createTempFile("refunded", ".db").also { it.delete() }
        fun open() = Room.databaseBuilder(
            ApplicationProvider.getApplicationContext(),
            DashDatabase::class.java,
            file.absolutePath,
        ).allowMainThreadQueries().build()
        val op = outpoint(32)
        try {
            open().also { first ->
                val writer = PlatformWalletPersistenceHandler(first, Dispatchers.Unconfined)
                // A wallet with an account, which the load needs to list it.
                writer.onPersistWalletMetadata(walletId, 1, ByteArray(32) { 2 }, 0)
                writer.onPersistAccountRegistration(
                    walletId, 0, 0, 0, 0, 0, ByteArray(0), ByteArray(0), ByteArray(78) { 30 },
                )
                assertEquals(0, storeLockWithRecipients(op, status = 7, into = writer))
            }.close()
            open().also { second ->
                val reader = PlatformWalletPersistenceHandler(second, Dispatchers.Unconfined)
                val lock = reader.onLoadWalletList().single().trackedAssetLocks.single()
                assertEquals(7.toByte(), lock.status)
                assertArrayEquals(op, lock.outPoint)
                assertArrayEquals(recipients, reader.onLoadAssetLockPlatformAddressRecipients(walletId, op))
            }.close()
        } finally {
            for (suffix in listOf("", "-wal", "-shm")) File(file.absolutePath + suffix).delete()
        }
    }

    /** A late snapshot fills what a consumed row lacks, as the SQLite store does. */
    @Test
    fun shouldFillTheRecipientsAConsumedRowLacksWithoutReopeningIt() = runTest {
        val op = outpoint(11)
        round { upsert(op, status = 4) }

        assertEquals(0, storeLockWithRecipients(op, status = 1))

        assertArrayEquals(recipients, load(op))
        assertEquals("still consumed", 4, row(op).statusRaw)
    }

    /**
     * Unlike an identity recipient, these are never assigned to a stored row:
     * without the lock's upsert in the round they are refused, whether the
     * row exists or not, and so are they outside a round.
     */
    @Test
    fun shouldRefuseRecipientsWithoutTheirLocksUpsertInTheRound() = runTest {
        val op = outpoint(12)
        round { upsert(op) }
        for (target in listOf(op, outpoint(13))) {
            handler.onChangesetBegin(walletId)
            assertNotEquals(
                0,
                handler.onPersistAssetLockPlatformAddressRecipients(walletId, target, recipients),
            )
            handler.onChangesetEnd(walletId, success = false)
        }
        assertNotEquals(0, handler.onPersistAssetLockPlatformAddressRecipients(walletId, op, recipients))
        assertNull(load(op))
        assertNull(db.assetLockDao().getByOutPointHex(encodeOutPointHex(outpoint(13))))
    }

    @Test
    fun shouldRefuseARecordOfAnImpossibleSize() = runTest {
        val op = outpoint(14)
        val tooLong = NativePersistenceBridge.ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS_MAX_SIZE + 1
        for (record in listOf(ByteArray(0), ByteArray(tooLong))) {
            handler.onChangesetBegin(walletId)
            upsert(op)
            assertNotEquals(
                0,
                handler.onPersistAssetLockPlatformAddressRecipients(walletId, op, record),
            )
            handler.onChangesetEnd(walletId, success = false)
        }
        assertNull(db.assetLockDao().getByOutPointHex(encodeOutPointHex(op)))
    }

    /**
     * The triggers hold any other writer, the public DAO included, to the
     * same rule on a newly created database: a record that cannot be native's
     * is never stored, so none can be frozen, and a stored one never changes.
     */
    @Test
    fun shouldRefuseAnyWriterStoringAMalformedRecordOrChangingAStoredOne() = runTest {
        val dao = db.assetLockDao()
        val op = outpoint(15)
        val hex = encodeOutPointHex(op)
        round { upsert(op) }
        fun refused(write: suspend () -> Unit) {
            assertThrows(SQLiteConstraintException::class.java) { runBlocking { write() } }
        }

        for (wrong in listOf(ByteArray(0), ByteArray(8193))) {
            refused { dao.setPlatformAddressRecipients(hex, wrong) }
            refused {
                dao.upsert(row(op).copy(outPointHex = "bb:0", platformAddressRecipients = wrong))
            }
        }
        assertNull(row(op).platformAddressRecipients)

        assertEquals(1, dao.setPlatformAddressRecipients(hex, recipients))
        // The same bytes again are a no-op the trigger lets through.
        assertEquals(1, dao.setPlatformAddressRecipients(hex, recipients))
        refused { dao.setPlatformAddressRecipients(hex, otherRecipients) }
        refused { dao.upsert(row(op).copy(platformAddressRecipients = null)) }
        assertArrayEquals(recipients, load(op))
    }
}
