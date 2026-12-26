package org.dashfoundation.dashsdk.reactnative

import java.util.concurrent.atomic.AtomicBoolean

/** What a paying call failed with, and whether it had started to pay ([classingByPayment]). */
internal class PayingCallException(val failure: Throwable, val hasStartedPaying: Boolean) :
    Exception(failure.message, failure)

/**
 * Runs [block], which makes one call that pays and passes its argument on as the
 * SDK's `onPaying`: the SDK calls that right before it asks Rust to pay. What
 * [block] throws is told apart by it ([ErrorInfo]): before, nothing was sent,
 * whatever class the error has (Rust gives a failed read one too); from then on
 * an error with no class may have been sent.
 */
internal suspend fun <T> classingByPayment(block: suspend (onPaying: () -> Unit) -> T): T {
    val hasStartedPaying = AtomicBoolean(false)
    return try {
        block { hasStartedPaying.set(true) }
    } catch (failure: Throwable) {
        throw PayingCallException(failure, hasStartedPaying.get())
    }
}

/**
 * A call that pays returned, and what it returned could not be read. The
 * payment happened, so [ErrorInfo] reports it as Rust reports a payment whose
 * result is not known: code 18, `maybeSent`.
 */
internal class PaidResultUnreadException(what: String, cause: Throwable) :
    Exception("$what may have been sent: its result could not be read (${cause.message}). Do not send it again.", cause)

/**
 * What [read] takes out of the [result] a paying call returned; [result] is
 * closed afterwards. Once such a call has returned, its outcome is what the
 * caller gets: a close that fails is only reported, and a [read] that fails is a
 * [PaidResultUnreadException], never an error that could pass for a refusal.
 * [what] names the payment in its message.
 */
internal inline fun <R : AutoCloseable, T> takingPaidResult(
    result: R,
    what: String,
    noinline report: (String, Throwable) -> Unit,
    read: (R) -> T,
): T = payingWith(result, report) {
    try {
        read(it)
    } catch (failure: Throwable) {
        throw PaidResultUnreadException(what, failure)
    }
}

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

/** Closes [closeable]. Throws nothing, not even where the failure cannot be reported. */
internal fun closeReporting(closeable: AutoCloseable, report: (String, Throwable) -> Unit) {
    try {
        closeable.close()
    } catch (failure: Throwable) {
        try {
            report("Could not close what a paying call used", failure)
        } catch (_: Throwable) {
            // The outcome of the payment matters more than the log.
        }
    }
}
