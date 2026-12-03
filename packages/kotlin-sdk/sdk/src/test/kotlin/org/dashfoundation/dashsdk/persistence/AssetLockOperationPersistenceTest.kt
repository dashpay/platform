package org.dashfoundation.dashsdk.persistence

import androidx.test.core.app.ApplicationProvider
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.ffi.AssetLockOperationRow
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * The ordered asset-lock write (`on_persist_asset_lock_operations_fn`) and the
 * revision read that let this store attest `ASSET_LOCK_OPERATION_IDS`. The
 * decisions are the wallet's ([AssetLockOperationRules], faked here because
 * the native library does not load under Robolectric); these tests pin what
 * the store hands the rules and how it applies their answer inside the
 * round. Mirrors Swift `persistAssetLocks(revisionAware: true)` in
 * `packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/PlatformWalletPersistenceHandler.swift`.
 */
@RunWith(RobolectricTestRunner::class)
class AssetLockOperationPersistenceTest {

    private class FakeRules : AssetLockOperationRules {
        var action: (AssetLockOperationRow, AssetLockOperationRow?) -> Int = { _, _ -> 1 }
        var removable = true
        val asked = mutableListOf<AssetLockOperationRow?>()
        val removalsAsked = mutableListOf<List<Any>>()

        override fun persistenceAction(incoming: AssetLockOperationRow, stored: AssetLockOperationRow?): Int {
            asked.add(stored)
            return action(incoming, stored)
        }

        override fun permitsRemoval(
            status: Int,
            hasOperationId: Boolean,
            hasShieldedRecipient: Boolean,
            revision: Long,
        ): Boolean {
            removalsAsked.add(listOf(status, hasOperationId, hasShieldedRecipient, revision))
            return removable
        }
    }

    private lateinit var db: DashDatabase
    private lateinit var rules: FakeRules
    private lateinit var handler: PlatformWalletPersistenceHandler

    private val walletId = ByteArray(32) { 1 }
    private val otherWalletId = ByteArray(32) { 9 }
    private val recipient = ByteArray(43) { (0x20 + it).toByte() }
    private val operationId = ByteArray(16) { 0x0A }

    @Before
    fun setUp() {
        db = DashDatabase.createInMemory(ApplicationProvider.getApplicationContext())
        rules = FakeRules()
        handler = PlatformWalletPersistenceHandler(db, Dispatchers.Unconfined, assetLockOperationRules = rules)
    }

    @After
    fun tearDown() {
        db.close()
    }

    /** One ordered row of a shielded top-up lock (funding type 5), as the trampoline sends it. */
    @Suppress("LongParameterList")
    private fun PlatformWalletPersistenceHandler.writeOperation(
        outPoint: ByteArray,
        status: Int,
        revision: Long = 0,
        expected: Long? = null,
        raw: ByteArray? = recipient,
        id: ByteArray? = null,
    ): Int = onPersistAssetLockOperation(
        walletId = walletId,
        outPoint = outPoint,
        transactionBytes = ByteArray(20) { 41 },
        accountIndex = 0,
        fundingType = 5,
        identityIndex = 0,
        amountDuffs = 100_000,
        status = status.toByte(),
        proofBytes = null,
        operationId = id,
        operationRevision = revision,
        hasExpectedRevision = expected != null,
        expectedRevision = expected ?: 0,
        shieldedRecipientRaw43 = raw,
    )

    /** One committed round around [body]; returns the round-end code. */
    private fun round(body: PlatformWalletPersistenceHandler.() -> Unit): Int {
        handler.onChangesetBegin(walletId)
        handler.body()
        return handler.onChangesetEnd(walletId, success = true)
    }

    private suspend fun storedLock(outPoint: ByteArray) =
        db.assetLockDao().getByOutPointHex(encodeOutPointHex(outPoint))

    @Test
    fun shouldStoreARecipientOnlyFundingConflictWithItsRevisionAndLoadItBack() = runTest {
        val outPoint = makeOutpoint(ByteArray(32) { 60 }, 1)
        assertEquals(0, round { writeOperation(outPoint, status = 1) })
        assertNull("a first write has no stored row", rules.asked.single())

        // The conflict arrives without restating the recipient it keeps.
        assertEquals(0, round { writeOperation(outPoint, status = 7, revision = 1, expected = 0, raw = null) })

        val stored = checkNotNull(rules.asked.last()) { "the conflict is asked against the stored row" }
        assertArrayEquals("the rules read the stored row's key", outPoint, stored.outPoint)
        assertEquals(1.toByte(), stored.status)
        assertEquals(0L, stored.operationRevision)
        assertArrayEquals(recipient, stored.shieldedRecipientRaw43)
        assertNull(stored.operationId)
        val row = storedLock(outPoint)!!
        assertEquals(7, row.statusRaw)
        assertEquals(1L, row.operationRevision)
        assertArrayEquals("an omitted binding keeps its stored value", recipient, row.shieldedRecipientRaw43)
        assertEquals(1L, handler.onLoadAssetLockOperationRevision(walletId, outPoint))
    }

    @Test
    fun shouldStoreTheOperationIdTheOrderedWriteCarries() = runTest {
        val outPoint = makeOutpoint(ByteArray(32) { 61 }, 0)
        assertEquals(0, round { writeOperation(outPoint, status = 1, raw = null, id = operationId) })
        assertArrayEquals(operationId, storedLock(outPoint)!!.operationId)
        assertArrayEquals(operationId, handler.onLoadAssetLockOperationId(walletId, outPoint))
    }

    @Test
    fun shouldFailTheRoundWhenAnotherLockAlreadyCarriesTheOperationId() = runTest {
        val first = makeOutpoint(ByteArray(32) { 69 }, 0)
        val second = makeOutpoint(ByteArray(32) { 70 }, 0)
        round { writeOperation(first, status = 1, raw = null, id = operationId) }

        assertNotEquals(0, round { writeOperation(second, status = 0, raw = null, id = operationId) })

        assertNull("the new lock is not stored under a taken id", storedLock(second))
        assertArrayEquals(operationId, storedLock(first)!!.operationId)
    }

    @Test
    fun shouldRollTheWholeRoundBackWhenTheWalletRejectsAStaleRevision() = runTest {
        val conflicted = makeOutpoint(ByteArray(32) { 62 }, 0)
        val fresh = makeOutpoint(ByteArray(32) { 63 }, 0)
        round { writeOperation(conflicted, status = 1) }
        round { writeOperation(conflicted, status = 7, revision = 1, expected = 0) }
        rules.action = { incoming, stored ->
            if (stored != null && incoming.operationRevision < stored.operationRevision) 0 else 1
        }

        val code = round {
            writeOperation(fresh, status = 0)
            writeOperation(conflicted, status = 2, revision = 0)
        }

        assertNotEquals("a refused snapshot fails the commit", 0, code)
        assertNull("the round's other rows roll back with it", storedLock(fresh))
        val row = storedLock(conflicted)!!
        assertEquals(7, row.statusRaw)
        assertEquals(1L, row.operationRevision)
    }

    @Test
    fun shouldKeepTheStoredRowWhenTheWalletAbsorbsTheSnapshot() = runTest {
        val outPoint = makeOutpoint(ByteArray(32) { 64 }, 0)
        round { writeOperation(outPoint, status = 4) }
        rules.action = { _, _ -> 2 }

        assertEquals(0, round { writeOperation(outPoint, status = 2) })

        assertEquals("the terminal row is kept", 4, storedLock(outPoint)!!.statusRaw)
    }

    @Test
    fun shouldRemoveARowOnlyWhereTheWalletPermits() = runTest {
        val outPoint = makeOutpoint(ByteArray(32) { 65 }, 0)
        round { writeOperation(outPoint, status = 7, revision = 3) }
        rules.removable = false

        assertEquals(0, round { onPersistAssetLockOperationRemoval(walletId, outPoint) })
        assertEquals(listOf<Any>(7, false, true, 3L), rules.removalsAsked.single())
        assertNotNull("a refused removal keeps the row", storedLock(outPoint))

        rules.removable = true
        assertEquals(0, round { onPersistAssetLockOperationRemoval(walletId, outPoint) })
        assertNull(storedLock(outPoint))
        assertEquals(
            "a removal of a row that is not there is a no-op",
            0,
            round { onPersistAssetLockOperationRemoval(walletId, outPoint) },
        )
    }

    @Test
    fun shouldFailTheRevisionLoadWhenTheLockIsNotStored() = runTest {
        val outPoint = makeOutpoint(ByteArray(32) { 66 }, 0)
        round { writeOperation(outPoint, status = 1) }

        assertEquals(
            "a lock written at revision zero reads zero",
            0L,
            handler.onLoadAssetLockOperationRevision(walletId, outPoint),
        )
        assertThrows(IllegalStateException::class.java) {
            handler.onLoadAssetLockOperationRevision(walletId, makeOutpoint(ByteArray(32) { 67 }, 0))
        }
        assertThrows(IllegalStateException::class.java) {
            handler.onLoadAssetLockOperationRevision(otherWalletId, outPoint)
        }
    }

    @Test
    fun shouldRefuseAnOrderedWriteOrRemovalOutsideARound() = runTest {
        val outPoint = makeOutpoint(ByteArray(32) { 68 }, 0)
        assertNotEquals(0, handler.writeOperation(outPoint, status = 1))
        assertNotEquals(0, handler.onPersistAssetLockOperationRemoval(walletId, outPoint))
        assertNull(storedLock(outPoint))
    }
}
