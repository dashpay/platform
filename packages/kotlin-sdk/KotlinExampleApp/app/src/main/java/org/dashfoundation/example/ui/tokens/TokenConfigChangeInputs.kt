package org.dashfoundation.example.ui.tokens

import androidx.compose.runtime.saveable.listSaver
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.intOrNull
import org.dashfoundation.dashsdk.persistence.entities.DataContractEntity
import org.dashfoundation.dashsdk.persistence.entities.TokenEntity
import org.dashfoundation.dashsdk.persistence.tokens.ChangeControlRules
import org.dashfoundation.dashsdk.persistence.tokens.TokenDistributionChangeRules
import org.dashfoundation.dashsdk.tokens.TokenActionTakers
import org.dashfoundation.dashsdk.tokens.TokenConfigChange
import org.dashfoundation.dashsdk.tokens.TokenConfigRuleItem
import org.dashfoundation.dashsdk.tokens.TokenConventions
import org.dashfoundation.dashsdk.tokens.TokenNameLocalization
import org.dashfoundation.dashsdk.tokens.TokenTradeMode
import org.dashfoundation.example.util.Base58
import org.dashfoundation.example.util.LenientJson

// What the token configuration forms turn their controls into: the
// [TokenConfigChange] they submit, or null while a field does not hold a value
// of the item's type. Nothing here judges a change; Platform does. Port of the
// `change(...)` functions of the `TokenUpdate…ActionView.swift` files in
// `packages/swift-sdk/SwiftExampleApp/SwiftExampleApp/Views/TokenActions`.

/** The mode's name on screen (← Swift `TokenTradeMode.displayName`). */
internal val TokenTradeMode.displayName: String
    get() = when (this) {
        TokenTradeMode.NOT_TRADEABLE -> "Not Tradeable"
        TokenTradeMode.TRADEABLE -> "Tradeable"
    }

/** The stored token's mode; null for a name this build does not know. */
internal fun storedTradeMode(token: TokenEntity): TokenTradeMode? =
    TokenTradeMode.entries.firstOrNull { it.wireName == token.tradeMode }

/** A contract group position as typed: the FFI takes a u16. */
private fun groupPosition(text: String): Int? = text.trim().toUShortOrNull()?.toInt()

/** The mint destination the controls name, or its removal. */
internal fun mintDestinationChange(remove: Boolean, identityText: String): TokenConfigChange? {
    if (remove) return TokenConfigChange.NewTokensDestinationIdentity(null)
    return Base58.decodeIdentifier(identityText)?.let(TokenConfigChange::NewTokensDestinationIdentity)
}

/** The main control group the controls name, or its removal. */
internal fun mainControlGroupChange(remove: Boolean, positionText: String): TokenConfigChange? {
    if (remove) return TokenConfigChange.MainControlGroup(null)
    return groupPosition(positionText)?.let(TokenConfigChange::MainControlGroup)
}

/** The two sides of a rule. ← Swift `TokenRuleSide`. */
internal enum class TokenRuleSide(val title: String) {
    /** Who may perform or change the setting. */
    PERFORMERS("Who may do it"),

    /** Who may change the rule itself. */
    ADMINISTRATORS("Who may change the rule"),
}

/**
 * A token setting that has a rule: who may perform or change it
 * ([performers]), and who may change that rule ([administrators]).
 * ← Swift `TokenRuleSetting`.
 */
internal enum class TokenRuleSetting(
    val title: String,
    private val performers: TokenConfigRuleItem,
    private val administrators: TokenConfigRuleItem,
) {
    CONVENTIONS(
        "Conventions",
        TokenConfigRuleItem.CONVENTIONS_CONTROL_GROUP,
        TokenConfigRuleItem.CONVENTIONS_ADMIN_GROUP,
    ),
    MAX_SUPPLY(
        "Max supply",
        TokenConfigRuleItem.MAX_SUPPLY_CONTROL_GROUP,
        TokenConfigRuleItem.MAX_SUPPLY_ADMIN_GROUP,
    ),
    PERPETUAL_DISTRIBUTION(
        "Perpetual distribution",
        TokenConfigRuleItem.PERPETUAL_DISTRIBUTION_CONTROL_GROUP,
        TokenConfigRuleItem.PERPETUAL_DISTRIBUTION_ADMIN_GROUP,
    ),
    NEW_TOKENS_DESTINATION(
        "Mint destination",
        TokenConfigRuleItem.NEW_TOKENS_DESTINATION_IDENTITY_CONTROL_GROUP,
        TokenConfigRuleItem.NEW_TOKENS_DESTINATION_IDENTITY_ADMIN_GROUP,
    ),
    MINTING_DESTINATION_CHOICE(
        "Mint recipient choice",
        TokenConfigRuleItem.MINTING_ALLOW_CHOOSING_DESTINATION_CONTROL_GROUP,
        TokenConfigRuleItem.MINTING_ALLOW_CHOOSING_DESTINATION_ADMIN_GROUP,
    ),
    MANUAL_MINTING(
        "Minting",
        TokenConfigRuleItem.MANUAL_MINTING,
        TokenConfigRuleItem.MANUAL_MINTING_ADMIN_GROUP,
    ),
    MANUAL_BURNING(
        "Burning",
        TokenConfigRuleItem.MANUAL_BURNING,
        TokenConfigRuleItem.MANUAL_BURNING_ADMIN_GROUP,
    ),
    FREEZE("Freezing", TokenConfigRuleItem.FREEZE, TokenConfigRuleItem.FREEZE_ADMIN_GROUP),
    UNFREEZE("Unfreezing", TokenConfigRuleItem.UNFREEZE, TokenConfigRuleItem.UNFREEZE_ADMIN_GROUP),
    DESTROY_FROZEN_FUNDS(
        "Destroying frozen funds",
        TokenConfigRuleItem.DESTROY_FROZEN_FUNDS,
        TokenConfigRuleItem.DESTROY_FROZEN_FUNDS_ADMIN_GROUP,
    ),
    EMERGENCY_ACTION(
        "Emergency action",
        TokenConfigRuleItem.EMERGENCY_ACTION,
        TokenConfigRuleItem.EMERGENCY_ACTION_ADMIN_GROUP,
    ),
    TRADE_MODE(
        "Marketplace trade mode",
        TokenConfigRuleItem.MARKETPLACE_TRADE_MODE_CONTROL_GROUP,
        TokenConfigRuleItem.MARKETPLACE_TRADE_MODE_ADMIN_GROUP,
    ),
    MINIMUM_POOL_NOTES(
        "Shielded pool minimum notes",
        TokenConfigRuleItem.MINIMUM_POOL_NOTES_FOR_OUTGOING_CONTROL_GROUP,
        TokenConfigRuleItem.MINIMUM_POOL_NOTES_FOR_OUTGOING_ADMIN_GROUP,
    ),
    ;

    /** The configuration item that changes [side] of this setting's rule. */
    fun item(side: TokenRuleSide): TokenConfigRuleItem = when (side) {
        TokenRuleSide.PERFORMERS -> performers
        TokenRuleSide.ADMINISTRATORS -> administrators
    }

    /**
     * The value the stored token keeps for [side], in the text form the token
     * keeps (`ContractOwner`, `Identity:<base58>`, `Group:<position>`). "Not
     * stored" when the token has no such rule stored; the stored token keeps
     * none for the shielded pool's minimum notes.
     */
    fun storedValue(side: TokenRuleSide, token: TokenEntity): String {
        val distribution by lazy { TokenDistributionChangeRules.parse(token.distributionChangeRules) }
        val rules = when (this) {
            CONVENTIONS -> ChangeControlRules.parse(token.conventionsChangeRules)
            MAX_SUPPLY -> ChangeControlRules.parse(token.maxSupplyChangeRules)
            PERPETUAL_DISTRIBUTION -> distribution?.perpetualDistributionRules
            NEW_TOKENS_DESTINATION -> distribution?.newTokensDestinationIdentityRules
            MINTING_DESTINATION_CHOICE -> distribution?.mintingAllowChoosingDestinationRules
            MANUAL_MINTING -> ChangeControlRules.parse(token.manualMintingRules)
            MANUAL_BURNING -> ChangeControlRules.parse(token.manualBurningRules)
            FREEZE -> ChangeControlRules.parse(token.freezeRules)
            UNFREEZE -> ChangeControlRules.parse(token.unfreezeRules)
            DESTROY_FROZEN_FUNDS -> ChangeControlRules.parse(token.destroyFrozenFundsRules)
            EMERGENCY_ACTION -> ChangeControlRules.parse(token.emergencyActionRules)
            TRADE_MODE -> ChangeControlRules.parse(token.tradeModeChangeRules)
            MINIMUM_POOL_NOTES -> null
        } ?: return "Not stored"
        return when (side) {
            TokenRuleSide.PERFORMERS -> rules.authorizedToMakeChange
            TokenRuleSide.ADMINISTRATORS -> rules.adminActionTakers
        }
    }
}

/**
 * The kinds of value a rule side can be set to; [IDENTITY] and [GROUP] take
 * one more input. ← Swift `TokenActionTakersKind`.
 */
internal enum class TokenActionTakersKind(val title: String) {
    NO_ONE("No one"),
    CONTRACT_OWNER("Contract owner"),
    MAIN_GROUP("Main control group"),
    IDENTITY("An identity"),
    GROUP("A contract group"),
}

/** The rule change the controls name; null while the identity or group field does not hold one. */
internal fun actionTakersChange(
    setting: TokenRuleSetting,
    side: TokenRuleSide,
    kind: TokenActionTakersKind,
    identityText: String,
    groupText: String,
): TokenConfigChange? {
    val takers = when (kind) {
        TokenActionTakersKind.NO_ONE -> TokenActionTakers.NoOne
        TokenActionTakersKind.CONTRACT_OWNER -> TokenActionTakers.ContractOwner
        TokenActionTakersKind.MAIN_GROUP -> TokenActionTakers.MainGroup
        TokenActionTakersKind.IDENTITY -> Base58.decodeIdentifier(identityText)?.let(TokenActionTakers::Identity)
        TokenActionTakersKind.GROUP -> groupPosition(groupText)?.let(TokenActionTakers::Group)
    } ?: return null
    return TokenConfigChange.ActionTakers(setting.item(side), takers)
}

// ── Conventions ────────────────────────────────────────────────────────

/** One localization as the conventions form edits it. ← Swift `TokenLocalizationRow`. */
internal data class TokenLocalizationRow(
    val languageCode: String = "",
    val singularForm: String = "",
    val pluralForm: String = "",
    val shouldCapitalize: Boolean = false,
)

/** Keeps the edited rows across a rotation. */
internal val TokenLocalizationRowsSaver = listSaver<List<TokenLocalizationRow>, Any>(
    save = { rows -> rows.flatMap { listOf(it.languageCode, it.singularForm, it.pluralForm, it.shouldCapitalize) } },
    restore = { saved ->
        saved.chunked(4).map { (code, singular, plural, capitalize) ->
            TokenLocalizationRow(code as String, singular as String, plural as String, capitalize as Boolean)
        }
    },
)

/**
 * The conventions the rows and the decimals field hold. The names and the
 * language codes go as the rows hold them, whitespace included, so a
 * submission never rewrites a stored name the user left alone. Null while the
 * decimals are not a number from 0 to 255 (the FFI takes a u8), or while two
 * rows hold the same language code: there is one localization per code.
 */
internal fun conventionsChange(rows: List<TokenLocalizationRow>, decimalsText: String): TokenConfigChange? {
    val decimals = decimalsText.trim().toUByteOrNull()?.toInt() ?: return null
    if (rows.distinctBy { it.languageCode }.size != rows.size) return null
    return TokenConfigChange.Conventions(
        TokenConventions(
            localizations = rows.associate {
                it.languageCode to TokenNameLocalization(it.shouldCapitalize, it.singularForm, it.pluralForm)
            },
            decimals = decimals,
        ),
    )
}

/**
 * The conventions of the token at [position] in a contract's JSON, as rs-dpp
 * writes them: `tokens.<position>.conventions`, with `localizations` by
 * language code and `decimals`. Null when the JSON has no such block or the
 * block is not in that form, so the form never starts from conventions the
 * contract does not hold.
 */
internal fun storedConventions(contract: DataContractEntity, position: Int): TokenConventions? {
    val root = runCatching {
        LenientJson.parseToJsonElement(contract.serializedContract.decodeToString())
    }.getOrNull() as? JsonObject
    val conventions = ((root?.get("tokens") as? JsonObject)?.get("$position") as? JsonObject)
        ?.get("conventions") as? JsonObject ?: return null
    val decimals = (conventions["decimals"] as? JsonPrimitive)?.takeIf { !it.isString }
        ?.intOrNull?.takeIf { it in 0..UByte.MAX_VALUE.toInt() } ?: return null
    val stored = conventions["localizations"] as? JsonObject ?: return null
    val localizations = stored.mapValues { (_, value) ->
        val localization = value as? JsonObject ?: return null
        TokenNameLocalization(
            shouldCapitalize = (localization["shouldCapitalize"] as? JsonPrimitive)
                ?.takeIf { !it.isString }?.booleanOrNull ?: return null,
            singularForm = localization.text("singularForm") ?: return null,
            pluralForm = localization.text("pluralForm") ?: return null,
        )
    }
    return TokenConventions(localizations, decimals)
}

private fun JsonObject.text(key: String): String? =
    (this[key] as? JsonPrimitive)?.takeIf { it.isString }?.content

/** The rows the form starts with: one per stored localization, by language code. */
internal fun localizationRows(conventions: TokenConventions?): List<TokenLocalizationRow> =
    conventions?.localizations.orEmpty().toSortedMap().map { (code, localization) ->
        TokenLocalizationRow(
            languageCode = code,
            singularForm = localization.singularForm,
            pluralForm = localization.pluralForm,
            shouldCapitalize = localization.shouldCapitalize,
        )
    }

/** What the form shows as the current value, e.g. `en: Token / Tokens; 8 decimals`. */
internal fun conventionsSummary(conventions: TokenConventions?): String {
    conventions ?: return "Not stored"
    val names = localizationRows(conventions).joinToString(", ") {
        "${it.languageCode}: ${it.singularForm} / ${it.pluralForm}"
    }
    return "${names.ifEmpty { "No names" }}; ${conventions.decimals} decimals"
}
