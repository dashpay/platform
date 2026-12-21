package org.dashfoundation.dashsdk.reactnative

import java.util.Date
import org.dashfoundation.dashsdk.persistence.entities.TokenBalanceEntity
import org.dashfoundation.dashsdk.persistence.entities.TokenEntity
import org.dashfoundation.dashsdk.persistence.entities.TokenHistoryEventEntity
import org.dashfoundation.dashsdk.queries.ContractGroupInfo
import org.dashfoundation.dashsdk.tokens.GroupAction
import org.dashfoundation.dashsdk.tokens.TokenActionTakers
import org.dashfoundation.dashsdk.tokens.TokenConfigChange
import org.dashfoundation.dashsdk.tokens.TokenConfigRuleItem
import org.dashfoundation.dashsdk.tokens.TokenConfigUpdateOutcome
import org.dashfoundation.dashsdk.tokens.TokenConventions
import org.dashfoundation.dashsdk.tokens.TokenDistributionType
import org.dashfoundation.dashsdk.tokens.TokenHistoryEmergencyAction
import org.dashfoundation.dashsdk.tokens.TokenHistoryEntry
import org.dashfoundation.dashsdk.tokens.TokenHistoryEvent
import org.dashfoundation.dashsdk.tokens.TokenHistoryKind
import org.dashfoundation.dashsdk.tokens.TokenHistoryPage
import org.dashfoundation.dashsdk.tokens.TokenHistoryPriceSchedule
import org.dashfoundation.dashsdk.tokens.TokenHistoryRole
import org.dashfoundation.dashsdk.tokens.TokenNameLocalization
import org.dashfoundation.dashsdk.tokens.TokenPriceTier
import org.dashfoundation.dashsdk.tokens.TokenTradeMode
import org.dashfoundation.dashsdk.wallet.IdentityTokenSyncRow
import org.dashfoundation.dashsdk.wallet.IdentityTokenSyncSnapshot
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

    /** A whole number from 0 to 65535: a batch item's `UShort` position or fee increase. */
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
        "propose" -> GroupAction.Propose(mode.count("position"))
        "signExisting" -> GroupAction.SignExisting(
            position = mode.count("position"),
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
     * The value of [cases] whose name, as `src/tokens.ts` spells it (the
     * Swift case name), is [text]; refused as iOS refuses an unknown case
     * name otherwise, so a misspelled name is the same `bridge` error on both
     * platforms.
     */
    private fun <T> namedCase(text: String, field: String, cases: List<Pair<String, T>>): T =
        cases.firstOrNull { it.first == text }?.second
            ?: throw BridgeException("$field must be one of ${cases.joinToString(", ") { "\"${it.first}\"" }}")

    /** A Kotlin enum constant's name as the Swift case name (`DIRECT_PRICING` is `directPricing`). */
    private fun caseName(constant: Enum<*>): String =
        constant.name.lowercase().split('_').mapIndexed { index, word ->
            if (index == 0) word else word.replaceFirstChar(Char::uppercaseChar)
        }.joinToString("")

    private fun <T : Enum<T>> casesOf(values: List<T>): List<Pair<String, T>> = values.map { caseName(it) to it }

    /** `TokenHistoryKind`, by the Swift case name. */
    fun historyKind(text: String, field: String): TokenHistoryKind =
        namedCase(text, field, casesOf(TokenHistoryKind.entries))

    /** `TokenHistoryRole`, by the Swift case name. */
    fun historyRole(text: String, field: String): TokenHistoryRole =
        namedCase(text, field, casesOf(TokenHistoryRole.entries))

    /** `TokenHistoryEmergencyAction`, by the Swift case name. */
    fun emergencyAction(text: String, field: String): TokenHistoryEmergencyAction =
        namedCase(text, field, casesOf(TokenHistoryEmergencyAction.entries))

    /** `TokenConfigRuleItem`, by the Swift case name. */
    fun ruleItem(text: String, field: String): TokenConfigRuleItem =
        namedCase(text, field, casesOf(TokenConfigRuleItem.entries))

    /** `TokenConfigChange`, read the way the iOS module reads it. */
    fun configChange(change: TokensArgs): TokenConfigChange = when (change.string("kind")) {
        "maxSupply" -> TokenConfigChange.MaxSupply(change.nullableULong("maxSupply"))
        "marketplaceTradeMode" -> TokenConfigChange.MarketplaceTradeMode(
            when (change.string("tradeMode")) {
                "Tradeable" -> TokenTradeMode.TRADEABLE
                "NotTradeable" -> TokenTradeMode.NOT_TRADEABLE
                else -> throw BridgeException("${change.path}.tradeMode must be \"Tradeable\" or \"NotTradeable\"")
            },
        )
        "newTokensDestinationIdentity" -> TokenConfigChange.NewTokensDestinationIdentity(change.nullableId("identityId"))
        "mintingAllowChoosingDestination" -> TokenConfigChange.MintingAllowChoosingDestination(change.bool("allow"))
        "mainControlGroup" -> TokenConfigChange.MainControlGroup(change.nullableCount("position"))
        "minimumPoolNotesForOutgoing" -> TokenConfigChange.MinimumPoolNotesForOutgoing(change.ulong("minimumPoolNotes"))
        "actionTakers" -> TokenConfigChange.ActionTakers(
            ruleItem(change.string("item"), "${change.path}.item"),
            actionTakers(change.obj("takers")),
        )
        "conventions" -> TokenConfigChange.Conventions(
            TokenConventions(
                localizations = change.entries("localizations") { localizations, language ->
                    val localization = localizations.obj(language)
                    TokenNameLocalization(
                        shouldCapitalize = localization.bool("shouldCapitalize"),
                        singularForm = localization.string("singularForm"),
                        pluralForm = localization.string("pluralForm"),
                    )
                }.toMap(),
                decimals = change.uint8("decimals"),
            ),
        )
        else -> throw BridgeException(
            "${change.path}.kind must be \"maxSupply\", \"marketplaceTradeMode\", " +
                "\"newTokensDestinationIdentity\", \"mintingAllowChoosingDestination\", " +
                "\"mainControlGroup\", \"minimumPoolNotesForOutgoing\", \"actionTakers\" or \"conventions\"",
        )
    }

    private fun actionTakers(takers: TokensArgs): TokenActionTakers = when (takers.string("kind")) {
        "noOne" -> TokenActionTakers.NoOne
        "contractOwner" -> TokenActionTakers.ContractOwner
        "mainGroup" -> TokenActionTakers.MainGroup
        "identity" -> TokenActionTakers.Identity(takers.id("identityId"))
        "group" -> TokenActionTakers.Group(takers.count("position"))
        else -> throw BridgeException(
            "${takers.path}.kind must be \"noOne\", \"contractOwner\", \"mainGroup\", \"identity\" or \"group\"",
        )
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

    /** `IdentityTokenSyncRow`: ids as hex, the balance and nonce in decimal. */
    fun syncRow(row: IdentityTokenSyncRow): Map<String, Any?> = mapOf(
        "identityId" to Marshal.hex(row.identityId),
        "tokenId" to Marshal.hex(row.tokenId),
        "contractId" to Marshal.hex(row.contractId),
        "balance" to row.balance.toString(),
        "identityContractNonce" to row.identityContractNonce.toString(),
    )

    /** `IdentityTokenSyncSnapshot`. */
    fun syncSnapshot(snapshot: IdentityTokenSyncSnapshot): Map<String, Any?> = mapOf(
        "rows" to snapshot.rows.map(::syncRow),
        "lastSyncUnixSeconds" to snapshot.lastSyncUnixSeconds.toString(),
    )

    private fun priceTier(tier: TokenPriceTier): Map<String, Any?> =
        mapOf("minimumAmount" to tier.minimumAmount.toString(), "pricePerToken" to tier.pricePerToken.toString())

    private fun priceSchedule(schedule: TokenHistoryPriceSchedule): Map<String, Any?> = when (schedule) {
        is TokenHistoryPriceSchedule.SinglePrice -> mapOf("kind" to "singlePrice", "price" to schedule.price.toString())
        is TokenHistoryPriceSchedule.SetPrices -> mapOf("kind" to "setPrices", "tiers" to schedule.tiers.map(::priceTier))
    }

    /** `TokenHistoryEvent`, as the iOS module writes it: amounts in decimal, ids as hex. */
    fun historyEvent(event: TokenHistoryEvent): Map<String, Any?> = when (event) {
        is TokenHistoryEvent.Mint -> mapOf(
            "kind" to "mint", "amount" to event.amount.toString(),
            "recipientId" to Marshal.hex(event.recipientId), "note" to event.note,
        )
        is TokenHistoryEvent.Burn -> mapOf(
            "kind" to "burn", "amount" to event.amount.toString(),
            "burnFromId" to Marshal.hex(event.burnFromId), "note" to event.note,
        )
        is TokenHistoryEvent.Transfer -> mapOf(
            "kind" to "transfer",
            "amount" to event.amount.toString(),
            "recipientId" to Marshal.hex(event.recipientId),
            "publicNote" to event.publicNote,
            "sharedEncryptedNote" to event.sharedEncryptedNote?.let {
                mapOf(
                    "senderKeyIndex" to it.senderKeyIndex.toDouble(),
                    "recipientKeyIndex" to it.recipientKeyIndex.toDouble(),
                    "data" to Marshal.hex(it.data),
                )
            },
            "personalEncryptedNote" to event.personalEncryptedNote?.let {
                mapOf(
                    "rootEncryptionKeyIndex" to it.rootEncryptionKeyIndex.toDouble(),
                    "derivationEncryptionKeyIndex" to it.derivationEncryptionKeyIndex.toDouble(),
                    "data" to Marshal.hex(it.data),
                )
            },
        )
        is TokenHistoryEvent.Claim -> mapOf(
            "kind" to "claim",
            "amount" to event.amount.toString(),
            "recipientId" to Marshal.hex(event.recipientId),
            "distribution" to event.distribution.wireName,
            "recipientKind" to event.recipientKind.wireName,
            "note" to event.note,
        )
        is TokenHistoryEvent.DirectPricing -> mapOf(
            "kind" to "directPricing", "priceSchedule" to event.priceSchedule?.let(::priceSchedule), "note" to event.note,
        )
        is TokenHistoryEvent.DirectPurchase -> mapOf(
            "kind" to "directPurchase", "amount" to event.amount.toString(), "totalCost" to event.totalCost.toString(),
        )
        is TokenHistoryEvent.Freeze -> mapOf(
            "kind" to "freeze", "frozenIdentityId" to Marshal.hex(event.frozenIdentityId), "note" to event.note,
        )
        is TokenHistoryEvent.Unfreeze -> mapOf(
            "kind" to "unfreeze", "frozenIdentityId" to Marshal.hex(event.frozenIdentityId), "note" to event.note,
        )
        is TokenHistoryEvent.DestroyFrozenFunds -> mapOf(
            "kind" to "destroyFrozenFunds",
            "frozenIdentityId" to Marshal.hex(event.frozenIdentityId),
            "amount" to event.amount.toString(),
            "note" to event.note,
        )
        is TokenHistoryEvent.EmergencyAction -> mapOf(
            "kind" to "emergencyAction", "action" to caseName(event.action), "note" to event.note,
        )
        is TokenHistoryEvent.ConfigUpdate -> mapOf(
            "kind" to "configUpdate",
            "changeItemType" to event.changeItemType.toDouble(),
            "description" to event.description,
            "note" to event.note,
        )
    }

    private fun historyEntry(entry: TokenHistoryEntry): Map<String, Any?> = mapOf(
        "documentId" to Marshal.hex(entry.documentId),
        "actorId" to Marshal.hex(entry.actorId),
        "createdAtMs" to entry.createdAtMs.toString(),
        "blockHeight" to entry.blockHeight.toString(),
        "event" to historyEvent(entry.event),
    )

    /** `TokenHistoryPage`. */
    fun historyPage(page: TokenHistoryPage): Map<String, Any?> = mapOf(
        "entries" to page.entries.map(::historyEntry),
        "nextStartAfter" to page.nextStartAfter?.let(Marshal::hex),
    )
}
