package org.dashfoundation.dashsdk.reactnative

import org.dashfoundation.dashsdk.wallet.MnemonicStorage

/**
 * A value from JavaScript that the glue cannot convert to the type the Kotlin
 * SDK takes, or a handle the glue does not hold. It reaches JavaScript as a
 * `bridge` error. This is the only refusal the glue makes itself: whether a
 * converted value is acceptable is the SDK's to decide.
 */
internal class BridgeException(message: String) : Exception(message)

/**
 * Byte lengths of the fixed-size values of `src/types.ts`. A hex value of
 * another length is refused before it reaches the SDK, as the iOS module
 * does, so both platforms answer it the same way.
 */
internal object ByteLength {
    /** `WalletId`. */
    const val WALLET_ID = 32

    /** `IdentityId`. */
    const val IDENTITY_ID = 32

    /** `ShieldedAddress`: a raw Orchard address. */
    const val SHIELDED_ADDRESS = 43

    /** `Txid`: a Core transaction id. */
    const val TXID = 32

    /** `PendingOperation.id`. */
    const val PENDING_OPERATION_ID = 16

    /** A Core outpoint as the SDKs store it: the txid in wire order, then the vout as 4 little-endian bytes. */
    const val RAW_OUT_POINT = 36
}

/**
 * Conversions between the encodings of `src/types.ts` and the Kotlin SDK's
 * types: bytes as hex, 64-bit quantities as decimal strings, 32-bit numbers
 * as JavaScript numbers.
 */
internal object Marshal {
    private val HEX_DIGITS = "0123456789abcdef".toCharArray()

    /** [bytes] as lowercase hex without a prefix. */
    fun hex(bytes: ByteArray): String {
        val out = CharArray(bytes.size * 2)
        for (index in bytes.indices) {
            val value = bytes[index].toInt() and 0xFF
            out[index * 2] = HEX_DIGITS[value ushr 4]
            out[index * 2 + 1] = HEX_DIGITS[value and 0x0F]
        }
        return String(out)
    }

    /**
     * The bytes of [text], hex without a prefix. Either case of the letters
     * is read. [field] names the value in the error.
     */
    fun bytes(text: String, field: String): ByteArray {
        if (text.length % 2 != 0) {
            throw BridgeException("$field is not hex: it has an odd number of characters")
        }
        val out = ByteArray(text.length / 2)
        for (index in out.indices) {
            val high = hexDigit(text[index * 2])
            val low = hexDigit(text[index * 2 + 1])
            if (high < 0 || low < 0) {
                throw BridgeException("$field is not hex")
            }
            out[index] = ((high shl 4) or low).toByte()
        }
        return out
    }

    /**
     * A Core hash the Kotlin SDK holds in wire order (a txid, a block hash)
     * as the hex block explorers, Dash Core and the DashPay payments list
     * show: its bytes reversed. Every Core txid and block hash the module
     * returns is written with this, so they all read in that one order.
     */
    fun displayHex(wire: ByteArray): String = hex(wire.reversedArray())

    /** [displayHex] of [wire], or `null` when there is none or it is empty (a row that records no hash). */
    fun displayHexOrNull(wire: ByteArray?): String? = wire?.takeIf { it.isNotEmpty() }?.let(::displayHex)

    /**
     * The wire-order bytes the Kotlin SDK takes for the txid [text], given in
     * display order as [displayHex] writes it: exactly 32 bytes, reversed.
     */
    fun txid(text: String, field: String): ByteArray = bytes(text, field, ByteLength.TXID).reversedArray()

    /**
     * A stored 36-byte outpoint ([ByteLength.RAW_OUT_POINT]) as its txid in
     * display order and its output index. [field] names the value in the
     * error a row of another length gets.
     */
    fun outPoint(raw: ByteArray, field: String): Pair<String, Long> {
        if (raw.size != ByteLength.RAW_OUT_POINT) {
            throw BridgeException("$field must be ${ByteLength.RAW_OUT_POINT} bytes, got ${raw.size}")
        }
        val vout = java.nio.ByteBuffer.wrap(raw, ByteLength.TXID, 4).order(java.nio.ByteOrder.LITTLE_ENDIAN).int
        return displayHex(raw.copyOfRange(0, ByteLength.TXID)) to Integer.toUnsignedLong(vout)
    }

    /** A stored 36-byte outpoint as `<display-order txid>:<vout>`, the text the SDKs key asset-lock rows by. */
    fun outPointHex(raw: ByteArray, field: String): String {
        val (txid, vout) = outPoint(raw, field)
        return "$txid:$vout"
    }

    /** The value of an ASCII hex digit, or -1. `Character.digit` would also read other scripts' digits. */
    private fun hexDigit(char: Char): Int = when (char) {
        in '0'..'9' -> char - '0'
        in 'a'..'f' -> char - 'a' + 10
        in 'A'..'F' -> char - 'A' + 10
        else -> -1
    }

    /** The bytes of [text], which must encode exactly [length] bytes. */
    fun bytes(text: String, field: String, length: Int): ByteArray {
        val out = bytes(text, field)
        if (out.size != length) {
            throw BridgeException("$field must be $length bytes, got ${out.size}")
        }
        return out
    }

    /**
     * The unsigned decimal [text] as the Kotlin SDK's signed `Long`. Only
     * ASCII digits are read. A value above `Long.MAX_VALUE` is a valid
     * unsigned 64-bit number that the Kotlin SDK's `Long` parameters cannot
     * carry, so it is refused here rather than passed on as a negative.
     */
    fun long(text: String, field: String): Long {
        if (text.isEmpty() || text.any { it !in '0'..'9' }) {
            throw BridgeException("$field is not an unsigned decimal string")
        }
        return text.toLongOrNull()
            ?: throw BridgeException("$field does not fit the Kotlin SDK's 64-bit signed Long")
    }

    /**
     * A 64-bit unsigned quantity the Kotlin SDK carries in a `Long`, as a
     * decimal string. Rust's `u64` crosses JNI bit for bit, so a value above
     * `Long.MAX_VALUE` reads as a negative `Long`; it is written unsigned, as
     * Rust has it.
     */
    fun decimal(value: Long): String = java.lang.Long.toUnsignedString(value)

    /**
     * [value], or a [BridgeException] naming [field] when it is `null`:
     * React Native passes JavaScript `null` and `undefined` as `null` for
     * every object-typed parameter, a declared `String` or `ReadableMap`
     * included.
     */
    fun <T : Any> present(value: T?, field: String): T = value ?: throw BridgeException("$field is missing")

    /**
     * The JavaScript number [value] as an account number, index, limit or
     * page count: a whole number from 0 to `Int.MAX_VALUE`. The contract
     * holds these in 32 unsigned bits and the Kotlin SDK in an `Int`, so a
     * negative number, a fraction, `NaN`, an infinity and anything above
     * `Int.MAX_VALUE` have no Kotlin value to pass on.
     */
    fun count(value: Double, field: String): Int {
        if (value != Math.rint(value) || value < 0.0 || value > Int.MAX_VALUE) {
            throw BridgeException("$field must be a whole number from 0 to 2147483647")
        }
        return value.toInt()
    }

    /** [count] of a required top-level number, which React Native passes as a nullable `Double`. */
    fun count(value: Double?, field: String): Int = count(present(value, field), field)

    /**
     * The contract's `MnemonicStorage`; omitted is `stored`, the Kotlin SDK's
     * default. A refusal names the field, not the value.
     */
    fun mnemonicStorage(name: String?, field: String): MnemonicStorage = when (name) {
        null, "stored" -> MnemonicStorage.STORED
        "hostHeld" -> MnemonicStorage.HOST_HELD
        else -> throw BridgeException("$field must be 'stored' or 'hostHeld'")
    }

    /** The JavaScript number [value] as a `UInt`: a whole number from 0 to 2^32 - 1. */
    fun uint(value: Double, field: String): UInt {
        if (value != Math.rint(value) || value < 0.0 || value > UInt.MAX_VALUE.toDouble()) {
            throw BridgeException("$field must be a whole number from 0 to 4294967295")
        }
        return value.toLong().toUInt()
    }
}
