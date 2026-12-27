package org.dashfoundation.example.ui.wallet

import androidx.compose.ui.graphics.Color
import org.dashfoundation.dashsdk.persistence.WalletTransaction
import org.dashfoundation.dashsdk.persistence.entities.TransactionEntity
import org.dashfoundation.dashsdk.persistence.entities.TxoEntity
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Test

/** What the transaction list and detail say about one wallet's side of a transaction. */
class WalletTransactionTextTest {

    private val standard = 0
    private val assetLock = 6

    /** The shared row holds another wallet's values (+90, incoming, fee 5). */
    private fun entry(net: Long?, direction: Int?, fee: Long? = null, kind: Int = standard) =
        WalletTransaction(
            record = TransactionEntity(
                txid = ByteArray(32),
                transactionData = ByteArray(0),
                transactionTypeKind = kind,
                netAmount = 90,
                direction = 0,
                fee = 5,
            ),
            netAmount = net,
            direction = direction,
            fee = fee,
        )

    @Test
    fun `should say a side Rust has not worked out is unavailable`() {
        val pending = entry(net = null, direction = null)
        assertEquals("Amount unavailable", displayAmount(pending, null))
        assertEquals("Direction unavailable", directionName(pending.direction))
        assertEquals("Direction unavailable", typeDescription(pending))
        assertEquals(Color.Gray, transactionColor(pending))
    }

    @Test
    fun `should show each wallet its own side of one payment`() {
        val sender = entry(net = -1_022_600, direction = 1, fee = 22_600)
        val receiver = entry(net = 1_000_000, direction = 0)
        assertEquals("-0.01022600 DASH", displayAmount(sender, null))
        assertEquals("Sent", typeDescription(sender))
        assertEquals("+0.01000000 DASH", displayAmount(receiver, null))
        assertEquals("Received", typeDescription(receiver))
        assertNotEquals(transactionColor(sender), transactionColor(receiver))
    }

    @Test
    fun `should name every direction code`() {
        assertEquals(
            listOf("Incoming", "Outgoing", "Internal", "CoinJoin", "Unknown"),
            (0..4).map(::directionName),
        )
        assertEquals("Self-Transfer", typeDescription(entry(net = -5, direction = 2)))
        assertEquals("CoinJoin", typeDescription(entry(net = 0, direction = 3)))
    }

    @Test
    fun `should format signed duffs exactly`() {
        assertEquals("+0.00000000 DASH", formattedNetAmount(entry(net = 0, direction = 2)))
        assertEquals("-0.00000100 DASH", formattedNetAmount(entry(net = -100, direction = 1)))
        assertEquals("+1.50000000 DASH", formattedNetAmount(entry(net = 150_000_000, direction = 0)))
        assertEquals(
            "-92233720368.54775808 DASH",
            formattedNetAmount(entry(net = Long.MIN_VALUE, direction = 1)),
        )
    }

    @Test
    fun `should name a masternode transaction that moved none of the wallet's coins`() {
        val payloadOnly = entry(net = null, direction = null, kind = 2)
        assertEquals("Provider Registration", typeDescription(payloadOnly))
        assertEquals("Amount unavailable", displayAmount(payloadOnly, null))
        val zero = entry(net = 0, direction = 2, kind = 4)
        assertEquals("Provider Update Service", displayAmount(zero, null))
        assertEquals("-0.00000500 DASH", displayAmount(entry(net = -500, direction = 2, kind = 4), null))
    }

    @Test
    fun `should show an asset lock's funding amount, not the wallet's debit`() {
        val lock = entry(net = -100_200, direction = 2, fee = 200, kind = assetLock)
        assertEquals("-0.00100000 DASH", displayAmount(lock, 100_000))
        assertEquals("Asset Lock", typeDescription(lock))
    }

    /** A restored wallet has no tracking row for a lock it already used. */
    @Test
    fun `should take an untracked asset lock's amount from the wallet's accounting`() {
        val restored = entry(net = -400_012_000, direction = 2, fee = 12_000, kind = assetLock)
        assertEquals("-4.00000000 DASH", displayAmount(restored, null))
    }

    @Test
    fun `should not guess an untracked asset lock's amount`() {
        val unavailable = "Asset Lock (amount unavailable)"
        // Another wallet paid for part of it, so the fee is unknown
        assertEquals(unavailable, displayAmount(entry(net = -400_012_000, direction = 2, kind = assetLock), null))
        // Part of the debit left the wallet
        assertEquals(unavailable, displayAmount(entry(net = -500, direction = 1, fee = 5, kind = assetLock), null))
        // Not accounted for yet
        assertEquals(unavailable, displayAmount(entry(net = null, direction = null, kind = assetLock), null))
    }

    @Test
    fun `should show an output's transaction id as block explorers write it`() {
        val wireTxid = ByteArray(32) { it.toByte() }
        val txo = TxoEntity(outpoint = wireTxid + byteArrayOf(2, 0, 0, 0), vout = 2, amount = 1, address = "y")
        assertEquals(
            "1f1e1d1c1b1a191817161514131211100f0e0d0c0b0a09080706050403020100:2",
            outPointLabel(txo),
        )
    }
}
