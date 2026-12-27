package org.dashfoundation.dashsdk.reactnative

import java.util.concurrent.atomic.AtomicBoolean
import kotlinx.coroutines.CoroutineScope

/** What a paying call failed with, and whether it had started to pay ([launchPayingOnce]). */
internal class PayingCallException(val failure: Throwable, val hasStartedPaying: Boolean) :
    Exception(failure.message, failure)

/**
 * [launchSettlingOnce] for a [block] that makes one call that pays and passes its
 * argument on as the SDK's `onPaying`: the SDK calls that right before it asks
 * Rust to pay. Every rejection is told apart by it ([ErrorInfo]): before, nothing
 * was sent, whatever class the error has (Rust gives a failed read one too), also
 * when the call is cancelled before [block] starts; from then on an error with no
 * class may have been sent.
 */
internal fun CoroutineScope.launchPayingOnce(
    target: PromiseTarget,
    report: (String, Throwable) -> Unit,
    block: suspend (onPaying: () -> Unit) -> Any?,
) {
    val hasStartedPaying = AtomicBoolean(false)
    val classed = object : PromiseTarget {
        override fun resolve(value: Any?) = target.resolve(value)

        override fun reject(error: Throwable) = target.reject(PayingCallException(error, hasStartedPaying.get()))
    }
    launchSettlingOnce(classed, report) { block { hasStartedPaying.set(true) } }
}

/**
 * What [read] takes out of the [result] a paying call returned; [result] is
 * closed afterwards. Once such a call has returned, its outcome is what the
 * caller gets: a close that fails is only reported. The SDK has read what Rust
 * returned by then, and gave its own error where it could not.
 */
internal inline fun <R : AutoCloseable, T> takingPaidResult(
    result: R,
    noinline report: (String, Throwable) -> Unit,
    read: (R) -> T,
): T = payingWith(result, report, read)

/**
 * [pay] with [input], which is closed afterwards. A close that fails is only
 * reported: [pay] may have paid by then, and what it returned or threw is what
 * the caller gets.
 */
internal inline fun <I : AutoCloseable, T> payingWith(
    input: I,
    noinline report: (String, Throwable) -> Unit,
    pay: (I) -> T,
): T = try {
    pay(input)
} finally {
    closeReporting(input, report)
}

/**
 * What [read] gives of the result of a paying call besides its outcome, or null where
 * that fails, which is only reported as [failed]: it says nothing against the outcome.
 */
internal inline fun <T : Any> orNullReporting(
    failed: String,
    noinline report: (String, Throwable) -> Unit,
    read: () -> T,
): T? = try {
    read()
} catch (failure: Throwable) {
    reportSafely(failed, failure, report)
    null
}

/** Closes [closeable]. Throws nothing, not even where the failure cannot be reported. */
internal fun closeReporting(closeable: AutoCloseable, report: (String, Throwable) -> Unit) {
    try {
        closeable.close()
    } catch (failure: Throwable) {
        reportSafely("Could not close what a paying call used", failure, report)
    }
}

/** The outcome of the payment matters more than the log. */
internal fun reportSafely(message: String, failure: Throwable, report: (String, Throwable) -> Unit) {
    try {
        report(message, failure)
    } catch (_: Throwable) {
        // Nothing is left to tell it to.
    }
}
