package org.dashfoundation.example.services.shielded

import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.stringPreferencesKey
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.runBlocking
import org.dashfoundation.example.services.shielded.LegacyShieldedTransferHolds.Hold
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.IOException

/**
 * Migration: a wallet that an earlier version of the app held by its own record stays held
 * across the update, until the wallet's own hold was read.
 */
class LegacyShieldedTransferHoldsTest {

    /** What the device keeps past the app's process. */
    private val device = InMemoryPreferences()

    /** A record as the earlier versions wrote it. */
    private fun leave(walletIdHex: String, record: String = RECORD) = runBlocking {
        device.edit { it[stringPreferencesKey("shielded_transfer.$walletIdHex")] = record }
    }

    /** On the same [device] this is what a start of the app makes. */
    private fun start() = LegacyShieldedTransferHolds(CoroutineScope(Dispatchers.Unconfined), device)

    private fun LegacyShieldedTransferHolds.holdOf(walletIdHex: String) =
        LegacyShieldedTransferHolds.holdOf(wallets.value, readFailure.value, walletIdHex)

    @Test
    fun `should hold the wallet of a record that an update finds, and no other`() {
        leave("aa")
        val holds = start()
        assertEquals(Hold.Record, holds.holdOf("aa"))
        assertTrue(holds.holdOf("aa").isOn)
        assertEquals(Hold.None, holds.holdOf("bb"))
        assertFalse(holds.holdOf("bb").isOn)
    }

    @Test
    fun `should hold nothing where no earlier version left a record`() {
        val holds = start()
        assertEquals(emptySet<String>(), holds.wallets.value)
        assertEquals(Hold.None, holds.holdOf("aa"))
    }

    @Test
    fun `should keep holding across starts of the app until the wallet has answered`() {
        leave("aa")
        repeat(3) { assertEquals("start ${it + 1}", Hold.Record, start().holdOf("aa")) }
    }

    @Test
    fun `should remove the record once the wallet's own hold was read, for that wallet only`() = runBlocking {
        leave("aa")
        leave("bb")
        val holds = start()
        holds.walletAnswered("aa")
        assertEquals(Hold.None, holds.holdOf("aa"))
        assertEquals(Hold.Record, holds.holdOf("bb"))
        assertEquals(setOf("shielded_transfer.bb"), device.names)
        assertEquals("it is gone for the next start too", Hold.None, start().holdOf("aa"))
    }

    /** The content is of no use: the wallet says what is open. One that does not read holds as any other. */
    @Test
    fun `should hold by a record whose content does not read`() = runBlocking {
        leave("aa", record = "{}")
        leave("bb", record = "not a record")
        val holds = start()
        assertEquals(Hold.Record, holds.holdOf("aa"))
        assertEquals(Hold.Record, holds.holdOf("bb"))
        holds.walletAnswered("bb")
        assertEquals(Hold.None, holds.holdOf("bb"))
    }

    @Test
    fun `should hold every wallet while the records cannot be read, and read again`() = runBlocking {
        leave("aa")
        device.readError = IOException("not now")
        val holds = start()
        assertEquals(Hold.NotRead("not now"), holds.holdOf("aa"))
        assertEquals(Hold.NotRead("not now"), holds.holdOf("bb"))
        assertTrue(holds.holdOf("bb").isOn)

        // The wallet's answer ends nothing that could not be read
        holds.walletAnswered("aa")
        assertEquals(Hold.NotRead("not now"), holds.holdOf("aa"))
        assertEquals(setOf("shielded_transfer.aa"), device.names)

        device.readError = null
        holds.read()
        assertNull(holds.readFailure.value)
        assertEquals(Hold.Record, holds.holdOf("aa"))
        assertEquals(Hold.None, holds.holdOf("bb"))
    }

    @Test
    fun `should hold every wallet until the records are read`() {
        leave("aa")
        val slowRead = CompletableDeferred<Unit>()
        device.beforeRead = {
            device.beforeRead = {}
            slowRead.await()
        }
        val holds = start()
        assertEquals(Hold.Reading, holds.holdOf("bb"))
        assertTrue(holds.holdOf("bb").isOn)
        slowRead.complete(Unit)
        assertEquals(Hold.None, holds.holdOf("bb"))
        assertEquals(Hold.Record, holds.holdOf("aa"))
    }

    /** The wallet's answer reads the records first, so the order of the two does not matter. */
    @Test
    fun `should remove the record when the wallet answered once the records could be read`() = runBlocking {
        leave("aa")
        device.readError = IOException("not now")
        val holds = start()
        device.readError = null
        holds.walletAnswered("aa")
        assertEquals(Hold.None, holds.holdOf("aa"))
        assertEquals(emptySet<String>(), device.names)
    }

    @Test
    fun `should keep holding where the record could not be removed, and remove it at the next answer`() = runBlocking {
        leave("aa")
        val holds = start()
        device.writeError = IOException("full")
        holds.walletAnswered("aa")
        assertEquals(Hold.Record, holds.holdOf("aa"))
        assertEquals(Hold.Record, start().holdOf("aa"))

        device.writeError = null
        holds.walletAnswered("aa")
        assertEquals(Hold.None, holds.holdOf("aa"))
        assertEquals(emptySet<String>(), device.names)
    }

    @Test
    fun `should leave every other preference alone, and write no record`() = runBlocking {
        device.edit { it[stringPreferencesKey("selected_network")] = "testnet" }
        leave("aa")
        val holds = start()
        holds.walletAnswered("aa")
        holds.walletAnswered("bb")
        assertEquals(setOf("selected_network"), device.names)
    }

    private companion object {
        const val RECORD = """{"name":"bob","address":"tdash1z","amount":5,"startedAtMillis":1798000000000}"""
    }
}
