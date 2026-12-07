package org.dashfoundation.dashsdk.voting

import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.persistence.hexToByteArrayOrNull

// The types the emergency switch reads return, decoded from the JSON rs-sdk-ffi writes
// (`packages/rs-sdk-ffi/src/emergency_switch/json.rs`). Rust decides every value; these types
// only carry it. Names and shapes follow the Swift SDK
// (`SwiftDashSDK/Voting/EmergencySwitch.swift`). A switch is named by its camelCase name,
// the name rs-dpp gives it; the list of switches lives in Rust and is not mirrored here.

/**
 * Where one emergency switch stands (protocol version 16). A switch nobody has voted on has
 * the default status: nothing flipped, not paused, not off.
 */
data class EmergencySwitchStatus(
    /** The switch's camelCase name, the name the vote and the flips read take. */
    val emergencySwitch: String,
    /** The switch's id. */
    val id: Int,
    /** How many evonodes had flipped the switch when its status was last advanced. */
    val flippedEvonodes: Long,
    /** How many evonodes there were when its status was last advanced. */
    val totalEvonodes: Long,
    /** How many pause tiers have fired. */
    val pauseTiersFired: Int,
    /** The end of the last pause, ms since the Unix epoch; null when never paused. */
    val pausedUntilMs: Long?,
    /** When the switch turned off, ms since the Unix epoch; null while it is not off. */
    val offSinceMs: Long?,
    /** Whether the switch is off for good. */
    val off: Boolean,
    /**
     * Whether the feature is paused, and so resumes at [pausedUntilMs], at the time of the block
     * that answered the read, as Rust decides it against that block's time; never compare
     * [pausedUntilMs] with the device clock. False once the switch is [off]: off is latched, so
     * a pause that had not ended says nothing about resuming.
     */
    val paused: Boolean,
) {
    internal companion object {
        /** Decode the JSON array `dash_sdk_emergency_switches_get` writes. */
        fun listFromJson(json: String): List<EmergencySwitchStatus> =
            objects(json, "emergency switch statuses").map { obj ->
                with(DecisionProposalJson) {
                    EmergencySwitchStatus(
                        emergencySwitch = obj.string("emergencySwitch"),
                        id = obj.int("id"),
                        flippedEvonodes = obj.long("flippedEvonodes"),
                        totalEvonodes = obj.long("totalEvonodes"),
                        pauseTiersFired = obj.int("pauseTiersFired"),
                        pausedUntilMs = obj.optionalLong("pausedUntilMs"),
                        offSinceMs = obj.optionalLong("offSinceMs"),
                        off = obj.boolean("off"),
                        paused = obj.boolean("paused"),
                    )
                }
            }
    }
}

/**
 * An evonode's flip of an emergency switch. An evonode that withdrew its flip is still
 * listed, with [flipped] false.
 */
data class EmergencySwitchFlip(
    /**
     * The evonode's pro_tx_hash as hex of the wire-order bytes, the orientation the vote and
     * the flips paging take (not the hex Core displays, which is its reverse).
     */
    val proTxHash: String,
    /** Whether the evonode's flip is on. */
    val flipped: Boolean,
    /** How many times the evonode changed its flip. */
    val changes: Int,
) {
    /**
     * The 32 wire-order bytes [proTxHash] writes, the bytes [EmergencySwitches.flips] takes to
     * continue after this flip; null for malformed hex.
     */
    val proTxHashBytes: ByteArray?
        get() = proTxHash.hexToByteArrayOrNull()?.takeIf { it.size == PRO_TX_HASH_SIZE }

    internal companion object {
        private const val PRO_TX_HASH_SIZE = 32

        /** Decode the JSON array `dash_sdk_emergency_switch_flips_get` writes. */
        fun listFromJson(json: String): List<EmergencySwitchFlip> =
            objects(json, "emergency switch flips").map { obj ->
                with(DecisionProposalJson) {
                    EmergencySwitchFlip(
                        proTxHash = obj.string("proTxHash"),
                        flipped = obj.boolean("flipped"),
                        changes = obj.int("changes"),
                    )
                }
            }
    }
}

/** The objects of the JSON array [json], in its order. */
private fun objects(json: String, what: String): List<JsonObject> {
    val array = DecisionProposalJson.parse(json, what) as? JsonArray
        ?: throw DashSdkError.SerializationError("Malformed $what: $json")
    return array.map { entry ->
        entry as? JsonObject ?: throw DashSdkError.SerializationError("Malformed $what: $entry")
    }
}
