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

    private val pausedEntry = """
        {"emergencySwitch":"stopTransfersToCore","id":0,"flippedEvonodes":120,
         "totalEvonodes":450,"pauseTiersFired":1,"pausedUntilMs":1800000000000,
         "paused":true,"offSinceMs":null,"off":false}
    """.trimIndent()

    /**
     * The snapshot object with [switches] as its `switches` array, every top-level field but
     * those in [omit].
     */
    private fun snapshotJson(switches: String, vararg omit: String): String = mapOf(
        "protocolVersion" to "16",
        "blockHeight" to "1234",
        "blockTimeMs" to "1800000000000",
        "switches" to "[$switches]",
    ).filterKeys { it !in omit }
        .entries
        .joinToString(",", "{", "}") { (key, value) -> "\"$key\":$value" }

    @Test
    fun shouldDecodeASnapshot() {
        val snapshot = EmergencySwitchSnapshot.fromJson(snapshotJson(pausedEntry))

        assertEquals(
            EmergencySwitchSnapshot(
                protocolVersion = 16,
                blockHeight = 1_234,
                blockTimeMs = 1_800_000_000_000L,
                switches = listOf(
                    EmergencySwitchStatus(
                        emergencySwitch = "stopTransfersToCore",
                        id = 0,
                        flippedEvonodes = 120,
                        totalEvonodes = 450,
                        pauseTiersFired = 1,
                        pausedUntilMs = 1_800_000_000_000L,
                        offSinceMs = null,
                        off = false,
                        paused = true,
                    ),
                ),
            ),
            snapshot,
        )
    }

    /**
     * A snapshot with no switch decodes, the block still read. Decoding only: a network below
     * protocol version 16 refuses the read, so no such response comes back from it.
     */
    @Test
    fun shouldDecodeASnapshotWithNoSwitches() {
        val snapshot = EmergencySwitchSnapshot.fromJson(snapshotJson(""))

        assertEquals(emptyList<EmergencySwitchStatus>(), snapshot.switches)
        assertEquals(16, snapshot.protocolVersion)
        assertEquals(1_234L, snapshot.blockHeight)
        assertEquals(1_800_000_000_000L, snapshot.blockTimeMs)
    }

    @Test
    fun shouldDecodeADefaultStatusWithNullTimes() {
        val entry = """
            {"emergencySwitch":"keyTypeBls12381","id":3,"flippedEvonodes":0,
             "totalEvonodes":0,"pauseTiersFired":0,"pausedUntilMs":null,
             "offSinceMs":null,"off":false,"paused":false}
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
            EmergencySwitchSnapshot.fromJson(snapshotJson(entry)).switches,
        )
    }

    /**
     * A pause that has ended keeps its end time, and Rust reports it not paused: `paused` is
     * read as written, never worked out from `pausedUntilMs`.
     */
    @Test
    fun shouldDecodeAnEndedPauseAsNotPaused() {
        val entry = pausedEntry.replace("\"paused\":true", "\"paused\":false")
        val status = EmergencySwitchSnapshot.fromJson(snapshotJson(entry)).switches.single()
        assertEquals(1_800_000_000_000L, status.pausedUntilMs)
        assertFalse(status.paused)
    }

    /**
     * Reaching the off share spends every pause tier without starting a pause: tiers spent,
     * no pause end, not paused.
     */
    @Test
    fun shouldDecodeAnOffSwitchThatSpentEveryTierWithoutAPause() {
        val entry = """
            {"emergencySwitch":"shieldedPools","id":1,"flippedEvonodes":340,
             "totalEvonodes":450,"pauseTiersFired":3,"pausedUntilMs":null,
             "paused":false,"offSinceMs":1790000000000,"off":true}
        """.trimIndent()
        val status = EmergencySwitchSnapshot.fromJson(snapshotJson(entry)).switches.single()
        assertEquals(3, status.pauseTiersFired)
        assertNull(status.pausedUntilMs)
        assertEquals(1_790_000_000_000L, status.offSinceMs)
        assertTrue(status.off)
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

    /** Each of the four top-level fields is required; a missing one is refused, not defaulted. */
    @Test
    fun shouldRefuseASnapshotMissingATopLevelField() {
        for (field in listOf("protocolVersion", "blockHeight", "blockTimeMs", "switches")) {
            val error = assertThrows(field, DashSdkError.SerializationError::class.java) {
                EmergencySwitchSnapshot.fromJson(snapshotJson(pausedEntry, field))
            }
            assertTrue("$field: ${error.message}", error.message.orEmpty().contains("\"$field\""))
        }
        // A null block is no block either.
        assertThrows(DashSdkError.SerializationError::class.java) {
            EmergencySwitchSnapshot.fromJson(
                snapshotJson(pausedEntry, "blockHeight").replaceFirst("{", "{\"blockHeight\":null,"),
            )
        }
    }

    @Test
    fun shouldRefuseMalformedJson() {
        // The array the read returned before it carried its block.
        assertThrows(DashSdkError.SerializationError::class.java) {
            EmergencySwitchSnapshot.fromJson("[$pausedEntry]")
        }
        assertThrows(DashSdkError.SerializationError::class.java) {
            EmergencySwitchSnapshot.fromJson("not json")
        }
        assertThrows(DashSdkError.SerializationError::class.java) {
            EmergencySwitchSnapshot.fromJson(snapshotJson("").replace("[]", "{}"))
        }
        // A status without `paused` is refused, not read as not paused.
        val withoutPaused = """
            {"emergencySwitch":"keyTypeBls12381","id":3,"flippedEvonodes":0,
             "totalEvonodes":0,"pauseTiersFired":0,"pausedUntilMs":null,
             "offSinceMs":null,"off":false}
        """.trimIndent()
        assertThrows(DashSdkError.SerializationError::class.java) {
            EmergencySwitchSnapshot.fromJson(snapshotJson(withoutPaused))
        }
        assertThrows(DashSdkError.SerializationError::class.java) {
            EmergencySwitchFlip.listFromJson("""[{"proTxHash":"00","flipped":"yes","changes":0}]""")
        }
    }
}
