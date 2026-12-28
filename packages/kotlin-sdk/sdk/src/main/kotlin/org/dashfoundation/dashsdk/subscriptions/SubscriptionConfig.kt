package org.dashfoundation.dashsdk.subscriptions

/**
 * The settings of an event subscription a caller may change (`DashSDKSubscriptionConfig`).
 * Each field left null keeps the Rust SDK's default for that setting alone; this class holds
 * no default numbers of its own. The SDK checks the values given and refuses one it does not
 * take with its configuration error (for example a number of [sources] outside 1 to 4).
 *
 * @param sources streams read at once, each from its own node as far as the nodes allow
 * @param idleTimeoutMs a stream that sends nothing for this many milliseconds is resumed
 * @param maxBackoffMs the longest wait between reconnects, in milliseconds
 * @param interruptedAfterFailures failed attempts in a row, on every source, before the
 *   subscription says it is [SubscriptionEvent.Interrupted]
 */
data class SubscriptionConfig(
    val sources: UInt? = null,
    val idleTimeoutMs: ULong? = null,
    val maxBackoffMs: ULong? = null,
    val interruptedAfterFailures: UInt? = null,
)

/**
 * A [SubscriptionConfig] as the JNI export takes it: whether there is one, then each value's
 * flag and its bits in the signed type.
 */
internal data class NativeSubscriptionConfig(
    val hasConfig: Boolean,
    val hasSources: Boolean,
    val sources: Int,
    val hasIdleTimeoutMs: Boolean,
    val idleTimeoutMs: Long,
    val hasMaxBackoffMs: Boolean,
    val maxBackoffMs: Long,
    val hasInterruptedAfterFailures: Boolean,
    val interruptedAfterFailures: Int,
)

/** This config for the JNI export: a null config passes none, so the SDK's defaults apply. */
internal fun SubscriptionConfig?.toNative(): NativeSubscriptionConfig = NativeSubscriptionConfig(
    hasConfig = this != null,
    hasSources = this?.sources != null,
    sources = this?.sources?.toInt() ?: 0,
    hasIdleTimeoutMs = this?.idleTimeoutMs != null,
    idleTimeoutMs = this?.idleTimeoutMs?.toLong() ?: 0L,
    hasMaxBackoffMs = this?.maxBackoffMs != null,
    maxBackoffMs = this?.maxBackoffMs?.toLong() ?: 0L,
    hasInterruptedAfterFailures = this?.interruptedAfterFailures != null,
    interruptedAfterFailures = this?.interruptedAfterFailures?.toInt() ?: 0,
)
