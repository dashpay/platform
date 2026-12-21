package org.dashfoundation.dashsdk.subscriptions

import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.ffi.SubscriptionEventData
import org.dashfoundation.dashsdk.identity.ParsedStateTransition
import org.dashfoundation.dashsdk.identity.StateTransitionParser

/**
 * One event of an [EventSubscription] (`dash_sdk::platform::subscriptions::SubscriptionEvent`).
 * What each means is the Rust SDK's; see `packages/rs-sdk/src/platform/subscriptions.rs`.
 *
 * Delivery is at least once: after a reconnect or a restart from a saved resume height, a
 * transition can come again. A transition that failed is never delivered.
 */
sealed class SubscriptionEvent {

    /**
     * A committed state transition matched the subscription's filters.
     *
     * @param blockHeight the height of the block it executed in
     * @param blockTimeMs that block's time, in milliseconds since the Unix epoch
     * @param protocolVersion the protocol version the block executed under
     * @param stateTransitionHash the SHA-256 of the transition as the block holds it (its
     *   Tenderdash hash), 32 bytes, computed by the SDK; not always the hash of
     *   [stateTransition]
     * @param stateTransition the transition as `StateTransition::serialize_to_bytes` writes
     *   it; [parse] decodes it. The SDK writes it from the decoded transition, so these are
     *   not always the block's bytes: do not expect their SHA-256 to equal
     *   [stateTransitionHash]
     * @param matchedFilters indexes, in the filters the subscription was opened with, of the
     *   filters the node matched. The node's word: no proof covers it
     * @param matchedBatchPositions for a batch, positions of the document transitions the
     *   node matched; the node's word too
     */
    class StateTransition(
        val blockHeight: ULong,
        val blockTimeMs: ULong,
        val protocolVersion: UInt,
        val stateTransitionHash: ByteArray,
        val stateTransition: ByteArray,
        val matchedFilters: List<UInt>,
        val matchedBatchPositions: List<UInt>,
    ) : SubscriptionEvent() {

        /**
         * [stateTransition] decoded by Rust ([StateTransitionParser.parse], which bridges
         * `platform_wallet_parse_state_transition`). Never signs or broadcasts.
         *
         * @throws DashSdkError for bytes Rust cannot decode
         */
        fun parse(): ParsedStateTransition = StateTransitionParser.parse(stateTransition)

        override fun equals(other: Any?): Boolean =
            other is StateTransition &&
                blockHeight == other.blockHeight &&
                blockTimeMs == other.blockTimeMs &&
                protocolVersion == other.protocolVersion &&
                stateTransitionHash.contentEquals(other.stateTransitionHash) &&
                stateTransition.contentEquals(other.stateTransition) &&
                matchedFilters == other.matchedFilters &&
                matchedBatchPositions == other.matchedBatchPositions

        override fun hashCode(): Int =
            listOf(blockHeight, stateTransitionHash.contentHashCode(), matchedFilters).hashCode()

        override fun toString(): String =
            "StateTransition(blockHeight=$blockHeight, matchedFilters=$matchedFilters)"
    }

    /**
     * Every match through [blockHeight] was delivered. The subscription's
     * [EventSubscription.resumeHeight] then reads past it: save that to continue after a
     * restart.
     */
    data class Checkpoint(val blockHeight: ULong) : SubscriptionEvent()

    /**
     * No source can stream: read what the subscription watches another way until
     * [Resumed].
     */
    data object Interrupted : SubscriptionEvent()

    /** A source streams again after [Interrupted]. */
    data object Resumed : SubscriptionEvent()
}

/**
 * The event this data holds, or null when it is the cancelled outcome, which ends the
 * subscription without an error.
 *
 * @throws DashSdkError.SerializationError for a kind this SDK does not know
 */
internal fun SubscriptionEventData.toEvent(): SubscriptionEvent? = when (kind) {
    SubscriptionEventData.KIND_STATE_TRANSITION -> SubscriptionEvent.StateTransition(
        blockHeight = blockHeight.toULong(),
        blockTimeMs = blockTimeMs.toULong(),
        protocolVersion = protocolVersion.toUInt(),
        stateTransitionHash = stateTransitionHash,
        stateTransition = stateTransition,
        matchedFilters = matchedFilters.map(Int::toUInt),
        matchedBatchPositions = matchedBatchPositions.map(Int::toUInt),
    )
    SubscriptionEventData.KIND_CHECKPOINT -> SubscriptionEvent.Checkpoint(blockHeight.toULong())
    SubscriptionEventData.KIND_INTERRUPTED -> SubscriptionEvent.Interrupted
    SubscriptionEventData.KIND_RESUMED -> SubscriptionEvent.Resumed
    SubscriptionEventData.KIND_CANCELLED -> null
    else -> throw DashSdkError.SerializationError("unknown subscription event kind $kind")
}
