package org.dashfoundation.dashsdk.wallet

import java.nio.ByteBuffer
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test

/**
 * [IdentityTokenSyncRows] against the blobs
 * `rs-unified-sdk-jni/src/identity_token_sync.rs` writes: a big-endian row
 * count, fixed-width rows, and the full `u64` range of balances and nonces.
 */
class IdentityTokenSyncRowsTest {

    private fun rows(vararg rows: IdentityTokenSyncRow): ByteArray {
        val buffer = ByteBuffer.allocate(4 + rows.size * 112)
        buffer.putInt(rows.size)
        for (row in rows) {
            buffer.put(row.identityId).put(row.tokenId).put(row.contractId)
            buffer.putLong(row.balance.toLong()).putLong(row.identityContractNonce.toLong())
        }
        return buffer.array()
    }

    private val first = IdentityTokenSyncRow(ByteArray(32) { 1 }, ByteArray(32) { 2 }, ByteArray(32), 5uL, 7uL)
    private val second =
        IdentityTokenSyncRow(ByteArray(32) { 3 }, ByteArray(32) { 4 }, ByteArray(32) { 5 }, ULong.MAX_VALUE, 0uL)

    @Test
    fun should_decode_every_row_in_order() {
        assertEquals(listOf(first, second), IdentityTokenSyncRows.decodeList(rows(first, second)))
        assertEquals(emptyList<IdentityTokenSyncRow>(), IdentityTokenSyncRows.decodeList(rows()))
    }

    @Test
    fun should_decode_a_snapshot_with_its_last_sync_time() {
        val list = rows(second)
        val blob = ByteBuffer.allocate(8 + list.size).putLong(-1L).put(list).array()
        val snapshot = IdentityTokenSyncRows.decodeSnapshot(blob)
        assertEquals(ULong.MAX_VALUE, snapshot.lastSyncUnixSeconds)
        assertEquals(listOf(second), snapshot.rows)
        assertArrayEquals(ByteArray(32) { 5 }, snapshot.rows.single().contractId)
    }

    @Test
    fun should_refuse_a_count_that_does_not_match_the_bytes() {
        val truncated = rows(first, second).copyOf(4 + 112)
        assertThrows(IllegalArgumentException::class.java) { IdentityTokenSyncRows.decodeList(truncated) }
    }
}
