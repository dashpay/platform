package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.ReadableArray
import com.facebook.react.bridge.ReadableMap
import com.facebook.react.bridge.ReadableType

/**
 * Reads the argument objects of `src/NativeDashSdk.ts`. A required field that
 * is absent, or a field of another JavaScript type, is a [BridgeException]:
 * the TypeScript types rule both out, but JavaScript can pass anything.
 */
internal fun ReadableMap.string(key: String): String =
    optString(key) ?: throw BridgeException("$key is missing")

internal fun ReadableMap.optString(key: String): String? {
    if (!hasKey(key) || isNull(key)) return null
    if (getType(key) != ReadableType.String) throw BridgeException("$key must be a string")
    return getString(key)
}

internal fun ReadableMap.number(key: String): Double =
    optNumber(key) ?: throw BridgeException("$key is missing")

internal fun ReadableMap.optNumber(key: String): Double? {
    if (!hasKey(key) || isNull(key)) return null
    if (getType(key) != ReadableType.Number) throw BridgeException("$key must be a number")
    return getDouble(key)
}

internal fun ReadableMap.map(key: String): ReadableMap {
    if (!hasKey(key) || isNull(key)) throw BridgeException("$key is missing")
    if (getType(key) != ReadableType.Map) throw BridgeException("$key must be an object")
    return getMap(key) ?: throw BridgeException("$key is missing")
}

/** The numbers of [this], each a whole number in the `Int` range. */
internal fun ReadableArray.ints(field: String): List<Int> = (0 until size()).map { index ->
    if (getType(index) != ReadableType.Number) throw BridgeException("$field[$index] must be a number")
    Marshal.int(getDouble(index), "$field[$index]")
}
