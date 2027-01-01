package org.dashfoundation.dashsdk.queries

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import org.dashfoundation.dashsdk.errors.DashSdkError

/**
 * Decoding of the DPNS contest reads [Dpns] returns typed: the JSON
 * `rs-sdk-ffi` writes for the contest fund (`dpns/queries/contest_fund.rs`)
 * and the contested labels (`dpns/queries/contested.rs`). Port of Swift's
 * `SDK.decodeContestFundToJoin(json:)` (`SDK+DPNSContests.swift`) and of the
 * label parse in `dpnsGetAllContestedUsernames` (`PlatformQueryExtensions.swift`).
 * An answer that does not have the shape Rust writes is refused with
 * [DashSdkError.SerializationError], never read as "no contest" or as no labels.
 */
internal object DpnsContestCodec {

    /**
     * `{"contestFund": credits}` as the credits, `{"contestFund": null}` as null.
     * The key must be present. Credits are a `u64`; the Kotlin SDK carries
     * contest funds as a non-negative [Long] (what `registerDpnsName` takes as
     * its `maxContestFund`), so a fund above [Long.MAX_VALUE] is refused.
     */
    fun contestFund(json: String): Long? {
        val payload = parse(json, "contest fund") as? JsonObject
            ?: refuse("contest fund", "is not a JSON object")
        val fund = payload["contestFund"] ?: refuse("contest fund", "has no contestFund")
        if (fund is JsonNull) return null
        val number = (fund as? JsonPrimitive)?.takeUnless { it.isString }?.content?.toULongOrNull()
            ?: refuse("contest fund", "contestFund is not an unsigned integer")
        if (number > Long.MAX_VALUE.toULong()) {
            refuse("contest fund", "contestFund $number does not fit a Long")
        }
        return number.toLong()
    }

    /** A JSON array of strings, in its order. */
    fun labels(json: String): List<String> {
        val array = parse(json, "contested usernames") as? JsonArray
            ?: refuse("contested usernames", "is not a JSON array")
        return array.map { element ->
            (element as? JsonPrimitive)?.takeIf { it.isString }?.content
                ?: refuse("contested usernames", "holds a value that is not a string")
        }
    }

    private fun parse(json: String, what: String): JsonElement = try {
        Json.parseToJsonElement(json)
    } catch (e: IllegalArgumentException) {
        throw DashSdkError.SerializationError("DPNS $what answer did not decode: ${e.message}", e)
    }

    private fun refuse(what: String, why: String): Nothing =
        throw DashSdkError.SerializationError("DPNS $what answer $why")
}
