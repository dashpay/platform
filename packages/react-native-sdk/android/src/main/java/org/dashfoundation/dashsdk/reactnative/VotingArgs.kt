package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.ReadableMap
import com.facebook.react.bridge.ReadableType
import java.math.BigInteger

/**
 * One object argument of the voting calls (`src/voting.ts`), read field by
 * field: the reads of [Args] plus the ones only this area needs (booleans,
 * string lists, nested objects and base58 ids). Every field is checked
 * before it is read, as [Args] does, and a refusal is a [BridgeException]
 * naming the argument and field by path (`args.orderAscending`), never its
 * value.
 */
internal class VotingArgs(private val map: ReadableMap, val path: String) {
    private val args = Args(map, path)

    fun string(key: String): String = args.string(key)

    fun optString(key: String): String? = args.optString(key)

    /** A whole number from 0 to `Int.MAX_VALUE` ([Marshal.count]). */
    fun count(key: String): Int = args.count(key)

    fun optCount(key: String): Int? = args.optCount(key)

    /**
     * Refuses an `offset` above 0, which the types do not have: Platform can
     * not prove a page with one. Ignoring it would give a JavaScript caller
     * that pages with it the first page again. [instead] says how to page.
     */
    fun refuseOffset(instead: String) {
        if ((optCount("offset") ?: 0) > 0) throw BridgeException("${name("offset")} is not supported; $instead")
    }

    /**
     * A percentage of a proposal's rule: a whole number from 0 to 255, the
     * `u8` the Kotlin SDK passes on to Rust (Swift's `UInt8`), refused here as
     * iOS refuses it. Platform decides which percentages it accepts.
     */
    fun percent(key: String): Int {
        val value = args.number(key)
        if (value != Math.rint(value) || value < 0.0 || value > PERCENT_MAX) {
            throw BridgeException("${name(key)} must be an integer from 0 to $PERCENT_MAX")
        }
        return value.toInt()
    }

    /** Hex of exactly [length] bytes. */
    fun hex(key: String, length: Int): ByteArray = args.hex(key, length)

    /** An unsigned decimal that fits a `Long` ([Marshal.long]). */
    fun decimal(key: String): Long = args.decimal(key)

    fun optDecimal(key: String): Long? = optString(key)?.let { Marshal.long(it, name(key)) }

    fun bool(key: String): Boolean = optBool(key) ?: throw missing(key)

    fun optBool(key: String): Boolean? {
        if (!has(key)) return null
        if (map.getType(key) != ReadableType.Boolean) throw BridgeException("${name(key)} must be a boolean")
        return map.getBoolean(key)
    }

    /** An array whose elements are all strings. */
    fun strings(key: String): List<String> = optStrings(key) ?: throw missing(key)

    fun optStrings(key: String): List<String>? {
        if (!has(key)) return null
        if (map.getType(key) != ReadableType.Array) throw BridgeException("${name(key)} must be an array")
        val elements = map.getArray(key) ?: throw missing(key)
        return (0 until elements.size()).map { index ->
            if (elements.getType(index) != ReadableType.String) {
                throw BridgeException("${name(key)}[$index] must be a string")
            }
            elements.getString(index) ?: throw BridgeException("${name(key)}[$index] must be a string")
        }
    }

    /** A nested object. */
    fun obj(key: String): VotingArgs {
        if (!has(key)) throw missing(key)
        if (map.getType(key) != ReadableType.Map) throw BridgeException("${name(key)} must be an object")
        return VotingArgs(map.getMap(key) ?: throw missing(key), name(key))
    }

    fun optObj(key: String): VotingArgs? = if (has(key)) obj(key) else null

    /** A 32-byte id written in base58, for a Kotlin SDK call that takes its bytes. */
    fun base58Id(key: String): ByteArray = VotingBase58.id(string(key), name(key))

    /** Whether the field is given: present and not `null`. */
    fun has(key: String): Boolean = map.hasKey(key) && !map.isNull(key)

    private fun name(key: String): String = "$path.$key"

    private fun missing(key: String) = BridgeException("${name(key)} is missing")

    companion object {
        /** The largest percentage, `UByte.MAX_VALUE`. */
        private const val PERCENT_MAX = 255

        /** The object argument [name]: JavaScript `null` or `undefined` arrives as `null`. */
        fun of(map: ReadableMap?, name: String): VotingArgs = VotingArgs(Marshal.present(map, name), name)
    }
}

/**
 * Base58 (the Bitcoin alphabet) decoding of the 32-byte ids the voting calls
 * take as text: both SDKs write proposal, choice and document ids in base58,
 * and the Kotlin SDK's wallet writes take their bytes. The Kotlin SDK's own
 * base58 helpers are internal to it, so the module decodes here; the Swift
 * module uses the Swift SDK's public `Data.identifier(fromBase58:)`.
 */
internal object VotingBase58 {
    private const val ALPHABET = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"
    private val BASE = BigInteger.valueOf(58)

    /** The bytes [text] encodes, each leading `1` a zero byte; `null` for a character outside the alphabet. */
    fun decode(text: String): ByteArray? {
        var value = BigInteger.ZERO
        for (char in text) {
            val digit = ALPHABET.indexOf(char)
            if (digit < 0) return null
            value = value.multiply(BASE).add(BigInteger.valueOf(digit.toLong()))
        }
        val zeros = ByteArray(text.takeWhile { it == '1' }.length)
        if (value.signum() == 0) return zeros
        // `toByteArray` is two's complement: a positive value whose top bit
        // is set starts with one extra zero byte.
        val magnitude = value.toByteArray().let { if (it[0] == 0.toByte()) it.copyOfRange(1, it.size) else it }
        return zeros + magnitude
    }

    /** The 32-byte id [text] encodes, or a [BridgeException] naming [field]. */
    fun id(text: String, field: String): ByteArray =
        decode(text)?.takeIf { it.size == ByteLength.IDENTITY_ID }
            ?: throw BridgeException("$field must be a 32-byte id in base58")
}
