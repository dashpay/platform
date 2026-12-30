package org.dashfoundation.dashsdk.tokens

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

/** The bytes `contact_sync_report_blob` (`rs-unified-sdk-jni/src/tokens.rs`) lays out. */
class ContactSyncReportTest {

    private fun id(byte: Int) = ByteArray(32) { byte.toByte() }

    private fun count(count: Int) = byteArrayOf(0, 0, 0, count.toByte())

    @Test
    fun `should tell which identities a read did not cover, and how`() {
        val report = Dashpay.ContactSyncReport.of(
            byteArrayOf(0, 0, 1, 2, 0, 1) + count(2) + id(1) + id(2) + count(0) + count(1) + id(3),
        )
        assertEquals(0x0102L, report.attemptedCount)
        assertFalse(report.isComplete)
        assertTrue(report.reachedNone)
        assertEquals(listOf(id(1), id(2)).map { it.toList() }, report.failedIdentities.map { it.toList() })
        assertTrue(report.degradedIdentities.isEmpty())
        assertEquals(listOf(id(3).toList()), report.unpersistedIdentities.map { it.toList() })

        val complete = Dashpay.ContactSyncReport.of(byteArrayOf(0, 0, 0, 1, 1, 0) + ByteArray(12))
        assertTrue(complete.isComplete)
        assertFalse(complete.reachedNone)
    }

    /** A list that was cut would name fewer identities, so more would count as read. */
    @Test
    fun `should refuse bytes that do not fit`() {
        val whole = ByteArray(6) + count(1) + id(1) + count(0) + count(0)
        Dashpay.ContactSyncReport.of(whole)
        val tooMany = ByteArray(6) + byteArrayOf(-1, -1, -1, -1) + ByteArray(8)
        for (blob in listOf(ByteArray(0), whole.copyOf(whole.size - 1), whole + 0, tooMany)) {
            assertThrows("${blob.size}", IllegalStateException::class.java) { Dashpay.ContactSyncReport.of(blob) }
        }
    }
}
