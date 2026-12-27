package org.dashfoundation.dashsdk.subscriptions

import kotlinx.serialization.SerializationException
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonArray
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import org.dashfoundation.dashsdk.errors.DashSdkError

/**
 * One filter of an event subscription ([org.dashfoundation.dashsdk.Sdk.subscribeToEvents]): a
 * subscription delivers a committed state transition that matches any of its filters.
 *
 * These types only carry what the caller asks for into the JSON `dash_sdk_subscription_open`
 * reads (see [encode]). How many filters, addresses, actions, clauses or owner ids a
 * subscription may carry, and which combinations are allowed, is the Rust SDK's to decide: it
 * refuses the request with its own error, which the subscription's flow fails with.
 */
sealed class SubscriptionFilter {

    /**
     * Document transitions on the data contract [dataContractId] (base58).
     *
     * @param documentTypeName only transitions of this document type, when given
     * @param batchOwnerId only batches owned by this identity (base58), when given
     * @param actions which document actions match, when given; with none given every
     *   document transition on the contract matches
     */
    data class Documents(
        val dataContractId: String,
        val documentTypeName: String? = null,
        val batchOwnerId: String? = null,
        val actions: List<DocumentActionMatch>? = null,
    ) : SubscriptionFilter()

    /**
     * State transitions that touch any of [addresses], Platform addresses as bech32m strings
     * (DIP-18, `dash1…` or `tdash1…`), in [role] (the SDK's default, any role, when null).
     */
    data class Addresses(
        val addresses: List<String>,
        val role: AddressRole? = null,
    ) : SubscriptionFilter()

    companion object {
        /**
         * [filters] as the JSON array `dash_sdk_subscription_open` reads: each filter an
         * object with one key, `documents` or `addresses`, camelCase fields, and only the
         * fields that were given. Where clauses and price values are read as JSON and written
         * back as the same JSON values: whitespace can differ, the values cannot, and a number
         * keeps its text.
         *
         * @throws DashSdkError.InvalidParameter when a where clause or a price value is not
         *   JSON. Nothing else is checked here.
         */
        fun encode(filters: List<SubscriptionFilter>): String =
            buildJsonArray { filters.forEach { add(it.toJson()) } }.toString()
    }
}

/**
 * One action a [SubscriptionFilter.Documents] matches, with optional clauses on it.
 *
 * @param action the document action. Nullable so that the rule "a match names its action"
 *   stays the Rust SDK's: a match without one is refused by it.
 * @param newDocumentWhereJson where clauses on the document after the transition, the
 *   `[{"field": …, "operator": …, "value": …}]` JSON array the document queries take
 *   ([org.dashfoundation.dashsdk.queries.Documents]' `whereJson`)
 * @param originalDocumentWhereJson the same, on the document before the transition
 * @param ownerIds owner identities (base58) of the documents
 * @param price a clause on the new price
 */
data class DocumentActionMatch(
    val action: DocumentAction?,
    val newDocumentWhereJson: String? = null,
    val originalDocumentWhereJson: String? = null,
    val ownerIds: List<String>? = null,
    val price: PriceClause? = null,
)

/**
 * A clause on a document's price: a where clause without its field. [valueJson] is the
 * clause's JSON value as given (an integer number of credits for a comparison, an array for
 * `between` or `in`); a number in it keeps its text, so a `u64` stays exact.
 */
data class PriceClause(val operator: String, val valueJson: String) {
    companion object {
        /** A clause comparing the price with [credits]. */
        fun of(operator: String, credits: ULong): PriceClause = PriceClause(operator, credits.toString())
    }
}

/** A document action, as a [DocumentActionMatch] names it. */
enum class DocumentAction(internal val wireName: String) {
    CREATE("create"),
    REPLACE("replace"),
    DELETE("delete"),
    TRANSFER("transfer"),
    UPDATE_PRICE("updatePrice"),
    PURCHASE("purchase"),
}

/** Which side of a state transition a [SubscriptionFilter.Addresses] address is on. */
enum class AddressRole(internal val wireName: String) {
    ANY("any"),
    SENDER("sender"),
    RECIPIENT("recipient"),
}

private fun SubscriptionFilter.toJson(): JsonObject = when (this) {
    is SubscriptionFilter.Documents -> buildJsonObject {
        put(
            "documents",
            buildJsonObject {
                put("dataContractId", dataContractId)
                documentTypeName?.let { put("documentTypeName", it) }
                batchOwnerId?.let { put("batchOwnerId", it) }
                actions?.let { matches -> put("actions", JsonArray(matches.map { it.toJson() })) }
            },
        )
    }
    is SubscriptionFilter.Addresses -> buildJsonObject {
        put(
            "addresses",
            buildJsonObject {
                put("addresses", JsonArray(addresses.map(::JsonPrimitive)))
                role?.let { put("role", it.wireName) }
            },
        )
    }
}

private fun DocumentActionMatch.toJson(): JsonObject = buildJsonObject {
    action?.let { put("action", it.wireName) }
    newDocumentWhereJson?.let { put("newDocumentWhere", embedded(it, "newDocumentWhereJson")) }
    originalDocumentWhereJson?.let {
        put("originalDocumentWhere", embedded(it, "originalDocumentWhereJson"))
    }
    ownerIds?.let { ids -> put("ownerIds", JsonArray(ids.map(::JsonPrimitive))) }
    price?.let { clause ->
        put(
            "price",
            buildJsonObject {
                put("operator", clause.operator)
                put("value", embedded(clause.valueJson, "price.valueJson"))
            },
        )
    }
}

/**
 * [json] as a JSON element to embed. A number keeps its text exactly (kotlinx keeps a
 * literal's content), so no value passes through a double.
 */
private fun embedded(json: String, field: String): JsonElement = try {
    Json.parseToJsonElement(json)
} catch (e: SerializationException) {
    throw DashSdkError.InvalidParameter("$field is not JSON: ${e.message}", e)
}
