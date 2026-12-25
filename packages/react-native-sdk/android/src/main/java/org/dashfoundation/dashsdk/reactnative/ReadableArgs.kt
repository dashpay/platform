package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.ReadableArray
import com.facebook.react.bridge.ReadableMap
import com.facebook.react.bridge.ReadableType

/**
 * Reads one object argument of `src/NativeDashSdk.ts` (declared
 * `UnsafeObject`, so React Native passes whatever object JavaScript gave).
 * Every field is checked before it is read: present (`hasKey`), not `null`
 * (`isNull`), and of its JavaScript type (`getType`); `getString`,
 * `getDouble` and `getMap` run only after that, as they throw or coerce on
 * another type. A field that fails is a [BridgeException] naming the argument
 * and the field by [path] (`args.source.kind`), never its value: an options
 * object can hold the mnemonic.
 *
 * React Native drops a field whose value is `undefined` and turns a function
 * into `null`, so both read as missing.
 */
internal class Args(private val map: ReadableMap, private val path: String) {

    fun string(key: String): String = optString(key) ?: throw missing(key)

    fun optString(key: String): String? {
        if (!present(key)) return null
        if (map.getType(key) != ReadableType.String) throw BridgeException("${name(key)} must be a string")
        return map.getString(key) ?: throw missing(key)
    }

    fun number(key: String): Double = optNumber(key) ?: throw missing(key)

    fun optNumber(key: String): Double? {
        if (!present(key)) return null
        if (map.getType(key) != ReadableType.Number) throw BridgeException("${name(key)} must be a number")
        return map.getDouble(key)
    }

    fun optBoolean(key: String): Boolean? {
        if (!present(key)) return null
        if (map.getType(key) != ReadableType.Boolean) throw BridgeException("${name(key)} must be a boolean")
        return map.getBoolean(key)
    }

    /** An account number, index, limit or page count ([Marshal.count]). */
    fun count(key: String): Int = Marshal.count(number(key), name(key))

    fun optCount(key: String): Int? = optNumber(key)?.let { Marshal.count(it, name(key)) }

    /** Hex of exactly [length] bytes. */
    fun hex(key: String, length: Int): ByteArray = Marshal.bytes(string(key), name(key), length)

    /** A txid in display order, as the wire-order bytes the Kotlin SDK takes ([Marshal.txid]). */
    fun txid(key: String): ByteArray = Marshal.txid(string(key), name(key))

    /** Hex of exactly [length] bytes, or `null` when absent. */
    fun optHex(key: String, length: Int): ByteArray? = optString(key)?.let { Marshal.bytes(it, name(key), length) }

    /** Hex of any length, or `null` when absent. */
    fun optBytes(key: String): ByteArray? = optString(key)?.let { Marshal.bytes(it, name(key)) }

    /** An unsigned decimal that fits a `Long` ([Marshal.long]). */
    fun decimal(key: String): Long = Marshal.long(string(key), name(key))

    /** A nested object. */
    fun obj(key: String): Args {
        if (!present(key)) throw missing(key)
        if (map.getType(key) != ReadableType.Map) throw BridgeException("${name(key)} must be an object")
        return Args(map.getMap(key) ?: throw missing(key), name(key))
    }

    /** A nested object, or `null` when absent. */
    fun optObj(key: String): Args? = if (present(key)) obj(key) else null

    private fun present(key: String): Boolean = map.hasKey(key) && !map.isNull(key)

    private fun name(key: String): String = "$path.$key"

    private fun missing(key: String) = BridgeException("${name(key)} is missing")

    companion object {
        /** The object argument [name]: JavaScript `null` or `undefined` arrives as `null`. */
        fun of(map: ReadableMap?, name: String): Args = Args(Marshal.present(map, name), name)
    }
}

/**
 * The array argument [name], each element an account number ([Marshal.count]).
 * JavaScript `null` or `undefined` arrives as `null`. An element that is
 * `null` or not a number is refused like a field, by its index.
 */
internal fun counts(array: ReadableArray?, name: String): List<Int> {
    val elements = Marshal.present(array, name)
    return (0 until elements.size()).map { index ->
        if (elements.getType(index) != ReadableType.Number) throw BridgeException("$name[$index] must be a number")
        Marshal.count(elements.getDouble(index), "$name[$index]")
    }
}
