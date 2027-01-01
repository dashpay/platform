package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.wallet.UnfinishedAssetLock.Action
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Decoding of the unfinished asset locks BLOB, pinned to the bytes the JNI
 * layer writes by [GOLDEN_HEX].
 */
class UnfinishedAssetLockDecodingTest {

    @Test
    fun `should decode the golden rows in Rust's order`() {
        val (registration, topUp) = decodeUnfinishedAssetLocks(GOLDEN_HEX.hex())

        assertArrayEquals(ByteArray(32) { 0x71 }, registration.outPoint.txid)
        assertEquals("${"71".repeat(32)}:1", registration.outPoint.outPointHex)
        assertEquals(TrackedAssetLock.FundingType.IDENTITY_REGISTRATION, registration.fundingType)
        assertEquals(TrackedAssetLock.Status.BROADCAST, registration.status)
        assertEquals(1_000_000L, registration.amountDuffs)
        assertEquals(Action.RegisterIdentity(identityIndex = 3), registration.action)
        assertFalse(registration.acknowledged)

        assertEquals(0, topUp.outPoint.vout)
        assertEquals(TrackedAssetLock.FundingType.IDENTITY_TOP_UP_NOT_BOUND, topUp.fundingType)
        assertEquals(TrackedAssetLock.Status.RECOVERED_FROM_CHAIN, topUp.status)
        assertEquals(7L, topUp.amountDuffs)
        assertEquals(Action.TopUpIdentity(ByteArray(32) { 0x42 }), topUp.action)
        assertTrue(topUp.acknowledged)
    }

    @Test
    fun `should name the same lock after a caller changed the txid it was given`() {
        val outPoint = decodeUnfinishedAssetLocks(GOLDEN_HEX.hex())[0].outPoint
        outPoint.txid.fill(0)
        assertArrayEquals(ByteArray(32) { 0x71 }, outPoint.txid)
    }

    @Test
    fun `should decode a zero count as an empty list`() {
        assertEquals(emptyList<UnfinishedAssetLock>(), decodeUnfinishedAssetLocks("00000000".hex()))
    }

    @Test
    fun `should map every action number Rust sends`() {
        val expected = listOf(
            Action.RegisterIdentity(identityIndex = 3),
            Action.RegistrationSlotTaken(identityIndex = 3),
            Action.TopUpIdentity(ByteArray(32)),
            Action.LoadIdentity(identityIndex = 3),
            Action.AssignRecipient,
        )
        expected.forEachIndexed { number, action ->
            val bytes = GOLDEN_HEX.hex()
            bytes[ACTION_OFFSET + 3] = number.toByte()
            assertEquals(action, decodeUnfinishedAssetLocks(bytes)[0].action)
        }
    }

    @Test
    fun `should fail on a row this build cannot read rather than leave the lock out`() {
        for (offset in listOf(FUNDING_TYPE_OFFSET, STATUS_OFFSET, ACTION_OFFSET)) {
            val bytes = GOLDEN_HEX.hex()
            bytes[offset + 3] = 77
            assertThrows("offset $offset", DashSdkError.SerializationError::class.java) {
                decodeUnfinishedAssetLocks(bytes)
            }
        }
    }

    @Test
    fun `should refuse a truncated BLOB and one with bytes left over`() {
        val golden = GOLDEN_HEX.hex()
        for (malformed in listOf(golden.copyOf(golden.size - 1), golden + 0)) {
            assertThrows(DashSdkError.SerializationError::class.java) { decodeUnfinishedAssetLocks(malformed) }
        }
    }

    private companion object {
        const val FUNDING_TYPE_OFFSET = 4 + 32 + 4
        const val STATUS_OFFSET = FUNDING_TYPE_OFFSET + 4
        const val ACTION_OFFSET = STATUS_OFFSET + 4 + 8

        /** `GOLDEN_HEX` of `rs-unified-sdk-jni/src/unfinished_asset_locks.rs`; change both together. */
        val GOLDEN_HEX = listOf(
            "00000002",
            // row 0
            "71".repeat(32), "00000001", "00000000", "00000001", "00000000000f4240", "00000000", "00000003",
            "00".repeat(32), "00",
            // row 1
            "72".repeat(32), "00000000", "00000002", "00000005", "0000000000000007", "00000002", "00000000",
            "42".repeat(32), "01",
        ).joinToString("")

        fun String.hex(): ByteArray = chunked(2).map { it.toInt(16).toByte() }.toByteArray()
    }
}
