package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.ReadableArray
import com.facebook.react.bridge.ReadableMap
import com.facebook.react.bridge.ReadableType
import org.dashfoundation.dashsdk.documents.DocumentFeeAction
import org.dashfoundation.dashsdk.moderation.ContractFeePot
import org.dashfoundation.dashsdk.moderation.ContractModerationList
import org.dashfoundation.dashsdk.moderation.ContractModerationReasonInput
import org.dashfoundation.dashsdk.moderation.ContractTeamActionStatus
import org.dashfoundation.dashsdk.moderation.ContractUserModerationAction
import org.dashfoundation.dashsdk.queries.DocumentHistoryFilter
import org.dashfoundation.dashsdk.wallet.PrivateDocumentSenderAuth

/**
 * Reads one object argument of the contracts area, as [Args] reads one, plus
 * the field kinds this area needs and [Args] has not: booleans, signed
 * numbers, string arrays and nested objects that may be absent. Every check
 * and message follows [Args]: a missing, `null` or wrong-typed field is a
 * [BridgeException] naming `argument.field`, never its value.
 */
internal class ContractArgs(private val map: ReadableMap, private val path: String) {
    private val args = Args(map, path)

    fun string(key: String): String = args.string(key)

    fun optString(key: String): String? = args.optString(key)

    /** An account number, index, limit or page count ([Marshal.count]). */
    fun count(key: String): Int = args.count(key)

    fun optCount(key: String): Int? = args.optCount(key)

    /** A number the Kotlin SDK takes as a `UInt`, or an unsigned 32-bit id or version it takes as a `Long` ([Marshal.uint]). */
    fun uint(key: String): UInt = Marshal.uint(args.number(key), name(key))

    fun optUInt(key: String): UInt? = args.optNumber(key)?.let { Marshal.uint(it, name(key)) }

    /** A required unsigned 64-bit decimal the Kotlin SDK takes as `ULong` ([ShieldedMarshal.ulong]). */
    fun ulong(key: String): ULong = ShieldedMarshal.ulong(string(key), name(key))

    /** An optional unsigned 64-bit decimal string. */
    fun optULong(key: String): ULong? = optString(key)?.let { ShieldedMarshal.ulong(it, name(key)) }

    /**
     * A contract version to check, which the Kotlin SDK takes as a `Long`
     * whose 0 means "no check". An explicit 0 cannot be passed as a version,
     * so it is refused (the Swift SDK refuses it too) instead of turning into
     * no check; leaving the field out is how a caller asks for no check.
     */
    fun optCheckedVersion(key: String): Long? = optUInt(key)?.let {
        if (it == 0u) throw BridgeException("${name(key)} must be greater than zero; leave it out for no version check")
        it.toLong()
    }

    /** A whole number the Kotlin SDK takes as a signed `Long` (a limit whose `-1` means the server's default). */
    fun optLong(key: String): Long? = args.optNumber(key)?.let { value ->
        if (value != Math.rint(value) || value < Long.MIN_VALUE.toDouble() || value > Long.MAX_VALUE.toDouble()) {
            throw BridgeException("${name(key)} must be a whole number that fits a signed 64-bit integer")
        }
        value.toLong()
    }

    fun optBoolean(key: String): Boolean? {
        if (!present(key)) return null
        if (map.getType(key) != ReadableType.Boolean) throw BridgeException("${name(key)} must be a boolean")
        return map.getBoolean(key)
    }

    /** A 32-byte id, as hex. */
    fun id(key: String): ByteArray = args.hex(key, ByteLength.IDENTITY_ID)

    fun optId(key: String): ByteArray? = args.optHex(key, ByteLength.IDENTITY_ID)

    /** Bytes of any length, as hex. */
    fun bytes(key: String): ByteArray = Marshal.bytes(string(key), name(key))

    /** An unsigned decimal that fits a `Long` ([Marshal.long]). */
    fun decimal(key: String): Long = args.decimal(key)

    fun optDecimal(key: String): Long? = optString(key)?.let { Marshal.long(it, name(key)) }

    /** The same object as the batch marshalling reads it: a document write's fee agreement is a batch item's. */
    fun batchArgs(): TokensArgs = TokensArgs(map, path)

    fun obj(key: String): ContractArgs {
        if (!present(key)) throw BridgeException("${name(key)} is missing")
        return optObj(key) ?: throw BridgeException("${name(key)} is missing")
    }

    fun optObj(key: String): ContractArgs? {
        if (!present(key)) return null
        if (map.getType(key) != ReadableType.Map) throw BridgeException("${name(key)} must be an object")
        return ContractArgs(map.getMap(key) ?: return null, name(key))
    }

    private fun present(key: String): Boolean = map.hasKey(key) && !map.isNull(key)

    fun name(key: String): String = "$path.$key"

    companion object {
        /** A `DocumentFeeAction`. */
        fun feeAction(text: String, field: String): DocumentFeeAction = when (text) {
            "create" -> DocumentFeeAction.Create
            "replace" -> DocumentFeeAction.Replace
            "delete" -> DocumentFeeAction.Delete
            "transfer" -> DocumentFeeAction.Transfer
            "update_price" -> DocumentFeeAction.UpdatePrice
            "purchase" -> DocumentFeeAction.Purchase
            else -> throw BridgeException(
                "$field must be one of \"create\", \"replace\", \"delete\", \"transfer\", \"update_price\", \"purchase\"",
            )
        }

        /** The object argument [name]: JavaScript `null` or `undefined` arrives as `null`. */
        fun of(map: ReadableMap?, name: String): ContractArgs = ContractArgs(Marshal.present(map, name), name)

        /** An optional object argument: `null` when JavaScript passed `null` or `undefined`. */
        fun optional(map: ReadableMap?, name: String): ContractArgs? = map?.let { ContractArgs(it, name) }
    }
}

/** Readers of the contracts area's array arguments and tags. */
internal object ContractsArgs {
    /** The array argument [name], each element a string. */
    fun strings(array: ReadableArray?, name: String): List<String> {
        val elements = Marshal.present(array, name)
        return (0 until elements.size()).map { index ->
            if (elements.getType(index) != ReadableType.String) throw BridgeException("$name[$index] must be a string")
            elements.getString(index) ?: throw BridgeException("$name[$index] is missing")
        }
    }

    /** The array argument [name], each element an object. */
    fun objects(array: ReadableArray?, name: String): List<ContractArgs> {
        val elements = Marshal.present(array, name)
        return (0 until elements.size()).map { index ->
            if (elements.getType(index) != ReadableType.Map) throw BridgeException("$name[$index] must be an object")
            ContractArgs(elements.getMap(index) ?: throw BridgeException("$name[$index] is missing"), "$name[$index]")
        }
    }

    /** `ContractModerationList`, by its JSON name. */
    fun moderationList(text: String, name: String): ContractModerationList =
        ContractModerationList.entries.firstOrNull { it.jsonName == text }
            ?: throw BridgeException("$name must be \"banlist\", \"suspensions\" or \"warnings\"")

    /** `ContractTeamActionStatus`, by its JSON name. */
    fun teamActionStatus(text: String, name: String): ContractTeamActionStatus =
        ContractTeamActionStatus.entries.firstOrNull { it.jsonName == text }
            ?: throw BridgeException("$name must be \"active\" or \"closed\"")

    /** `ContractFeePot`, by its JSON name. */
    fun feePot(text: String, name: String): ContractFeePot =
        ContractFeePot.entries.firstOrNull { it.jsonName == text }
            ?: throw BridgeException("$name must be \"owner\" or \"moderators\"")

    /** `ContractUserModerationAction`, by its JSON name (the Swift SDK's raw name). */
    fun userModerationAction(text: String, name: String): ContractUserModerationAction =
        ContractUserModerationAction.entries.firstOrNull { it.jsonName == text }
            ?: throw BridgeException(
                "$name must be one of " +
                    ContractUserModerationAction.entries.joinToString(", ") { "\"${it.jsonName}\"" },
            )

    /** `ContractModerationReasonInput`. */
    fun reason(reason: ContractArgs): ContractModerationReasonInput =
        ContractModerationReasonInput(text = reason.string("text"), reasonDocumentId = reason.optId("reasonDocumentId"))

    /** `PrivateDocumentSenderAuth`. */
    fun senderAuth(text: String, name: String): PrivateDocumentSenderAuth = when (text) {
        "anonymous" -> PrivateDocumentSenderAuth.ANONYMOUS
        "deniableMac" -> PrivateDocumentSenderAuth.DENIABLE_MAC
        else -> throw BridgeException("$name must be \"anonymous\" or \"deniableMac\"")
    }

    /** `DocumentHistoryFilter`, from its tag and the fields that tag carries. */
    fun historyFilter(filter: ContractArgs): DocumentHistoryFilter = when (filter.string("kind")) {
        "startAtTime" -> DocumentHistoryFilter.StartAtTime(filter.decimal("timeMs"))
        "startAfter" -> DocumentHistoryFilter.StartAfter(filter.decimal("timeMs"), filter.decimal("revision"))
        "startAtRevision" -> DocumentHistoryFilter.StartAtRevision(filter.decimal("revision"))
        "revision" -> DocumentHistoryFilter.Revision(filter.decimal("revision"))
        else -> throw BridgeException(
            "${filter.name("kind")} must be \"startAtTime\", \"startAfter\", \"startAtRevision\" or \"revision\"",
        )
    }
}
