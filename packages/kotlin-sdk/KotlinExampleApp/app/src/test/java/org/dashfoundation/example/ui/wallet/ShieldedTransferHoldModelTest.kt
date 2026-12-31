package org.dashfoundation.example.ui.wallet

import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.stringPreferencesKey
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import org.dashfoundation.example.services.shielded.InMemoryPreferences
import org.dashfoundation.example.services.shielded.LegacyShieldedTransferHolds
import org.dashfoundation.example.services.shielded.LegacyShieldedTransferHolds.Hold
import org.dashfoundation.example.services.shielded.ShieldedTransferCoordinator
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.IOException

/**
 * What a form knows of the hold a wallet puts on itself after a shielded transfer: the wallet's
 * answer and nothing of its own. With the migration of an earlier version's record.
 */
class ShieldedTransferHoldModelTest {

    private val walletIdHex = "aa"
    private val transfer = unresolvedTransfer()

    /** What the device keeps past the app's process. */
    private val device = InMemoryPreferences()
    private val wallet = FakeShieldedTransferHoldWallet()

    /** On the same [device] this is what a start of the app makes. */
    private fun startLegacy() = LegacyShieldedTransferHolds(CoroutineScope(Dispatchers.Unconfined), device)

    private var legacy = startLegacy()

    private fun model(wallet: ShieldedTransferHoldWallet? = this.wallet) =
        ShieldedTransferHoldModel(walletIdHex, wallet, legacy)

    private fun earlier() = LegacyShieldedTransferHolds.holdOf(legacy.wallets.value, legacy.readFailure.value, walletIdHex)

    private fun offered(model: ShieldedTransferHoldModel?, running: ShieldedTransferCoordinator.State? = null) =
        shieldedTransferOffered(running, model, earlier())

    private fun leaveEarlierRecord() {
        runBlocking { device.edit { it[stringPreferencesKey("shielded_transfer.$walletIdHex")] = "{}" } }
        legacy = startLegacy()
    }

    @Test
    fun `should offer a transfer while the wallet holds nothing`() = runBlocking {
        val model = model()
        model.refresh()
        assertEquals(heldBy(), model.hold)
        assertNull(model.readFailure)
        assertTrue(offered(model))
    }

    @Test
    fun `should not offer a transfer while the wallet says that it holds itself`() = runBlocking {
        wallet.onFile = heldBy(transfer)
        val model = model()
        model.refresh()
        assertEquals(listOf(transfer), model.hold?.transfers)
        assertFalse(offered(model))

        wallet.onFile = heldBy(unreadable = true)
        model.refresh()
        assertFalse("a saved spend that cannot be read holds too", offered(model))
    }

    /** A new model on the same wallet is what a start of the app, or a wallet added again, makes. */
    @Test
    fun `should be held again after the app was started, as long as the wallet says so`() = runBlocking {
        wallet.onFile = heldBy(transfer)
        repeat(2) {
            val model = model()
            model.refresh()
            assertFalse("start ${it + 1}", offered(model))
        }
    }

    @Test
    fun `should end the hold when a sync settles the transfer, with nothing released`() = runBlocking {
        wallet.onFile = heldBy(transfer)
        wallet.onSync = wallet::settle
        val model = model()
        model.refresh()
        model.sync()
        assertEquals(1, wallet.syncs)
        assertEquals(heldBy(), model.hold)
        assertTrue(offered(model))
        assertEquals(emptyList<Any>(), wallet.released)
    }

    @Test
    fun `should stay held after a sync that settles nothing`() = runBlocking {
        wallet.onFile = heldBy(transfer)
        val model = model()
        model.refresh()
        model.sync()
        assertFalse(offered(model))
        assertNull(model.actionFailure)
    }

    @Test
    fun `should release through the wallet and read its answer again`() = runBlocking {
        wallet.onFile = heldBy(transfer, unreadable = true)
        val model = model()
        model.refresh()
        model.release(transfer)
        assertEquals(listOf(transfer), wallet.released)
        assertEquals("the unreadable spend holds on", heldBy(unreadable = true), model.hold)
        assertFalse(offered(model))

        model.releaseUnreadable()
        assertEquals(1, wallet.unreadableReleases)
        assertTrue(offered(model))
    }

    @Test
    fun `should stay held and say why when the wallet refuses a release`() = runBlocking {
        wallet.onFile = heldBy(transfer)
        wallet.releaseError = IllegalStateException("a shielded transfer from this wallet is being sent")
        val model = model()
        model.refresh()
        model.release(transfer)
        assertEquals("a shielded transfer from this wallet is being sent", model.actionFailure)
        assertFalse(offered(model))
        assertFalse(model.isBusy)
    }

    /** The wallet refuses a held transfer whatever the form shows, so the form holds nothing of its own. */
    @Test
    fun `should say that it could not read, and keep the answer from before`() = runBlocking {
        wallet.onFile = heldBy(transfer)
        val model = model()
        model.refresh()
        wallet.readError = IOException("store busy")
        model.refresh()
        assertEquals("store busy", model.readFailure)
        assertFalse("the last answer stands", offered(model))

        val fresh = model()
        fresh.refresh()
        assertNull(fresh.hold)
        assertEquals("store busy", fresh.readFailure)
        assertTrue("not read is not held by the app: the wallet refuses", offered(fresh))
    }

    @Test
    fun `should not offer a transfer while one of this session runs or was not told`() = runBlocking {
        val model = model()
        model.refresh()
        assertFalse(offered(model, ShieldedTransferCoordinator.State.InFlight))
        assertFalse(offered(model, ShieldedTransferCoordinator.State.Completed))
    }

    // Migration

    @Test
    fun `should keep a wallet held by an earlier version's record until the wallet has answered`() = runBlocking {
        leaveEarlierRecord()
        wallet.readError = IOException("no coordinator")
        val model = model()
        assertFalse("before any read", offered(model))
        model.refresh()
        assertEquals(Hold.Record, earlier())
        assertFalse("the read failed", offered(model))
        assertEquals(setOf("shielded_transfer.$walletIdHex"), device.names)

        legacy = startLegacy()
        assertFalse("also after a start of the app", offered(model()))
    }

    @Test
    fun `should not read a wallet that is not ready, and keep the earlier version's record`() = runBlocking {
        leaveEarlierRecord()
        val model = model(wallet = null)
        model.refresh()
        assertEquals(Hold.Record, earlier())
        assertFalse(offered(model))
    }

    /**
     * A read from before a transfer was saved answers "nothing open" after a newer read listed
     * it. Neither the form nor the migration may take that older answer.
     */
    @Test
    fun `should not end an earlier version's hold by a read that a newer one overtook`() = runBlocking {
        leaveEarlierRecord()
        val model = model()
        val slowAnswer = CompletableDeferred<Unit>()
        wallet.beforeAnswer = {
            wallet.beforeAnswer = {}
            slowAnswer.await()
        }
        val older = launch(Dispatchers.Unconfined) { model.refresh() }
        wallet.readError = IOException("store busy")
        model.refresh()
        assertEquals("the newer read failed", "store busy", model.readFailure)

        slowAnswer.complete(Unit)
        older.join()
        assertNull("the older answer is not shown", model.hold)
        assertEquals("store busy", model.readFailure)
        assertEquals("and does not end the migration", Hold.Record, earlier())
        assertEquals(setOf("shielded_transfer.$walletIdHex"), device.names)
        assertFalse(offered(model))
    }

    @Test
    fun `should hand the hold to the wallet once it has answered that the transfer is open`() = runBlocking {
        leaveEarlierRecord()
        wallet.onFile = heldBy(transfer)
        val model = model()
        model.refresh()
        assertEquals("the record is removed", emptySet<String>(), device.names)
        assertEquals(Hold.None, earlier())
        assertFalse("the wallet holds it now", offered(model))

        // And the wallet's hold ends as the wallet's does
        wallet.settle()
        model.refresh()
        assertTrue(offered(model))
    }

    @Test
    fun `should end an earlier version's hold once the wallet has answered that nothing is open`() = runBlocking {
        leaveEarlierRecord()
        val model = model()
        model.refresh()
        assertEquals(emptySet<String>(), device.names)
        assertTrue(offered(model))
        legacy = startLegacy()
        assertTrue("also after a start of the app", offered(model()))
    }

    @Test
    fun `should send nothing while the earlier version's records cannot be read`() = runBlocking {
        runBlocking { device.edit { it[stringPreferencesKey("shielded_transfer.$walletIdHex")] = "{}" } }
        device.readError = IOException("not now")
        legacy = startLegacy()
        val model = model()
        model.refresh()
        assertEquals(Hold.NotRead("not now"), earlier())
        assertFalse(offered(model))

        // "Read again" reads both
        device.readError = null
        model.refresh()
        assertEquals(Hold.None, earlier())
        assertTrue(offered(model))
    }
}
