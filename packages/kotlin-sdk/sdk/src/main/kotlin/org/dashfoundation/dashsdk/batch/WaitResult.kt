package org.dashfoundation.dashsdk.batch

import org.dashfoundation.dashsdk.errors.readingPaidOutput

/**
 * The evidence a native write returned when asked for it (`dash_sdk_*_with_wait_result`).
 * A successful call always returns it; a missing or unreadable one is a failure to hand
 * back the outcome of a write that may already have executed.
 */
internal fun waitEvidenceOf(json: String?): WaitEvidence = readingPaidOutput("wait evidence") {
    BatchJson.waitEvidence(checkNotNull(json) { "the write succeeded but returned no wait evidence" })
}
