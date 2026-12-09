package org.dashfoundation.dashsdk.wallet

import java.nio.ByteBuffer
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The changeset a paid address call hands back (`u32 rowCount` then per row
 * `u8 addressType, u8[20] hash, u64 balance`) is read only when it holds
 * exactly its declared rows; anything else is refused, never read as a short
 * or empty result.
 */
class AddressChangesetDecodingTest {

    private fun blob(declared: Int, rows: Int): ByteArray {
        val buffer = ByteBuffer.allocate(4 + rows * 29)
        buffer.putInt(declared)
        repeat(rows) { i ->
            buffer.put(0)
            buffer.put(ByteArray(20) { i.toByte() })
            buffer.putLong(1_000L + i)
        }
        return buffer.array()
    }

    @Test
    fun `should read every declared row of a well-formed changeset`() {
        val rows = decodeChangesetRows(blob(declared = 2, rows = 2))

        assertEquals(2, rows.size)
        assertArrayEquals(ByteArray(20) { 1 }, rows[1].hash)
        assertEquals(1_001L, rows[1].balance)
    }

    @Test
    fun `should read a zero-row changeset as an empty list`() {
        assertTrue(decodeChangesetRows(blob(declared = 0, rows = 0)).isEmpty())
    }

    @Test
    fun `should refuse a changeset missing rows it declares`() {
        assertThrows(IllegalArgumentException::class.java) {
            decodeChangesetRows(blob(declared = 3, rows = 2))
        }
    }

    @Test
    fun `should refuse a changeset shorter than its row count`() {
        assertThrows(IllegalArgumentException::class.java) {
            decodeChangesetRows(ByteArray(2))
        }
    }

    @Test
    fun `should refuse a changeset with bytes past its declared rows`() {
        assertThrows(IllegalArgumentException::class.java) {
            decodeChangesetRows(blob(declared = 1, rows = 2))
        }
    }
}
