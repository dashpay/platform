package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.errors.DashSdkError

/**
 * Refuses a call on a native library built without shielded support, before anything else runs:
 * the shielded exports are not in that library, and calling one would throw the JVM's
 * `UnsatisfiedLinkError` instead of an SDK error. Throws [DashSdkError.InvalidState] with
 * "This build has no shielded support: " and [cannot]. [hasShielded] is [Sdk.hasShielded]; tests
 * replace it, as they never load the native library.
 */
internal inline fun requireShieldedLibrary(cannot: String, hasShielded: () -> Boolean = { Sdk.hasShielded() }) {
    if (!hasShielded()) {
        throw DashSdkError.InvalidState("This build has no shielded support: $cannot")
    }
}
