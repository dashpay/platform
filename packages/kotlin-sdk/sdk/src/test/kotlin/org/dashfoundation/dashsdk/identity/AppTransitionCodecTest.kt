package org.dashfoundation.dashsdk.identity

import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertSame
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Host-JVM tests of [AppTransitionCodec]. The hex is what
 * `rs-unified-sdk-jni/src/app_transition/tests.rs` pins; change both together.
 */
class AppTransitionCodecTest {

    private val zeros = "00".repeat(32)

    private fun bytes(hex: String): ByteArray =
        hex.chunked(2).map { it.toInt(16).toByte() }.toByteArray()

    private fun refusal(status: Int, ownerId: String = zeros, currentKeyId: Int = 0): ByteArray =
        bytes("%02x00000003666f6f$ownerId%08x".format(status, currentKeyId))

    private val review =
        "00" + "07".repeat(32) + "08".repeat(32) + "00000004030102" +
            "ff00000004566f746501" + "07".repeat(32) + "00000300000000020800" + "0000000476306572"

    @Test
    fun `should decode a review with its signing key and summary`() {
        val decoded = AppTransitionCodec.review(bytes(review))

        assertArrayEquals(ByteArray(32) { 7 }, decoded.ownerId)
        assertArrayEquals(ByteArray(32) { 8 }, decoded.transitionHash)
        assertEquals(
            AppTransitionSigningKey(4, KeyPurpose.TRANSFER, SecurityLevel.CRITICAL, KeyType.ECDSA_HASH160),
            decoded.signingKey,
        )
        assertEquals("Vote", decoded.summary.kindName)
        assertEquals("v0er", decoded.summary.details)
        assertEquals(3, decoded.summary.userFeeIncrease)
        assertFalse(decoded.summary.complete)
        assertTrue(decoded.summary.kind is ParsedStateTransitionKind.Other)
    }

    @Test
    fun `should throw each refusal as its own exception`() {
        fun refused(blob: ByteArray): AppTransitionException {
            val fromReview = assertThrows(AppTransitionException::class.java) { AppTransitionCodec.review(blob) }
            val fromSign = assertThrows(AppTransitionException::class.java) { AppTransitionCodec.signed(blob) }
            assertEquals(fromReview.javaClass, fromSign.javaClass)
            assertEquals("foo", fromReview.message)
            return fromReview
        }

        assertTrue(refused(refusal(1)) is AppTransitionException.Unsupported)
        assertTrue(refused(refusal(2)) is AppTransitionException.Invalid)
        val notHeld = refused(refusal(3, ownerId = "05".repeat(32))) as AppTransitionException.NotHeld
        assertArrayEquals(ByteArray(32) { 5 }, notHeld.ownerId)
        assertTrue(refused(refusal(4)) is AppTransitionException.NoEligibleKey)
        val changed = refused(refusal(5, currentKeyId = 2)) as AppTransitionException.KeyChanged
        assertEquals(2, changed.currentKeyId)
        assertTrue(refused(refusal(6)) is AppTransitionException.ReadFailed)
        assertTrue(refused(refusal(7)) is AppTransitionException.SigningFailed)
    }

    @Test
    fun `should decode signed bytes and their transaction id`() {
        val signed = AppTransitionCodec.signed(bytes("00" + "09".repeat(32) + "00000003010203"))

        assertArrayEquals(byteArrayOf(1, 2, 3), signed.signedBytes)
        assertArrayEquals(ByteArray(32) { 9 }, signed.transactionId)
    }

    @Test
    fun `should decode each outcome`() {
        fun outcome(hex: String) = AppTransitionCodec.outcome(bytes(hex))

        assertEquals(AppTransitionOutcome.Confirmed, outcome("0000000000"))
        assertEquals(AppTransitionOutcome.Pending, outcome("0100000000"))
        assertEquals(AppTransitionOutcome.NotSent, outcome("0200000000"))
        assertEquals(AppTransitionOutcome.Stale, outcome("0300000000"))
        assertEquals(AppTransitionOutcome.InsufficientCredits, outcome("0400000000"))
        assertEquals(AppTransitionOutcome.Rejected("no"), outcome("05000000026e6f"))
    }

    @Test
    fun `should report an outcome it cannot read as pending`() {
        for (hex in listOf("", "00", "7f00000000", "0500000002")) {
            assertEquals(hex, AppTransitionOutcome.Pending, AppTransitionCodec.outcome(bytes(hex)))
        }
    }

    @Test
    fun `should report a lost submission result as pending and rethrow a refusal to send`() {
        fun failure(delivery: PaymentDelivery?) =
            DashSdkError.fromNative(DashSDKException(1006, "native", null, delivery))

        assertEquals(
            AppTransitionOutcome.Pending,
            AppTransitionCodec.submitted { throw failure(PaymentDelivery.MAYBE_SENT) },
        )
        for (delivery in listOf(PaymentDelivery.NOT_SENT, null)) {
            val refusal = failure(delivery)
            assertSame(
                refusal,
                assertThrows(DashSdkError::class.java) { AppTransitionCodec.submitted { throw refusal } },
            )
        }
    }

    @Test
    fun `should keep a key id above the signed range as its bit pattern`() {
        val decoded = AppTransitionCodec.review(bytes(review.replace("00000004030102", "ffffffff030102")))

        assertEquals(UInt.MAX_VALUE, decoded.signingKey.id.toUInt())
    }

    @Test
    fun `should refuse a malformed review or signature result`() {
        for (hex in listOf("", "00", "7f00000003666f6f${zeros}00000000", review.replace("04030102", "04ff0102"), "${review}00")) {
            assertThrows(hex, DashSdkError.SerializationError::class.java) { AppTransitionCodec.review(bytes(hex)) }
        }
        val leftOver = bytes("00" + "09".repeat(32) + "0000000101" + "ff")
        assertThrows(DashSdkError.SerializationError::class.java) { AppTransitionCodec.signed(leftOver) }
    }
}
