package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.ReadableArray
import com.facebook.react.bridge.ReadableMap
import com.facebook.react.bridge.ReadableType
import java.nio.ByteBuffer
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet

/**
 * The wallet area's argument readers, beside the shared [Args]: the arrays
 * and booleans of its object arguments, and its tags. Each refusal is a
 * [BridgeException] naming the argument and field by path, never its value.
 */
internal object WalletArgs {
    /**
     * How many ids one `IN (...)` read binds: API 29's framework SQLite
     * refuses a statement with more than 999 variables, and the Kotlin SDK
     * chunks its own reads of these tables by 500.
     */
    const val ID_CHUNK = 500

    /**
     * [ids] without repeats (by content), in batches of at most [size]: one
     * read per batch then returns each matching row once, as one
     * `IN (...)` read of every id would.
     */
    fun distinctChunks(ids: List<ByteArray>, size: Int = ID_CHUNK): List<List<ByteArray>> =
        ids.distinctBy { ByteBuffer.wrap(it) }.chunked(size)

    /** The arguments of `sendCoreTransaction`, converted. `null`: omitted, the SDK's default. */
    class Send(
        val recipients: List<Pair<String, Long>>,
        val accountType: ManagedPlatformWallet.AccountType?,
        val accountIndex: Int?,
    )

    /** The array argument [name], each element hex of any length. */
    fun hexList(array: ReadableArray?, name: String): List<ByteArray> {
        val elements = Marshal.present(array, name)
        return (0 until elements.size()).map { index ->
            if (elements.getType(index) != ReadableType.String) {
                throw BridgeException("$name[$index] must be a string")
            }
            val text = elements.getString(index) ?: throw BridgeException("$name[$index] is missing")
            Marshal.bytes(text, "$name[$index]")
        }
    }

    /** `SendCoreTransactionArgs`. */
    fun send(map: ReadableMap?): Send {
        val args = Args.of(map, "args")
        val raw = Marshal.present(map, "args")
        val recipients = array(raw, "args", "recipients").let { list ->
            (0 until list.size()).map { index ->
                val path = "args.recipients[$index]"
                if (list.getType(index) != ReadableType.Map) throw BridgeException("$path must be an object")
                val recipient = Args(list.getMap(index) ?: throw BridgeException("$path is missing"), path)
                recipient.string("address") to recipient.decimal("amount")
            }
        }
        val accountType = args.optString("accountType")?.let { tag ->
            when (tag) {
                "bip44" -> ManagedPlatformWallet.AccountType.BIP44
                "bip32" -> ManagedPlatformWallet.AccountType.BIP32
                "allSpendable" -> ManagedPlatformWallet.AccountType.ALL_SPENDABLE
                "coinJoin" -> throw BridgeException(
                    "args.accountType 'coinJoin' is not available on Android: the Kotlin SDK's " +
                        "sendToAddresses has no CoinJoin account type",
                )
                else -> throw BridgeException(
                    "args.accountType must be 'bip44', 'bip32', 'coinJoin' or 'allSpendable'",
                )
            }
        }
        return Send(recipients, accountType, args.optCount("accountIndex"))
    }

    /** `ProviderKeyArgs`, read for its types only: the Kotlin SDK has no provider key call. */
    fun providerKey(map: ReadableMap?) {
        val args = Args.of(map, "args")
        when (args.string("kind")) {
            "operatorBLS", "platformNodeEdDSA", "votingECDSA", "ownerECDSA" -> Unit
            else -> throw BridgeException(
                "args.kind must be 'operatorBLS', 'platformNodeEdDSA', 'votingECDSA' or 'ownerECDSA'",
            )
        }
        args.count("index")
        boolean(Marshal.present(map, "args"), "args", "includePrivate")
    }

    /** `DeriveIdentityKeyAtSlotArgs`, read for its types only: the Kotlin SDK has no such derivation. */
    fun deriveAtSlot(map: ReadableMap?) {
        val args = Args.of(map, "args")
        args.count("identityIndex")
        args.count("keyId")
        args.optCount("keyType")
        args.optBytes("expectedPublicKeyData")
    }

    /** `WalletKeychainMetadataInput`, read for its types only: the Kotlin SDK keeps no wallet metadata. */
    fun keychainMetadata(map: ReadableMap?) {
        val args = Args.of(map, "metadata")
        val raw = Marshal.present(map, "metadata")
        args.optString("name")
        args.optString("description")
        args.optNumber("birthHeight")?.let { Marshal.uint(it, "metadata.birthHeight") }
        if (raw.hasKey("networks") && !raw.isNull("networks")) {
            val networks = array(raw, "metadata", "networks")
            for (index in 0 until networks.size()) {
                if (networks.getType(index) != ReadableType.String) {
                    throw BridgeException("metadata.networks[$index] must be a string")
                }
            }
        }
    }

    /** The required boolean field [key] of [map]. */
    fun boolean(map: ReadableMap, path: String, key: String): Boolean {
        if (!map.hasKey(key) || map.isNull(key)) throw BridgeException("$path.$key is missing")
        if (map.getType(key) != ReadableType.Boolean) throw BridgeException("$path.$key must be a boolean")
        return map.getBoolean(key)
    }

    /** The required array field [key] of [map]. */
    private fun array(map: ReadableMap, path: String, key: String): ReadableArray {
        if (!map.hasKey(key) || map.isNull(key)) throw BridgeException("$path.$key is missing")
        if (map.getType(key) != ReadableType.Array) throw BridgeException("$path.$key must be an array")
        return map.getArray(key) ?: throw BridgeException("$path.$key is missing")
    }
}

/**
 * Base58 (the Bitcoin alphabet, no checksum): the text form the Kotlin SDK's
 * Room store keys an identity's public keys by (`PublicKeyEntity.identityId`).
 * The SDK's own encoder is internal to it.
 */
internal object Base58 {
    private const val ALPHABET = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"

    /** Leading zero bytes become leading `1`s, as in the SDK's encoder. */
    fun encode(input: ByteArray): String {
        if (input.isEmpty()) return ""
        var zeros = 0
        while (zeros < input.size && input[zeros].toInt() == 0) zeros++
        // Base 256 to base 58 by repeated division of a working copy.
        val buffer = input.copyOf()
        val encoded = StringBuilder()
        var start = zeros
        while (start < buffer.size) {
            var remainder = 0
            for (index in start until buffer.size) {
                val accumulator = (remainder shl 8) or (buffer[index].toInt() and 0xFF)
                buffer[index] = (accumulator / 58).toByte()
                remainder = accumulator % 58
            }
            encoded.append(ALPHABET[remainder])
            if (buffer[start].toInt() == 0) start++
        }
        return "1".repeat(zeros) + encoded.reverse()
    }
}
