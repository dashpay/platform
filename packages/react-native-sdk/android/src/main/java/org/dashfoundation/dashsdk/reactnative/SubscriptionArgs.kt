package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.ReadableArray
import com.facebook.react.bridge.ReadableMap
import com.facebook.react.bridge.ReadableType
import kotlinx.serialization.SerializationException
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import org.dashfoundation.dashsdk.subscriptions.AddressRole
import org.dashfoundation.dashsdk.subscriptions.DocumentAction
import org.dashfoundation.dashsdk.subscriptions.DocumentActionMatch
import org.dashfoundation.dashsdk.subscriptions.PriceClause
import org.dashfoundation.dashsdk.subscriptions.SubscriptionConfig
import org.dashfoundation.dashsdk.subscriptions.SubscriptionEvent
import org.dashfoundation.dashsdk.subscriptions.SubscriptionFilter

/** What `subscribeToEvents` opens with, read from JavaScript. */
internal data class SubscriptionRequest(
    val filters: List<SubscriptionFilter>,
    /** `null`: a live start, the SDK's own. */
    val fromBlockHeight: ULong?,
    /** `null` when no setting was given, so the SDK keeps every default. */
    val config: SubscriptionConfig?,
)

/**
 * An event subscription's values (`subscribeToEvents` of
 * `src/NativeDashSdkPlatform.ts`) in the Kotlin SDK's types, and its events
 * back as `NativeSubscriptionEvent` maps: `StateTransitionFilter`,
 * `SubscribeToEventsOptions` and `SubscriptionEvent` of `src/platform.ts`.
 *
 * Marshalling only, the same as the iOS module's. A tag this version does
 * not know (a filter `type`, an `action`, a `role`) has no Kotlin value and
 * is a [BridgeException], as is a field of the wrong JavaScript type. How
 * many filters, addresses, actions, clauses or owner ids a subscription may
 * carry, which combinations are allowed and the settings' ranges are the
 * Rust SDK's to check. Where clauses go on as the text given. A setting left
 * out is left `null`, so the Rust SDK keeps its default; with none given no
 * configuration is passed at all.
 */
internal object SubscriptionArgs {

    /** `filters` and `options` of `subscribeToEvents`. */
    fun request(filters: ReadableArray?, options: ReadableMap?): SubscriptionRequest {
        val read = filters(filters, "filters")
        val given = Args.of(options, "options")
        val sources = given.optNumber("sources")?.let { Marshal.uint(it, "options.sources") }
        val idleTimeout = given.optString("idleTimeoutMs")?.let { uint64(it, "options.idleTimeoutMs") }
        val maxBackoff = given.optString("maxBackoffMs")?.let { uint64(it, "options.maxBackoffMs") }
        val failures = given.optNumber("interruptedAfterFailures")?.let {
            Marshal.uint(it, "options.interruptedAfterFailures")
        }
        val config = if (sources == null && idleTimeout == null && maxBackoff == null && failures == null) {
            null
        } else {
            SubscriptionConfig(sources, idleTimeout, maxBackoff, failures)
        }
        return SubscriptionRequest(
            filters = read,
            fromBlockHeight = given.optString("fromBlockHeight")?.let { uint64(it, "options.fromBlockHeight") },
            config = config,
        )
    }

    /** A required array of `StateTransitionFilter` objects. */
    fun filters(array: ReadableArray?, name: String): List<SubscriptionFilter> =
        objects(Marshal.present(array, name), name).map { (map, path) -> filter(map, path) }

    /** One `StateTransitionFilter`, by its `type`. */
    fun filter(map: ReadableMap, path: String): SubscriptionFilter {
        val args = Args(map, path)
        return when (args.string("type")) {
            "documents" -> SubscriptionFilter.Documents(
                dataContractId = args.string("dataContractId"),
                documentTypeName = args.optString("documentTypeName"),
                batchOwnerId = args.optString("batchOwnerId"),
                actions = optArray(map, path, "actions")?.let { actions ->
                    objects(actions, "$path.actions").map { (action, actionPath) -> actionMatch(action, actionPath) }
                },
            )
            "addresses" -> SubscriptionFilter.Addresses(
                addresses = optArray(map, path, "addresses")?.let { strings(it, "$path.addresses") }
                    ?: throw BridgeException("$path.addresses is missing"),
                role = args.optString("role")?.let { role(it, "$path.role") },
            )
            else -> throw BridgeException("$path.type must be 'documents' or 'addresses'")
        }
    }

    /** One `DocumentActionMatch`. */
    fun actionMatch(map: ReadableMap, path: String): DocumentActionMatch {
        val args = Args(map, path)
        return DocumentActionMatch(
            action = action(args.string("action"), "$path.action"),
            newDocumentWhereJson = args.optString("newDocumentWhere"),
            originalDocumentWhereJson = args.optString("originalDocumentWhere"),
            ownerIds = optArray(map, path, "ownerIds")?.let { strings(it, "$path.ownerIds") },
            price = args.optString("price")?.let { price(it, "$path.price") },
        )
    }

    /** `DocumentActionName`, by the names the Kotlin SDK writes them under. */
    fun action(name: String, field: String): DocumentAction = when (name) {
        "create" -> DocumentAction.CREATE
        "replace" -> DocumentAction.REPLACE
        "delete" -> DocumentAction.DELETE
        "transfer" -> DocumentAction.TRANSFER
        "updatePrice" -> DocumentAction.UPDATE_PRICE
        "purchase" -> DocumentAction.PURCHASE
        else -> throw BridgeException(
            "$field must be 'create', 'replace', 'delete', 'transfer', 'updatePrice' or 'purchase'",
        )
    }

    /** `AddressRole`. */
    fun role(name: String, field: String): AddressRole = when (name) {
        "any" -> AddressRole.ANY
        "sender" -> AddressRole.SENDER
        "recipient" -> AddressRole.RECIPIENT
        else -> throw BridgeException("$field must be 'any', 'sender' or 'recipient'")
    }

    /**
     * A price clause, JSON text of one where clause without its field
     * (`{"operator": "<=", "value": 100000}`), as the Kotlin SDK's
     * [PriceClause]: its operator, and its value's JSON text exactly as given,
     * so a 64-bit number keeps every digit. The Swift SDK takes the text
     * whole and Rust reads it; the Kotlin SDK takes the two parts, so the
     * text is split here, and what [PriceClause] cannot carry (text that is
     * not JSON, an object with another member or without these two, an
     * operator that is not a string) is refused rather than dropped: Rust
     * refuses each of them on iOS.
     */
    fun price(text: String, field: String): PriceClause {
        val parsed = try {
            Json.parseToJsonElement(text)
        } catch (error: SerializationException) {
            throw BridgeException("$field is not JSON")
        }
        val clause = parsed as? JsonObject
            ?: throw BridgeException("$field must be a JSON object with an operator and a value")
        if (clause.keys != setOf("operator", "value")) {
            throw BridgeException("$field must be a JSON object with an operator and a value, and nothing else")
        }
        val operator = (clause["operator"] as? JsonPrimitive)?.takeIf { it.isString }?.content
            ?: throw BridgeException("$field.operator must be a string")
        return PriceClause(operator, clause.getValue("value").toString())
    }

    /**
     * An unsigned 64-bit integer written as decimal digits only, over its
     * whole range: the Kotlin SDK takes a `ULong` here. The same refusals as
     * the iOS module's.
     */
    fun uint64(text: String, field: String): ULong {
        if (text.isEmpty() || text.any { it !in '0'..'9' }) {
            throw BridgeException("$field must be a decimal string of an unsigned 64-bit integer")
        }
        return text.toULongOrNull() ?: throw BridgeException("$field does not fit in an unsigned 64-bit integer")
    }

    // ── Events ─────────────────────────────────────────────────────────

    /**
     * The `NativeSubscriptionEvent` of one event the SDK delivered, with the
     * resume height read right after it: heights and times as decimal
     * strings, bytes as lowercase hex, 32-bit values as numbers.
     */
    fun event(subscriptionId: String, event: SubscriptionEvent, resumeHeight: ULong): Map<String, Any?> {
        val base = mapOf("subscriptionId" to subscriptionId, "resumeHeight" to resumeHeight.toString())
        return base + when (event) {
            is SubscriptionEvent.StateTransition -> mapOf(
                "type" to "stateTransition",
                "blockHeight" to event.blockHeight.toString(),
                "blockTimeMs" to event.blockTimeMs.toString(),
                "protocolVersion" to event.protocolVersion.toDouble(),
                "stateTransitionHash" to Marshal.hex(event.stateTransitionHash),
                "stateTransitionBytes" to Marshal.hex(event.stateTransition),
                "matchedFilters" to event.matchedFilters.map { it.toDouble() },
                "matchedBatchPositions" to event.matchedBatchPositions.map { it.toDouble() },
            )
            is SubscriptionEvent.Checkpoint -> mapOf(
                "type" to "checkpoint",
                "blockHeight" to event.blockHeight.toString(),
            )
            SubscriptionEvent.Interrupted -> mapOf("type" to "interrupted")
            SubscriptionEvent.Resumed -> mapOf("type" to "resumed")
        }
    }

    /**
     * The last `NativeSubscriptionEvent` of a subscription that opened:
     * [reason] and, for `failed`, [error]'s `DashSdkErrorInfo` fields as a
     * rejection carries them ([ErrorInfo]).
     */
    fun ended(subscriptionId: String, reason: String, resumeHeight: ULong, error: Throwable?): Map<String, Any?> {
        val base = mapOf(
            "type" to "ended",
            "subscriptionId" to subscriptionId,
            "resumeHeight" to resumeHeight.toString(),
            "reason" to reason,
        )
        return if (error == null) base else base + ("error" to ErrorInfo.of(error).toMap())
    }

    // ── Arrays ─────────────────────────────────────────────────────────

    /** The array field [key] of [map], or `null` when it is absent. */
    private fun optArray(map: ReadableMap, path: String, key: String): ReadableArray? {
        if (!map.hasKey(key) || map.isNull(key)) return null
        if (map.getType(key) != ReadableType.Array) throw BridgeException("$path.$key must be an array")
        return map.getArray(key) ?: throw BridgeException("$path.$key is missing")
    }

    /** Every element of [array], each an object, with its path. */
    private fun objects(array: ReadableArray, name: String): List<Pair<ReadableMap, String>> =
        (0 until array.size()).map { index ->
            val path = "$name[$index]"
            when (array.getType(index)) {
                ReadableType.Null -> throw BridgeException("$path is missing")
                ReadableType.Map -> (array.getMap(index) ?: throw BridgeException("$path is missing")) to path
                else -> throw BridgeException("$path must be an object")
            }
        }

    /** Every element of [array], each a string. */
    private fun strings(array: ReadableArray, name: String): List<String> =
        (0 until array.size()).map { index ->
            val path = "$name[$index]"
            when (array.getType(index)) {
                ReadableType.Null -> throw BridgeException("$path is missing")
                ReadableType.String -> array.getString(index) ?: throw BridgeException("$path is missing")
                else -> throw BridgeException("$path must be a string")
            }
        }
}
