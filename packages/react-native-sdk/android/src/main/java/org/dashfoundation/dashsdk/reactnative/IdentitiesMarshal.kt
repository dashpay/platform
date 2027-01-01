package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.ReadableArray
import com.facebook.react.bridge.ReadableMap
import com.facebook.react.bridge.ReadableType
import java.math.BigInteger
import java.nio.ByteBuffer
import java.nio.ByteOrder
import org.dashfoundation.dashsdk.credits.FundingInput
import org.dashfoundation.dashsdk.identity.ContractBounds
import org.dashfoundation.dashsdk.identity.IdentityKeyLimitsUpdatePreview
import org.dashfoundation.dashsdk.identity.IdentityKeyPreview
import org.dashfoundation.dashsdk.identity.IdentityPubkey
import org.dashfoundation.dashsdk.identity.IdentityWithdrawal
import org.dashfoundation.dashsdk.identity.KeyPurpose
import org.dashfoundation.dashsdk.identity.KeyType
import org.dashfoundation.dashsdk.identity.RegistrationKeySet
import org.dashfoundation.dashsdk.identity.SecurityLevel
import org.dashfoundation.dashsdk.persistence.entities.IdentityEntity
import org.dashfoundation.dashsdk.persistence.entities.PublicKeyEntity
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet.AssetLockBuiltOutPoint
import org.dashfoundation.dashsdk.wallet.PlatformAddressDestination
import org.dashfoundation.dashsdk.wallet.PlatformAddressDestinationCredit
import org.dashfoundation.dashsdk.wallet.TrackedAssetLock
import org.dashfoundation.dashsdk.wallet.UnfinishedAssetLock
import org.json.JSONArray
import org.json.JSONObject

/**
 * One object argument of the identities area, or an object nested in one:
 * [Args] for its scalar fields, and readers for the fields [Args] has none
 * for (booleans, optional decimals, arrays). A value of the wrong type is a
 * [BridgeException] naming the field by path, never the value.
 */
internal class IdentityArgs(private val map: ReadableMap, private val path: String) {
    val args = Args(map, path)

    fun name(key: String): String = "$path.$key"

    private fun present(key: String): Boolean = map.hasKey(key) && !map.isNull(key)

    fun bool(key: String): Boolean {
        if (!present(key)) throw BridgeException("${name(key)} is missing")
        if (map.getType(key) != ReadableType.Boolean) throw BridgeException("${name(key)} must be a boolean")
        return map.getBoolean(key)
    }

    /** An unsigned decimal that fits a `Long`, or `null` when absent. */
    fun optDecimal(key: String): Long? = args.optString(key)?.let { Marshal.long(it, name(key)) }

    /** An unsigned 64-bit decimal, for the Kotlin SDK's `ULong` fields, or `null` when absent. */
    fun optUnsigned(key: String): ULong? = args.optString(key)?.let { text ->
        if (text.isEmpty() || !text.all { it in '0'..'9' }) {
            throw BridgeException("${name(key)} must be a decimal string of an unsigned 64-bit integer")
        }
        text.toULongOrNull() ?: throw BridgeException("${name(key)} does not fit in an unsigned 64-bit integer")
    }

    fun array(key: String): ReadableArray {
        if (!present(key)) throw BridgeException("${name(key)} is missing")
        if (map.getType(key) != ReadableType.Array) throw BridgeException("${name(key)} must be an array")
        return map.getArray(key) ?: throw BridgeException("${name(key)} is missing")
    }

    fun optObject(key: String): IdentityArgs? {
        if (!present(key)) return null
        if (map.getType(key) != ReadableType.Map) throw BridgeException("${name(key)} must be an object")
        return IdentityArgs(map.getMap(key) ?: throw BridgeException("${name(key)} is missing"), name(key))
    }

    fun obj(key: String): IdentityArgs = optObject(key) ?: throw BridgeException("${name(key)} is missing")

    fun counts(key: String): List<Int> = counts(array(key), name(key))

    /** None when absent. */
    fun optCounts(key: String): List<Int> = if (present(key)) counts(key) else emptyList()

    fun strings(key: String): List<String> = IdentitiesMarshal.strings(array(key), name(key))

    fun identityKeys(key: String): List<IdentityPubkey> = IdentitiesMarshal.identityKeys(array(key), name(key))

    companion object {
        fun of(map: ReadableMap?, name: String): IdentityArgs = IdentityArgs(Marshal.present(map, name), name)
    }
}

/**
 * The identities area's conversions: arguments to the Kotlin SDK's types,
 * and its results to the plain shapes of `src/NativeDashSdkIdentities.ts`
 * (bytes as lowercase hex, 64-bit quantities as decimal strings). They
 * decide nothing.
 */
internal object IdentitiesMarshal {
    // ── Arguments ──────────────────────────────────────────────────────

    /** Each element of the array, which must be an object. */
    fun objects(array: ReadableArray, name: String): List<IdentityArgs> = (0 until array.size()).map { index ->
        if (array.getType(index) != ReadableType.Map) throw BridgeException("$name[$index] must be an object")
        IdentityArgs(array.getMap(index) ?: throw BridgeException("$name[$index] is missing"), "$name[$index]")
    }

    /** Each element of the array, which must be a string. */
    fun strings(array: ReadableArray, name: String): List<String> = (0 until array.size()).map { index ->
        if (array.getType(index) != ReadableType.String) throw BridgeException("$name[$index] must be a string")
        array.getString(index) ?: throw BridgeException("$name[$index] is missing")
    }

    fun keyType(value: Int, field: String): KeyType =
        KeyType.entries.firstOrNull { it.ffiValue == value }
            ?: throw BridgeException("$field is not a key type the Kotlin SDK knows")

    fun purpose(value: Int, field: String): KeyPurpose =
        KeyPurpose.entries.firstOrNull { it.ffiValue == value }
            ?: throw BridgeException("$field is not a key purpose the Kotlin SDK knows")

    fun securityLevel(value: Int, field: String): SecurityLevel =
        SecurityLevel.entries.firstOrNull { it.ffiValue == value }
            ?: throw BridgeException("$field is not a security level the Kotlin SDK knows")

    /** `ContractBounds`, or `null` for an absent field. */
    fun contractBounds(bounds: IdentityArgs?): ContractBounds? {
        if (bounds == null) return null
        val id = bounds.args.hex("id", ByteLength.IDENTITY_ID)
        return when (bounds.args.string("kind")) {
            "singleContract" -> ContractBounds.SingleContract(id)
            "singleContractDocumentType" ->
                ContractBounds.SingleContractDocumentType(id, bounds.args.string("documentTypeName"))
            "contractGroup" -> ContractBounds.ContractGroup(id)
            else -> throw BridgeException(
                "${bounds.name("kind")} must be singleContract, singleContractDocumentType or contractGroup",
            )
        }
    }

    /** An `IdentityKey` object. */
    fun identityKey(key: IdentityArgs): IdentityPubkey = IdentityPubkey(
        keyId = key.args.count("keyId"),
        keyType = keyType(key.args.count("keyType"), key.name("keyType")),
        purpose = purpose(key.args.count("purpose"), key.name("purpose")),
        securityLevel = securityLevel(key.args.count("securityLevel"), key.name("securityLevel")),
        pubkeyBytes = Marshal.bytes(key.args.string("publicKey"), key.name("publicKey")),
        readOnly = key.bool("readOnly"),
        contractBounds = contractBounds(key.optObject("contractBounds")),
        totalBudget = key.optDecimal("totalBudget"),
        expiresAt = key.optDecimal("expiresAt"),
    )

    fun identityKeys(array: ReadableArray, name: String): List<IdentityPubkey> = objects(array, name).map(::identityKey)

    /**
     * A `RegistrationKeySet` object: the slot that derived the keys and the keys, as the Kotlin
     * SDK's `RegistrationKeySet`. Its other fields (those of a `NewIdentityKeySet`) are not read.
     */
    fun registrationKeySet(keySet: IdentityArgs): RegistrationKeySet =
        RegistrationKeySet(keySet.args.count("identityIndex"), keySet.identityKeys("keys"))

    /**
     * An `AddressDestinationCredits` array, as the Kotlin SDK's `PlatformAddressDestinationCredit`
     * rows. The storage bytes are passed as they are: Rust decodes them.
     */
    fun destinationCredits(array: ReadableArray?, name: String): List<PlatformAddressDestinationCredit> =
        objects(Marshal.present(array, name), name).map { entry ->
            PlatformAddressDestinationCredit(
                destination = PlatformAddressDestination(Marshal.bytes(entry.args.string("destination"), entry.name("destination"))),
                credits = entry.args.decimal("credits"),
            )
        }

    /** An `AddressCredits` array, as the Kotlin SDK's `FundingInput` rows. */
    fun fundingInputs(array: ReadableArray?, name: String): List<FundingInput> =
        objects(Marshal.present(array, name), name).map { entry ->
            FundingInput(
                addressType = entry.args.count("addressType"),
                hash = entry.args.hex("hash", ADDRESS_HASH_LENGTH),
                credits = entry.args.decimal("credits"),
            )
        }

    /** A `KeyLimitsUpdatePreview` object, as `previewIdentityKeyLimitsUpdate` returned it. */
    fun keyLimitsPreview(preview: IdentityArgs): IdentityKeyLimitsUpdatePreview = IdentityKeyLimitsUpdatePreview(
        identityId = preview.args.hex("identityId", ByteLength.IDENTITY_ID),
        keyId = preview.args.count("keyId"),
        signingKeyId = preview.args.count("signingKeyId"),
        currentTotalBudget = preview.optUnsigned("currentTotalBudget"),
        currentExpiresAt = preview.optUnsigned("currentExpiresAt"),
        newTotalBudget = preview.optUnsigned("newTotalBudget"),
        newExpiresAt = preview.optUnsigned("newExpiresAt"),
    )

    // ── Results ────────────────────────────────────────────────────────

    private fun decimalOrNull(value: Long?): String? = value?.let(Marshal::decimal)

    fun contractBounds(bounds: ContractBounds?): Map<String, Any?>? = when (bounds) {
        null -> null
        is ContractBounds.SingleContract -> mapOf("kind" to "singleContract", "id" to Marshal.hex(bounds.contractId))
        is ContractBounds.SingleContractDocumentType -> mapOf(
            "kind" to "singleContractDocumentType",
            "id" to Marshal.hex(bounds.contractId),
            "documentTypeName" to bounds.documentTypeName,
        )
        is ContractBounds.ContractGroup -> mapOf("kind" to "contractGroup", "id" to Marshal.hex(bounds.contractGroupId))
    }

    fun identityKey(key: IdentityPubkey): Map<String, Any?> = mapOf(
        "keyId" to key.keyId,
        "keyType" to key.keyType.ffiValue,
        "purpose" to key.purpose.ffiValue,
        "securityLevel" to key.securityLevel.ffiValue,
        "publicKey" to Marshal.hex(key.pubkeyBytes),
        "readOnly" to key.readOnly,
        "contractBounds" to contractBounds(key.contractBounds),
        "totalBudget" to decimalOrNull(key.totalBudget),
        "expiresAt" to decimalOrNull(key.expiresAt),
    )

    /** `TrackedAssetLock`; the SDK's wire-order txid is written in display order ([Marshal.displayHex]). */
    fun trackedAssetLock(lock: TrackedAssetLock): Map<String, Any?> = mapOf(
        "outPointTxid" to Marshal.displayHex(lock.outpointTxid),
        "outPointVout" to lock.outpointVout,
        "fundingType" to lock.fundingType.raw,
        "status" to lock.status.raw,
        "registrationIndex" to lock.registrationIndex,
        "instantLockPresent" to lock.instantLockPresent,
        "chainLockHeight" to lock.chainLockHeight,
        "identityRecipient" to lock.identityRecipient?.let(Marshal::hex),
        "identityRecipientUnassigned" to lock.identityRecipientUnassigned,
    )

    /** An `OutPoint` object (the txid in display order) as the SDK's own outpoint type. */
    fun builtOutPoint(outPoint: Args): AssetLockBuiltOutPoint = AssetLockBuiltOutPoint.fromRawBytes(
        outPoint.txid("txid") +
            ByteBuffer.allocate(4).order(ByteOrder.LITTLE_ENDIAN).putInt(outPoint.count("vout")).array(),
    )

    /** `UnfinishedAssetLock`; the txid in display order, as [trackedAssetLock] writes it. */
    fun unfinishedAssetLock(lock: UnfinishedAssetLock): Map<String, Any?> = mapOf(
        "outPointTxid" to Marshal.displayHex(lock.outPoint.txid),
        "outPointVout" to Integer.toUnsignedLong(lock.outPoint.vout).toDouble(),
        "fundingType" to lock.fundingType.raw,
        "status" to lock.status.raw,
        "amountDuffs" to Marshal.decimal(lock.amountDuffs),
        "action" to unfinishedAssetLockAction(lock.action),
        "acknowledged" to lock.acknowledged,
    )

    private fun unfinishedAssetLockAction(action: UnfinishedAssetLock.Action): Map<String, Any?> {
        fun row(kind: String, identityIndex: Int? = null, identityId: ByteArray? = null): Map<String, Any?> = mapOf(
            "kind" to kind,
            "identityIndex" to identityIndex,
            "identityId" to identityId?.let(Marshal::hex),
        )
        return when (action) {
            is UnfinishedAssetLock.Action.RegisterIdentity -> row("registerIdentity", action.identityIndex)
            is UnfinishedAssetLock.Action.RegistrationSlotTaken -> row("registrationSlotTaken", action.identityIndex)
            is UnfinishedAssetLock.Action.TopUpIdentity -> row("topUpIdentity", identityId = action.identityId)
            is UnfinishedAssetLock.Action.LoadIdentity -> row("loadIdentity", action.identityIndex)
            UnfinishedAssetLock.Action.AssignRecipient -> row("assignRecipient")
        }
    }

    /** [ownedMainName] is `DpnsNameDao.ownedMainName(row)`: the row's own pick outlives a sale of the name. */
    fun storedIdentity(row: IdentityEntity, ownedMainName: String?): Map<String, Any?> = mapOf(
        "identityId" to Marshal.hex(row.identityId),
        "walletId" to row.walletId?.let(Marshal::hex),
        "identityIndex" to row.identityIndex,
        "balance" to Marshal.decimal(row.balance),
        "revision" to Marshal.decimal(row.revision),
        "isLocal" to row.isLocal,
        "alias" to row.alias,
        "dpnsName" to row.dpnsName,
        "mainDpnsName" to ownedMainName,
        "identityType" to row.identityType,
        "createdAt" to Marshal.decimal(row.createdAt.time),
        "lastUpdated" to Marshal.decimal(row.lastUpdated.time),
        "lastSyncedAt" to row.lastSyncedAt?.let { Marshal.decimal(it.time) },
    )

    fun storedIdentityKey(row: PublicKeyEntity): Map<String, Any?> = mapOf(
        // Room stores the key's `u32` id by its bit pattern.
        "keyId" to row.keyId.toUInt().toDouble(),
        "purpose" to row.purpose,
        "securityLevel" to row.securityLevel,
        "keyType" to row.keyType,
        "readOnly" to row.readOnly,
        "disabledAt" to decimalOrNull(row.disabledAt),
        "totalBudget" to decimalOrNull(row.totalBudget),
        "expiresAt" to decimalOrNull(row.expiresAt),
        "publicKey" to Marshal.hex(row.publicKeyData),
        "contractBoundsKind" to row.contractBoundsKind,
        "contractBoundsData" to row.contractBoundsData?.let(Marshal::hex),
        "contractBoundsDocumentTypeName" to row.contractBoundsDocumentTypeName,
        "hasPrivateKey" to (row.privateKeyKeychainIdentifier != null),
    )

    /** A discovery key preview. Its private key crosses as hex; the caller zeroes the bytes. */
    fun registrationKeyPreview(preview: IdentityKeyPreview): Map<String, Any?> = mapOf(
        "identityIndex" to preview.identityIndex,
        "derivationPath" to preview.derivationPath,
        "publicKey" to Marshal.hex(preview.publicKey),
        "privateKey" to Marshal.hex(preview.privateKey),
        // The Kotlin SDK gives no WIF.
        "privateKeyWif" to null,
    )

    fun withdrawal(withdrawal: IdentityWithdrawal): Map<String, Any?> = mapOf(
        "id" to Marshal.hex(withdrawal.id),
        "ownerId" to Marshal.hex(withdrawal.ownerId),
        "amountCredits" to Marshal.decimal(withdrawal.amountCredits),
        "coreFeePerByte" to withdrawal.coreFeePerByte.toDouble(),
        "status" to withdrawal.status.code,
        "statusLabel" to withdrawal.statusLabel,
        "isFinal" to withdrawal.isFinal,
        "destination" to withdrawal.destination,
        "outputScript" to Marshal.hex(withdrawal.outputScript),
        "transactionIndex" to decimalOrNull(withdrawal.transactionIndex),
        "transactionSignHeight" to withdrawal.transactionSignHeight?.toDouble(),
        "createdAtMs" to Marshal.decimal(withdrawal.createdAtMs),
        "updatedAtMs" to Marshal.decimal(withdrawal.updatedAtMs),
    )

    fun keyLimitsPreview(preview: IdentityKeyLimitsUpdatePreview): Map<String, Any?> = mapOf(
        "identityId" to Marshal.hex(preview.identityId),
        "keyId" to preview.keyId,
        "signingKeyId" to preview.signingKeyId.toUInt().toDouble(),
        "currentTotalBudget" to preview.currentTotalBudget?.toString(),
        "currentExpiresAt" to preview.currentExpiresAt?.toString(),
        "newTotalBudget" to preview.newTotalBudget?.toString(),
        "newExpiresAt" to preview.newExpiresAt?.toString(),
    )

    /**
     * `fetchKeysRemainingBudgets`' JSON object (`{"5": "1000", "6": null}`)
     * as entries in key id order.
     */
    fun remainingBudgets(json: String): List<Map<String, Any?>> {
        val obj = JSONObject(json)
        return obj.keys().asSequence()
            .map { key -> (key.toLongOrNull() ?: throw BridgeException("remaining budgets name key \"$key\"")) to key }
            .sortedBy { it.first }
            .map { (keyId, key) ->
                mapOf("keyId" to keyId.toDouble(), "remaining" to obj.opt(key).takeUnless { it == JSONObject.NULL }?.toString())
            }
            .toList()
    }

    /**
     * `fetchBalances`' JSON array (`[{"identityIdHex", "balance", "found"}]`),
     * a not-found identity with a `null` balance.
     */
    fun balances(json: String): List<Map<String, Any?>> {
        val array = JSONArray(json)
        return (0 until array.length()).map { index ->
            val row = array.getJSONObject(index)
            mapOf(
                "identityId" to row.getString("identityIdHex"),
                "balance" to if (row.optBoolean("found")) unsignedDecimal(row.get("balance")) else null,
            )
        }
    }

    /**
     * A JSON number of an unsigned 64-bit quantity, as a decimal string. A number org.json read
     * as anything but an integer (Android's reads one past `Long` as a `Double`) is refused, never
     * passed on rounded.
     */
    private fun unsignedDecimal(value: Any): String = when (value) {
        is Int -> value.toLong().let(Marshal::decimal)
        is Long -> Marshal.decimal(value)
        is BigInteger -> value.toString()
        else -> throw BridgeException("fetchBalances gave a balance that is not an integer read exactly")
    }

    /** Base58 (Bitcoin alphabet) of [bytes], the form the SDK keys public key rows by. */
    fun base58(bytes: ByteArray): String {
        var number = BigInteger(1, bytes)
        val out = StringBuilder()
        val base = BigInteger.valueOf(58)
        while (number.signum() > 0) {
            val (quotient, remainder) = number.divideAndRemainder(base).let { it[0] to it[1] }
            out.append(BASE58_ALPHABET[remainder.toInt()])
            number = quotient
        }
        for (byte in bytes) {
            if (byte.toInt() != 0) break
            out.append(BASE58_ALPHABET[0])
        }
        return out.reverse().toString()
    }

    private const val BASE58_ALPHABET = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"

    /** A Platform address hash. */
    const val ADDRESS_HASH_LENGTH = 20
}
