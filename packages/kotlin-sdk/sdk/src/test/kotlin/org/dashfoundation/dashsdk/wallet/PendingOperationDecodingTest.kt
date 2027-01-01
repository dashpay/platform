package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.errors.DashSdkError
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Decoding of the pending operations BLOB, pinned to the bytes the JNI layer
 * writes by [GOLDEN_HEX].
 */
class PendingOperationDecodingTest {

    @Test
    fun `should decode the golden rows in Rust's order with every optional gated by its flag`() {
        val rows = decodePendingOperations(GOLDEN_HEX.hex())

        assertEquals(4, rows.size)
        val open = rows[0]
        assertArrayEquals(ByteArray(16) { 0x0a }, open.id)
        assertEquals("0a".repeat(16), open.idHex)
        assertArrayEquals(ByteArray(32) { 1 }, open.walletId)
        assertEquals(PendingOperationKind.IdentityTopUpFromAddresses(ByteArray(32) { 2 }), open.kind)
        assertEquals(PendingOperationStatus.Dispatched, open.status)
        assertTrue(open.isOpen)
        assertFalse(open.outcomeApplied)
        assertTrue(open.isStalled)
        assertTrue(open.canAbandon)
        assertEquals(1_700_000_000L, open.createdAtUnixSeconds)
        assertEquals(1_700_000_256L, open.lastAttemptAtUnixSeconds)
        assertNull(open.closedAtUnixSeconds)
        assertEquals(3L, open.rebroadcasts)

        val failed = rows[1]
        assertEquals(PendingOperationStatus.FailedPaid(height = 1234, code = 40001), failed.status)
        assertFalse(failed.isOpen)
        assertTrue(failed.outcomeApplied)
        assertFalse(failed.canAbandon)
        assertNull(failed.lastAttemptAtUnixSeconds)
        assertEquals(2L, failed.closedAtUnixSeconds)

        val unreadable = rows[2]
        assertEquals(PendingOperationKind.Unknown(tag = 9), unreadable.kind)
        assertEquals(PendingOperationStatus.Unreadable, unreadable.status)
        assertTrue(unreadable.isOpen)

        val transfer = rows[3]
        assertEquals(
            PendingOperationKind.IdentityCreditTransfer(
                identityId = ByteArray(32) { 2 },
                recipientId = ByteArray(32) { 3 },
            ),
            transfer.kind,
        )
        assertEquals(PendingOperationStatus.Landed(height = 77), transfer.status)
        assertEquals(7L, transfer.lastAttemptAtUnixSeconds)
        assertEquals(8L, transfer.closedAtUnixSeconds)
    }

    @Test
    fun `should decode a zero count as an empty list`() {
        assertEquals(emptyList<PendingOperation>(), decodePendingOperations("00000000".hex()))
    }

    @Test
    fun `should decode one row alone as the event carries it`() {
        val listed = GOLDEN_HEX.hex()
        val first = decodePendingOperations(listed)[0]
        // The event's row is the list's row without the count.
        val alone = listed.copyOfRange(4, 4 + FIRST_ROW_LENGTH)
        assertEquals(first, decodePendingOperation(alone))
        assertThrows(DashSdkError.SerializationError::class.java) { decodePendingOperation(alone + 0) }
    }

    @Test
    fun `should name every kind Rust sends, with the identities its row holds`() {
        val identity = ByteArray(32) { 2 }
        val recipient = ByteArray(32) { 3 }
        // `should_send_every_kind_as_the_number_rust_gave_it` pins the same numbers in Rust.
        val expected = mapOf(
            1 to PendingOperationKind.IdentityTopUpFromAddresses(identity),
            2 to PendingOperationKind.IdentityCreditWithdrawal(identity),
            16 to PendingOperationKind.IdentityCreditTransfer(identity, recipient),
            17 to PendingOperationKind.IdentityCreditTransferToAddresses(identity),
            19 to PendingOperationKind.PlatformAddressTransfer,
            20 to PendingOperationKind.PlatformAddressWithdrawal,
            21 to PendingOperationKind.ShieldFromAddresses,
            23 to PendingOperationKind.ShieldFromIdentity(identity),
        )
        for ((number, kind) in expected) {
            val bytes = GOLDEN_HEX.hex()
            bytes[KIND_OFFSET + 3] = number.toByte()
            recipient.copyInto(bytes, COUNTERPARTY_OFFSET)
            assertEquals(kind, decodePendingOperations(bytes)[0].kind)
        }
    }

    @Test
    fun `should tell a credit transfer's two identities apart`() {
        val one = ByteArray(32) { 2 }
        val other = ByteArray(32) { 3 }
        assertFalse(
            PendingOperationKind.IdentityCreditTransfer(one, other) ==
                PendingOperationKind.IdentityCreditTransfer(other, one),
        )
        // The same identity in another kind is another operation.
        assertFalse(
            PendingOperationKind.ShieldFromIdentity(one) as PendingOperationKind ==
                PendingOperationKind.IdentityCreditTransferToAddresses(one),
        )
    }

    /** A native library from before the row held the counterparty: refused, never misread. */
    @Test
    fun `should refuse a row without the counterparty`() {
        val row = GOLDEN_HEX.hex().copyOfRange(4, 4 + FIRST_ROW_LENGTH)
        val counterparty = COUNTERPARTY_OFFSET - 4
        val older = row.copyOfRange(0, counterparty) + row.copyOfRange(counterparty + 32, row.size)
        assertThrows(DashSdkError.SerializationError::class.java) { decodePendingOperation(older) }
        assertThrows(DashSdkError.SerializationError::class.java) {
            decodePendingOperations(byteArrayOf(0, 0, 0, 2) + older + older)
        }
    }

    @Test
    fun `should list a kind this build has no case for as unknown and keep the other rows`() {
        val bytes = GOLDEN_HEX.hex()
        bytes[KIND_OFFSET + 3] = 77
        val rows = decodePendingOperations(bytes)
        assertEquals(4, rows.size)
        assertEquals(PendingOperationKind.Unknown(tag = 77), rows[0].kind)
        // What Rust decided about the row is still read.
        assertTrue(rows[0].isOpen)
        assertTrue(rows[0].canAbandon)
        assertEquals(PendingOperationStatus.FailedPaid(height = 1234, code = 40001), rows[1].status)
    }

    @Test
    fun `should list a status this build has no case for as unknown and keep the other rows`() {
        val bytes = GOLDEN_HEX.hex()
        bytes[STATUS_OFFSET + 3] = 8
        val rows = decodePendingOperations(bytes)
        assertEquals(4, rows.size)
        assertEquals(PendingOperationStatus.Unknown(raw = 8), rows[0].status)
        assertTrue(rows[0].isOpen)
        assertEquals(PendingOperationStatus.Unreadable, rows[2].status)
    }

    @Test
    fun `should map every status number Rust sends`() {
        val expected = listOf(
            PendingOperationStatus.Recorded,
            PendingOperationStatus.Dispatched,
            PendingOperationStatus.Landed(height = 0),
            PendingOperationStatus.FailedPaid(height = 0, code = 0),
            PendingOperationStatus.CannotLand,
            PendingOperationStatus.Unattributed(height = 0),
            PendingOperationStatus.Abandoned,
            PendingOperationStatus.Unreadable,
        )
        expected.forEachIndexed { number, status ->
            val bytes = GOLDEN_HEX.hex()
            bytes[STATUS_OFFSET + 3] = number.toByte()
            assertEquals(status, decodePendingOperations(bytes)[0].status)
        }
    }

    @Test
    fun `should refuse a truncated blob and trailing bytes`() {
        val bytes = GOLDEN_HEX.hex()
        assertThrows(DashSdkError.SerializationError::class.java) {
            decodePendingOperations(bytes.copyOf(bytes.size - 1))
        }
        assertThrows(DashSdkError.SerializationError::class.java) {
            decodePendingOperations(bytes + 0)
        }
    }

    @Test
    fun `should compare operations by their bytes`() {
        val one = decodePendingOperations(GOLDEN_HEX.hex())
        val other = decodePendingOperations(GOLDEN_HEX.hex())
        assertEquals(one, other)
        assertEquals(one[0].hashCode(), other[0].hashCode())
        assertFalse(one[0] == one[1])
    }

    @Test
    fun `should map the three store statuses and refuse another`() {
        assertEquals(PendingOperationStoreStatus.IN_MEMORY, decodePendingOperationStoreStatus(0))
        assertEquals(PendingOperationStoreStatus.FILE, decodePendingOperationStoreStatus(1))
        assertEquals(PendingOperationStoreStatus.DATABASE, decodePendingOperationStoreStatus(2))
        assertThrows(DashSdkError.SerializationError::class.java) { decodePendingOperationStoreStatus(3) }
    }

    private fun String.hex(): ByteArray = chunked(2).map { it.toInt(16).toByte() }.toByteArray()

    internal companion object {
        /** count + id + walletId. */
        const val KIND_OFFSET = 4 + 16 + 32

        /** kind + kindTag + identityId after [KIND_OFFSET]. */
        const val COUNTERPARTY_OFFSET = KIND_OFFSET + 4 + 2 + 32

        const val STATUS_OFFSET = COUNTERPARTY_OFFSET + 32

        /** The first golden row: every fixed field, one optional time. */
        const val FIRST_ROW_LENGTH = 16 + 32 + 4 + 2 + 32 + 32 + 4 + 8 + 4 + 4 + 8 + 1 + 8 + 1 + 4

        /**
         * Mirrors `pending_operations::tests::GOLDEN_HEX` in rs-unified-sdk-jni, which
         * asserts the JNI encoder writes exactly these bytes; change both together.
         */
        const val GOLDEN_HEX =
            "00000004" +
            // row 0
            "0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a" +
            "0101010101010101010101010101010101010101010101010101010101010101" +
            "00000001" +
            "0000" +
            "0202020202020202020202020202020202020202020202020202020202020202" +
            "0000000000000000000000000000000000000000000000000000000000000000" +
            "00000001" +
            "0000000000000000" +
            "00000000" +
            "01" +
            "00" +
            "01" +
            "01" +
            "000000006553f100" +
            "01" +
            "000000006553f200" +
            "00" +
            "00000003" +
            // row 1
            "0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b" +
            "0101010101010101010101010101010101010101010101010101010101010101" +
            "00000001" +
            "0000" +
            "0202020202020202020202020202020202020202020202020202020202020202" +
            "0000000000000000000000000000000000000000000000000000000000000000" +
            "00000003" +
            "00000000000004d2" +
            "00009c41" +
            "00" +
            "01" +
            "00" +
            "00" +
            "0000000000000001" +
            "00" +
            "01" +
            "0000000000000002" +
            "00000000" +
            // row 2
            "0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c" +
            "0101010101010101010101010101010101010101010101010101010101010101" +
            "00000000" +
            "0009" +
            "0000000000000000000000000000000000000000000000000000000000000000" +
            "0000000000000000000000000000000000000000000000000000000000000000" +
            "00000007" +
            "0000000000000000" +
            "00000000" +
            "01" +
            "00" +
            "00" +
            "00" +
            "0000000000000005" +
            "00" +
            "00" +
            "00000000" +
            // row 3
            "0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d" +
            "0101010101010101010101010101010101010101010101010101010101010101" +
            "00000010" +
            "0000" +
            "0202020202020202020202020202020202020202020202020202020202020202" +
            "0303030303030303030303030303030303030303030303030303030303030303" +
            "00000002" +
            "000000000000004d" +
            "00000000" +
            "00" +
            "01" +
            "00" +
            "00" +
            "0000000000000006" +
            "01" +
            "0000000000000007" +
            "01" +
            "0000000000000008" +
            "00000000"
    }
}
