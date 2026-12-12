package org.dashfoundation.dashsdk.persistence

import androidx.test.core.app.ApplicationProvider
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.test.runTest
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * A shielded token purchase (transition type 28) is recorded by Rust as a
 * pending activity row of kind 10 whose counterparty is the token's id, and
 * stays pending until a shielded sync finds it. That row is the buyer's
 * only trace of a purchase in flight, so it has to come back unchanged from
 * a new handler over the same database (the process restart), and a later
 * status for the same entry has to replace it, not add a second row.
 */
@RunWith(RobolectricTestRunner::class)
class ShieldedTokenPurchaseActivityPersistenceTest {

    private lateinit var db: DashDatabase

    private val walletId = ByteArray(32) { 1 }
    private val entryId = ByteArray(32) { 7 }
    private val tokenId = ByteArray(32) { 9 }
    private val changeCmx = ByteArray(32) { 5 }
    private val spentNullifiers = ByteArray(64) { 6 }

    @Before
    fun setUp() {
        db = DashDatabase.createInMemory(ApplicationProvider.getApplicationContext())
    }

    @After
    fun tearDown() {
        db.close()
    }

    private fun handler() = PlatformWalletPersistenceHandler(db, Dispatchers.Unconfined)

    private fun persistPurchase(handler: PlatformWalletPersistenceHandler, status: Int): Int {
        handler.onChangesetBegin(walletId)
        handler.onPersistShieldedActivity(
            walletId = walletId,
            noteWalletId = walletId,
            accountIndex = 0,
            entryId = entryId,
            kindTag = KIND_TOKEN_PURCHASE,
            direction = 1,
            status = status.toByte(),
            amount = 250_000,
            fee = 114_140_000,
            hasFee = true,
            blockHeight = 0,
            hasBlockHeight = false,
            createdAtMs = 1_700_000_000_000,
            identityId = ByteArray(0),
            hasIdentityId = false,
            counterparty = tokenId,
            memo = ByteArray(0),
            noteCmxs = changeCmx,
            spentNullifiers = spentNullifiers,
        )
        return handler.onChangesetEnd(walletId, success = true)
    }

    @Test
    fun shouldRestoreAPendingTokenPurchaseAfterARestart() = runTest {
        assertEquals(0, persistPurchase(handler(), status = 0))

        // A new handler over the same database: what Rust loads on relaunch.
        val restored = handler().onLoadShieldedActivity().single()

        assertEquals(KIND_TOKEN_PURCHASE, restored.kindTag)
        assertEquals("still pending", 0.toByte(), restored.status)
        assertArrayEquals("the token's id rides as the counterparty", tokenId, restored.counterparty)
        assertArrayEquals(entryId, restored.entryId)
        assertArrayEquals("the change note that confirms it", changeCmx, restored.noteCmxs)
        assertArrayEquals("the notes it holds reserved", spentNullifiers, restored.spentNullifiers)
        assertEquals(250_000L, restored.amount)
        assertEquals(114_140_000L, restored.fee)
    }

    @Test
    fun shouldReplaceThePendingRowWhenTheScanConfirmsThePurchase() = runTest {
        val handler = handler()
        persistPurchase(handler, status = 0)
        assertEquals(0, persistPurchase(handler, status = 1))

        val rows = db.shieldedDao().getAllActivity()
        assertEquals("one row per purchase", 1, rows.size)
        assertEquals(KIND_TOKEN_PURCHASE.toInt(), rows.single().kindTag)
        assertEquals(1, rows.single().status)
        assertArrayEquals(tokenId, rows.single().counterparty)
    }

    @Test
    fun shouldRetireOnlyTheSupersededScanRowInACommittedRound() = runTest {
        val handler = handler()
        val dao = db.shieldedDao()
        val otherWallet = ByteArray(32) { 2 }
        assertEquals(0, persistPurchase(handler, status = 1))
        val live = dao.getAllActivity().single()
        val receiptId = ByteArray(32) { 8 }
        val scan = live.copy(accountIndex = 1, createdAtMs = 0L, kindTag = 3)
        dao.upsertActivity(scan)
        dao.upsertActivity(scan.copy(walletId = otherWallet))

        for (commit in listOf(false, true)) {
            assertEquals(0, handler.onChangesetBegin(walletId))
            assertEquals(0, handler.onRemoveShieldedActivity(walletId, 0, entryId))
            assertEquals(0, handler.onRemoveShieldedActivity(walletId, 1, entryId))
            val inserted = handler.onPersistShieldedActivity(
                walletId = walletId, noteWalletId = walletId, accountIndex = 1, entryId = receiptId,
                kindTag = 2, direction = 0, status = 1, amount = 500, fee = 0, hasFee = false,
                blockHeight = 0, hasBlockHeight = false, createdAtMs = 0, identityId = ByteArray(0),
                hasIdentityId = false, counterparty = ByteArray(0), memo = ByteArray(0),
                noteCmxs = changeCmx, spentNullifiers = ByteArray(0),
            )
            assertEquals(0, inserted)
            assertEquals(3, dao.getAllActivity().size)
            assertEquals(0, handler.onChangesetEnd(walletId, success = commit))
            assertEquals(3, dao.getAllActivity().size)
            assertEquals(commit, dao.getActivity(walletId, 1, entryId) == null)
            assertEquals(commit, dao.getActivity(walletId, 1, receiptId) != null)
        }
        assertEquals(live.createdAtMs, dao.getActivity(walletId, 0, entryId)?.createdAtMs)
        assertEquals(0L, dao.getActivity(otherWallet, 1, entryId)?.createdAtMs)
    }

    private companion object {
        /** `ShieldedActivityKind::TokenPurchase`. */
        const val KIND_TOKEN_PURCHASE: Byte = 10
    }
}
