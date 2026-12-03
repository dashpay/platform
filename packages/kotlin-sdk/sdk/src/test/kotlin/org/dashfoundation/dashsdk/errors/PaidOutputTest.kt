package org.dashfoundation.dashsdk.errors

import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.junit.Assert.assertEquals
import org.junit.Assert.assertSame
import org.junit.Test

/**
 * [readingPaidOutput] re-classes only a failure Kotlin raises while reading
 * the output of a paid call; JVM tests never load the native library, so the
 * handback failure is a stand-in with the class Rust gives it.
 */
class PaidOutputTest {
    private val handback = { what: String, cause: Throwable ->
        DashSdkError.fromNative(
            DashSDKException(
                code = DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 5,
                message = what,
                consensusError = null,
                paymentDelivery = PaymentDelivery.MAYBE_SENT,
                retryable = false,
            ),
        ).also { it.addSuppressed(cause) }
    }

    private fun failureOf(read: () -> Unit): Throwable =
        runCatching { readingPaidOutput("the output", handback, read) }.exceptionOrNull()!!

    @Test
    fun shouldClassAFailureKotlinRaisesWhileReadingAPaidOutput() {
        for (raise in listOf<() -> Unit>(
            { check(false) { "wrong size" } },
            { require(false) { "bad hex" } },
            { throw DashSdkError.SerializationError("malformed JSON") },
        )) {
            val error = failureOf(raise) as DashSdkError
            assertEquals(PaymentDelivery.MAYBE_SENT, error.delivery)
            assertEquals(false, error.isRetryable)
            assertEquals(1, error.suppressed.size)
        }
    }

    /**
     * Running out of memory while reading the output of a paid call is a
     * failure to read it too: it takes the handback class, never escapes
     * unclassified.
     */
    @Test
    fun shouldClassAnOutOfMemoryErrorWhileReadingAPaidOutput() {
        val error = failureOf { throw OutOfMemoryError("heap") } as DashSdkError
        assertEquals(PaymentDelivery.MAYBE_SENT, error.delivery)
        assertEquals(false, error.isRetryable)
    }

    @Test
    fun shouldKeepTheClassOfAnErrorMappedFromANativeResult() {
        val native = DashSdkError.fromNative(
            DashSDKException(
                code = DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 6,
                message = "classed by Rust",
                consensusError = null,
                paymentDelivery = PaymentDelivery.NOT_SENT,
                retryable = true,
            ),
        )
        assertSame(native, failureOf { throw native })
        val unclassified = DashSdkError.fromNative(DashSDKException(1006, "no class"))
        assertSame(unclassified, failureOf { throw unclassified })
    }

    @Test
    fun shouldReturnTheOutputItReads() {
        assertEquals(7, readingPaidOutput("the output", handback) { 7 })
    }
}
