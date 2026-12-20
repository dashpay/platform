package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.ReadableArray
import com.facebook.react.bridge.ReadableMap
import com.facebook.react.bridge.ReadableType
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.P2pqkhAddress
import org.dashfoundation.dashsdk.wallet.PlatformAddressDestination
import org.dashfoundation.dashsdk.wallet.PlatformAddressDestinationCredit
import org.dashfoundation.dashsdk.wallet.PlatformAddressDestinationFunding

/**
 * The Platform address area's own argument readers, beside the shared
 * [Args] and [Marshal]: booleans, arrays, an array field of an object
 * argument, and the byte-sized numbers and fixed-length hashes its SDK types
 * take. Same rules: a refusal is a [BridgeException] naming the argument by
 * path, never its value.
 */
internal object AddressesArgs {
    /** A P2PKH or P2SH address hash. */
    const val HASH_LENGTH = 20

    /** A transaction id. */
    const val TXID_LENGTH = 32

    /** What a funding recipient's `credits` holds for the remainder recipient (`FUNDING_REMAINDER` in `src/addresses.ts`). */
    const val FUNDING_REMAINDER = "remainder"

    /** A required boolean, which React Native passes as a nullable `Boolean`. */
    fun boolean(value: Boolean?, name: String): Boolean = Marshal.present(value, name)

    /** A JavaScript number as an address or key type: a whole number from 0 to 255. */
    fun byte(value: Double, field: String): Int {
        if (value != Math.rint(value) || value < 0.0 || value > 255.0) {
            throw BridgeException("$field must be a whole number from 0 to 255")
        }
        return value.toInt()
    }

    /** The required array [name], each element an object read as an [AddressRow] named `name[index]`. */
    fun rows(array: ReadableArray?, name: String): List<AddressRow> {
        val elements = Marshal.present(array, name)
        return (0 until elements.size()).map { index ->
            val path = "$name[$index]"
            when (elements.getType(index)) {
                ReadableType.Null -> throw BridgeException("$path is missing")
                ReadableType.Map -> AddressRow(elements.getMap(index) ?: throw BridgeException("$path is missing"), path)
                else -> throw BridgeException("$path must be an object")
            }
        }
    }

    /** The required array [name], each element a hex string of any length. */
    fun byteStrings(array: ReadableArray?, name: String): List<ByteArray> {
        val elements = Marshal.present(array, name)
        return (0 until elements.size()).map { index ->
            val path = "$name[$index]"
            when (elements.getType(index)) {
                ReadableType.Null -> throw BridgeException("$path is missing")
                ReadableType.String -> Marshal.bytes(elements.getString(index) ?: throw BridgeException("$path is missing"), path)
                else -> throw BridgeException("$path must be a string")
            }
        }
    }

    /** The required array-of-objects field [key] of the object argument [map] named [name]. */
    fun rowsField(map: ReadableMap?, name: String, key: String): List<AddressRow> {
        val fields = Marshal.present(map, name)
        val path = "$name.$key"
        if (!fields.hasKey(key) || fields.isNull(key)) throw BridgeException("$path is missing")
        if (fields.getType(key) != ReadableType.Array) throw BridgeException("$path must be an array")
        return rows(fields.getArray(key), path)
    }

    // ── The SDK's argument types ───────────────────────────────────────

    /** `PlatformAddressCreditOutput[]` as the Kotlin SDK's `CreditOutput`s. */
    fun creditOutputs(array: ReadableArray?, name: String): List<ManagedPlatformWallet.CreditOutput> =
        rows(array, name).map { row ->
            ManagedPlatformWallet.CreditOutput(
                addressType = row.byte("addressType"),
                hash = row.hash("hash", HASH_LENGTH),
                credits = row.args.decimal("credits"),
            )
        }

    /** `PlatformAddressDestinationCredit[]`. */
    fun destinationCredits(array: ReadableArray?, name: String): List<PlatformAddressDestinationCredit> =
        rows(array, name).map { row ->
            PlatformAddressDestinationCredit(
                destination = PlatformAddressDestination(row.bytes("destination")),
                credits = row.args.decimal("credits"),
            )
        }

    /** `PlatformAddressFundingRecipient[]`, the array field [key] of [map]. */
    fun fundingRecipients(map: ReadableMap?, name: String, key: String): List<ManagedPlatformWallet.FundRecipient> =
        rowsField(map, name, key).map { row ->
            ManagedPlatformWallet.FundRecipient(
                addressType = row.byte("addressType"),
                hash = row.hash("hash", HASH_LENGTH),
                credits = row.fundingCredits("credits"),
            )
        }

    /**
     * `PostQuantumAddress[]` as the Kotlin SDK's `P2pqkhAddress`es, copied
     * field for field from what this module returned.
     */
    fun postQuantumAddresses(array: ReadableArray?, name: String): List<P2pqkhAddress> =
        rows(array, name).map { row ->
            P2pqkhAddress(
                hash = row.hash("hash", P2PQKH_HASH_LENGTH),
                destination = PlatformAddressDestination(row.bytes("destination")),
                bech32m = row.args.string("bech32m"),
            )
        }

    /** A P2PQKH address hash. */
    private const val P2PQKH_HASH_LENGTH = 32

    /** `PlatformAddressDestinationFunding[]`, the array field [key] of [map]. */
    fun destinationFundings(map: ReadableMap?, name: String, key: String): List<PlatformAddressDestinationFunding> =
        rowsField(map, name, key).map { row ->
            PlatformAddressDestinationFunding(
                destination = PlatformAddressDestination(row.bytes("destination")),
                credits = row.fundingCredits("credits"),
            )
        }
}

/** One object of an array argument, read field by field; errors name it `name[index].field`. */
internal class AddressRow(map: ReadableMap, private val path: String) {
    val args = Args(map, path)

    private fun field(key: String) = "$path.$key"

    fun byte(key: String): Int = AddressesArgs.byte(args.number(key), field(key))

    fun hash(key: String, length: Int): ByteArray = args.hex(key, length)

    fun bytes(key: String): ByteArray = Marshal.bytes(args.string(key), field(key))

    /**
     * A funding recipient's required credits: a decimal amount, or
     * [AddressesArgs.FUNDING_REMAINDER], which becomes the Kotlin SDK's `null`
     * credits. A missing or `null` field is refused, so an omitted amount is
     * never read as the remainder recipient.
     */
    fun fundingCredits(key: String): Long? {
        val text = args.string(key)
        return if (text == AddressesArgs.FUNDING_REMAINDER) null else Marshal.long(text, field(key))
    }
}
