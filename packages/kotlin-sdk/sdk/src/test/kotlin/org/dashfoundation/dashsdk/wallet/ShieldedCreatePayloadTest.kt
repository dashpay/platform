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
 * consensus_kind || platform_refusal || diagnostic_utf8...]` in
 * `rs-unified-sdk-jni/src/funding.rs` (`shielded_create_payload`) and Kotlin
 * decodes it in [decodeShieldedCreatePayload]. A silent drift here would lose the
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
        const val UNCONFIRMED: Byte = 4
        const val UNCONFIRMED_WITHOUT_REFUSAL: Byte = 3
        val NO_CONSENSUS = ByteArray(5)
        val NOT_MARKED = byteArrayOf(0)
        val MARKED = byteArrayOf(1)

        /** Code 40719 (`0x9F0F`, little-endian), kind 4 (`State`). */
        val STATE_REFUSAL = byteArrayOf(0x0F, 0x9F.toByte(), 0, 0, 4)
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
            NO_CONSENSUS + NOT_MARKED + diagnostic.encodeToByteArray()
        val e = runCatching { decodeShieldedCreatePayload(packed) }.exceptionOrNull()
        val unconfirmed = e as? DashSdkError.PlatformWallet.ShieldedCreateUnconfirmed
        assertTrue("expected ShieldedCreateUnconfirmed, got $e", unconfirmed != null)
        assertArrayEquals(id, unconfirmed!!.identityId)
        // Rust's class, carried through the payload, not decided here.
        assertEquals(PaymentDelivery.MAYBE_SENT, unconfirmed.delivery)
        assertFalse(unconfirmed.isRetryable)
        assertNull(unconfirmed.consensusError)
        assertFalse(unconfirmed.isPlatformRefusal)
        assertTrue(
            "diagnostic lost: ${unconfirmed.message}",
            unconfirmed.message.orEmpty().contains(diagnostic),
        )
    }

    /// The retry is the native result's: Kotlin reads the byte, whatever the class.
    @Test
    fun unconfirmedReadsTheRetryTheNativeResultCarried() {
        val packed = byteArrayOf(UNCONFIRMED) + id + byteArrayOf(MAYBE_SENT, RETRYABLE) +
            NO_CONSENSUS + NOT_MARKED
        val e = runCatching { decodeShieldedCreatePayload(packed) }.exceptionOrNull()
            as DashSdkError.PlatformWallet.ShieldedCreateUnconfirmed
        assertTrue(e.isRetryable)
    }

    @Test
    fun unconfirmedWithMultibyteUtf8DiagnosticRoundTrips() {
        val diagnostic = "确认失败 — proof ✗ (𝟛 retries)"
        val packed = byteArrayOf(UNCONFIRMED) + id + byteArrayOf(MAYBE_SENT, NOT_RETRYABLE) +
            NO_CONSENSUS + NOT_MARKED + diagnostic.encodeToByteArray()
        val e = runCatching { decodeShieldedCreatePayload(packed) }.exceptionOrNull()
            as DashSdkError.PlatformWallet.ShieldedCreateUnconfirmed
        assertArrayEquals(id, e.identityId)
        assertTrue(e.message.orEmpty().contains(diagnostic))
    }

    @Test
    fun unconfirmedWithEmptyDiagnosticFallsBackToGenericMessage() {
        val packed = byteArrayOf(UNCONFIRMED) + id + byteArrayOf(MAYBE_SENT, NOT_RETRYABLE) +
            NO_CONSENSUS + NOT_MARKED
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
        // Tag 4 without its Platform refusal byte is short too.
        val withoutMarker = unconfirmed + NO_CONSENSUS
        val e3 = runCatching { decodeShieldedCreatePayload(withoutMarker) }.exceptionOrNull()
        assertEquals(IllegalStateException::class, e3!!::class)
    }

    /// A node's refusal is the reason, beside the class: still possibly sent, still no retry.
    @Test
    fun unconfirmedCarriesTheRefusalOfTheNode() {
        val packed = byteArrayOf(UNCONFIRMED) + id + byteArrayOf(MAYBE_SENT, NOT_RETRYABLE) +
            STATE_REFUSAL + NOT_MARKED + "refused".encodeToByteArray()
        val e = runCatching { decodeShieldedCreatePayload(packed) }.exceptionOrNull()
            as DashSdkError.PlatformWallet.ShieldedCreateUnconfirmed
        assertEquals(PlatformConsensusError(40719, ConsensusErrorKind.STATE), e.consensusError)
        assertEquals(PaymentDelivery.MAYBE_SENT, e.delivery)
        assertFalse(e.isRetryable)
        assertFalse(e.isPlatformRefusal)
        assertTrue(e.message.orEmpty().contains("refused"))
    }

    /// Rust's Platform refusal marker reaches the error as Rust set it, beside
    /// the consensus code and the class it goes with, as it does on iOS.
    @Test
    fun shouldCarryThePlatformRefusalMarkerOfTheNativeResult() {
        val packed = byteArrayOf(UNCONFIRMED) + id + byteArrayOf(MAYBE_SENT, NOT_RETRYABLE) +
            STATE_REFUSAL + MARKED + "refused".encodeToByteArray()
        val e = runCatching { decodeShieldedCreatePayload(packed) }.exceptionOrNull()
            as DashSdkError.PlatformWallet.ShieldedCreateUnconfirmed
        assertTrue(e.isPlatformRefusal)
        assertArrayEquals(id, e.identityId)
        assertEquals(PlatformConsensusError(40719, ConsensusErrorKind.STATE), e.consensusError)
        assertEquals(PaymentDelivery.MAYBE_SENT, e.delivery)
        assertFalse(e.isRetryable)
        // The diagnostic starts after the marker byte.
        assertTrue(e.message.orEmpty().startsWith("refused"))
    }

    /// Tag 3, the layout before the marker was carried: its consensus bytes
    /// are read, its diagnostic starts at byte 40, and its first diagnostic
    /// byte is never read as the marker.
    @Test
    fun shouldReadTheLayoutBeforeTheMarkerAsUnmarked() {
        val packed = byteArrayOf(UNCONFIRMED_WITHOUT_REFUSAL) + id +
            byteArrayOf(MAYBE_SENT, NOT_RETRYABLE) + STATE_REFUSAL + "refused".encodeToByteArray()
        val e = runCatching { decodeShieldedCreatePayload(packed) }.exceptionOrNull()
            as DashSdkError.PlatformWallet.ShieldedCreateUnconfirmed
        assertFalse(e.isPlatformRefusal)
        assertEquals(PlatformConsensusError(40719, ConsensusErrorKind.STATE), e.consensusError)
        assertEquals(PaymentDelivery.MAYBE_SENT, e.delivery)
        assertFalse(e.isRetryable)
        assertTrue(e.message.orEmpty().startsWith("refused"))
    }

    /// Tag 2, the layout before the refusal was carried: its diagnostic starts at byte 35.
    @Test
    fun unconfirmedWithoutConsensusBytesKeepsItsClassAndDiagnostic() {
        val packed = byteArrayOf(2) + id + byteArrayOf(MAYBE_SENT, NOT_RETRYABLE) + "timed out".encodeToByteArray()
        val e = runCatching { decodeShieldedCreatePayload(packed) }.exceptionOrNull()
            as DashSdkError.PlatformWallet.ShieldedCreateUnconfirmed
        assertEquals(PaymentDelivery.MAYBE_SENT, e.delivery)
        assertNull(e.consensusError)
        assertFalse(e.isPlatformRefusal)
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
        assertFalse(e.isPlatformRefusal)
        assertTrue(e.message.orEmpty().contains(diagnostic))
    }
}
