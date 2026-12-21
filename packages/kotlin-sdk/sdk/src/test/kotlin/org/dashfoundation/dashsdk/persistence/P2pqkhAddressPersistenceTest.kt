package org.dashfoundation.dashsdk.persistence

import androidx.test.core.app.ApplicationProvider
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.ffi.NativePersistenceBridge
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * The wallets' own post-quantum (P2PQKH) Platform addresses round-trip
 * through Room in the packed rows the JNI trampolines exchange, with the
 * rules of Swift's `persistP2pqkhAddresses`: one row per slot, the proven
 * state replaced only by an entry that carries one, the used marker only
 * ever set, and a hash at another slot failing the round. Port of
 * `P2pqkhAddressPersistenceTests.swift`.
 */
@RunWith(RobolectricTestRunner::class)
class P2pqkhAddressPersistenceTest {

    private lateinit var db: DashDatabase
    private lateinit var handler: PlatformWalletPersistenceHandler

    private val walletId = ByteArray(32) { 42 }

    @Before
    fun setUp() {
        db = DashDatabase.createInMemory(ApplicationProvider.getApplicationContext())
        handler = PlatformWalletPersistenceHandler(db, Dispatchers.Unconfined, storesP2pqkhAddresses = true)
        assertEquals(0, handler.onPersistWalletMetadata(walletId, 1, ByteArray(32) { 2 }, 0))
    }

    @After
    fun tearDown() {
        db.close()
    }

    private fun entry(
        index: Int,
        hash: Int,
        used: Boolean = false,
        funds: Triple<Long, Long, Long>? = null,
        keyType: Int = 5,
    ): ByteArray = ByteBuffer.allocate(NativePersistenceBridge.P2PQKH_ADDRESS_ENTRY_SIZE)
        .order(ByteOrder.LITTLE_ENDIAN)
        .putInt(0)
        .putInt(1)
        .putInt(index)
        .put(keyType.toByte())
        .put(if (used) 1 else 0)
        .put(if (funds != null) 1 else 0)
        .putInt((funds?.second ?: 0L).toInt())
        .putLong(funds?.first ?: 0L)
        .putLong(funds?.third ?: 0L)
        .put(ByteArray(32) { hash.toByte() })
        .array()

    /** One round carrying [entries]; the end's return code. */
    private fun round(vararg entries: ByteArray): Int {
        assertEquals(0, handler.onChangesetBegin(walletId))
        assertEquals(0, handler.onPersistP2pqkhAddresses(walletId, entries.fold(ByteArray(0)) { a, b -> a + b }))
        return handler.onChangesetEnd(walletId, true)
    }

    private fun loaded(): List<P2pqkhAddressRow> =
        P2pqkhAddressRows.unpack(handler.onLoadWalletP2pqkhAddresses(walletId))

    @Test
    fun shouldDeclareTheCapabilityOnlyWhenAskedTo() {
        val bit = NativePersistenceBridge.CAPABILITY_PLATFORM_P2PQKH_ADDRESSES
        assertTrue(handler.persistenceCapabilitiesBits() and bit != 0L)
        val off = PlatformWalletPersistenceHandler(db, Dispatchers.Unconfined)
        assertEquals(0L, off.persistenceCapabilitiesBits() and bit)
        // The rest of the declaration does not depend on it.
        assertEquals(handler.persistenceCapabilitiesBits() and bit.inv(), off.persistenceCapabilitiesBits())
    }

    @Test
    fun shouldStoreTheAddressesAndHandThemBackAsStored() = runTest {
        assertEquals(0, round(entry(0, hash = 1), entry(1, hash = 2, funds = Triple(500L, 3L, 77L))))

        val rows = loaded()
        assertEquals(2, rows.size)
        val first = rows.single { it.slot.addressIndex == 0L }
        assertArrayEquals(ByteArray(32) { 1 }, first.hash)
        assertFalse(first.hasFunds)
        assertFalse(first.used)
        val second = rows.single { it.slot.addressIndex == 1L }
        assertTrue(second.hasFunds)
        assertEquals(500L, second.balance)
        assertEquals(3L, second.nonce)
        assertEquals(77L, second.asOfHeight)
        assertEquals(1L, second.slot.keyClass)
        assertEquals(5, second.slot.keyType)
        // What is handed back is exactly what was sent for a stored row.
        assertArrayEquals(
            entry(1, hash = 2, funds = Triple(500L, 3L, 77L)),
            P2pqkhAddressRows.pack(db.platformP2pqkhAddressDao().byWallet(walletId).filter { it.addressIndex == 1L }),
        )
    }

    @Test
    fun shouldReplaceTheProvenStateOnlyWithOneAndOnlyEverSetTheUsedMarker() {
        assertEquals(0, round(entry(0, hash = 1, used = true, funds = Triple(500L, 3L, 77L))))
        // An entry without a proven state leaves the stored one; one saying
        // "not used" leaves the stored marker set.
        assertEquals(0, round(entry(0, hash = 1, used = false)))
        loaded().single().let {
            assertTrue(it.used)
            assertTrue(it.hasFunds)
            assertEquals(500L, it.balance)
        }
        assertEquals(0, round(entry(0, hash = 1, funds = Triple(0L, 4L, 90L))))
        loaded().single().let {
            assertEquals(0L, it.balance)
            assertEquals(4L, it.nonce)
            assertEquals(90L, it.asOfHeight)
            assertTrue(it.used)
        }
    }

    @Test
    fun shouldFailTheRoundForAnotherAddressAtAStoredSlotOrAStoredAddressAtAnotherSlot() {
        assertEquals(0, round(entry(0, hash = 1)))
        // Another hash at the stored slot.
        assertNotEquals(0, round(entry(0, hash = 9)))
        // The stored hash at another slot.
        assertNotEquals(0, round(entry(3, hash = 1)))
        // The same clash within one round.
        assertNotEquals(0, round(entry(4, hash = 7), entry(5, hash = 7)))
        // Nothing of the failed rounds was kept.
        val rows = loaded()
        assertEquals(1, rows.size)
        assertArrayEquals(ByteArray(32) { 1 }, rows.single().hash)
    }

    @Test
    fun shouldRefuseRowsOutsideARoundAndMalformedRows() {
        assertNotEquals(0, handler.onPersistP2pqkhAddresses(walletId, entry(0, hash = 1)))
        assertThrows(IllegalArgumentException::class.java) {
            P2pqkhAddressRows.unpack(entry(0, hash = 1).copyOf(NativePersistenceBridge.P2PQKH_ADDRESS_ENTRY_SIZE - 1))
        }
        assertThrows(IllegalArgumentException::class.java) {
            P2pqkhAddressRows.unpack(entry(0, hash = 1).also { it[13] = 2 })
        }
    }

    @Test
    fun shouldClearTheProvenStateOnAResetAndPurgeTheRowsWithTheWallet() = runTest {
        assertEquals(0, round(entry(0, hash = 1, used = true, funds = Triple(500L, 3L, 77L))))
        db.platformP2pqkhAddressDao().clearProvenState(listOf(walletId), 1L)
        val row = db.platformP2pqkhAddressDao().byWallet(walletId).single()
        assertNull(row.balance)
        assertNull(row.nonce)
        assertNull(row.asOfHeight)
        assertTrue("the used marker outlives the reset", row.isUsed)
        assertFalse(loaded().single().hasFunds)

        handler.deleteWalletData(walletId)
        assertTrue(db.platformP2pqkhAddressDao().byWallet(walletId).isEmpty())
    }
}
