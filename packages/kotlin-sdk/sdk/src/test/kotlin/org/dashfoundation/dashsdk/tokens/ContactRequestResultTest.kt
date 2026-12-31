package org.dashfoundation.dashsdk.tokens

import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Test

/**
 * The numbers the sends and accepts of the older contact requests take and return, against the C
 * interface's `CONTACT_REQUEST_INTENT_*`, `CONTACT_REQUEST_OUTCOME_*` and
 * `MISSING_SHIELDED_ADDRESS_*`, and what becomes of an answer that cannot be read.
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
    fun `should leave the shielded address out only where the user says so`() {
        assertEquals(
            mapOf(ShieldedAddressChoice.GIVE to false, ShieldedAddressChoice.LEAVE_OUT to true),
            ShieldedAddressChoice.entries.associateWith { it.leavesOut },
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
            longArrayOf(42, 7, 0, 0) to listOf(42L),
            longArrayOf(43, 0) to listOf(43L),
            longArrayOf(44, 0, 8, 0) to listOf(44L),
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

    @Test
    fun `should release an established contact whose reason cannot be read`() {
        val unreadable = mapOf(
            null to emptyList(),
            longArrayOf(41) to listOf(41L),
            longArrayOf(42, 8, 0) to listOf(42L),
        )
        for ((accepted, released) in unreadable) {
            val destroyed = mutableListOf<Long>()
            val failure = assertThrows(DashSdkError::class.java) {
                AcceptedContactRequest.of(accepted, { destroyed += it }, handback) {
                    throw AssertionError("no owner is built for an answer that does not read")
                }
            }
            assertEquals(PaymentDelivery.MAYBE_SENT, failure.delivery)
            assertEquals(released, destroyed)
        }
    }

    @Test
    fun `should read why the shielded address is missing and take from Rust whether to tell`() {
        assertNull(MissingShieldedAddress.of(reason = 0, isExpected = 0))
        assertEquals(
            mapOf(
                MissingShieldedAddress.Reason.NETWORK_DOES_NOT_CARRY_IT to 1,
                MissingShieldedAddress.Reason.BUILT_WITHOUT_SHIELDED to 2,
                MissingShieldedAddress.Reason.SHIELDED_NOT_SET_UP to 3,
                MissingShieldedAddress.Reason.IDENTITY_NOT_PROVED to 4,
                MissingShieldedAddress.Reason.IDENTITY_CHANGED to 5,
                MissingShieldedAddress.Reason.NO_SHIELDED_ACCOUNT to 6,
                MissingShieldedAddress.Reason.NOT_WANTED to 7,
            ),
            MissingShieldedAddress.Reason.entries.associateWith { it.ffiValue },
        )
        for (reason in MissingShieldedAddress.Reason.entries) {
            for (isExpected in listOf(true, false)) {
                assertEquals(
                    MissingShieldedAddress(reason, isExpected),
                    MissingShieldedAddress.of(reason.ffiValue.toLong(), if (isExpected) 1 else 0),
                )
            }
        }
    }
}
