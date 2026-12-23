package org.dashfoundation.dashsdk.ffi

/**
 * Raw JNI surface for event subscriptions (`subscribeToEvents`, protocol version 16): mirrors
 * `rs-unified-sdk-jni/src/subscriptions.rs`, one export per `rs-sdk-ffi` function in
 * `subscription/`.
 *
 * Internal: the public API is [org.dashfoundation.dashsdk.subscriptions.EventSubscription],
 * which owns each handle. Unsigned values cross as the signed value with the same bits (a
 * `u64` as a [Long], a `u32` as an [Int]). Errors throw [DashSDKException] with the SDK's code.
 */
internal object SubscriptionNative {

    /**
     * Bridges `dash_sdk_subscription_open`. Blocks while the SDK checks the network and opens
     * the first stream. [fromBlockHeight] is read only when [hasFromBlockHeight]; the settings
     * are passed only when [hasConfig], each read only when its own flag is set.
     *
     * @return the subscription handle, never 0
     */
    external fun open(
        sdk: Long,
        filtersJson: String,
        hasFromBlockHeight: Boolean,
        fromBlockHeight: Long,
        hasConfig: Boolean,
        hasSources: Boolean,
        sources: Int,
        hasIdleTimeoutMs: Boolean,
        idleTimeoutMs: Long,
        hasMaxBackoffMs: Boolean,
        maxBackoffMs: Long,
        hasInterruptedAfterFailures: Boolean,
        interruptedAfterFailures: Int,
    ): Long

    /**
     * Bridges `dash_sdk_subscription_next`. Blocks the calling thread until the next event; a
     * cancelled subscription returns [SubscriptionEventData.KIND_CANCELLED], not an error. Null
     * only after throwing.
     */
    external fun next(subscription: Long): SubscriptionEventData?

    /** Bridges `dash_sdk_subscription_cancel`. Returns at once, from any thread. */
    external fun cancel(subscription: Long)

    /** Bridges `dash_sdk_subscription_resume_height`: a `u64` in the [Long]'s bits. */
    external fun resumeHeight(subscription: Long): Long

    /** Bridges `dash_sdk_subscription_destroy`. No call may start on the handle afterwards. */
    external fun destroy(subscription: Long)
}

/**
 * One `DashSDKSubscriptionEvent` as JNI copies it: every field, unsigned values in the bits of
 * the signed type, empty arrays where the C event has none. Built by
 * `rs-unified-sdk-jni/src/subscriptions.rs` through the constructor descriptor
 * `(IJJI[B[B[I[I)V` (its `EVENT_CTOR`): change both together.
 * [org.dashfoundation.dashsdk.subscriptions.toEvent] decodes it.
 */
internal class SubscriptionEventData(
    /** The `DashSDKSubscriptionEventKind` discriminant, one of the `KIND_` constants. */
    val kind: Int,
    val blockHeight: Long,
    val blockTimeMs: Long,
    val protocolVersion: Int,
    val stateTransitionHash: ByteArray,
    val stateTransition: ByteArray,
    val matchedFilters: IntArray,
    val matchedBatchPositions: IntArray,
) {
    companion object {
        const val KIND_STATE_TRANSITION = 0
        const val KIND_CHECKPOINT = 1
        const val KIND_INTERRUPTED = 2
        const val KIND_RESUMED = 3
        const val KIND_CANCELLED = 4
    }
}
