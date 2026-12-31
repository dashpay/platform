package org.dashfoundation.dashsdk.tokens

import org.dashfoundation.dashsdk.persistence.base58Encode
import org.junit.Assert.assertEquals
import org.junit.Test

/**
 * Every [TokenConfigChange] kind renders the `(tag, payloadJson)` pair the
 * FFI decodes (`rs-platform-wallet-ffi/src/tokens/update_config.rs`), the
 * same text the Swift `TokenConfigChange.ffiTag` and `payloadJSON()` write.
 */
class TokenConfigChangePayloadTest {

    private val id = ByteArray(32) { 7 }

    private fun assertRenders(change: TokenConfigChange, tag: Int, payload: String) {
        assertEquals(tag, change.tag)
        assertEquals(payload, change.payloadJson)
    }

    @Test
    fun should_render_each_single_value_kind() {
        assertRenders(TokenConfigChange.MaxSupply(ULong.MAX_VALUE), 0, """{"newMaxSupply":"18446744073709551615"}""")
        assertRenders(TokenConfigChange.MaxSupply(null), 0, """{"newMaxSupply":null}""")
        assertRenders(
            TokenConfigChange.MarketplaceTradeMode(TokenTradeMode.TRADEABLE), 1, """{"tradeMode":"Tradeable"}""",
        )
        assertRenders(
            TokenConfigChange.MarketplaceTradeMode(TokenTradeMode.NOT_TRADEABLE), 1, """{"tradeMode":"NotTradeable"}""",
        )
        assertRenders(
            TokenConfigChange.NewTokensDestinationIdentity(id), 2, """{"identityId":"${base58Encode(id)}"}""",
        )
        assertRenders(TokenConfigChange.NewTokensDestinationIdentity(null), 2, """{"identityId":null}""")
        assertRenders(TokenConfigChange.MintingAllowChoosingDestination(false), 3, """{"allow":false}""")
        assertRenders(TokenConfigChange.MainControlGroup(3), 4, """{"groupPosition":3}""")
        assertRenders(TokenConfigChange.MainControlGroup(null), 4, """{"groupPosition":null}""")
        assertRenders(
            TokenConfigChange.MinimumPoolNotesForOutgoing(12uL), 5, """{"minimumPoolNotes":"12"}""",
        )
    }

    @Test
    fun should_render_every_rule_item_with_each_kind_of_taker() {
        assertEquals((6..31).toList(), TokenConfigRuleItem.entries.map { it.tag })
        assertRenders(
            TokenConfigChange.ActionTakers(TokenConfigRuleItem.FREEZE, TokenActionTakers.NoOne),
            20, """{"actionTakers":{"${'$'}type":"noOne"}}""",
        )
        assertRenders(
            TokenConfigChange.ActionTakers(TokenConfigRuleItem.CONVENTIONS_CONTROL_GROUP, TokenActionTakers.ContractOwner),
            6, """{"actionTakers":{"${'$'}type":"contractOwner"}}""",
        )
        assertRenders(
            TokenConfigChange.ActionTakers(
                TokenConfigRuleItem.MINIMUM_POOL_NOTES_FOR_OUTGOING_ADMIN_GROUP, TokenActionTakers.MainGroup,
            ),
            31, """{"actionTakers":{"${'$'}type":"mainGroup"}}""",
        )
        assertRenders(
            TokenConfigChange.ActionTakers(TokenConfigRuleItem.MANUAL_MINTING, TokenActionTakers.Identity(id)),
            16, """{"actionTakers":{"${'$'}type":"identity","identity":"${base58Encode(id)}"}}""",
        )
        assertRenders(
            TokenConfigChange.ActionTakers(TokenConfigRuleItem.EMERGENCY_ACTION, TokenActionTakers.Group(2)),
            26, """{"actionTakers":{"${'$'}type":"group","position":2}}""",
        )
    }

    @Test
    fun should_render_conventions_with_sorted_keys_and_format_versions() {
        val change = TokenConfigChange.Conventions(
            TokenConventions(
                localizations = mapOf(
                    "fr" to TokenNameLocalization(false, "Jeton", "Jetons"),
                    "en" to TokenNameLocalization(true, "Token", "Tokens"),
                ),
                decimals = 8,
            ),
        )
        assertRenders(
            change,
            32,
            """{"conventions":{"${'$'}formatVersion":"0","decimals":8,"localizations":{""" +
                """"en":{"${'$'}formatVersion":"0","pluralForm":"Tokens","shouldCapitalize":true,"singularForm":"Token"},""" +
                """"fr":{"${'$'}formatVersion":"0","pluralForm":"Jetons","shouldCapitalize":false,"singularForm":"Jeton"}}}}""",
        )
    }

    @Test
    fun should_co_sign_an_existing_proposal_never_as_its_proposer() {
        val actionId = ByteArray(32) { 4 }
        assertEquals(
            GroupAction.Flat(kind = 2, position = 3, actionId = actionId, actionIsProposer = false),
            coSignature(3, actionId).flatten(),
        )
        assertEquals(
            TokenProposedConfigChange(0, """{"newMaxSupply":"5"}"""),
            TokenProposedConfigChange(0, TokenConfigChange.MaxSupply(5uL).payloadJson),
        )
    }

    @Test
    fun should_compare_destination_changes_by_id_content() {
        assertEquals(
            TokenConfigChange.NewTokensDestinationIdentity(id.copyOf()),
            TokenConfigChange.NewTokensDestinationIdentity(id),
        )
    }
}
