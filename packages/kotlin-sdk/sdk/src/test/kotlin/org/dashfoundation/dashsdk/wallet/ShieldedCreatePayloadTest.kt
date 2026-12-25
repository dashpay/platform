package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.errors.ConsensusErrorKind
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.errors.PlatformConsensusError
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Regression coverage for the shielded-create codec boundary: Rust encodes
 * `[tag || identity_id[32] || delivery || retryable || consensus_code_le[4] ||
 * consensus_kind || diagnostic_utf8...]` in
 * `rs-unified-sdk-jni/src/funding.rs` and Kotlin decodes it in
 * [decodeShieldedCreatePayload]. A silent drift here would lose the
 * identity id, delivery class, retry, refusal or diagnostic on an ambiguous broadcast — the exact state a
 * retry must never be built from.
 */
class ShieldedCreatePayloadTest {

    private val id = ByteArray(32) { (it + 1).toByte() }

    private companion object {
        // `PlatformWalletFFIPaymentDelivery` discriminants.
        const val NONE: Byte = 0
        const val MAYBE_SENT: Byte = 2
        const val NOT_RETRYABLE: Byte = 0
        const val RETRYABLE: Byte = 1
        const val UNCONFIRMED: Byte = 3
        val NO_CONSENSUS = ByteArray(5)
    }

    @Test
    fun successReturnsTheIdentityId() {
        val packed = byteArrayOf(0) + id + byteArrayOf(NONE, NOT_RETRYABLE)
        assertArrayEquals(id, decodeShieldedCreatePayload(packed))
    }

    @Test
    fun unconfirmedThrowsTypedErrorWithIdAndDiagnostic() {
        val diagnostic = "proof wait timed out after 3 retries"
        val packed = byteArrayOf(UNCONFIRMED) + id + byteArrayOf(MAYBE_SENT, NOT_RETRYABLE) +
            NO_CONSENSUS + diagnostic.encodeToByteArray()
        val e = runCatching { decodeShieldedCreatePayload(packed) }.exceptionOrNull()
        val unconfirmed = e as? DashSdkError.PlatformWallet.ShieldedCreateUnconfirmed
        assertTrue("expected ShieldedCreateUnconfirmed, got $e", unconfirmed != null)
        assertArrayEquals(id, unconfirmed!!.identityId)
        // Rust's class, carried through the payload, not decided here.
        assertEquals(PaymentDelivery.MAYBE_SENT, unconfirmed.delivery)
        assertFalse(unconfirmed.isRetryable)
        assertNull(unconfirmed.consensusError)
        assertTrue(
            "diagnostic lost: ${unconfirmed.message}",
            unconfirmed.message.orEmpty().contains(diagnostic),
        )
    }

    /// The retry is the native result's: Kotlin reads the byte, whatever the class.
    @Test
    fun unconfirmedReadsTheRetryTheNativeResultCarried() {
        val packed = byteArrayOf(UNCONFIRMED) + id + byteArrayOf(MAYBE_SENT, RETRYABLE) + NO_CONSENSUS
        val e = runCatching { decodeShieldedCreatePayload(packed) }.exceptionOrNull()
            as DashSdkError.PlatformWallet.ShieldedCreateUnconfirmed
        assertTrue(e.isRetryable)
    }

    @Test
    fun unconfirmedWithMultibyteUtf8DiagnosticRoundTrips() {
        val diagnostic = "确认失败 — proof ✗ (𝟛 retries)"
        val packed = byteArrayOf(UNCONFIRMED) + id + byteArrayOf(MAYBE_SENT, NOT_RETRYABLE) +
            NO_CONSENSUS + diagnostic.encodeToByteArray()
        val e = runCatching { decodeShieldedCreatePayload(packed) }.exceptionOrNull()
            as DashSdkError.PlatformWallet.ShieldedCreateUnconfirmed
        assertArrayEquals(id, e.identityId)
        assertTrue(e.message.orEmpty().contains(diagnostic))
    }

    @Test
    fun unconfirmedWithEmptyDiagnosticFallsBackToGenericMessage() {
        val packed = byteArrayOf(UNCONFIRMED) + id + byteArrayOf(MAYBE_SENT, NOT_RETRYABLE) + NO_CONSENSUS
        val e = runCatching { decodeShieldedCreatePayload(packed) }.exceptionOrNull()
            as DashSdkError.PlatformWallet.ShieldedCreateUnconfirmed
        assertArrayEquals(id, e.identityId)
        assertTrue(
            e.message.orEmpty().contains("shielded identity create broadcast unconfirmed"),
        )
    }

    @Test
    fun shortPayloadIsRejected() {
        val e = runCatching { decodeShieldedCreatePayload(ByteArray(32)) }.exceptionOrNull()
        assertEquals(IllegalStateException::class, e!!::class)
        val unconfirmed = byteArrayOf(UNCONFIRMED) + id + byteArrayOf(MAYBE_SENT, NOT_RETRYABLE)
        val e2 = runCatching { decodeShieldedCreatePayload(unconfirmed) }.exceptionOrNull()
        assertEquals(IllegalStateException::class, e2!!::class)
    }

    /// A node's refusal is the reason, beside the class: still possibly sent, still no retry.
    @Test
    fun unconfirmedCarriesTheRefusalOfTheNode() {
        val packed = byteArrayOf(UNCONFIRMED) + id + byteArrayOf(MAYBE_SENT, NOT_RETRYABLE) +
            byteArrayOf(0x0F, 0x9F.toByte(), 0, 0, 4) + "refused".encodeToByteArray()
        val e = runCatching { decodeShieldedCreatePayload(packed) }.exceptionOrNull()
            as DashSdkError.PlatformWallet.ShieldedCreateUnconfirmed
        assertEquals(PlatformConsensusError(40719, ConsensusErrorKind.STATE), e.consensusError)
        assertEquals(PaymentDelivery.MAYBE_SENT, e.delivery)
        assertFalse(e.isRetryable)
        assertTrue(e.message.orEmpty().contains("refused"))
    }

    /// Tag 2, the layout before the refusal was carried: its diagnostic starts at byte 35.
    @Test
    fun unconfirmedWithoutConsensusBytesKeepsItsClassAndDiagnostic() {
        val packed = byteArrayOf(2) + id + byteArrayOf(MAYBE_SENT, NOT_RETRYABLE) + "timed out".encodeToByteArray()
        val e = runCatching { decodeShieldedCreatePayload(packed) }.exceptionOrNull()
            as DashSdkError.PlatformWallet.ShieldedCreateUnconfirmed
        assertEquals(PaymentDelivery.MAYBE_SENT, e.delivery)
        assertNull(e.consensusError)
        assertTrue(e.message.orEmpty().contains("timed out"))
    }

    /// An earlier native library's success is 33 bytes: still a success.
    @Test
    fun legacySuccessReturnsTheIdentityId() {
        assertArrayEquals(id, decodeShieldedCreatePayload(byteArrayOf(0) + id))
    }

    /// An earlier native library's unconfirmed result (tag 1) puts its
    /// diagnostic right after the id. Its first bytes are text, never a
    /// delivery class or a retry: the error is unclassified and not retryable.
    @Test
    fun legacyUnconfirmedNeverGrantsRetry() {
        val diagnostic = "proof wait timed out"
        val packed = byteArrayOf(1) + id + diagnostic.encodeToByteArray()
        val e = runCatching { decodeShieldedCreatePayload(packed) }.exceptionOrNull()
            as DashSdkError.PlatformWallet.ShieldedCreateUnconfirmed
        assertArrayEquals(id, e.identityId)
        assertEquals(null, e.delivery)
        assertFalse(e.isRetryable)
        assertTrue(e.message.orEmpty().contains(diagnostic))
    }
}
