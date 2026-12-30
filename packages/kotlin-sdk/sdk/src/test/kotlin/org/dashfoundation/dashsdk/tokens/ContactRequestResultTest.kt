package org.dashfoundation.dashsdk.tokens

import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test

/**
 * The numbers the sends of the older contact requests take and return, against the C interface's
 * `CONTACT_REQUEST_INTENT_*` and `CONTACT_REQUEST_OUTCOME_*`, and what becomes of a request whose
 * answer cannot be read.
 */
class ContactRequestResultTest {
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
    fun `should send the intents as the numbers of the C interface`() {
        assertEquals(
            mapOf(ContactRequestIntent.FIRST to 0, ContactRequestIntent.AGAIN to 1),
            ContactRequestIntent.entries.associateWith { it.ffiValue },
        )
    }

    @Test
    fun `should read the outcomes and refuse any other number`() {
        assertEquals(ContactRequestOutcome.SENT, ContactRequestOutcome.of(0))
        assertEquals(ContactRequestOutcome.ALREADY_SENT, ContactRequestOutcome.of(1))
        for (raw in listOf(-1L, 2L)) {
            assertThrows(IllegalStateException::class.java) { ContactRequestOutcome.of(raw) }
        }
    }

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
                ContactRequestResult.of(sent, { destroyed += it }, handback) {
                    throw AssertionError("no owner is built for an answer that does not read")
                }
            }
            assertEquals(PaymentDelivery.MAYBE_SENT, failure.delivery)
            assertEquals(released, destroyed)
        }
    }
}
