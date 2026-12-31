package org.dashfoundation.dashsdk.errors

import android.util.Log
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
 *
 * Inline, so [read] allocates no closure: call it right after the paid
 * native call returns, with every step up to the returned value inside
 * [read], and nothing is allocated before the `try`.
 */
internal inline fun <T> readingPaidOutput(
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
    } catch (e: Throwable) {
        // Any other failure, an Error included (an OutOfMemoryError, a class
        // that fails to load or initialize while decoding): the paid call
        // already went through.
        throw failure(what, e)
    }

/**
 * [own] the raw [handle] a paid native call returned, inside the handback
 * guard ([readingPaidOutput]): when building its Kotlin owner fails (an
 * OutOfMemoryError, say), [destroy] releases the handle and the failure
 * carries Rust's handback class, since the paid call already went through.
 * Inline, so nothing is allocated between the paid call's return and the
 * guard. [failure] as in [readingPaidOutput].
 */
internal inline fun <T> owningPaidHandle(
    what: String,
    handle: Long,
    destroy: (Long) -> Unit,
    failure: (String, Throwable) -> DashSdkError = ::handbackFailure,
    own: (Long) -> T,
): T {
    var owned = false
    try {
        return readingPaidOutput(what, failure) { own(handle).also { owned = true } }
    } finally {
        if (!owned && handle != 0L) releasingAfterPaidCall(what) { destroy(handle) }
    }
}

/**
 * [release] what a paid native call used or returned for [what]. How the call
 * ended is known by then, and a release that fails (a Rust panic reaches the
 * JVM as a plain RuntimeException) says nothing about the payment: it is
 * logged and never takes the place of the result or of the classed failure.
 */
internal inline fun releasingAfterPaidCall(what: String, release: () -> Unit) {
    try {
        release()
    } catch (e: Throwable) {
        logFailedRelease(what, e)
    }
}

/** Never throws: a log that cannot be written is no failure of the payment either. */
internal fun logFailedRelease(what: String, cause: Throwable) {
    try {
        Log.w("PaidOutput", "Could not release $what after its call ended", cause)
    } catch (_: Throwable) {
    }
}

/**
 * The error for an output of a paid call Kotlin cannot read: the native
 * handback failure ([HandbackNative.throwFailure], Rust's class) mapped into
 * the public hierarchy, with the decode failure kept as a suppressed
 * exception. When it cannot be built (the heap cannot hold it,
 * [HandbackNative] fails to load, or the export returns without throwing),
 * Rust's prepared handback failure ([DashSdkError.preparedHandbackFailure],
 * mapped at load); a prepared error is shared, so it never takes the
 * per-call decode failure.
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
    } catch (e: Throwable) {
        if (e is CancellationException) throw e
        DashSdkError.preparedHandbackFailure ?: throw e
    }
