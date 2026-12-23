package org.dashfoundation.dashsdk.queries

import kotlinx.serialization.SerializationException
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import org.dashfoundation.dashsdk.errors.DashSdkError

/**
 * Reads the JSON the data contract history and many-fetch C functions write
 * (`packages/rs-sdk-ffi/src/data_contract/queries/history.rs` and
 * `fetch_many.rs`) into the shapes [Contracts.fetchHistory] and
 * [Contracts.fetchMany] return, as Swift's `SDK.dataContractGetHistory`
 * reads the `entries` array. Nothing here decides anything: a missing or
 * malformed answer throws [DashSdkError.SerializationError].
 */
internal object ContractQueriesJson {

    /**
     * The `entries` array of a history answer, as its JSON text. Null input
     * (the C function returned no data) throws: the C function always
     * answers with the object or an error.
     */
    fun historyEntries(json: String?): String {
        val answer = parseObject(json, "data contract history")
        val entries = answer["entries"] as? JsonArray
            ?: throw DashSdkError.SerializationError("Expected 'entries' array in data contract history response")
        return entries.toString()
    }

    /**
     * Each id of a many-fetch answer mapped to its contract JSON text, or to
     * null when Platform proved it absent, in the answer's order.
     */
    fun contracts(json: String?): Map<String, String?> {
        val answer = parseObject(json, "data contracts")
        return answer.mapValues { (id, contract) -> contractText(id, contract) }
    }

    private fun contractText(id: String, contract: JsonElement): String? = when (contract) {
        JsonNull -> null
        is JsonObject -> contract.toString()
        else -> throw DashSdkError.SerializationError("Contract $id in the data contracts response is not an object")
    }

    private fun parseObject(json: String?, what: String): JsonObject {
        if (json == null) throw DashSdkError.SerializationError("The $what query returned no data")
        val element = try {
            Json.parseToJsonElement(json)
        } catch (e: SerializationException) {
            throw DashSdkError.SerializationError("Malformed $what response", e)
        }
        return element as? JsonObject ?: throw DashSdkError.SerializationError("Malformed $what response")
    }
}
