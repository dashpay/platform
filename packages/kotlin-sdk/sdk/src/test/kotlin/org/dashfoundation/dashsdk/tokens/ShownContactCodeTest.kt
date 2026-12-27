package org.dashfoundation.dashsdk.tokens

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Test

/**
 * The bytes `DashpayNative.showContactCode` returns, against `shown_code_blob` in
 * `rs-unified-sdk-jni/src/dashpay.rs`, whose test pins the same example.
 */
class ShownContactCodeTest {

    private val text = "dash:?du=a"

    private fun blob(kind: Int, recorded: Int, validUntil: List<Int>, code: String = text) =
        (listOf(kind, recorded) + validUntil).map { it.toByte() }.toByteArray() + code.toByteArray()

    @Test
    fun `should read a shown code from its bytes`() {
        assertEquals(
            ShownContactCode(text, ContactCodeKind.KEY_EXCHANGE_REQUEST, validUntil = 1_798_243_200, recorded = true),
            ShownContactCode.of(blob(2, 1, listOf(0x6B, 0x2F, 0x03, 0x80))),
        )
        assertEquals(
            "a time after 2038",
            ShownContactCode(text, ContactCodeKind.OLDER_REQUEST, validUntil = 0xFFFF_FFFE, recorded = false),
            ShownContactCode.of(blob(1, 0, listOf(0xFF, 0xFF, 0xFF, 0xFE))),
        )
    }

    /** Never a code with nothing in it, nor one whose kind an app would have to guess. */
    @Test
    fun `should refuse bytes that hold no code it knows`() {
        val valid = listOf(0, 0, 0, 1)
        for (bytes in listOf(null, byteArrayOf(), blob(2, 1, valid, code = ""), blob(0, 0, valid), blob(3, 0, valid))) {
            assertThrows(IllegalStateException::class.java) { ShownContactCode.of(bytes) }
        }
    }

    /** The code has a key in it. */
    @Test
    fun `should leave the code out of its text`() {
        assertFalse(ShownContactCode.of(blob(2, 1, listOf(0, 0, 0, 1))).toString().contains(text))
    }

    @Test
    fun `should tell the kinds of a code by the numbers of the C interface`() {
        assertEquals(
            mapOf(1 to ContactCodeKind.OLDER_REQUEST, 2 to ContactCodeKind.KEY_EXCHANGE_REQUEST),
            listOf(1, 2).associateWith(ContactCodeKind::of),
        )
        for (raw in listOf(0, 3, -1)) assertThrows(IllegalStateException::class.java) { ContactCodeKind.of(raw) }
    }
}
