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

    /** Any Error raised while reading takes the class too, not only an OOM. */
    @Test
    fun shouldClassAnyErrorWhileReadingAPaidOutput() {
        for (raised in listOf(ExceptionInInitializerError("decoder"), StackOverflowError("deep"))) {
            val error = failureOf { throw raised } as DashSdkError
            assertEquals(PaymentDelivery.MAYBE_SENT, error.delivery)
            assertSame(raised, error.suppressed.single())
        }
    }

    /**
     * When the native handback failure cannot be built at all (here the
     * native library is not loaded, as in every JVM test), the error is
     * Rust's prepared handback failure, not the loading error.
     */
    @Test
    fun shouldFallBackToThePreparedHandbackFailureWhenTheNativeOneCannotBeBuilt() {
        val prepared = DashSDKException(
            code = DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 4,
            message = "prepared",
            consensusError = null,
            paymentDelivery = PaymentDelivery.MAYBE_SENT,
            retryable = false,
        )
        DashSdkError.prepareFallbacks(prepared, arrayOf(null, null, prepared, prepared, null))
        val error = handbackFailure("the output", IllegalStateException("unreadable"))
        assertSame(DashSdkError.preparedHandbackFailure, error)
        assertEquals(PaymentDelivery.MAYBE_SENT, error.delivery)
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

    /**
     * Inline: reading a paid output allocates nothing before the guard, not
     * even the closure over the output, so an OutOfMemoryError right after
     * the paid call still lands inside it.
     */
    @Test
    fun shouldAllocateNothingToReadAPaidOutput() {
        val output = Any()
        val threads = Class.forName("java.lang.management.ManagementFactory")
            .getMethod("getThreadMXBean").invoke(null)
        val counter = Class.forName("com.sun.management.ThreadMXBean")
            .getMethod("getCurrentThreadAllocatedBytes")
        val allocated = { counter.invoke(threads) as Long }
        var read: Any? = null
        repeat(50) {
            read = readingPaidOutput("the output", handback) { output }
            allocated()
        }
        val idleStart = allocated()
        val idle = allocated() - idleStart
        val before = allocated()
        read = readingPaidOutput("the output", handback) { output }
        val reading = allocated() - before
        assertEquals("bytes allocated reading a paid output", idle, reading)
        assertSame(output, read)
    }

    /**
     * A raw handle a paid call returned is released when its Kotlin owner
     * cannot be built, and the failure carries the handback class; an owner
     * that was built keeps it.
     */
    @Test
    fun shouldReleaseAPaidHandleWhoseOwnerCannotBeBuilt() {
        val destroyed = mutableListOf<Long>()
        val failure = runCatching {
            owningPaidHandle("the contact", 42L, { destroyed += it }, handback) {
                throw OutOfMemoryError("heap")
            }
        }.exceptionOrNull() as DashSdkError
        assertEquals(PaymentDelivery.MAYBE_SENT, failure.delivery)
        assertEquals(listOf(42L), destroyed)

        destroyed.clear()
        assertEquals("owner of 7", owningPaidHandle("the contact", 7L, { destroyed += it }, handback) { "owner of $it" })
        assertEquals(emptyList<Long>(), destroyed)
    }

    /** Releasing the handle is no part of the payment: its failure does not take the place of the class. */
    @Test
    fun shouldKeepTheClassWhenThePaidHandleCannotBeReleased() {
        val failure = runCatching {
            owningPaidHandle("the contact", 42L, { throw RuntimeException("Rust panic") }, handback) {
                throw OutOfMemoryError("heap")
            }
        }.exceptionOrNull()
        assertEquals(PaymentDelivery.MAYBE_SENT, (failure as DashSdkError).delivery)
    }

    @Test
    fun shouldReturnTheOutputItReads() {
        assertEquals(7, readingPaidOutput("the output", handback) { 7 })
    }
}
