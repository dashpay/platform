package org.dashfoundation.dashsdk.reactnative

import org.dashfoundation.dashsdk.dpns.DpnsManagerSyncSummary
import org.dashfoundation.dashsdk.dpns.DpnsMarketplaceName
import org.dashfoundation.dashsdk.dpns.DpnsMarketplaceSyncSummary
import org.dashfoundation.dashsdk.dpns.DpnsNameGiveUpChoices
import org.dashfoundation.dashsdk.dpns.DpnsNameGiveUpMethod
import org.dashfoundation.dashsdk.dpns.DpnsNameGivenUp
import org.dashfoundation.dashsdk.dpns.DpnsNameHistoryEvent
import org.dashfoundation.dashsdk.dpns.DpnsNameHistoryKind
import org.dashfoundation.dashsdk.dpns.DpnsNameSaleStatus
import org.dashfoundation.dashsdk.dpns.DpnsNameState
import org.dashfoundation.dashsdk.identity.IdentityRegistration
import org.dashfoundation.dashsdk.persistence.entities.DpnsNameEntity
import org.json.JSONArray
import org.json.JSONObject

/**
 * The DPNS names area's conversions: the Kotlin SDK's DPNS results as the
 * plain shapes of `src/NativeDashSdkNames.ts`, and its own argument kinds.
 * Every field is copied; nothing is filtered, sorted or defaulted (the
 * Kotlin SDK's stored-name query selects the manager's network itself). A
 * Kotlin `Long` holding a Rust `u64` is written unsigned ([Marshal.decimal]).
 */
internal object NamesResults {
    // ── Arguments ──────────────────────────────────────────────────────

    /** `DpnsNameGiveUpMethod` from `'delete'` or `'tombstone'`. */
    fun giveUpMethod(text: String, field: String): DpnsNameGiveUpMethod = when (text) {
        "delete" -> DpnsNameGiveUpMethod.DELETE
        "tombstone" -> DpnsNameGiveUpMethod.TOMBSTONE
        else -> throw BridgeException("$field must be 'delete' or 'tombstone'")
    }

    /**
     * A credits amount the Kotlin SDK takes as a `ULong`, from its unsigned
     * decimal string: ASCII digits only, up to 2^64 - 1. [Marshal.long] stops
     * at `Long.MAX_VALUE`, the most the SDK's `Long` parameters carry; a
     * `ULong` parameter takes the whole unsigned range.
     */
    fun credits(text: String, field: String): ULong {
        if (text.isEmpty() || text.any { it !in '0'..'9' }) {
            throw BridgeException("$field is not an unsigned decimal string")
        }
        return text.toULongOrNull() ?: throw BridgeException("$field does not fit an unsigned 64-bit number")
    }

    /**
     * A stated contest-fund cap ([Marshal.long]). The Kotlin SDK passes `0`
     * to Rust for no cap (the current fund, read just before signing), so a
     * stated `"0"` would pay that fund rather than nothing: it is refused.
     * Omitting the cap asks for the current fund.
     */
    fun maxContestFund(text: String): Long {
        val value = Marshal.long(text, "maxContestFund")
        if (value == 0L) {
            throw BridgeException(
                "maxContestFund cannot be \"0\": the SDK reads 0 as no cap and pays the current fund; omit it for that",
            )
        }
        return value
    }

    // ── Typed results ──────────────────────────────────────────────────

    fun syncSummary(summary: DpnsManagerSyncSummary): Map<String, Any?> = mapOf(
        "success" to summary.successCount,
        "errors" to summary.errorCount,
        "syncUnixSeconds" to Marshal.decimal(summary.syncUnixSeconds),
    )

    fun saleStatus(status: DpnsNameSaleStatus): String = when (status) {
        DpnsNameSaleStatus.OWNED -> "owned"
        DpnsNameSaleStatus.SOLD -> "sold"
        DpnsNameSaleStatus.TRANSFERRED -> "transferred"
    }

    /**
     * A stored name row. The marketplace fields follow the store's read
     * contract, the one the Swift model's accessors apply to the same
     * columns: they mean something only while `documentId` is set, and a
     * sold or transferred row without its counterparty, or a status this
     * version does not know, reads as no status.
     */
    fun storedName(row: DpnsNameEntity): Map<String, Any?> {
        val tracked = row.documentId != null
        val status = when {
            !tracked -> null
            row.saleStatusRaw == DpnsNameSaleStatus.OWNED.rawValue -> "owned"
            row.counterpartyIdentityId == null -> null
            row.saleStatusRaw == DpnsNameSaleStatus.SOLD.rawValue -> "sold"
            row.saleStatusRaw == DpnsNameSaleStatus.TRANSFERRED.rawValue -> "transferred"
            else -> null
        }
        return mapOf(
            "label" to row.label,
            "normalizedLabel" to row.normalizedLabel,
            "parentDomainName" to row.parentDomainName,
            "normalizedParentDomainName" to row.normalizedParentDomainName,
            "acquiredAt" to Marshal.decimal(row.acquiredAt),
            "documentId" to row.documentId?.let(Marshal::hex),
            "priceCredits" to if (tracked) row.priceCredits?.let(Marshal::decimal) else null,
            "saleStatus" to status,
            "counterpartyId" to row.counterpartyIdentityId?.let(Marshal::hex),
        )
    }

    fun contested(snapshot: IdentityRegistration.ContestedDpnsSnapshot): Map<String, Any?> = mapOf(
        "labels" to snapshot.labels,
        "refreshedCount" to snapshot.refreshedCount,
    )

    fun giveUpChoices(choices: DpnsNameGiveUpChoices): Map<String, Any?> = mapOf(
        "documentId" to Marshal.hex(choices.documentId),
        "canDelete" to choices.canDelete,
        "canTombstone" to choices.canTombstone,
    )

    fun givenUp(result: DpnsNameGivenUp): Map<String, Any?> = mapOf(
        "documentId" to Marshal.hex(result.documentId),
        "method" to when (result.method) {
            DpnsNameGiveUpMethod.DELETE -> "delete"
            DpnsNameGiveUpMethod.TOMBSTONE -> "tombstone"
        },
        "tombstoneId" to result.tombstoneId?.let(Marshal::hex),
    )

    /** The document times as the Kotlin SDK keeps them: Rust's 0 for a time the document lacks stays `"0"`. */
    fun marketplaceName(name: DpnsMarketplaceName): Map<String, Any?> = mapOf(
        "documentId" to Marshal.hex(name.documentId),
        "ownerId" to Marshal.hex(name.ownerId),
        "recordsIdentityId" to name.recordsIdentityId?.let(Marshal::hex),
        "label" to name.label,
        "normalizedLabel" to name.normalizedLabel,
        "priceCredits" to name.priceCredits?.toString(),
        "createdAtMs" to Marshal.decimal(name.createdAtMs),
        "updatedAtMs" to Marshal.decimal(name.updatedAtMs),
        "transferredAtMs" to Marshal.decimal(name.transferredAtMs),
    )

    fun nameState(row: DpnsNameState): Map<String, Any?> = mapOf(
        "documentId" to Marshal.hex(row.documentId),
        "walletIdentityId" to Marshal.hex(row.walletIdentityId),
        "label" to row.label,
        "normalizedLabel" to row.normalizedLabel,
        "priceCredits" to row.priceCredits?.toString(),
        "status" to saleStatus(row.status),
        "counterpartyId" to row.counterpartyId?.let(Marshal::hex),
        "createdAtMs" to Marshal.decimal(row.createdAtMs),
        "updatedAtMs" to Marshal.decimal(row.updatedAtMs),
        "transferredAtMs" to Marshal.decimal(row.transferredAtMs),
        "lastSyncedAtMs" to Marshal.decimal(row.lastSyncedAtMs),
    )

    fun historyEvent(event: DpnsNameHistoryEvent): Map<String, Any?> = mapOf(
        "kind" to when (event.kind) {
            DpnsNameHistoryKind.REGISTERED -> "registered"
            DpnsNameHistoryKind.PRICE_SET -> "priceSet"
            DpnsNameHistoryKind.PURCHASED -> "purchased"
            DpnsNameHistoryKind.TRANSFERRED -> "transferred"
        },
        "atMs" to Marshal.decimal(event.atMs),
        "blockHeight" to event.blockHeight?.let(Marshal::decimal),
        "priceCredits" to event.priceCredits?.toString(),
        "fromId" to event.fromId?.let(Marshal::hex),
        "toId" to event.toId?.let(Marshal::hex),
    )

    fun marketplaceSyncSummary(summary: DpnsMarketplaceSyncSummary): Map<String, Any?> = mapOf(
        "tracked" to summary.tracked,
        "added" to summary.added.map { mapOf("identityId" to Marshal.hex(it.identityId), "label" to it.label) },
        "departed" to summary.departed.map {
            mapOf(
                "identityId" to Marshal.hex(it.identityId),
                "label" to it.label,
                "documentId" to it.documentId?.let(Marshal::hex),
                "status" to it.status?.let(::saleStatus),
                "counterpartyId" to it.counterpartyId?.let(Marshal::hex),
            )
        },
        "pricesChanged" to summary.pricesChanged.map {
            mapOf(
                "documentId" to Marshal.hex(it.documentId),
                "label" to it.label,
                "previousPriceCredits" to it.previousCredits?.toString(),
                "currentPriceCredits" to it.currentCredits?.toString(),
            )
        },
        "syncUnixMs" to Marshal.decimal(summary.syncUnixMs),
    )

    // ── JSON results of the SDK's queries ──────────────────────────────
    //
    // `Sdk.dpns` returns Rust's JSON text unparsed. A field missing or of
    // another type than Rust writes throws (org.json's `JSONException`), and
    // the call rejects as a `bridge` error.

    /**
     * `NativeDpnsAvailability` from `Sdk.dpns.checkAvailability`'s JSON: Rust
     * writes `available`, `valid` and `message` always, and
     * `normalizedLabel` and `isContested` for a valid label.
     */
    fun availability(json: String): Map<String, Any?> {
        val obj = JSONObject(json)
        return mapOf(
            "available" to obj.getBoolean("available"),
            "valid" to optBoolean(obj, "valid"),
            "isContested" to optBoolean(obj, "isContested"),
            "normalizedLabel" to optString(obj, "normalizedLabel"),
            "message" to optString(obj, "message"),
        )
    }

    /** `NativeDpnsUsername[]` from the JSON array of `Sdk.dpns.usernames` and `search`, in its order. */
    fun usernames(json: String): List<Map<String, Any?>> {
        val array = JSONArray(json)
        return (0 until array.length()).map { index ->
            val row = array.getJSONObject(index)
            mapOf(
                "label" to row.getString("label"),
                "normalizedLabel" to row.getString("normalizedLabel"),
                "fullName" to row.getString("fullName"),
                "ownerId" to row.getString("ownerId"),
                "recordsIdentityId" to optString(row, "recordsIdentityId"),
            )
        }
    }

    /** The base58 `identityId` of `Sdk.dpns.resolve`'s JSON. */
    fun resolvedIdentityId(json: String): String = JSONObject(json).getString("identityId")

    /**
     * `NativeDpnsContestedVoteState` from `Sdk.dpns.contestedVoteState`'s
     * JSON, the object Rust writes (`dash_sdk_dpns_get_contested_vote_state`):
     * the shape iOS gives from the same object. `blockInfo` and `winner` are
     * present once the contest ended; a block height and time are `u64`s,
     * written as decimal strings.
     */
    fun contestedVoteState(json: String): Map<String, Any?> {
        val obj = JSONObject(json)
        val contenders = obj.getJSONArray("contenders")
        return mapOf(
            "winner" to optString(obj, "winner"),
            "blockInfo" to optObject(obj, "blockInfo")?.let { info ->
                mapOf(
                    "height" to Marshal.decimal(unsignedLong(info, "height")),
                    "coreHeight" to u32(info, "coreHeight"),
                    "timeMs" to Marshal.decimal(unsignedLong(info, "timeMs")),
                )
            },
            "contenders" to (0 until contenders.length()).map { index ->
                val contender = contenders.getJSONObject(index)
                mapOf(
                    "identifier" to string(contender, "identifier"),
                    "votes" to string(contender, "votes"),
                    "voteCount" to optU32(contender, "voteCount"),
                )
            },
            "abstainVotes" to optU32(obj, "abstainVotes"),
            "lockVotes" to optU32(obj, "lockVotes"),
        )
    }

    /** `NativeDpnsContestedVoter[]` from `Sdk.dpns.contestedVotersForIdentity`'s `[{"voter_id": base58}]`. */
    fun voters(json: String): List<Map<String, Any?>> {
        val array = JSONArray(json)
        return (0 until array.length()).map { index ->
            mapOf("voterId" to string(array.getJSONObject(index), "voter_id"))
        }
    }

    /** A required JSON string; org.json's `getString` would turn a number into text. */
    private fun string(obj: JSONObject, key: String): String =
        obj.get(key) as? String ?: throw BridgeException("the SDK's $key is not a string")

    private fun optObject(obj: JSONObject, key: String): JSONObject? =
        if (obj.has(key) && !obj.isNull(key)) obj.getJSONObject(key) else null

    /** A `u64` JSON integer, as the `Long` [Marshal.decimal] writes unsigned. */
    private fun unsignedLong(obj: JSONObject, key: String): Long = when (val value = obj.get(key)) {
        is Int -> value.toLong().takeIf { it >= 0 }
        is Long -> value.takeIf { it >= 0 }
        is java.math.BigInteger -> value.takeIf { it.signum() >= 0 && it.bitLength() <= 64 }?.toLong()
        else -> null
    } ?: throw BridgeException("the SDK's $key is not an unsigned 64-bit integer")

    /** A `u32` JSON integer, as a number React Native carries exactly. */
    private fun u32(obj: JSONObject, key: String): Double = when (val value = obj.get(key)) {
        is Int -> value.toLong()
        is Long -> value
        else -> null
    }?.takeIf { it in 0..UInt.MAX_VALUE.toLong() }?.toDouble()
        ?: throw BridgeException("the SDK's $key is not an unsigned 32-bit integer")

    private fun optU32(obj: JSONObject, key: String): Double? =
        if (obj.has(key) && !obj.isNull(key)) u32(obj, key) else null

    private fun optString(obj: JSONObject, key: String): String? =
        if (obj.has(key) && !obj.isNull(key)) obj.getString(key) else null

    private fun optBoolean(obj: JSONObject, key: String): Boolean? =
        if (obj.has(key) && !obj.isNull(key)) obj.getBoolean(key) else null
}
