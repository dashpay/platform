package org.dashfoundation.example.ui.tokens

import org.dashfoundation.dashsdk.persistence.entities.DataContractEntity
import org.dashfoundation.dashsdk.persistence.entities.TokenEntity
import org.dashfoundation.dashsdk.persistence.tokens.ChangeControlRules
import org.dashfoundation.dashsdk.persistence.tokens.TokenDistributionChangeRules
import org.dashfoundation.dashsdk.tokens.TokenActionTakers
import org.dashfoundation.dashsdk.tokens.TokenConfigChange
import org.dashfoundation.dashsdk.tokens.TokenConfigRuleItem
import org.dashfoundation.dashsdk.tokens.TokenConventions
import org.dashfoundation.dashsdk.tokens.TokenNameLocalization
import org.dashfoundation.dashsdk.tokens.TokenPriceTier
import org.dashfoundation.dashsdk.tokens.TokenTradeMode
import org.dashfoundation.example.util.Base58
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/**
 * What the configuration and price forms turn their controls into, or null
 * while a field holds no value of the item's type. Port of
 * `TokenConfigChangeInputTests.swift` and `TokenPriceTierInputTests.swift`.
 */
class TokenConfigChangeInputsTest {

    private val identityId = ByteArray(32) { 7 }
    private val identityText = Base58.encode(identityId)

    private val token = TokenEntity(
        id = ByteArray(36), contractId = ByteArray(32), position = 0, name = "T", baseSupply = "0",
    )

    private fun contract(json: String) = DataContractEntity(
        id = ByteArray(32), name = "C", serializedContract = json.toByteArray(), networkRaw = 1,
    )

    @Test
    fun `should submit the mint destination the field names, or its removal`() {
        assertEquals(
            TokenConfigChange.NewTokensDestinationIdentity(identityId),
            mintDestinationChange(remove = false, identityText = "  $identityText\n"),
        )
        assertEquals(
            TokenConfigChange.NewTokensDestinationIdentity(null),
            mintDestinationChange(remove = true, identityText = "not an identifier"),
        )
        for (text in listOf("", "not an identifier", "0x1234", Base58.encode(ByteArray(20) { 7 }))) {
            assertNull(text, mintDestinationChange(remove = false, identityText = text))
        }
    }

    @Test
    fun `should submit the main control group the field names, or its removal`() {
        assertEquals(TokenConfigChange.MainControlGroup(65535), mainControlGroupChange(false, " 65535 "))
        assertEquals(TokenConfigChange.MainControlGroup(null), mainControlGroupChange(true, ""))
        for (text in listOf("", "65536", "-1", "two")) assertNull(text, mainControlGroupChange(false, text))
    }

    @Test
    fun `should reach every rule item from a setting and a side`() {
        assertEquals(
            TokenConfigRuleItem.entries,
            TokenRuleSetting.entries.flatMap { setting -> TokenRuleSide.entries.map(setting::item) },
        )
    }

    @Test
    fun `should submit the takers the permission controls name`() {
        fun change(kind: TokenActionTakersKind, identity: String = "", group: String = "") =
            actionTakersChange(TokenRuleSetting.FREEZE, TokenRuleSide.ADMINISTRATORS, kind, identity, group)

        fun expected(takers: TokenActionTakers) =
            TokenConfigChange.ActionTakers(TokenConfigRuleItem.FREEZE_ADMIN_GROUP, takers)
        assertEquals(expected(TokenActionTakers.NoOne), change(TokenActionTakersKind.NO_ONE))
        assertEquals(expected(TokenActionTakers.ContractOwner), change(TokenActionTakersKind.CONTRACT_OWNER))
        assertEquals(expected(TokenActionTakers.MainGroup), change(TokenActionTakersKind.MAIN_GROUP))
        assertEquals(
            expected(TokenActionTakers.Identity(identityId)),
            change(TokenActionTakersKind.IDENTITY, identity = " $identityText\n", group = "3"),
        )
        assertEquals(
            expected(TokenActionTakers.Group(3)),
            change(TokenActionTakersKind.GROUP, identity = "ignored", group = " 3 "),
        )
        for (text in listOf("", "no", Base58.encode(ByteArray(20) { 7 }))) {
            assertNull(text, change(TokenActionTakersKind.IDENTITY, identity = text, group = "3"))
        }
        for (text in listOf("", "group", "-1", "65536")) {
            assertNull(text, change(TokenActionTakersKind.GROUP, group = text))
        }
    }

    @Test
    fun `should show the stored value of the chosen side`() {
        val rules = ChangeControlRules(authorizedToMakeChange = "ContractOwner", adminActionTakers = "Group:2")
        val stored = token.copy(
            freezeRules = rules.toJson(),
            distributionChangeRules = TokenDistributionChangeRules(newTokensDestinationIdentityRules = rules).toJson(),
        )
        for (setting in listOf(TokenRuleSetting.FREEZE, TokenRuleSetting.NEW_TOKENS_DESTINATION)) {
            assertEquals("ContractOwner", setting.storedValue(TokenRuleSide.PERFORMERS, stored))
            assertEquals("Group:2", setting.storedValue(TokenRuleSide.ADMINISTRATORS, stored))
        }
        assertEquals("Not stored", TokenRuleSetting.UNFREEZE.storedValue(TokenRuleSide.PERFORMERS, stored))
        assertEquals("Not stored", TokenRuleSetting.MINIMUM_POOL_NOTES.storedValue(TokenRuleSide.PERFORMERS, stored))
    }

    @Test
    fun `should read the stored trade mode by its wire name`() {
        assertEquals(TokenTradeMode.NOT_TRADEABLE, storedTradeMode(token))
        assertEquals(TokenTradeMode.TRADEABLE, storedTradeMode(token.copy(tradeMode = "Tradeable")))
        assertNull(storedTradeMode(token.copy(tradeMode = "SomethingNewer")))
    }

    @Test
    fun `should submit the conventions exactly as the rows hold them`() {
        val rows = listOf(
            TokenLocalizationRow("en", "Token", "Tokens", true),
            TokenLocalizationRow("pl", "żeton ", "żetony", false),
        )
        assertEquals(
            TokenConfigChange.Conventions(
                TokenConventions(
                    mapOf(
                        "en" to TokenNameLocalization(true, "Token", "Tokens"),
                        "pl" to TokenNameLocalization(false, "żeton ", "żetony"),
                    ),
                    2,
                ),
            ),
            conventionsChange(rows, " 2\n"),
        )
        for (decimals in listOf("", "256", "-1", "two")) assertNull(decimals, conventionsChange(rows, decimals))
        assertNull("one localization per code", conventionsChange(rows + rows.first(), "2"))
    }

    @Test
    fun `should start the conventions form from what the stored contract holds`() {
        val stored = storedConventions(
            contract(
                """{"tokens":{"0":{"conventions":{"${'$'}formatVersion":"0","decimals":8,"localizations":{""" +
                    """"pl":{"shouldCapitalize":false,"singularForm":"żeton","pluralForm":"żetony"},""" +
                    """"en":{"shouldCapitalize":true,"singularForm":"Token","pluralForm":"Tokens"}}}}}}""",
            ),
            position = 0,
        )
        val rows = localizationRows(stored)
        assertEquals(listOf("en", "pl"), rows.map { it.languageCode })
        assertEquals("en: Token / Tokens, pl: żeton / żetony; 8 decimals", conventionsSummary(stored))
        assertEquals(TokenConfigChange.Conventions(stored!!), conventionsChange(rows, "8"))
    }

    @Test
    fun `should not start from conventions it cannot read whole`() {
        for (json in listOf(
            "not json",
            "{}",
            """{"tokens":{"1":{"conventions":{"decimals":8,"localizations":{}}}}}""",
            """{"tokens":{"0":{"conventions":{"decimals":300,"localizations":{}}}}}""",
            """{"tokens":{"0":{"conventions":{"decimals":8,"localizations":{"en":{"singularForm":"T"}}}}}}""",
        )) {
            assertNull(json, storedConventions(contract(json), position = 0))
        }
        assertEquals("Not stored", conventionsSummary(null))
        assertEquals(emptyList<TokenLocalizationRow>(), localizationRows(null))
    }

    @Test
    fun `should read the price tiers in the order shown and none while a field is no amount`() {
        assertEquals(
            listOf(TokenPriceTier(10uL, 5uL), TokenPriceTier(1uL, ULong.MAX_VALUE)),
            priceTiers(listOf(TokenPriceTierInput(" 10 ", "5"), TokenPriceTierInput("1", "18446744073709551615"))),
        )
        for (bad in listOf("", "1.5", "-1", "18446744073709551616")) {
            assertNull(bad, priceTiers(listOf(TokenPriceTierInput("1", "1"), TokenPriceTierInput(bad, "1"))))
            assertNull(bad, priceTiers(listOf(TokenPriceTierInput("1", bad))))
        }
    }
}
