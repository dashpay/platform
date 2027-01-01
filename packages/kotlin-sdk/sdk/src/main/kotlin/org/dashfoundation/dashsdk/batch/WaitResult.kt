package org.dashfoundation.dashsdk.batch

import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.handbackFailure
import org.dashfoundation.dashsdk.errors.readingPaidOutput

/**
 * The evidence a successful typed write handed back (`dash_sdk_*_with_wait_result`, the votes),
 * or why there is none to read, as [walletWriteEvidenceOf] reads a wallet write's:
 * [WalletWriteEvidenceResult.NotWritten] for no text, [WalletWriteEvidenceResult.Unreadable] for
 * text that is not the object the contract describes. It never throws for the evidence: the
 * write's success is its result code's.
 */
internal fun waitEvidenceResultOf(json: String?): WaitEvidenceResult {
    if (json == null) return WalletWriteEvidenceResult.NotWritten
    return try {
        WaitEvidenceResult.Available(BatchJson.waitEvidence(json))
    } catch (e: Throwable) {
        WalletWriteEvidenceResult.Unreadable(e.toString())
    }
}

/**
 * The evidence of a successful typed write, from the text its native call returned, read as
 * [waitEvidenceResultOf] reads it. Built inside the handback guard ([readingPaidOutput]): only a
 * failure to build the result itself (the heap cannot hold it) is thrown, with Rust's handback
 * class ([failure]), since the write already went through.
 */
internal fun waitEvidenceResult(
    json: String?,
    failure: (String, Throwable) -> DashSdkError = ::handbackFailure,
): WaitEvidenceResult = readingPaidOutput("the write's evidence", failure) { waitEvidenceResultOf(json) }

/**
 * The evidence, or, for a missing or unreadable one, a failure with the classification a typed
 * write's `...WithWaitResult` call threw before it returned a [WaitEvidenceResult]: Rust's
 * handback failure for an outcome that went through (possibly sent, not retryable, not
 * Platform's refusal), whose message starts "wait evidence: ". For a caller that keeps that
 * throwing behaviour; the React Native bridge does until its own forms change.
 *
 * For a missing evidence it is the failure the call threw before. For an unreadable one only
 * the text differs: the message carries [WalletWriteEvidenceResult.Unreadable.reason] (the
 * exception's class and message), and the suppressed cause is an `IllegalStateException` with
 * that reason, not the original parse exception, which the result does not keep.
 */
fun WaitEvidenceResult.evidenceOrThrow(): WaitEvidence = when (this) {
    is WaitEvidenceResult.Available -> evidence
    WalletWriteEvidenceResult.NotWritten ->
        throw handbackFailure("wait evidence", IllegalStateException("the write succeeded but returned no wait evidence"))
    is WalletWriteEvidenceResult.Unreadable -> throw handbackFailure("wait evidence", IllegalStateException(reason))
}

/**
 * The outcome a successful batch call handed back (`dash_sdk_batch_execute`,
 * `platform_wallet_batch_execute`), or why there is none to read, as [waitEvidenceResultOf] reads
 * a typed write's evidence: [WalletWriteEvidenceResult.NotWritten] for no text,
 * [WalletWriteEvidenceResult.Unreadable] for text that is not the object the contract describes.
 * It never throws for the outcome: the call's success is its result code's.
 */
internal fun batchOutcomeOf(json: String?): BatchOutcome {
    if (json == null) return WalletWriteEvidenceResult.NotWritten
    return try {
        BatchOutcome.Available(BatchJson.outcome(json))
    } catch (e: Throwable) {
        WalletWriteEvidenceResult.Unreadable(e.toString())
    }
}

/**
 * The evidence a successful wallet write handed back (`platform_wallet_*_with_wait_result`),
 * or why there is none to read: [WalletWriteEvidenceResult.NotWritten] for no text,
 * [WalletWriteEvidenceResult.Unreadable] for text that is not the object the contract
 * describes. It never throws for the evidence: the write's success is its result code's, so
 * nothing in the text turns it into a failure. A step name or an absent reason this version
 * does not know is kept as written.
 */
internal fun walletWriteEvidenceOf(json: String?): WalletWriteEvidenceResult {
    if (json == null) return WalletWriteEvidenceResult.NotWritten
    return try {
        WalletWriteEvidenceResult.Available(BatchJson.walletWriteEvidence(json))
    } catch (e: Throwable) {
        WalletWriteEvidenceResult.Unreadable(e.toString())
    }
}

/**
 * The evidence of a successful wallet write that returns nothing, from the text its native
 * call returned. Built inside the handback guard ([readingPaidOutput]): only a failure to
 * build the result itself (the heap cannot hold it) is thrown, with Rust's handback class
 * ([failure]), since the write already went through.
 */
internal fun walletWriteEvidenceResult(
    json: String?,
    failure: (String, Throwable) -> DashSdkError = ::handbackFailure,
): WalletWriteEvidenceResult = readingPaidOutput("the write's evidence", failure) { walletWriteEvidenceOf(json) }

/**
 * The output of a successful wallet write, [value], with the evidence its native call put into
 * [waitResultOut], read as [walletWriteEvidenceResult] reads it.
 *
 * [value] is read inside the handback guard and the function is inline, so nothing is
 * allocated between the paid call's return and the guard: a primitive output (a balance) is
 * boxed inside it, and a failure to box it, or to build the result, carries Rust's handback
 * class ([failure]) like any other failure to hand back a paid output. Run the native call
 * before, not inside [value]: a refusal thrown there is the call's, not a hand-back failure.
 */
internal inline fun <T> walletWriteResult(
    waitResultOut: Array<String?>,
    failure: (String, Throwable) -> DashSdkError = ::handbackFailure,
    value: () -> T,
): WalletWriteResult<T> = readingPaidOutput("the write's result", failure) {
    WalletWriteResult(value(), walletWriteEvidenceOf(waitResultOut[0]))
}

/** A slot for a wallet write's evidence: the JNI puts the text into its one element. */
internal fun waitResultSlot(): Array<String?> = arrayOfNulls(1)

/**
 * A wallet write's twin body: runs [send], the plain form's body, with a fresh evidence slot and
 * returns its output with the evidence the call put into the slot, read as [walletWriteResult]
 * reads it. A refusal [send] throws is the write's own. Inline, so a primitive output (a balance)
 * is boxed only inside the handback guard.
 */
internal inline fun <T> sendWithWaitResult(send: (waitResultOut: Array<String?>) -> T): WalletWriteResult<T> {
    val out = waitResultSlot()
    val value = send(out)
    return walletWriteResult(out) { value }
}
