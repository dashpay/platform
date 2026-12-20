package org.dashfoundation.dashsdk.reactnative

import java.util.Date
import org.dashfoundation.dashsdk.persistence.entities.DataContractEntity
import org.dashfoundation.dashsdk.persistence.entities.TokenBalanceEntity
import org.dashfoundation.dashsdk.persistence.entities.TokenEntity
import org.dashfoundation.dashsdk.persistence.entities.TokenHistoryEventEntity
import org.dashfoundation.dashsdk.queries.ContractGroupInfo
import org.dashfoundation.dashsdk.tokens.GroupAction
import org.dashfoundation.dashsdk.tokens.TokenConfigUpdateOutcome
import org.dashfoundation.dashsdk.tokens.TokenDistributionType
import org.json.JSONArray
import org.json.JSONObject

/**
 * Conversions of the tokens area between the encodings of `src/tokens.ts`
 * and the Kotlin SDK's types: ids as hex (the Kotlin SDK's query calls take
 * and return base58 text, converted with [TokensBase58]), amounts as decimal
 * strings, dates as milliseconds since the Unix epoch in decimal. A tag this
 * version does not know is refused with a [BridgeException]; nothing else is
 * checked. The results are plain maps and lists, as in [Results].
 */
internal object TokensMarshal {
    /** Ids of identities, contracts, tokens, groups and group actions. */
    const val ID_LENGTH = 32

    // ── Input ──────────────────────────────────────────────────────────

    /** A whole number from 0 to 65535: a token or group position, a page size. */
    fun uint16(value: Double, field: String): Int {
        if (value != Math.rint(value) || value < 0.0 || value > 65535.0) {
            throw BridgeException("$field must be a whole number from 0 to 65535")
        }
        return value.toInt()
    }

    /** [uint16] of a required top-level number, which React Native passes as a nullable `Double`. */
    fun uint16(value: Double?, field: String): Int = uint16(Marshal.present(value, field), field)

    /** An unsigned 64-bit amount: ASCII digits only, up to 2^64 - 1. */
    fun ulong(text: String, field: String): ULong {
        if (text.isEmpty() || text.any { it !in '0'..'9' }) {
            throw BridgeException("$field is not an unsigned decimal string")
        }
        return text.toULongOrNull() ?: throw BridgeException("$field does not fit in an unsigned 64-bit integer")
    }

    /**
     * An unsigned 64-bit quantity the Kotlin SDK takes as a signed `Long`:
     * from 0 to 2^63 - 1. A larger value ([ulong] still refuses one beyond
     * 2^64 - 1) is refused with a `bridge` error naming that limit, rather
     * than wrapped: the Kotlin SDK cannot carry it, and its JNI layer clamps
     * a negative `Long` to 0, so a wrapped value would ask for something else.
     */
    fun signedLong(text: String, field: String): Long {
        val value = ulong(text, field)
        if (value > Long.MAX_VALUE.toULong()) {
            throw BridgeException(
                "$field must be at most ${Long.MAX_VALUE} on Android: the Kotlin SDK takes it as a signed 64-bit Long",
            )
        }
        return value.toLong()
    }

    /** The base58 text the Kotlin SDK's query calls take for a 32-byte id. */
    fun base58(id: ByteArray): String = TokensBase58.encode(id)

    /** A 32-byte id the Kotlin SDK returned as base58 text, as hex. */
    fun hexOfBase58(text: String, field: String): String {
        val bytes = TokensBase58.decode(text)
            ?: throw BridgeException("$field in the Kotlin SDK's answer is not base58 text")
        return Marshal.hex(bytes)
    }

    /** `TokenGroupActionMode` as the Kotlin SDK's [GroupAction]. */
    fun groupAction(mode: TokensArgs): GroupAction = when (mode.string("kind")) {
        "none" -> GroupAction.None
        "propose" -> GroupAction.Propose(mode.uint16("position"))
        "signExisting" -> GroupAction.SignExisting(
            position = mode.uint16("position"),
            actionId = mode.id("actionId"),
            actionIsProposer = mode.bool("actionIsProposer"),
        )
        else -> throw BridgeException("${mode.path}.kind must be \"none\", \"propose\" or \"signExisting\"")
    }

    /** The `groupAction` field of an action's arguments. Omitted, it is the Kotlin SDK's own default, [GroupAction.None]. */
    fun optionalGroupAction(args: TokensArgs): GroupAction = args.optObj("groupAction")?.let(::groupAction) ?: GroupAction.None

    fun distributionType(text: String, field: String): TokenDistributionType = when (text) {
        "preProgrammed" -> TokenDistributionType.PRE_PROGRAMMED
        "perpetual" -> TokenDistributionType.PERPETUAL
        "oncePerIdentity" -> TokenDistributionType.ONCE_PER_IDENTITY
        else -> throw BridgeException("$field must be \"preProgrammed\", \"perpetual\" or \"oncePerIdentity\"")
    }

    /** `TokenGroupActionStatus` as the status number both Kotlin group queries take (0 active, 1 closed). */
    fun groupStatus(text: String, field: String): Int = when (text) {
        "active" -> 0
        "closed" -> 1
        else -> throw BridgeException("$field must be \"active\" or \"closed\"")
    }

    /**
     * Reads a start-inclusion flag the Kotlin group query [call] cannot pass
     * on: `true`, what the query always does, is read; `false` is refused as
     * not available on Android, [sdkGap] saying why, so a page is never
     * silently different from the one asked for.
     */
    fun startAlwaysIncluded(args: TokensArgs, key: String, call: String, sdkGap: String) {
        if (!args.bool(key)) {
            throw BridgeException(Unavailable.onAndroid("$call with ${args.path}.$key false", sdkGap))
        }
    }

    /** The case names of Swift `TokenHistoryKind`, as `src/tokens.ts` spells them. */
    val HISTORY_KINDS = listOf(
        "mint", "burn", "transfer", "claim", "directPricing", "directPurchase",
        "freeze", "unfreeze", "destroyFrozenFunds", "emergencyAction", "configUpdate",
    )

    /** The case names of Swift `TokenHistoryRole`. */
    val HISTORY_ROLES = listOf("actor", "subject")

    /** The case names of Swift `TokenHistoryEmergencyAction`. */
    val HISTORY_EMERGENCY_ACTIONS = listOf("pause", "resume")

    /**
     * [text] when it is one of [names], refused as iOS refuses an unknown
     * case name otherwise. The token history calls check their names this
     * way on Android too before rejecting as unavailable, so a misspelled
     * name is the same `bridge` error on both platforms.
     */
    fun namedCase(text: String, field: String, names: List<String>): String {
        if (text !in names) {
            throw BridgeException("$field must be one of ${names.joinToString(", ") { "\"$it\"" }}")
        }
        return text
    }

    /** The names of `TokenConfigRuleItem`, the items whose value is who may do something. */
    val RULE_ITEMS = setOf(
        "conventionsControlGroup", "conventionsAdminGroup",
        "maxSupplyControlGroup", "maxSupplyAdminGroup",
        "perpetualDistributionControlGroup", "perpetualDistributionAdminGroup",
        "newTokensDestinationIdentityControlGroup", "newTokensDestinationIdentityAdminGroup",
        "mintingAllowChoosingDestinationControlGroup", "mintingAllowChoosingDestinationAdminGroup",
        "manualMinting", "manualMintingAdminGroup",
        "manualBurning", "manualBurningAdminGroup",
        "freeze", "freezeAdminGroup",
        "unfreeze", "unfreezeAdminGroup",
        "destroyFrozenFunds", "destroyFrozenFundsAdminGroup",
        "emergencyAction", "emergencyActionAdminGroup",
        "marketplaceTradeModeControlGroup", "marketplaceTradeModeAdminGroup",
        "minimumPoolNotesForOutgoingControlGroup", "minimumPoolNotesForOutgoingAdminGroup",
    )

    /**
     * Reads a `TokenConfigChange` the way the iOS module does, so a malformed
     * change is refused the same way on both platforms, and returns its kind
     * and, for `maxSupply` (the one kind the Kotlin SDK has), the new cap.
     */
    fun configChange(change: TokensArgs): Pair<String, ULong?> {
        val kind = change.string("kind")
        when (kind) {
            "maxSupply" -> return kind to change.nullableULong("maxSupply")
            "marketplaceTradeMode" -> {
                val mode = change.string("tradeMode")
                if (mode != "Tradeable" && mode != "NotTradeable") {
                    throw BridgeException("${change.path}.tradeMode must be \"Tradeable\" or \"NotTradeable\"")
                }
            }
            "newTokensDestinationIdentity" -> change.nullableId("identityId")
            "mintingAllowChoosingDestination" -> change.bool("allow")
            "mainControlGroup" -> change.nullableUInt16("position")
            "minimumPoolNotesForOutgoing" -> change.ulong("minimumPoolNotes")
            "actionTakers" -> {
                if (change.string("item") !in RULE_ITEMS) {
                    throw BridgeException("${change.path}.item must name a token configuration rule item")
                }
                actionTakers(change.obj("takers"))
            }
            "conventions" -> {
                change.uint8("decimals")
                change.entries("localizations") { localizations, language ->
                    val localization = localizations.obj(language)
                    localization.bool("shouldCapitalize")
                    localization.string("singularForm")
                    localization.string("pluralForm")
                }
            }
            else -> throw BridgeException(
                "${change.path}.kind must be \"maxSupply\", \"marketplaceTradeMode\", " +
                    "\"newTokensDestinationIdentity\", \"mintingAllowChoosingDestination\", " +
                    "\"mainControlGroup\", \"minimumPoolNotesForOutgoing\", \"actionTakers\" or \"conventions\"",
            )
        }
        return kind to null
    }

    private fun actionTakers(takers: TokensArgs) {
        when (takers.string("kind")) {
            "noOne", "contractOwner", "mainGroup" -> Unit
            "identity" -> takers.id("identityId")
            "group" -> takers.uint16("position")
            else -> throw BridgeException(
                "${takers.path}.kind must be \"noOne\", \"contractOwner\", \"mainGroup\", \"identity\" or \"group\"",
            )
        }
    }

    // ── Output ─────────────────────────────────────────────────────────

    private fun millis(date: Date): String = date.time.toString()

    /**
     * `TokenBalances` from the balances JSON a token action returned,
     * `{"<base58 identity id>": "<decimal>"}`; `null` when the Kotlin SDK
     * returned none.
     */
    fun balances(json: String?): Map<String, Any?>? {
        if (json == null) return null
        val obj = JSONObject(json)
        return obj.keys().asSequence().associate { key ->
            hexOfBase58(key, "an identity id") to obj.getString(key)
        }
    }

    /** `TokenGroupAction`s from the JSON array `groups.pendingActions` returned. */
    fun groupActions(json: String?): List<Map<String, Any?>> {
        val array = JSONArray(json ?: throw BridgeException("groups.pendingActions returned no list"))
        return (0 until array.length()).map { index -> groupAction(array.getJSONObject(index)) }
    }

    /** One `TokenGroupAction`: ids as hex, the params as the action's type has them. */
    fun groupAction(action: JSONObject): Map<String, Any?> = mapOf(
        "actionId" to hexOfBase58(action.getString("actionId"), "actionId"),
        "type" to action.getString("type"),
        "proposer" to hexOfBase58(action.getString("proposer"), "proposer"),
        "tokenContractPosition" to action.getInt("tokenContractPosition"),
        "closed" to action.getBoolean("closed"),
        "params" to groupActionParams(action.optJSONObject("params") ?: JSONObject()),
    )

    /**
     * `TokenGroupActionParams`: the fields Rust wrote, ids as hex, and a
     * configuration change's tag and payload as `proposedChange` (`null`
     * unless both are there, as the Swift SDK reads them).
     */
    fun groupActionParams(params: JSONObject): Map<String, Any?> {
        val out = LinkedHashMap<String, Any?>()
        for (key in listOf("amount", "totalCost", "description")) {
            if (params.has(key)) out[key] = params.getString(key)
        }
        for (key in listOf("recipient", "burnFrom", "target")) {
            if (params.has(key)) out[key] = hexOfBase58(params.getString(key), key)
        }
        if (params.has("pricePerToken")) out["pricePerToken"] = stringOrNull(params, "pricePerToken")
        if (params.has("changeItemTag") || params.has("changeItemPayloadJson")) {
            val tag = if (params.isNull("changeItemTag")) null else params.optInt("changeItemTag")
            val payload = stringOrNull(params, "changeItemPayloadJson")
            out["proposedChange"] = if (tag != null && payload != null) {
                mapOf("ffiTag" to tag, "payloadJson" to payload)
            } else {
                null
            }
        } else if (params.has("description")) {
            out["proposedChange"] = null
        }
        if (params.has("publicNote")) out["publicNote"] = stringOrNull(params, "publicNote")
        return out
    }

    /** `TokenGroupActionSigner`s from the JSON array `groups.actionSigners` returned. */
    fun groupActionSigners(json: String?): List<Map<String, Any?>> {
        val array = JSONArray(json ?: throw BridgeException("groups.actionSigners returned no list"))
        return (0 until array.length()).map { index ->
            val signer = array.getJSONObject(index)
            mapOf(
                "identityId" to hexOfBase58(signer.getString("identityId"), "identityId"),
                "power" to signer.getLong("power").toDouble(),
            )
        }
    }

    private fun stringOrNull(obj: JSONObject, key: String): String? =
        if (!obj.has(key) || obj.isNull(key)) null else obj.getString(key)

    /** `TokenConfigUpdateOutcome`. */
    fun configOutcome(outcome: TokenConfigUpdateOutcome): Map<String, Any?> = when (outcome) {
        is TokenConfigUpdateOutcome.Pending -> mapOf("kind" to "pending")
        is TokenConfigUpdateOutcome.Applied -> mapOf(
            "kind" to "applied",
            "contractJson" to outcome.contract.json,
            "serialization" to outcome.contract.binarySerialization?.let(Marshal::hex),
        )
        is TokenConfigUpdateOutcome.AppliedNotRefreshed -> mapOf(
            "kind" to "appliedNotRefreshed",
            "minimumVersion" to outcome.minimumVersion.toDouble(),
            "reason" to outcome.reason,
        )
    }

    /** `StoredToken`: one [TokenEntity] row as stored. */
    fun storedToken(row: TokenEntity): Map<String, Any?> = mapOf(
        "rowId" to Marshal.hex(row.id),
        "contractId" to Marshal.hex(row.contractId),
        "position" to row.position,
        "name" to row.name,
        "description" to row.tokenDescription,
        "baseSupply" to row.baseSupply,
        "maxSupply" to row.maxSupply,
        "decimals" to row.decimals,
        "isPaused" to row.isPaused,
        "tradeMode" to row.tradeMode,
        "mainControlGroupPosition" to row.mainControlGroupPosition,
        "newTokensDestinationIdentity" to row.newTokensDestinationIdentity?.let(Marshal::hex),
        "mintingAllowChoosingDestination" to row.mintingAllowChoosingDestination,
        "allowTransferToFrozenBalance" to row.allowTransferToFrozenBalance,
        "keepsTransferHistory" to row.keepsTransferHistory,
        "keepsFreezingHistory" to row.keepsFreezingHistory,
        "keepsMintingHistory" to row.keepsMintingHistory,
        "keepsBurningHistory" to row.keepsBurningHistory,
        "keepsDirectPricingHistory" to row.keepsDirectPricingHistory,
        "keepsDirectPurchaseHistory" to row.keepsDirectPurchaseHistory,
        "canManuallyMint" to row.canManuallyMint,
        "canManuallyBurn" to row.canManuallyBurn,
        "canFreeze" to row.canFreeze,
        "canUnfreeze" to row.canUnfreeze,
        "canDestroyFrozenFunds" to row.canDestroyFrozenFunds,
        "hasEmergencyActions" to row.hasEmergencyActions,
        "canChangeMaxSupply" to row.canChangeMaxSupply,
        "canChangeConventions" to row.canChangeConventions,
        "canChangeTradeMode" to row.canChangeTradeMode,
        "hasDistribution" to row.hasDistribution,
        "createdAtMs" to millis(row.createdAt),
        "lastUpdatedAtMs" to millis(row.lastUpdatedAt),
    )

    /** `StoredTokenBalance`: one [TokenBalanceEntity] row as stored. */
    fun storedBalance(row: TokenBalanceEntity): Map<String, Any?> = mapOf(
        "tokenId" to row.tokenId,
        "identityId" to Marshal.hex(row.identityId),
        "balance" to row.balance.value.toString(),
        "frozen" to row.frozen,
        "tokenName" to row.tokenName,
        "tokenSymbol" to row.tokenSymbol,
        "tokenDecimals" to row.tokenDecimals,
        "tokenRowId" to row.tokenRef?.let(Marshal::hex),
        "lastUpdatedMs" to millis(row.lastUpdated),
        "lastSyncedAtMs" to row.lastSyncedAt?.let(::millis),
    )

    /**
     * Whether the stored token row [token] is on the manager's network
     * [networkRaw], read as `TokenDao.getTokensByNetwork` (so `storedTokens`)
     * reads it: through the `networkRaw` of the token's contract row
     * [contract]. History rows carry no network of their own and the Kotlin
     * SDK's `observeHistoryByToken` is not scoped to one, so this decides
     * whether a token row's stored history is the manager's. A token or
     * contract row that is not stored is on no network.
     */
    fun storedTokenOnNetwork(token: TokenEntity?, contract: DataContractEntity?, networkRaw: Int): Boolean =
        token != null && contract != null && contract.id.contentEquals(token.contractId) &&
            contract.networkRaw == networkRaw

    /** `StoredTokenHistoryEvent`: one [TokenHistoryEventEntity] row as stored. */
    fun storedHistoryEvent(row: TokenHistoryEventEntity): Map<String, Any?> = mapOf(
        "id" to row.id,
        "eventType" to row.eventType,
        "transactionId" to row.transactionId?.let(Marshal::hex),
        "blockHeight" to row.blockHeight?.toString(),
        "coreBlockHeight" to row.coreBlockHeight?.toString(),
        "fromIdentity" to row.fromIdentity?.let(Marshal::hex),
        "toIdentity" to row.toIdentity?.let(Marshal::hex),
        "performedByIdentity" to Marshal.hex(row.performedByIdentity),
        "amount" to row.amount,
        "balanceBefore" to row.balanceBefore,
        "balanceAfter" to row.balanceAfter,
        "eventDescription" to row.eventDescription,
        "eventTimestampMs" to millis(row.eventTimestamp),
        "createdAtMs" to millis(row.createdAt),
    )

    /** `ContractGroupInfo`, its ids as hex. */
    fun contractGroupInfo(info: ContractGroupInfo): Map<String, Any?> = mapOf(
        "ownerId" to hexOfBase58(info.ownerId, "ownerId"),
        "adminIds" to info.adminIds.mapIndexed { index, admin -> hexOfBase58(admin, "adminIds[$index]") },
        "name" to info.name,
        "description" to info.description,
    )
}
