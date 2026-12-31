package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.ffi.TokensNative
import org.dashfoundation.dashsdk.tokens.ContactRequestRef
import org.dashfoundation.dashsdk.tokens.EstablishedContactRef
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test

/**
 * The numbers `KeyExchangesNative.sendContactRequestV2` takes and returns, against the
 * `KEY_EXCHANGE_REQUEST_*` constants in `rs-platform-wallet-ffi/src/key_exchange_contact_requests.rs`.
 */
class KeyExchangeContactRequestResultTest {

    /** Stands in for the native handback failure, which carries this class. */
    private val handback = { what: String, cause: Throwable ->
        DashSdkError.fromNative(
            DashSDKException(
                code = DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 5,
                message = "$what: ${cause.message}",
                consensusError = null,
                paymentDelivery = PaymentDelivery.MAYBE_SENT,
                retryable = false,
            ),
        )
    }

    @Test
    fun `should ask for a first request and for a rotation by their numbers`() {
        assertEquals(
            mapOf(KeyExchangeRequestIntent.FIRST to 0, KeyExchangeRequestIntent.ROTATION to 1),
            KeyExchangeRequestIntent.entries.associateWith { it.ffiValue },
        )
    }

    @Test
    fun `should tell a request paid for now from one sent before`() {
        assertEquals(KeyExchangeRequestOutcome.SENT, KeyExchangeRequestOutcome.of(0))
        assertEquals(KeyExchangeRequestOutcome.ALREADY_SENT, KeyExchangeRequestOutcome.of(1))
        for (raw in listOf(-1L, 2L, 1L shl 32)) {
            assertThrows(IllegalStateException::class.java) { KeyExchangeRequestOutcome.of(raw) }
        }
    }

    /**
     * The request may be paid for by the time its longs come back: longs Kotlin cannot read are
     * reported as possibly sent, never as a refusal, and a handle among them is released.
     */
    @Test
    fun `should report an unreadable answer as possibly sent and release its handle`() {
        val unreadable = mapOf(
            null to emptyList(),
            longArrayOf() to emptyList(),
            longArrayOf(41) to listOf(41L),
            longArrayOf(42, 7) to listOf(42L),
        )
        for ((sent, released) in unreadable) {
            val destroyed = mutableListOf<Long>()
            val failure = assertThrows(DashSdkError::class.java) {
                KeyExchangeContactRequestResult.of(sent, { destroyed += it }, handback) {
                    throw AssertionError("no owner is built for an answer that does not read")
                }
            }
            assertEquals(PaymentDelivery.MAYBE_SENT, failure.delivery)
            assertEquals(released, destroyed)
        }
    }

    /**
     * JVM tests have no native library, so destroying a request or a contact fails here. Closing what
     * a paid call returned does not throw that at the caller, who would take it for a failed payment.
     */
    @Test
    fun `should close without an error when the native handle cannot be destroyed`() {
        assertThrows(Throwable::class.java) { TokensNative.contactRequestDestroy(41) }
        assertThrows(Throwable::class.java) { TokensNative.establishedContactDestroy(42) }

        val sent = KeyExchangeContactRequestResult(ContactRequestRef(41), KeyExchangeRequestOutcome.SENT)
        assertEquals(KeyExchangeRequestOutcome.SENT, sent.use { it.outcome })
        assertEquals("accepted", EstablishedContactRef(42).use { "accepted" })
    }
}
