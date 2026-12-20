package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.ReadableArray
import com.facebook.react.bridge.ReadableMap
import com.facebook.react.bridge.ReadableType

/**
 * Reads one object argument of the tokens module (`src/NativeDashSdkTokens.ts`)
 * with the rules of [Args]: every field is checked present, not `null` and of
 * its JavaScript type before it is read, and a refusal is a [BridgeException]
 * naming `argument.field`, never the value. It adds what this area's
 * arguments have beyond [Args]: booleans, positions, full-range unsigned
 * 64-bit amounts, lists, nested objects and maps.
 */
internal class TokensArgs(private val map: ReadableMap, val path: String) {

    fun string(key: String): String = optString(key) ?: throw missing(key)

    fun optString(key: String): String? {
        if (!present(key)) return null
        if (map.getType(key) != ReadableType.String) throw BridgeException("${name(key)} must be a string")
        return map.getString(key) ?: throw missing(key)
    }

    private fun optNumber(key: String): Double? {
        if (!present(key)) return null
        if (map.getType(key) != ReadableType.Number) throw BridgeException("${name(key)} must be a number")
        return map.getDouble(key)
    }

    /** An account number, index, limit or key id ([Marshal.count]). */
    fun count(key: String): Int = Marshal.count(optNumber(key) ?: throw missing(key), name(key))

    fun optCount(key: String): Int? = optNumber(key)?.let { Marshal.count(it, name(key)) }

    /** A token or group position, or a page size: a whole number from 0 to 65535. */
    fun uint16(key: String): Int = TokensMarshal.uint16(optNumber(key) ?: throw missing(key), name(key))

    fun optUInt16(key: String): Int? = optNumber(key)?.let { TokensMarshal.uint16(it, name(key)) }

    /** A whole number from 0 to 255. */
    fun uint8(key: String): Int {
        val value = count(key)
        if (value > 255) throw BridgeException("${name(key)} must be a whole number from 0 to 255")
        return value
    }

    fun bool(key: String): Boolean = optBool(key) ?: throw missing(key)

    fun optBool(key: String): Boolean? {
        if (!present(key)) return null
        if (map.getType(key) != ReadableType.Boolean) throw BridgeException("${name(key)} must be a boolean")
        return map.getBoolean(key)
    }

    /** An unsigned 64-bit amount as a decimal string, over the full range the Kotlin SDK's `ULong` takes. */
    fun ulong(key: String): ULong = TokensMarshal.ulong(string(key), name(key))

    fun optULong(key: String): ULong? = optString(key)?.let { TokensMarshal.ulong(it, name(key)) }

    /** An unsigned decimal the Kotlin SDK takes as a signed `Long`, 0 to 2^63 - 1 ([TokensMarshal.signedLong]). */
    fun optLong(key: String): Long? = optString(key)?.let { TokensMarshal.signedLong(it, name(key)) }

    /**
     * A field that must be present and may be `null`: an amount, or `null`.
     * A missing field is refused rather than read as `null`, as `null`
     * changes something (it removes a cap).
     */
    fun nullableULong(key: String): ULong? {
        if (!map.hasKey(key)) throw BridgeException("${name(key)} is missing (null to remove)")
        return optULong(key)
    }

    /** A present 32-byte id, or `null` for `null` (see [nullableULong]). */
    fun nullableId(key: String): ByteArray? {
        if (!map.hasKey(key)) throw BridgeException("${name(key)} is missing (null to remove)")
        return optId(key)
    }

    /** A present position, or `null` for `null` (see [nullableULong]). */
    fun nullableUInt16(key: String): Int? {
        if (!map.hasKey(key)) throw BridgeException("${name(key)} is missing (null to remove)")
        return optUInt16(key)
    }

    /** A 32-byte id, as hex. */
    fun id(key: String): ByteArray = Marshal.bytes(string(key), name(key), TokensMarshal.ID_LENGTH)

    fun optId(key: String): ByteArray? = optString(key)?.let { Marshal.bytes(it, name(key), TokensMarshal.ID_LENGTH) }

    /** Hex of any length. */
    fun bytes(key: String): ByteArray = Marshal.bytes(string(key), name(key))

    /** A list of 32-byte ids, as hex. */
    fun idList(key: String): List<ByteArray> {
        if (!present(key)) throw missing(key)
        if (map.getType(key) != ReadableType.Array) throw BridgeException("${name(key)} must be an array")
        return tokensIdList(map.getArray(key), name(key))
    }

    fun optIdList(key: String): List<ByteArray>? = if (present(key)) idList(key) else null

    fun obj(key: String): TokensArgs {
        if (!present(key)) throw missing(key)
        if (map.getType(key) != ReadableType.Map) throw BridgeException("${name(key)} must be an object")
        return TokensArgs(map.getMap(key) ?: throw missing(key), name(key))
    }

    fun optObj(key: String): TokensArgs? = if (present(key)) obj(key) else null

    /**
     * A present object, or `null` for `null` (see [nullableULong]): a batch
     * item's `pricing`, whose `null` stops direct purchases.
     */
    fun nullableObj(key: String): TokensArgs? {
        if (!map.hasKey(key)) throw BridgeException("${name(key)} is missing (null for none)")
        return optObj(key)
    }

    /** A list of objects. */
    fun objList(key: String): List<TokensArgs> {
        if (!present(key)) throw missing(key)
        if (map.getType(key) != ReadableType.Array) throw BridgeException("${name(key)} must be an array")
        val elements = map.getArray(key) ?: throw missing(key)
        return (0 until elements.size()).map { index ->
            val element = "${name(key)}[$index]"
            if (elements.getType(index) != ReadableType.Map) throw BridgeException("$element must be an object")
            TokensArgs(elements.getMap(index) ?: throw BridgeException("$element is missing"), element)
        }
    }

    /** The keys of the object field [key], each read with [read] as `"<key>.<entry>"`. */
    fun <T> entries(key: String, read: (TokensArgs, String) -> T): List<Pair<String, T>> {
        val inner = obj(key)
        return inner.keys().map { entry -> entry to read(inner, entry) }
    }

    private fun keys(): List<String> {
        val iterator = map.keySetIterator()
        val keys = mutableListOf<String>()
        while (iterator.hasNextKey()) keys.add(iterator.nextKey())
        return keys
    }

    private fun present(key: String): Boolean = map.hasKey(key) && !map.isNull(key)

    private fun name(key: String): String = "$path.$key"

    private fun missing(key: String) = BridgeException("${name(key)} is missing")

    companion object {
        /** The object argument [name]: JavaScript `null` or `undefined` arrives as `null`. */
        fun of(map: ReadableMap?, name: String): TokensArgs = TokensArgs(Marshal.present(map, name), name)
    }
}

/**
 * The array argument [name] of 32-byte ids, as hex. JavaScript `null` or
 * `undefined` arrives as `null`. An element that is `null` or not a string
 * is refused by its index.
 */
internal fun tokensIdList(array: ReadableArray?, name: String): List<ByteArray> {
    val elements = Marshal.present(array, name)
    return (0 until elements.size()).map { index ->
        if (elements.getType(index) != ReadableType.String) throw BridgeException("$name[$index] must be a string")
        val text = elements.getString(index) ?: throw BridgeException("$name[$index] is missing")
        Marshal.bytes(text, "$name[$index]", TokensMarshal.ID_LENGTH)
    }
}

/**
 * Base58 (the Bitcoin alphabet), the text the Kotlin SDK's query calls take
 * and return for 32-byte ids. An encoding only, like hex: native converts
 * between it and the hex of `src/types.ts`.
 */
internal object TokensBase58 {
    private const val ALPHABET = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"
    private val INDEXES = IntArray(128) { -1 }.also { indexes ->
        ALPHABET.forEachIndexed { index, char -> indexes[char.code] = index }
    }

    fun encode(bytes: ByteArray): String {
        if (bytes.isEmpty()) return ""
        val zeros = bytes.takeWhile { it == 0.toByte() }.size
        // Base-256 digits to base-58 digits, most significant first.
        val digits = ArrayList<Int>()
        for (byte in bytes) {
            var carry = byte.toInt() and 0xFF
            for (index in digits.indices.reversed()) {
                carry += digits[index] shl 8
                digits[index] = carry % 58
                carry /= 58
            }
            while (carry > 0) {
                digits.add(0, carry % 58)
                carry /= 58
            }
        }
        val leading = digits.takeWhile { it == 0 }.size
        return "1".repeat(zeros) + digits.drop(leading).joinToString("") { ALPHABET[it].toString() }
    }

    /** The bytes of [text], or `null` when it holds a character outside the alphabet. */
    fun decode(text: String): ByteArray? {
        if (text.isEmpty()) return ByteArray(0)
        val ones = text.takeWhile { it == '1' }.length
        val bytes = ArrayList<Int>()
        for (char in text) {
            val digit = if (char.code < 128) INDEXES[char.code] else -1
            if (digit < 0) return null
            var carry = digit
            for (index in bytes.indices.reversed()) {
                carry += bytes[index] * 58
                bytes[index] = carry and 0xFF
                carry = carry shr 8
            }
            while (carry > 0) {
                bytes.add(0, carry and 0xFF)
                carry = carry shr 8
            }
        }
        val leading = bytes.takeWhile { it == 0 }.size
        return ByteArray(ones) + bytes.drop(leading).map { it.toByte() }.toByteArray()
    }
}
