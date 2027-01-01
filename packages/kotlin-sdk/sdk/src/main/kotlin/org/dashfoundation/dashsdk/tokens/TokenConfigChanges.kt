package org.dashfoundation.dashsdk.tokens

import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import org.dashfoundation.dashsdk.persistence.base58Encode

// The types the token configuration changes beyond MaxSupply carry (the
// changes themselves are nested in `TokenConfigChange`, in `Tokens.kt`), and
// the co-signing of a proposed change. Port of the `TokenConfigChange` family and the
// `tokenUpdateConfig(...proposedChange:...)` form of
// `packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/Tokens/TokenActions.swift`.
// Each change renders the `(tag, payloadJson)` pair
// `rs-platform-wallet-ffi/src/tokens/update_config.rs` decodes; whether
// Platform accepts it is Platform's decision, thrown by `updateConfig`.

/** A token's configuration for trading through Platform; [wireName] is the mode's name in a contract's JSON. */
enum class TokenTradeMode(val wireName: String) {
    NOT_TRADEABLE("NotTradeable"),
    TRADEABLE("Tradeable"),
}

/**
 * A token configuration item whose value is who may do something: the 26
 * `TokenConfigurationChangeItem` variants that carry an
 * `AuthorizedActionTakers`. An item without a suffix ([FREEZE]) or ending in
 * `CONTROL_GROUP` names who may perform or change the thing; the
 * `ADMIN_GROUP` item next to it names who may change that rule.
 *
 * [tag] is the FFI `change_item_tag`. It must agree with
 * `ACTION_TAKERS_ITEMS` in `rs-platform-wallet-ffi/src/tokens/update_config.rs`
 * and with Swift `TokenConfigRuleItem`.
 */
enum class TokenConfigRuleItem(val tag: Int) {
    CONVENTIONS_CONTROL_GROUP(6),
    CONVENTIONS_ADMIN_GROUP(7),
    MAX_SUPPLY_CONTROL_GROUP(8),
    MAX_SUPPLY_ADMIN_GROUP(9),
    PERPETUAL_DISTRIBUTION_CONTROL_GROUP(10),
    PERPETUAL_DISTRIBUTION_ADMIN_GROUP(11),
    NEW_TOKENS_DESTINATION_IDENTITY_CONTROL_GROUP(12),
    NEW_TOKENS_DESTINATION_IDENTITY_ADMIN_GROUP(13),
    MINTING_ALLOW_CHOOSING_DESTINATION_CONTROL_GROUP(14),
    MINTING_ALLOW_CHOOSING_DESTINATION_ADMIN_GROUP(15),
    MANUAL_MINTING(16),
    MANUAL_MINTING_ADMIN_GROUP(17),
    MANUAL_BURNING(18),
    MANUAL_BURNING_ADMIN_GROUP(19),
    FREEZE(20),
    FREEZE_ADMIN_GROUP(21),
    UNFREEZE(22),
    UNFREEZE_ADMIN_GROUP(23),
    DESTROY_FROZEN_FUNDS(24),
    DESTROY_FROZEN_FUNDS_ADMIN_GROUP(25),
    EMERGENCY_ACTION(26),
    EMERGENCY_ACTION_ADMIN_GROUP(27),
    MARKETPLACE_TRADE_MODE_CONTROL_GROUP(28),
    MARKETPLACE_TRADE_MODE_ADMIN_GROUP(29),
    MINIMUM_POOL_NOTES_FOR_OUTGOING_CONTROL_GROUP(30),
    MINIMUM_POOL_NOTES_FOR_OUTGOING_ADMIN_GROUP(31),
}

/**
 * Who a token rule names, as a configuration update sends it: rs-dpp's
 * `AuthorizedActionTakers`. Swift `TokenActionTakers`.
 */
sealed interface TokenActionTakers {
    /** rs-dpp's JSON form: a flat object tagged by `$type`. */
    val json: String

    data object NoOne : TokenActionTakers {
        override val json = "{\"\$type\":\"noOne\"}"
    }

    data object ContractOwner : TokenActionTakers {
        override val json = "{\"\$type\":\"contractOwner\"}"
    }

    /** The token's main control group. */
    data object MainGroup : TokenActionTakers {
        override val json = "{\"\$type\":\"mainGroup\"}"
    }

    /** The identity [identityId] (32 bytes). */
    class Identity(val identityId: ByteArray) : TokenActionTakers {
        override val json: String get() = "{\"\$type\":\"identity\",\"identity\":\"${base58Encode(identityId)}\"}"
        override fun equals(other: Any?) = other is Identity && identityId.contentEquals(other.identityId)
        override fun hashCode() = identityId.contentHashCode()
    }

    /** The contract group at [position]. A position Platform cannot hold is refused by Rust. */
    data class Group(val position: Int) : TokenActionTakers {
        override val json: String get() = "{\"\$type\":\"group\",\"position\":$position}"
    }
}

/**
 * One localization of a token's name: rs-dpp's
 * `TokenConfigurationLocalization`. Swift `TokenNameLocalization`.
 */
data class TokenNameLocalization(
    /** Whether the name is shown capitalized. */
    val shouldCapitalize: Boolean,
    val singularForm: String,
    val pluralForm: String,
)

/**
 * A token's conventions, as a configuration update sends them: rs-dpp's
 * `TokenConfigurationConvention`. Swift `TokenConventions`.
 */
data class TokenConventions(
    /** The token's names by language code, e.g. `"en"`. */
    val localizations: Map<String, TokenNameLocalization>,
    /** How many decimal places an amount of the token is shown with. A value Platform cannot hold is refused by Rust. */
    val decimals: Int,
) {
    /**
     * rs-dpp's JSON form: the conventions and each localization are tagged
     * by `$formatVersion`. The keys are sorted, as the Swift SDK writes them,
     * so equal conventions render the same text.
     */
    val json: String
        get() = JsonObject(
            sortedMapOf(
                "\$formatVersion" to JsonPrimitive("0"),
                "decimals" to JsonPrimitive(decimals),
                "localizations" to JsonObject(
                    localizations.toSortedMap().mapValues { (_, l) ->
                        JsonObject(
                            sortedMapOf(
                                "\$formatVersion" to JsonPrimitive("0"),
                                "pluralForm" to JsonPrimitive(l.pluralForm),
                                "shouldCapitalize" to JsonPrimitive(l.shouldCapitalize),
                                "singularForm" to JsonPrimitive(l.singularForm),
                            ),
                        )
                    },
                ),
            ),
        ).toString()
}

/**
 * The configuration change a group member proposed, as Rust returned it with
 * the proposal: the FFI's `change_item_tag` and its JSON payload, sent back
 * unchanged to co-sign it. Swift `TokenProposedConfigChange`.
 */
data class TokenProposedConfigChange(val ffiTag: Int, val payloadJson: String)

/**
 * Co-sign a configuration change another group member proposed:
 * [Tokens.updateConfig] with the change sent back as Rust returned it.
 * Platform refuses a co-signature whose change differs from the proposed
 * one.
 *
 * This form only signs the existing proposal [actionId] (32 bytes) of the
 * group at [groupPosition], as a member who did not propose it; it cannot
 * open a new proposal. The outcome is [TokenConfigUpdateOutcome.Pending]
 * while the proposal still waits for signatures, and applied once this
 * signature closes it. Rust picks the signing key
 * (`platform_wallet_token_update_config_and_refresh` takes no key id), so
 * there is no `signingKeyId`, as in the Swift form. Port of Swift
 * `tokenUpdateConfig(identityId:contractId:tokenPosition:proposedChange:publicNote:groupPosition:actionId:signer:)`.
 */
@Suppress("LongParameterList")
suspend fun Tokens.updateConfig(
    identityId: ByteArray,
    tokenContractId: ByteArray,
    tokenPosition: Int,
    proposedChange: TokenProposedConfigChange,
    publicNote: String? = null,
    groupPosition: Int,
    actionId: ByteArray,
    signerHandle: Long,
): TokenConfigUpdateOutcome = updateConfigTagged(
    identityId, tokenContractId, tokenPosition, proposedChange.ffiTag, proposedChange.payloadJson,
    publicNote, coSignature(groupPosition, actionId), signingKeyId = 0, signerHandle = signerHandle,
)

/**
 * The co-signing [updateConfig] with the evidence of its waits beside the outcome: the same call,
 * refusing, failing and succeeding exactly as it does. Port of Swift's co-signing
 * `tokenUpdateConfigWithWaitResult`. See [Tokens] for what a returned result, a thrown error and
 * an evidence with no steps mean.
 */
@Suppress("LongParameterList")
suspend fun Tokens.updateConfigWithWaitResult(
    identityId: ByteArray,
    tokenContractId: ByteArray,
    tokenPosition: Int,
    proposedChange: TokenProposedConfigChange,
    publicNote: String? = null,
    groupPosition: Int,
    actionId: ByteArray,
    signerHandle: Long,
): org.dashfoundation.dashsdk.batch.WalletWriteResult<TokenConfigUpdateOutcome> = updateConfigTaggedWithWaitResult(
    identityId, tokenContractId, tokenPosition, proposedChange.ffiTag, proposedChange.payloadJson,
    publicNote, coSignature(groupPosition, actionId), signingKeyId = 0, signerHandle = signerHandle,
)

/**
 * The group authorization a co-signature sends: the existing proposal
 * [actionId] at [groupPosition], never flagged as the proposer's (Platform
 * reads a proposer's signature as a new proposal).
 */
internal fun coSignature(groupPosition: Int, actionId: ByteArray): GroupAction =
    GroupAction.SignExisting(groupPosition, actionId, actionIsProposer = false)
