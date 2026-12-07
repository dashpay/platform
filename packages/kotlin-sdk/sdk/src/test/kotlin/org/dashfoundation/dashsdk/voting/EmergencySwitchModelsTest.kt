package org.dashfoundation.dashsdk.voting

import org.dashfoundation.dashsdk.errors.DashSdkError
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Decoding of what the emergency switch natives return. Rust writes every value
 * (rs-sdk-ffi's `emergency_switch/json.rs` tests pin the same shapes); Kotlin only decodes,
 * so these tests pin the JSON as rs-sdk-ffi writes it, key for key. Pure JVM: no native
 * library is loaded.
 */
class EmergencySwitchModelsTest {

    @Test
    fun shouldDecodeADefaultStatusWithNullTimes() {
        val json = """
            [{"emergencySwitch":"keyTypeBls12381","id":3,"flippedEvonodes":0,
              "totalEvonodes":0,"pauseTiersFired":0,"pausedUntilMs":null,
              "offSinceMs":null,"off":false,"paused":false}]
        """.trimIndent()
        assertEquals(
            listOf(
                EmergencySwitchStatus(
                    emergencySwitch = "keyTypeBls12381",
                    id = 3,
                    flippedEvonodes = 0,
                    totalEvonodes = 0,
                    pauseTiersFired = 0,
                    pausedUntilMs = null,
                    offSinceMs = null,
                    off = false,
                    paused = false,
                ),
            ),
            EmergencySwitchStatus.listFromJson(json),
        )
    }

    @Test
    fun shouldDecodeAPausedStatus() {
        val json = """
            [{"emergencySwitch":"stopTransfersToCore","id":0,"flippedEvonodes":120,
              "totalEvonodes":450,"pauseTiersFired":1,"pausedUntilMs":1800000000000,
              "offSinceMs":null,"off":false,"paused":true}]
        """.trimIndent()
        val status = EmergencySwitchStatus.listFromJson(json).single()
        assertEquals(120L, status.flippedEvonodes)
        assertEquals(450L, status.totalEvonodes)
        assertEquals(1, status.pauseTiersFired)
        assertEquals(1_800_000_000_000L, status.pausedUntilMs)
        assertNull(status.offSinceMs)
        assertTrue(status.paused)
        assertFalse(status.off)
    }

    /**
     * A pause that has ended keeps its end time, and Rust reports it not paused: `paused` is
     * read as written, never worked out from `pausedUntilMs`.
     */
    @Test
    fun shouldDecodeAnEndedPauseAsNotPaused() {
        val json = """
            [{"emergencySwitch":"stopTransfersToCore","id":0,"flippedEvonodes":120,
              "totalEvonodes":450,"pauseTiersFired":1,"pausedUntilMs":1800000000000,
              "offSinceMs":null,"off":false,"paused":false}]
        """.trimIndent()
        val status = EmergencySwitchStatus.listFromJson(json).single()
        assertEquals(1_800_000_000_000L, status.pausedUntilMs)
        assertFalse(status.paused)
    }

    @Test
    fun shouldDecodeAFlipAndItsWireOrderBytes() {
        val hex = "00".repeat(31) + "ab"
        val flip = EmergencySwitchFlip.listFromJson(
            """[{"proTxHash":"$hex","flipped":true,"changes":3}]""",
        ).single()
        assertEquals(EmergencySwitchFlip(proTxHash = hex, flipped = true, changes = 3), flip)
        assertArrayEquals(ByteArray(31) + byteArrayOf(0xab.toByte()), flip.proTxHashBytes)
        assertNull(EmergencySwitchFlip(proTxHash = "zz", flipped = false, changes = 0).proTxHashBytes)
    }

    @Test
    fun shouldRefuseMalformedJson() {
        assertThrows(DashSdkError.SerializationError::class.java) {
            EmergencySwitchStatus.listFromJson("""{"emergencySwitch":"x"}""")
        }
        // A status without `paused` is refused, not read as not paused.
        val withoutPaused = """
            [{"emergencySwitch":"keyTypeBls12381","id":3,"flippedEvonodes":0,
              "totalEvonodes":0,"pauseTiersFired":0,"pausedUntilMs":null,
              "offSinceMs":null,"off":false}]
        """.trimIndent()
        assertThrows(DashSdkError.SerializationError::class.java) {
            EmergencySwitchStatus.listFromJson(withoutPaused)
        }
        assertThrows(DashSdkError.SerializationError::class.java) {
            EmergencySwitchFlip.listFromJson("""[{"proTxHash":"00","flipped":"yes","changes":0}]""")
        }
    }
}
