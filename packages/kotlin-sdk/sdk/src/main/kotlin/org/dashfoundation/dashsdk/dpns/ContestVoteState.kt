package org.dashfoundation.dashsdk.dpns

import org.dashfoundation.dashsdk.errors.DashSdkError
import org.json.JSONException
import org.json.JSONObject

/**
 * The vote state of a DPNS contest an identity of the wallet contends in, as
 * `ManagedPlatformWallet.fetchContestVoteState` reads it. Port of Swift
 * `ContestVoteState` (`PlatformWallet/ContestVoteState.swift`).
 *
 * Ephemeral: never stored. Tallies, the winner and the contenders change
 * throughout the voting period, so read it again when it is needed.
 */
class ContestVoteState(
    /** The contested label (for example `"alice"`). */
    val label: String,
    /** When the voting period ends, milliseconds since the Unix epoch (a `u64` read unsigned). */
    val endTimeMs: Long,
    /** The contenders and their tallies, ascending by identity id as Rust returns them. */
    val contenders: List<ContestContender>,
    /** Abstain votes cast by masternodes (a `u32`). */
    val abstainVotes: Long,
    /** Lock votes (a `u32`): a locked contest has no winner and the label becomes unavailable. */
    val lockVotes: Long,
    /** How the contest stands; [ContestWinner.None] while voting is open. */
    val winner: ContestWinner,
) {
    override fun equals(other: Any?): Boolean =
        other is ContestVoteState && label == other.label && endTimeMs == other.endTimeMs &&
            contenders == other.contenders && abstainVotes == other.abstainVotes &&
            lockVotes == other.lockVotes && winner == other.winner

    override fun hashCode(): Int =
        listOf(label, endTimeMs, contenders, abstainVotes, lockVotes, winner).hashCode()

    override fun toString(): String =
        "ContestVoteState(label=$label, endTimeMs=$endTimeMs, contenders=${contenders.size}, winner=$winner)"
}

/** One contender of a [ContestVoteState]. Swift `ContestContender`. */
class ContestContender(
    /** The contender's 32-byte identity id. */
    val identityId: ByteArray,
    /** Its vote tally (a `u32`). */
    val voteTally: Long,
) {
    override fun equals(other: Any?): Boolean =
        other is ContestContender && identityId.contentEquals(other.identityId) && voteTally == other.voteTally

    override fun hashCode(): Int = identityId.contentHashCode() * 31 + voteTally.hashCode()
}

/** How a DPNS contest stands. Swift `ContestWinner`; Rust `ContestWinner`. */
sealed interface ContestWinner {
    /** The contest is still in its voting period. */
    data object None : ContestWinner

    /** The contest ended and [identityId] (32 bytes) won the name. */
    class WonByIdentity(val identityId: ByteArray) : ContestWinner {
        override fun equals(other: Any?): Boolean =
            other is WonByIdentity && identityId.contentEquals(other.identityId)

        override fun hashCode(): Int = identityId.contentHashCode()

        override fun toString(): String = "WonByIdentity"
    }

    /** The contest ended locked: nobody wins. */
    data object Locked : ContestWinner
}

/**
 * Decoding of the JSON `rs-unified-sdk-jni/src/wallet_dpns_names.rs` copies
 * the wallet's contest snapshot into. A field missing or of another type, or
 * a winner kind this build does not know, is refused with
 * [DashSdkError.SerializationError]: the state is never shown as something
 * this build cannot establish (an unknown winner is not read as an open
 * contest).
 */
internal object ContestVoteStateCodec {
    fun decode(json: String): ContestVoteState = try {
        val value = JSONObject(json)
        val contenders = value.getJSONArray("contenders")
        ContestVoteState(
            label = string(value, "label"),
            endTimeMs = unsignedLong(string(value, "endTimeMs"), "endTimeMs"),
            contenders = (0 until contenders.length()).map { index ->
                val row = contenders.getJSONObject(index)
                ContestContender(
                    identityId = hex32(string(row, "identityId"), "contenders[$index].identityId"),
                    voteTally = u32(row, "voteTally"),
                )
            },
            abstainVotes = u32(value, "abstainVotes"),
            lockVotes = u32(value, "lockVotes"),
            winner = winner(value.getJSONObject("winner")),
        )
    } catch (e: JSONException) {
        throw DashSdkError.SerializationError("contest vote state did not decode: ${e.message}", e)
    }

    private fun winner(value: JSONObject): ContestWinner = when (val kind = value.get("kind")) {
        "none" -> ContestWinner.None
        "wonByIdentity" -> ContestWinner.WonByIdentity(hex32(string(value, "identityId"), "winner.identityId"))
        "locked" -> ContestWinner.Locked
        else -> throw DashSdkError.SerializationError("contest vote state has an unknown winner kind $kind")
    }

    /** A JSON string field; org.json's `getString` would turn a number into text. */
    private fun string(value: JSONObject, field: String): String =
        value.get(field) as? String
            ?: throw DashSdkError.SerializationError("contest vote state $field is not a string")

    /** A `u32` field: a JSON integer in `0..=4294967295`. */
    private fun u32(value: JSONObject, field: String): Long {
        val number = value.get(field)
        if (number !is Int && number !is Long) {
            throw DashSdkError.SerializationError("contest vote state $field is not an integer")
        }
        return number.toLong().takeIf { it in 0..UInt.MAX_VALUE.toLong() }
            ?: throw DashSdkError.SerializationError("contest vote state $field is not a u32")
    }

    /** A `u64` written as a decimal string, read unsigned into a [Long]. */
    private fun unsignedLong(text: String, field: String): Long =
        text.takeIf { it.isNotEmpty() && it.all { c -> c in '0'..'9' } }?.toULongOrNull()?.toLong()
            ?: throw DashSdkError.SerializationError("contest vote state $field is not a u64")

    private fun hex32(text: String, field: String): ByteArray {
        if (text.length != 64 || !text.all { it in '0'..'9' || it in 'a'..'f' }) {
            throw DashSdkError.SerializationError("contest vote state $field is not 32 bytes of hex")
        }
        return ByteArray(32) { text.substring(it * 2, it * 2 + 2).toInt(16).toByte() }
    }
}
