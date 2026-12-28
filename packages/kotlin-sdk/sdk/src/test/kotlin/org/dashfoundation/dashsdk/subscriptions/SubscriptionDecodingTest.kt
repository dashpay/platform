package org.dashfoundation.dashsdk.subscriptions

import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.ffi.SubscriptionEventData
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertThrows
import org.junit.Test

/**
 * The event data JNI builds (`rs-unified-sdk-jni/src/subscriptions.rs`) decodes into the
 * [SubscriptionEvent] of its kind, unsigned values read back from their bits, and the config
 * maps onto the `has_*` flags of `DashSDKSubscriptionConfig`.
 */
class SubscriptionDecodingTest {

    /** Above 2^53, the largest integer a double holds exactly. */
    private val beyondDouble: ULong = (1uL shl 53) + 1uL

    private fun data(
        kind: Int,
        blockHeight: Long = 0,
        blockTimeMs: Long = 0,
        protocolVersion: Int = 0,
        hash: ByteArray = ByteArray(32),
        transition: ByteArray = ByteArray(0),
        filters: IntArray = IntArray(0),
        positions: IntArray = IntArray(0),
    ) = SubscriptionEventData(kind, blockHeight, blockTimeMs, protocolVersion, hash, transition, filters, positions)

    @Test
    fun shouldDecodeAStateTransitionWithEveryField() {
        val hash = ByteArray(32) { it.toByte() }
        val event = data(
            kind = SubscriptionEventData.KIND_STATE_TRANSITION,
            blockHeight = -1L,
            blockTimeMs = beyondDouble.toLong(),
            protocolVersion = 16,
            hash = hash,
            transition = byteArrayOf(2, 0, 7),
            filters = intArrayOf(0, 15, -1),
            positions = intArrayOf(2, 4),
        ).toEvent() as SubscriptionEvent.StateTransition

        assertEquals(ULong.MAX_VALUE, event.blockHeight)
        assertEquals(beyondDouble, event.blockTimeMs)
        assertEquals(16u, event.protocolVersion)
        assertArrayEquals(hash, event.stateTransitionHash)
        assertArrayEquals(byteArrayOf(2, 0, 7), event.stateTransition)
        assertEquals(listOf(0u, 15u, UInt.MAX_VALUE), event.matchedFilters)
        assertEquals(listOf(2u, 4u), event.matchedBatchPositions)
    }

    @Test
    fun shouldDecodeACheckpointHeightAbove2Pow53Exactly() {
        assertEquals(
            SubscriptionEvent.Checkpoint(beyondDouble),
            data(SubscriptionEventData.KIND_CHECKPOINT, blockHeight = beyondDouble.toLong()).toEvent(),
        )
        assertEquals(
            SubscriptionEvent.Checkpoint(ULong.MAX_VALUE),
            data(SubscriptionEventData.KIND_CHECKPOINT, blockHeight = -1L).toEvent(),
        )
    }

    @Test
    fun shouldDecodeInterruptedAndResumed() {
        assertSame(SubscriptionEvent.Interrupted, data(SubscriptionEventData.KIND_INTERRUPTED).toEvent())
        assertSame(SubscriptionEvent.Resumed, data(SubscriptionEventData.KIND_RESUMED).toEvent())
    }

    /** Cancelled is the end of the subscription, not an event and not an error. */
    @Test
    fun shouldDecodeCancelledAsTheEnd() {
        assertNull(data(SubscriptionEventData.KIND_CANCELLED).toEvent())
    }

    @Test
    fun shouldRefuseAKindThisSdkDoesNotKnow() {
        assertThrows(DashSdkError.SerializationError::class.java) { data(5).toEvent() }
    }

    /** Rust builds the object through this descriptor (`EVENT_CTOR`); it must resolve here. */
    @Test
    fun shouldKeepTheConstructorDescriptorJniCalls() {
        val descriptor = SubscriptionEventData::class.java.constructors.single().parameterTypes
            .joinToString(separator = "", prefix = "(", postfix = ")V") { type ->
                when (type) {
                    Int::class.javaPrimitiveType -> "I"
                    Long::class.javaPrimitiveType -> "J"
                    ByteArray::class.java -> "[B"
                    IntArray::class.java -> "[I"
                    else -> "?${type.name}"
                }
            }
        assertEquals("(IJJI[B[B[I[I)V", descriptor)
    }

    @Test
    fun shouldPassNoConfigAsNull() {
        val native = (null as SubscriptionConfig?).toNative()
        assertEquals(false, native.hasConfig)
        assertEquals(false, native.hasSources || native.hasIdleTimeoutMs || native.hasMaxBackoffMs)
        assertEquals(false, native.hasInterruptedAfterFailures)
    }

    @Test
    fun shouldFlagOnlyTheSettingsGiven() {
        assertEquals(
            NativeSubscriptionConfig(
                hasConfig = true,
                hasSources = true,
                sources = 3,
                hasIdleTimeoutMs = false,
                idleTimeoutMs = 0,
                hasMaxBackoffMs = true,
                maxBackoffMs = beyondDouble.toLong(),
                hasInterruptedAfterFailures = false,
                interruptedAfterFailures = 0,
            ),
            SubscriptionConfig(sources = 3u, maxBackoffMs = beyondDouble).toNative(),
        )
        val empty = SubscriptionConfig().toNative()
        assertEquals(true, empty.hasConfig)
        assertEquals(false, empty.hasSources || empty.hasIdleTimeoutMs)
        assertEquals(false, empty.hasMaxBackoffMs || empty.hasInterruptedAfterFailures)
    }

    @Test
    fun shouldPassUnsignedSettingsAsTheirBits() {
        val native = SubscriptionConfig(
            sources = UInt.MAX_VALUE,
            idleTimeoutMs = ULong.MAX_VALUE,
            maxBackoffMs = 1uL,
            interruptedAfterFailures = UInt.MAX_VALUE,
        ).toNative()
        assertEquals(-1, native.sources)
        assertEquals(-1L, native.idleTimeoutMs)
        assertEquals(1L, native.maxBackoffMs)
        assertEquals(-1, native.interruptedAfterFailures)
        assertEquals(true, native.hasSources && native.hasIdleTimeoutMs)
        assertEquals(true, native.hasMaxBackoffMs && native.hasInterruptedAfterFailures)
    }
}
