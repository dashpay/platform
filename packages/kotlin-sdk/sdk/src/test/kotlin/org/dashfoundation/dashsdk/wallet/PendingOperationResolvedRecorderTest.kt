package org.dashfoundation.dashsdk.wallet

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/** The holder behind `PlatformWalletManager.lastResolvedPendingOperation`. */
@RunWith(RobolectricTestRunner::class)
class PendingOperationResolvedRecorderTest {

    private val row: ByteArray = PendingOperationDecodingTest.GOLDEN_HEX.hex()
        .copyOfRange(4, 4 + PendingOperationDecodingTest.FIRST_ROW_LENGTH)

    @Test
    fun `should publish the operation Rust reported closed`() {
        val recorder = PendingOperationResolvedRecorder()
        assertNull(recorder.last.value)

        recorder.resolved(row)

        assertEquals("0a".repeat(16), recorder.last.value?.idHex)
    }

    @Test
    fun `should drop a row it cannot read and keep the last one`() {
        val recorder = PendingOperationResolvedRecorder()
        recorder.resolved(row)

        // Runs on a native thread: nothing may be thrown back into Rust.
        recorder.resolved(row.copyOf(row.size - 1))
        recorder.resolved(ByteArray(0))

        assertEquals("0a".repeat(16), recorder.last.value?.idHex)
    }

    @Test
    fun `should forget the operation on close and publish none after it`() {
        val recorder = PendingOperationResolvedRecorder()
        recorder.resolved(row)

        recorder.close()
        assertNull(recorder.last.value)

        recorder.resolved(row)
        assertNull("an event arriving after the manager closed is not published", recorder.last.value)
    }

    private fun String.hex(): ByteArray = chunked(2).map { it.toInt(16).toByte() }.toByteArray()
}
