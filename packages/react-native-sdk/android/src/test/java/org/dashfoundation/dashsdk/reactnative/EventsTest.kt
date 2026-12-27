package org.dashfoundation.dashsdk.reactnative

import org.dashfoundation.dashsdk.wallet.ShieldedBalanceUpdate
import org.dashfoundation.dashsdk.wallet.ShieldedLocalBalanceState
import org.dashfoundation.dashsdk.wallet.WalletSyncEvent
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class EventsTest {

    @Test
    fun shouldForwardTheShieldedSyncSignals() {
        assertEquals(
            mapOf("type" to "shieldedSyncProgress", "managerId" to M, "scanned" to "1200", "blockHeight" to "250000"),
            Events.syncEvent(M, WalletSyncEvent.ShieldedProgress(1200, 250_000)),
        )
        assertEquals(
            mapOf("type" to "shieldedTreeProgress", "managerId" to M, "committed" to "10", "total" to "0"),
            Events.syncEvent(M, WalletSyncEvent.ShieldedTreeProgress(10, 0)),
        )
        assertEquals(
            mapOf("type" to "shieldedSyncCompleted", "managerId" to M, "syncUnixSeconds" to "1766000000", "walletCount" to 2),
            Events.syncEvent(M, WalletSyncEvent.ShieldedPassCompleted(1_766_000_000, 2)),
        )
    }

    /** Signals the contract has no event for are not sent. */
    @Test
    fun shouldDropSignalsTheContractDoesNotCarry() {
        assertNull(Events.syncEvent(M, WalletSyncEvent.Generic("debug")))
        assertNull(Events.syncEvent(M, WalletSyncEvent.Error("failed")))
        assertNull(Events.syncEvent(M, WalletSyncEvent.PlatformAddressPassCompleted(1, 1, 1)))
    }

    @Test
    fun shouldSendABalanceEventWithTheUpdatesFields() {
        val update = ShieldedBalanceUpdate(ByteArray(32) { 0xaa.toByte() }, 1, ShieldedLocalBalanceState.Unbound)
        assertEquals(
            mapOf(
                "type" to "shieldedBalance",
                "managerId" to M,
                "walletId" to "aa".repeat(32),
                "revision" to "1",
                "state" to mapOf("kind" to "unbound"),
            ),
            Events.shieldedBalance(M, update),
        )
        assertEquals(
            mapOf("type" to "dashPaySyncing", "managerId" to M, "syncing" to true),
            Events.dashPaySyncing(M, true),
        )
    }

    /** The SDK holds the latest update per wallet; a wallet whose update changed has one to announce. */
    @Test
    fun shouldAnnounceOnlyTheWalletsWhoseUpdateChanged() {
        val a1 = update(0xaa, 1)
        val a2 = update(0xaa, 2)
        val b1 = update(0xbb, 1)
        assertEquals(listOf(a1), Events.changedBalances(emptyMap(), mapOf("a" to a1)))
        assertEquals(listOf(b1), Events.changedBalances(mapOf("a" to a1), mapOf("a" to a1, "b" to b1)))
        assertEquals(listOf(a2), Events.changedBalances(mapOf("a" to a1, "b" to b1), mapOf("a" to a2, "b" to b1)))
        // The manager closed: the map is emptied, and nothing is announced.
        assertEquals(emptyList<ShieldedBalanceUpdate>(), Events.changedBalances(mapOf("a" to a2), emptyMap()))
    }

    private fun update(walletByte: Int, revision: Long) =
        ShieldedBalanceUpdate(ByteArray(32) { walletByte.toByte() }, revision, ShieldedLocalBalanceState.RestoreIncomplete)

    private companion object {
        const val M = "manager-1"
    }
}
