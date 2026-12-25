package org.dashfoundation.dashsdk.persistence

import android.database.sqlite.SQLiteConstraintException
import androidx.test.core.app.ApplicationProvider
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.ffi.NativePersistenceBridge
import org.dashfoundation.dashsdk.wallet.PlatformWalletPersistenceCapabilities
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
 * The identity an unbound identity top-up pays
 * (`TrackedAssetLock::identity_recipient`), which Rust hands to the host
 * through `onPersistAssetLockIdentityRecipient` /
 * `onLoadAssetLockIdentityRecipient` and which lets this store attest
 * `ASSET_LOCK_IDENTITY_RECIPIENTS` (dashpay/platform#5924): a resume after a
 * restart pays the recorded identity and refuses another. Checked against the
 * `PersistAssetLockIdentityRecipientFn` / `LoadAssetLockIdentityRecipientFn`
 * contract in `packages/rs-platform-wallet-ffi/src/persistence.rs` and the
 * SQLite store's `schema::asset_locks` (`rs-platform-wallet-storage`).
 */
@RunWith(RobolectricTestRunner::class)
class AssetLockIdentityRecipientPersistenceTest {

    private lateinit var db: DashDatabase
    private lateinit var handler: PlatformWalletPersistenceHandler

    private val walletId = ByteArray(32) { 1 }
    private val otherWalletId = ByteArray(32) { 9 }
    private val recipient = ByteArray(32) { 0x0C }
    private val otherRecipient = ByteArray(32) { 0x0D }

    @Before
    fun setUp() {
        db = DashDatabase.createInMemory(ApplicationProvider.getApplicationContext())
        handler = PlatformWalletPersistenceHandler(db, Dispatchers.Unconfined)
    }

    @After
    fun tearDown() {
        db.close()
    }

    private fun outpoint(seed: Int, vout: Int = 0) = makeOutpoint(ByteArray(32) { seed.toByte() }, vout)

    /** An unbound identity top-up lock (funding type 2) at [status]. */
    private fun upsert(outPoint: ByteArray, status: Int = 1): Int =
        handler.onPersistAssetLockUpsert(
            walletId = walletId,
            outPoint = outPoint,
            transactionBytes = ByteArray(20) { 41 },
            accountIndex = 0,
            fundingType = 2,
            identityIndex = 0,
            amountDuffs = 100_000,
            status = status.toByte(),
            proofBytes = null,
        )

    /** One committed round: [body] runs between the begin and end callbacks. */
    private fun round(body: () -> Unit): Int {
        handler.onChangesetBegin(walletId)
        body()
        return handler.onChangesetEnd(walletId, success = true)
    }

    /** One round: the lock at [status], then its recipient, as Rust sends them. */
    private fun storeLockWithRecipient(outPoint: ByteArray, status: Int, identity: ByteArray = recipient): Int =
        round {
            upsert(outPoint, status)
            handler.onPersistAssetLockIdentityRecipient(walletId, outPoint, identity)
        }

    /** A round of its own carrying the recipient alone, as an assignment is sent. */
    private fun assign(outPoint: ByteArray, identity: ByteArray = recipient): Int =
        round { handler.onPersistAssetLockIdentityRecipient(walletId, outPoint, identity) }

    private suspend fun row(outPoint: ByteArray) =
        db.assetLockDao().getByOutPointHex(encodeOutPointHex(outPoint))

    @Test
    fun shouldAttestTheIdentityRecipientCapability() {
        val bits = handler.persistenceCapabilitiesBits()
        assertEquals(0x40000L, NativePersistenceBridge.CAPABILITY_ASSET_LOCK_IDENTITY_RECIPIENTS)
        assertEquals(
            NativePersistenceBridge.CAPABILITY_ASSET_LOCK_IDENTITY_RECIPIENTS,
            bits and NativePersistenceBridge.CAPABILITY_ASSET_LOCK_IDENTITY_RECIPIENTS,
        )
        assertTrue(
            PlatformWalletPersistenceCapabilities(1, bits)
                .contains(PlatformWalletPersistenceCapabilities.ASSET_LOCK_IDENTITY_RECIPIENTS),
        )
    }

    @Test
    fun shouldStoreARecipientWithItsLockAndLoadItBack() = runTest {
        val op = outpoint(1)
        assertEquals(0, storeLockWithRecipient(op, status = 0))

        assertArrayEquals(recipient, row(op)?.identityRecipientId)
        assertArrayEquals(recipient, handler.onLoadAssetLockIdentityRecipient(walletId, op))
    }

    @Test
    fun shouldLoadNoRecipientForALockThatHasNone() {
        val op = outpoint(2)
        round { upsert(op) }

        assertNull(handler.onLoadAssetLockIdentityRecipient(walletId, op))
    }

    @Test
    fun shouldFailTheLoadWhenTheLockIsNotStored() {
        val stored = outpoint(3)
        storeLockWithRecipient(stored, status = 1)

        // No such lock: not evidence that the lock pays no one.
        assertThrows(IllegalStateException::class.java) {
            handler.onLoadAssetLockIdentityRecipient(walletId, outpoint(4))
        }
        // The lock of another wallet is not this wallet's lock.
        assertThrows(IllegalStateException::class.java) {
            handler.onLoadAssetLockIdentityRecipient(otherWalletId, stored)
        }
        assertThrows(IllegalArgumentException::class.java) {
            handler.onLoadAssetLockIdentityRecipient(walletId, ByteArray(35))
        }
    }

    @Test
    fun shouldRefuseAnyOtherWriterChangingAStoredRecipient() = runTest {
        val op = outpoint(6)
        storeLockWithRecipient(op, status = 1)
        val hex = encodeOutPointHex(op)

        // Rewriting the same identity is a no-op the trigger lets through.
        assertEquals(1, db.assetLockDao().setIdentityRecipient(hex, recipient))
        assertThrows(SQLiteConstraintException::class.java) {
            runBlocking { db.assetLockDao().setIdentityRecipient(hex, otherRecipient) }
        }
        assertThrows(SQLiteConstraintException::class.java) {
            runBlocking {
                db.assetLockDao().upsert(requireNotNull(row(op)).copy(identityRecipientId = null))
            }
        }
        assertArrayEquals(recipient, requireNotNull(row(op)).identityRecipientId)
    }

    /**
     * No writer stores a recipient that is not 32 bytes, the public DAO
     * included, so a malformed first value can never be frozen by the
     * immutability trigger: the row keeps none, and the right identity can
     * still be assigned.
     */
    @Test
    fun shouldRefuseAnyWriterStoringARecipientOfTheWrongSize() = runTest {
        val op = outpoint(5)
        round { upsert(op, status = 1) }
        val hex = encodeOutPointHex(op)

        for (wrong in listOf(ByteArray(31), ByteArray(33), ByteArray(0))) {
            assertThrows(SQLiteConstraintException::class.java) {
                runBlocking {
                    db.assetLockDao().upsert(requireNotNull(row(op)).copy(identityRecipientId = wrong))
                }
            }
            assertThrows(SQLiteConstraintException::class.java) {
                runBlocking { db.assetLockDao().setIdentityRecipient(hex, wrong) }
            }
        }
        assertNull(requireNotNull(row(op)).identityRecipientId)
        assertNull(handler.onLoadAssetLockIdentityRecipient(walletId, op))

        assertEquals(1, db.assetLockDao().setIdentityRecipient(hex, recipient))
        assertArrayEquals(recipient, handler.onLoadAssetLockIdentityRecipient(walletId, op))
    }

    @Test
    fun shouldKeepTheRecipientThroughLaterStatusUpsertsAndOnTheTerminalRow() = runTest {
        val op = outpoint(6)
        storeLockWithRecipient(op, status = 0)

        // Rust re-sends the recipient with every upsert of a recipient-bearing lock.
        for (status in listOf(1, 2, 3, 4)) {
            assertEquals(0, storeLockWithRecipient(op, status))
            assertEquals(status, requireNotNull(row(op)).statusRaw)
            assertArrayEquals(recipient, requireNotNull(row(op)).identityRecipientId)
        }
        // A status upsert that arrives without the recipient keeps it too.
        val bare = outpoint(7)
        storeLockWithRecipient(bare, status = 0)
        assertEquals(0, round { upsert(bare, status = 1) })
        assertArrayEquals(recipient, handler.onLoadAssetLockIdentityRecipient(walletId, bare))
    }

    /**
     * An assignment arrives as a round of its own carrying the recipient
     * alone, with no upsert of the row: it records the recipient on the
     * stored row and leaves everything else as stored. The same identity
     * again is accepted.
     */
    @Test
    fun shouldRecordAnAssignmentOnTheStoredRowAlone() = runTest {
        val op = outpoint(8)
        round { upsert(op, status = 5) }

        assertEquals(0, assign(op))
        assertEquals(0, assign(op))

        val stored = requireNotNull(row(op))
        assertEquals(5, stored.statusRaw)
        assertArrayEquals(recipient, stored.identityRecipientId)
    }

    /**
     * An assignment to a consumed lock is refused even when it records no
     * recipient, as the SQLite store's `assign_identity_recipient` refuses
     * it: the lock may already have paid.
     */
    @Test
    fun shouldRefuseAnAssignmentToATerminalLock() = runTest {
        for (terminal in listOf(4, 6, 7)) {
            val op = outpoint(20 + terminal)
            round { upsert(op, status = terminal) }

            assertNotEquals(0, assign(op))
            assertNull(requireNotNull(row(op)).identityRecipientId)
        }
    }

    @Test
    fun shouldRefuseADifferentRecipientForALiveLock() = runTest {
        val op = outpoint(9)
        storeLockWithRecipient(op, status = 0)

        assertNotEquals(0, storeLockWithRecipient(op, status = 1, identity = otherRecipient))
        assertNotEquals(0, assign(op, otherRecipient))

        val stored = requireNotNull(row(op))
        assertArrayEquals("a recorded recipient never changes", recipient, stored.identityRecipientId)
        assertEquals("the refused round's status upsert rolled back with it", 0, stored.statusRaw)
    }

    /**
     * A stale snapshot reporting a live lock consumed while naming another
     * identity is refused before its upsert writes anything, as the SQLite
     * store refuses it: the live lock keeps its status and its recipient,
     * and stays recoverable.
     */
    @Test
    fun shouldNotMarkALiveLockConsumedFromASnapshotNamingAnotherIdentity() = runTest {
        val op = outpoint(10)
        storeLockWithRecipient(op, status = 1)

        assertNotEquals(0, storeLockWithRecipient(op, status = 4, identity = otherRecipient))

        val stored = requireNotNull(row(op))
        assertEquals("the live lock is not marked consumed", 1, stored.statusRaw)
        assertArrayEquals(recipient, stored.identityRecipientId)
    }

    /**
     * A consumed lock pays no one again, so an upsert round naming another
     * identity is a stale snapshot: skipped, as the SQLite store skips it,
     * whole instead of failing the round. The consumed row keeps its
     * recipient and its status. An
     * assignment naming another identity is still refused.
     */
    @Test
    fun shouldKeepTheRecipientOfAConsumedLockAgainstAStaleSnapshot() = runTest {
        for (terminal in listOf(4, 6, 7)) {
            val op = outpoint(30 + terminal)
            storeLockWithRecipient(op, status = terminal)

            // The whole snapshot is skipped, its status too.
            assertEquals(0, storeLockWithRecipient(op, status = 6, identity = otherRecipient))
            assertArrayEquals(recipient, requireNotNull(row(op)).identityRecipientId)
            assertEquals(terminal, requireNotNull(row(op)).statusRaw)

            assertNotEquals(0, assign(op, otherRecipient))
            assertArrayEquals(recipient, requireNotNull(row(op)).identityRecipientId)
        }
    }

    @Test
    fun shouldFailTheRoundWhenTheRecipientHasNoLock() = runTest {
        val op = outpoint(10)
        assertNotEquals(0, assign(op))
        assertNull(row(op))
    }

    @Test
    fun shouldRefuseARecipientOutsideAChangesetRound() = runTest {
        val op = outpoint(11)
        round { upsert(op) }

        assertNotEquals(0, handler.onPersistAssetLockIdentityRecipient(walletId, op, recipient))
        assertNull(requireNotNull(row(op)).identityRecipientId)
    }

    @Test
    fun shouldRefuseARecipientOfTheWrongWidth() = runTest {
        val op = outpoint(12)
        round { upsert(op) }
        handler.onChangesetBegin(walletId)
        assertNotEquals(0, handler.onPersistAssetLockIdentityRecipient(walletId, op, ByteArray(31)))
        assertNotEquals(0, handler.onPersistAssetLockIdentityRecipient(walletId, ByteArray(35), recipient))
        handler.onChangesetEnd(walletId, success = false)
        assertNull(requireNotNull(row(op)).identityRecipientId)
    }
}
