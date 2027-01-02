package org.dashfoundation.example.services.tokens

import kotlinx.serialization.json.JsonObject
import org.dashfoundation.dashsdk.persistence.entities.DataContractEntity
import org.dashfoundation.dashsdk.persistence.tokens.ChangeControlRules
import org.dashfoundation.dashsdk.persistence.tokens.TokenDistributionChangeRules
import org.dashfoundation.dashsdk.persistence.tokens.AuthorizedActionTakers
import org.dashfoundation.dashsdk.persistence.entities.TokenEntity
import org.dashfoundation.example.util.LenientJson

/**
 * Group-gating inference for token action forms — the Kotlin port of
 * `inferredGroupPosition` in `TokenMintActionView.swift:191-207` (and its
 * clones across the burn / freeze / unfreeze / destroy / pause / resume /
 * set-price / update-max-supply forms), parameterized by the action's
 * rules JSON column instead of a concrete view.
 *
 * Also hosts the multi-rule position sweep from
 * `TokenGroupRuleResolver.relevantGroupPositions`
 * (PendingGroupActionsView.swift:239-300), which drives the
 * pending-group-actions discovery loop.
 */
object GroupActionRuleEvaluator {

    /** u16 range guard — group positions cross the FFI as u16. */
    private const val MAX_GROUP_POSITION = 0xFFFF

    /**
     * Banner state for a group-gatable action form: either the action is
     * single-signer ([None]) or submitting will propose a group action at
     * [Propose.groupPosition] (rendered as the iOS "Group action" banner).
     */
    sealed interface BannerState {
        data object None : BannerState
        data class Propose(val groupPosition: Int) : BannerState
    }

    /**
     * If the action governed by [rulesJson] is gated on a group, return
     * the group position the caller should propose under; otherwise null
     * (single-signer). Line-for-line port of
     * `TokenMintActionView.inferredGroupPosition`:
     *  - no rule → null
     *  - `MainGroup` → [mainControlGroupPosition] when set and u16-ranged
     *  - `Group:<n>` → n when u16-ranged
     *  - anything else (NoOne / ContractOwner / Identity:<id>) → null
     */
    fun inferredGroupPosition(rulesJson: String?, mainControlGroupPosition: Int?): Int? {
        val rule = ChangeControlRules.parse(rulesJson) ?: return null
        return inferredGroupPositionForTaker(rule.authorizedToMakeChange, mainControlGroupPosition)
    }

    /** Same inference from an already-decoded `authorizedToMakeChange` string. */
    fun inferredGroupPositionForTaker(authorized: String, mainControlGroupPosition: Int?): Int? {
        if (authorized == AuthorizedActionTakers.MAIN_GROUP) {
            val main = mainControlGroupPosition ?: return null
            return main.takeIf { it in 0..MAX_GROUP_POSITION }
        }
        if (authorized.startsWith(AuthorizedActionTakers.GROUP_PREFIX)) {
            val pos = authorized
                .removePrefix(AuthorizedActionTakers.GROUP_PREFIX)
                .toIntOrNull() ?: return null
            return pos.takeIf { it in 0..MAX_GROUP_POSITION }
        }
        return null
    }

    /** [BannerState] for one action's rules column. */
    fun bannerState(rulesJson: String?, mainControlGroupPosition: Int?): BannerState =
        inferredGroupPosition(rulesJson, mainControlGroupPosition)
            ?.let { BannerState.Propose(it) }
            ?: BannerState.None

    /**
     * Every group position referenced by the token's group-capable rules,
     * deduped in first-hit order — port of
     * `TokenGroupRuleResolver.relevantGroupPositions(for:)`. Drives both
     * the "Pending Group Actions" section visibility and the per-position
     * discovery loop. [minimumPoolNotesRules] is the one rule the token's row
     * does not hold; read it with the function of that name.
     */
    fun relevantGroupPositions(token: TokenEntity, minimumPoolNotesRules: ChangeControlRules?): List<Int> {
        val rules = groupCapableRules(token).plus(minimumPoolNotesRules).filterNotNull()
        // Who may act first, then who may change a rule: a change of the rule
        // itself is a configuration update its administrators propose.
        val takers = rules.map { it.authorizedToMakeChange } + rules.map { it.adminActionTakers } +
            listOfNotNull(token.mainControlGroupCanBeModified)
        return takers.mapNotNull { inferredGroupPositionForTaker(it, token.mainControlGroupPosition) }.distinct()
    }

    /**
     * Who may change the fewest notes the shielded pool of the token at
     * [position] must hold, from the stored [contract]. Null when the
     * contract does not state it, which means no one may.
     */
    fun minimumPoolNotesRules(contract: DataContractEntity?, position: Int?): ChangeControlRules? {
        if (contract == null || position == null) return null
        return runCatching {
            val root = LenientJson.parseToJsonElement(contract.serializedContract.decodeToString()) as? JsonObject
            val token = (root?.get("tokens") as? JsonObject)?.get("$position") as? JsonObject
            (token?.get("minimumPoolNotesForOutgoingChangeRules") as? JsonObject)?.let(ChangeControlRules::parse)
        }.getOrNull()
    }

    /**
     * Every rule in the token's row under which a group can hold an open proposal that this app
     * shows: the token actions it proposes itself, and the configuration
     * updates it co-signs, which another app may have proposed. Wider than
     * Swift's `TokenGroupRuleResolver.groupCapableRules`.
     */
    private fun groupCapableRules(token: TokenEntity): List<ChangeControlRules?> {
        val distribution = TokenDistributionChangeRules.parse(token.distributionChangeRules)
        return listOf(
            token.manualMintingRules,
            token.manualBurningRules,
            token.freezeRules,
            token.unfreezeRules,
            token.destroyFrozenFundsRules,
            token.emergencyActionRules,
            token.maxSupplyChangeRules,
        ).map(ChangeControlRules::parse) + distribution?.changeDirectPurchasePricingRules + listOf(
            token.conventionsChangeRules,
            token.tradeModeChangeRules,
        ).map(ChangeControlRules::parse) + listOf(
            distribution?.newTokensDestinationIdentityRules,
            distribution?.mintingAllowChoosingDestinationRules,
            distribution?.perpetualDistributionRules,
        )
    }
}
