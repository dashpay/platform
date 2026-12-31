package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.ffi.ShieldedTransferHoldData
import org.dashfoundation.dashsdk.ffi.ShieldedUnresolvedTransferData
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ShieldedTransferHoldTest {
    @Test
    fun shouldKeepWhatATransferDoesNotSayAbsentAndCopyItsScope() {
        val activity = ByteArray(32) { 7 }
        val hold = ShieldedTransferHold.fromNative(
            ShieldedTransferHoldData(
                true,
                arrayOf(
                    ShieldedUnresolvedTransferData(
                        9, activity, null, false, -1L, false, -1L, false, -1L, 0,
                    ),
                ),
            ),
        )
        activity[0] = 0
        assertTrue(hold.unreadable)
        val transfer = hold.transfers.single()
        assertEquals(9u, transfer.accountIndex)
        assertArrayEquals(ByteArray(32) { 7 }, transfer.activityId)
        assertNull(transfer.recipient)
        assertNull(transfer.amount)
        assertNull(transfer.fee)
        assertNull(transfer.startedAtMs)
        assertEquals(0u, transfer.rebroadcasts)
    }

    @Test
    fun shouldPreserveUnsignedValuesAndTheRecipient() {
        val recipient = ByteArray(43) { 5 }
        val hold = ShieldedTransferHold.fromNative(
            ShieldedTransferHoldData(
                false,
                arrayOf(
                    ShieldedUnresolvedTransferData(
                        -1, ByteArray(32), recipient, true, -1L, true, 5L, true, 1_700_000_000_000L, -1,
                    ),
                ),
            ),
        )
        recipient[0] = 0
        assertFalse(hold.unreadable)
        val transfer = hold.transfers.single()
        assertEquals(UInt.MAX_VALUE, transfer.accountIndex)
        assertArrayEquals(ByteArray(43) { 5 }, transfer.recipient)
        assertEquals(ULong.MAX_VALUE, transfer.amount)
        assertEquals(5uL, transfer.fee)
        assertEquals(1_700_000_000_000uL, transfer.startedAtMs)
        assertEquals(UInt.MAX_VALUE, transfer.rebroadcasts)
    }

    @Test
    fun shouldReadAWalletThatNothingHolds() {
        val hold = ShieldedTransferHold.fromNative(ShieldedTransferHoldData(false, emptyArray()))
        assertTrue(hold.transfers.isEmpty())
        assertFalse(hold.unreadable)
    }
}
