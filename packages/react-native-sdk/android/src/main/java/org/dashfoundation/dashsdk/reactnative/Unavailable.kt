package org.dashfoundation.dashsdk.reactnative

/**
 * The message of a call the Kotlin SDK cannot make. A call whose feature only
 * the Swift SDK has is still declared in its spec, and on Android rejects with
 * a `bridge` error carrying this message, so the host learns why: the React
 * Native app then matches KotlinExampleApp, which lacks the feature too.
 */
internal object Unavailable {
    /** `"<call> is not available on Android: the Kotlin SDK has no <sdkCall>"`. */
    fun onAndroid(call: String, sdkCall: String): String =
        "$call is not available on Android: the Kotlin SDK has no $sdkCall"
}
