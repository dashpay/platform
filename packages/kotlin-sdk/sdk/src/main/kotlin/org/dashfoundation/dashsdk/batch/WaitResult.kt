package org.dashfoundation.dashsdk.batch

import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.handbackFailure
import org.dashfoundation.dashsdk.errors.readingPaidOutput

/**
 * The evidence a native write returned when asked for it (`dash_sdk_*_with_wait_result`).
 * A successful call always returns it; a missing or unreadable one is a failure to hand
 * back the outcome of a write that may already have executed.
 */
internal fun waitEvidenceOf(json: String?): WaitEvidence = readingPaidOutput("wait evidence") {
    BatchJson.waitEvidence(checkNotNull(json) { "the write succeeded but returned no wait evidence" })
}

/**
 * The evidence a successful wallet write returned when asked for it
 * (`platform_wallet_*_with_wait_result`), or `null` when it returned none.
 *
 * The write's success is its result code's, never this text's. A write that succeeded
 * normally writes its evidence; one that did not has a bug on the Rust side, which logs it,
 * and its value still stands: `null` here, never an exception. Text that breaks the contract
 * is a failure to hand back the outcome of a write that already went through: it is thrown
 * with Rust's handback class ([failure], by default [handbackFailure]: may have been sent,
 * not retryable) and the decode failure kept, as [waitEvidenceOf] does for a typed write's,
 * never as an error the app would take for a refusal and send again. A step name or an absent
 * reason this version does not know breaks nothing: it is kept as written.
 */
internal fun walletWriteEvidenceOf(
    json: String?,
    failure: (String, Throwable) -> DashSdkError = ::handbackFailure,
): WalletWriteEvidence? = json?.let { text ->
    readingPaidOutput("wallet write evidence", failure) { BatchJson.walletWriteEvidence(text) }
}
