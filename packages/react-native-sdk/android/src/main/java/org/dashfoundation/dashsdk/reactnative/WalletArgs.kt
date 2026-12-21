package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.ReadableArray
import com.facebook.react.bridge.ReadableMap
import com.facebook.react.bridge.ReadableType
import java.nio.ByteBuffer
import org.dashfoundation.dashsdk.identity.KeyType
import org.dashfoundation.dashsdk.security.WalletMetadata
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.ProviderKeyKind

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

    /**
     * The array argument [name], each element a txid in display order, as
     * the wire-order bytes the stored rows are keyed by ([Marshal.txid]).
     */
    fun txidList(array: ReadableArray?, name: String): List<ByteArray> {
        val elements = Marshal.present(array, name)
        return (0 until elements.size()).map { index ->
            if (elements.getType(index) != ReadableType.String) {
                throw BridgeException("$name[$index] must be a string")
            }
            val text = elements.getString(index) ?: throw BridgeException("$name[$index] is missing")
            Marshal.txid(text, "$name[$index]")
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
                "coinJoin" -> ManagedPlatformWallet.AccountType.COIN_JOIN
                else -> throw BridgeException(
                    "args.accountType must be 'bip44', 'bip32', 'coinJoin' or 'allSpendable'",
                )
            }
        }
        return Send(recipients, accountType, args.optCount("accountIndex"))
    }

    /** The arguments of `providerKey`, converted. */
    class ProviderKey(val kind: ProviderKeyKind, val index: Int, val includePrivate: Boolean)

    /** `ProviderKeyArgs`. */
    fun providerKey(map: ReadableMap?): ProviderKey {
        val args = Args.of(map, "args")
        val kind = when (args.string("kind")) {
            "operatorBLS" -> ProviderKeyKind.OPERATOR_BLS
            "platformNodeEdDSA" -> ProviderKeyKind.PLATFORM_NODE_EDDSA
            "votingECDSA" -> ProviderKeyKind.VOTING_ECDSA
            "ownerECDSA" -> ProviderKeyKind.OWNER_ECDSA
            else -> throw BridgeException(
                "args.kind must be 'operatorBLS', 'platformNodeEdDSA', 'votingECDSA' or 'ownerECDSA'",
            )
        }
        val index = args.count("index")
        return ProviderKey(kind, index, boolean(Marshal.present(map, "args"), "args", "includePrivate"))
    }

    /** The arguments of `deriveIdentityKeyAtSlot`, converted. `keyType` `null`: omitted, the SDK's default. */
    class DeriveAtSlot(
        val identityIndex: Int,
        val keyId: Int,
        val keyType: KeyType?,
        val expectedPublicKeyData: ByteArray?,
    )

    /** `DeriveIdentityKeyAtSlotArgs`. */
    fun deriveAtSlot(map: ReadableMap?): DeriveAtSlot {
        val args = Args.of(map, "args")
        val identityIndex = args.count("identityIndex")
        val keyId = args.count("keyId")
        val keyType = args.optCount("keyType")?.let { type ->
            KeyType.entries.firstOrNull { it.ffiValue == type }
                ?: throw BridgeException("args.keyType is not a key type the Kotlin SDK knows")
        }
        return DeriveAtSlot(identityIndex, keyId, keyType, args.optBytes("expectedPublicKeyData"))
    }

    /** `WalletKeychainMetadataInput`, as the Kotlin SDK's [WalletMetadata]. */
    fun keychainMetadata(map: ReadableMap?): WalletMetadata {
        val args = Args.of(map, "metadata")
        val raw = Marshal.present(map, "metadata")
        val name = args.optString("name")
        val description = args.optString("description")
        val birthHeight = args.optNumber("birthHeight")?.let { Marshal.uint(it, "metadata.birthHeight").toLong() }
        val networks = if (raw.hasKey("networks") && !raw.isNull("networks")) {
            val list = array(raw, "metadata", "networks")
            List(list.size()) { index ->
                if (list.getType(index) != ReadableType.String) {
                    throw BridgeException("metadata.networks[$index] must be a string")
                }
                list.getString(index) ?: throw BridgeException("metadata.networks[$index] is missing")
            }
        } else {
            null
        }
        return WalletMetadata(name, description, networks, birthHeight)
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
