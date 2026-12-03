package org.dashfoundation.dashsdk.errors

import kotlin.coroutines.cancellation.CancellationException
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.ffi.HandbackNative

/**
 * [read] over the output of a paid native call that already succeeded
 * (← Swift `PlatformWalletError.readingPaidOutput`). The payment's effect
 * already happened, so a failure to read that output (a decode error, a
 * missing field, a value of the wrong size) is reported with Rust's
 * handback class ([handbackFailure]) instead of no class: read without one,
 * it would pass for a refusal before any payment and invite a second one. A
 * [DashSdkError] mapped from a native result keeps that result's class (or
 * its absence): only a failure Kotlin raises itself is re-classed.
 *
 * [failure] builds the error for [what] and the cause; tests replace it, as
 * JVM tests never load the native library.
 */
internal fun <T> readingPaidOutput(
    what: String,
    failure: (String, Throwable) -> DashSdkError = ::handbackFailure,
    read: () -> T,
): T =
    try {
        read()
    } catch (e: CancellationException) {
        throw e
    } catch (e: DashSdkError) {
        if (e.native != null) throw e
        throw failure(what, e)
    } catch (e: Exception) {
        throw failure(what, e)
    } catch (e: OutOfMemoryError) {
        throw failure(what, e)
    }

/**
 * The error for an output of a paid call Kotlin cannot read: the native
 * handback failure ([HandbackNative.throwFailure], Rust's class) mapped into
 * the public hierarchy, with the decode failure kept as a suppressed
 * exception. When the heap cannot hold it, Rust's prepared handback failure
 * ([DashSdkError.preparedHandbackFailure], mapped at load); a prepared error
 * is shared, so it never takes the per-call decode failure.
 */
internal fun handbackFailure(what: String, cause: Throwable): DashSdkError =
    try {
        val native = try {
            HandbackNative.throwFailure("$what: ${cause.message}")
            error("HandbackNative.throwFailure returned without throwing")
        } catch (e: DashSDKException) {
            e
        }
        DashSdkError.fromNative(native).also {
            if (!DashSdkError.isPrepared(it)) it.addSuppressed(cause)
        }
    } catch (oom: OutOfMemoryError) {
        DashSdkError.preparedHandbackFailure ?: throw oom
    }
