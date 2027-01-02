package org.dashfoundation.example.ui.tokens

import org.dashfoundation.dashsdk.persistence.entities.TokenEntity
import org.dashfoundation.dashsdk.tokens.TokenHistoryClaimDistribution
import org.dashfoundation.dashsdk.tokens.TokenHistoryClaimRecipientKind
import org.dashfoundation.dashsdk.tokens.TokenHistoryEmergencyAction
import org.dashfoundation.dashsdk.tokens.TokenHistoryEntry
import org.dashfoundation.dashsdk.tokens.TokenHistoryEvent
import org.dashfoundation.dashsdk.tokens.TokenHistoryKind
import org.dashfoundation.dashsdk.tokens.TokenHistoryPriceSchedule
import org.dashfoundation.dashsdk.tokens.TokenHistoryRole
import org.dashfoundation.dashsdk.tokens.TokenHistorySharedEncryptedNote
import org.dashfoundation.dashsdk.tokens.TokenPriceTier
import org.dashfoundation.example.util.Base58
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** The history screen's inputs and wording. Port of `TokenHistoryPresentationTests.swift`. */
class TokenHistoryPresentationTest {

    private val identity = ByteArray(32) { 7 }
    private val other = ByteArray(32) { 9 }

    private fun draft(
        listing: TokenHistoryListing = TokenHistoryListing.BY_DATE,
        kind: TokenHistoryKind = TokenHistoryKind.MINT,
        identityText: String = "",
        changeItemTypeText: String = "",
    ) = TokenHistoryUi.draft(
        listing, kind, TokenHistoryRole.SUBJECT, identityText, TokenHistoryEmergencyAction.RESUME,
        changeItemTypeText, 5,
    )

    private fun query(draft: TokenHistoryDraft) = (draft as TokenHistoryDraft.Ready).request.query

    private fun entry(event: TokenHistoryEvent) =
        TokenHistoryEntry(ByteArray(32) { 1 }, identity, 1_000uL, 42uL, event)

    private fun fields(event: TokenHistoryEvent) =
        TokenHistoryUi.fields(entry(event), decimals = 2) { "at $it" }.associate { it.label to it.value }

    @Test
    fun `should offer by date the kinds the wallet reads by date and the two with a call of their own`() {
        val support = TokenHistoryKindSupport.load(
            isIndexedByDate = { it == TokenHistoryKind.MINT },
            isIndexedByIdentity = { kind, role ->
                kind == if (role == TokenHistoryRole.ACTOR) TokenHistoryKind.BURN else TokenHistoryKind.FREEZE
            },
        )
        assertEquals(
            listOf(TokenHistoryKind.MINT, TokenHistoryKind.EMERGENCY_ACTION, TokenHistoryKind.CONFIG_UPDATE),
            TokenHistoryUi.offeredKinds(TokenHistoryListing.BY_DATE, TokenHistoryRole.ACTOR, support),
        )
        assertEquals(
            listOf(TokenHistoryKind.BURN),
            TokenHistoryUi.offeredKinds(TokenHistoryListing.BY_IDENTITY, TokenHistoryRole.ACTOR, support),
        )
        assertEquals(
            listOf(TokenHistoryKind.FREEZE),
            TokenHistoryUi.offeredKinds(TokenHistoryListing.BY_IDENTITY, TokenHistoryRole.SUBJECT, support),
        )
    }

    @Test
    fun `should offer every kind when the wallet was not asked or could not answer`() {
        val failed = TokenHistoryKindSupport.load({ error("no library") }, { _, _ -> error("no library") })
        for (support in listOf(null, failed)) {
            for (listing in TokenHistoryListing.entries) {
                assertEquals(
                    TokenHistoryKind.entries,
                    TokenHistoryUi.offeredKinds(listing, TokenHistoryRole.ACTOR, support),
                )
            }
        }
    }

    @Test
    fun `should map each input to its own read`() {
        assertEquals(TokenHistoryQuery.ByDate(TokenHistoryKind.MINT), query(draft()))
        assertEquals(
            TokenHistoryQuery.EmergencyAction(TokenHistoryEmergencyAction.RESUME),
            query(draft(kind = TokenHistoryKind.EMERGENCY_ACTION)),
        )
        assertEquals(
            TokenHistoryQuery.ConfigUpdate(255),
            query(draft(kind = TokenHistoryKind.CONFIG_UPDATE, changeItemTypeText = " 255 ")),
        )
        assertEquals(
            TokenHistoryQuery.ByIdentity(TokenHistoryKind.EMERGENCY_ACTION, TokenHistoryRole.SUBJECT, "07".repeat(32)),
            query(
                draft(
                    TokenHistoryListing.BY_IDENTITY, TokenHistoryKind.EMERGENCY_ACTION, " ${Base58.encode(identity)}\n",
                ),
            ),
        )
        assertEquals(5, (draft() as TokenHistoryDraft.Ready).request.limit)
    }

    @Test
    fun `should ask for input the wallet cannot be handed and leave a wrong length to the wallet`() {
        for (text in listOf("", "0OIl", "z".repeat(200_000))) {
            assertTrue(text.take(8), draft(TokenHistoryListing.BY_IDENTITY, identityText = text) is TokenHistoryDraft.NeedsInput)
        }
        for (text in listOf("", "256", "-1", "four")) {
            assertTrue(
                text,
                draft(kind = TokenHistoryKind.CONFIG_UPDATE, changeItemTypeText = text) is TokenHistoryDraft.NeedsInput,
            )
        }
        val short = draft(TokenHistoryListing.BY_IDENTITY, identityText = Base58.encode(ByteArray(20) { 1 }))
        assertEquals("01".repeat(20), (query(short) as TokenHistoryQuery.ByIdentity).identityIdHex)
    }

    @Test
    fun `should show an event's own fields, then its actor, time and block`() {
        val mint = entry(TokenHistoryEvent.Mint(1_250uL, other, "hello"))
        assertEquals("Mint 12.5", TokenHistoryUi.headline(mint, decimals = 2))
        assertEquals(
            listOf("Recipient", "Note", "Actor", "Time", "Block"),
            TokenHistoryUi.fields(mint, 2) { "at $it" }.map { it.label },
        )
        val shown = fields(mint.event)
        assertEquals(Base58.encode(other), shown["Recipient"])
        assertEquals(Base58.encode(identity), shown["Actor"])
        assertEquals("at 1000", shown["Time"])
        assertEquals("42", shown["Block"])
    }

    @Test
    fun `should describe prices, notes, claims and configuration changes`() {
        assertEquals("Direct purchase off", fields(TokenHistoryEvent.DirectPricing(null, null))["Price"])
        assertEquals(
            "7 credits per base unit",
            fields(TokenHistoryEvent.DirectPricing(TokenHistoryPriceSchedule.SinglePrice(7uL), null))["Price"],
        )
        val tiers = TokenHistoryPriceSchedule.SetPrices(listOf(TokenPriceTier(100uL, 5uL), TokenPriceTier(1_000uL, 4uL)))
        val priced = fields(TokenHistoryEvent.DirectPricing(tiers, "sale"))
        assertEquals("5 credits per base unit", priced["Price from 1"])
        assertEquals("4 credits per base unit", priced["Price from 10"])
        assertEquals("sale", priced["Note"])

        val transfer = TokenHistoryEvent.Transfer(
            1uL, other, null, TokenHistorySharedEncryptedNote(1, 2, ByteArray(30)), null,
        )
        assertEquals("30 bytes, sender key 1, recipient key 2", fields(transfer)["Shared encrypted note"])

        val claim = fields(
            TokenHistoryEvent.Claim(
                1uL, other, TokenHistoryClaimDistribution.ONCE_PER_IDENTITY, TokenHistoryClaimRecipientKind.EVONODE, null,
            ),
        )
        assertEquals("Once per identity", claim["Distribution"])
        assertEquals("Evonode", claim["Recipient kind"])

        val update = entry(TokenHistoryEvent.ConfigUpdate(4, "Max Supply: 5", null))
        assertEquals("Config update", TokenHistoryUi.headline(update, 2))
        assertEquals("Max Supply: 5", fields(update.event)["Change"])
        assertEquals("4", fields(update.event)["Change item type"])
    }

    @Test
    fun `should say that a token keeps no history only for a kind its flag switches off`() {
        val token = TokenEntity(
            id = ByteArray(36), contractId = ByteArray(32), position = 0, name = "T", baseSupply = "0",
            keepsFreezingHistory = false,
        )
        assertEquals(
            "This token's configuration does not keep unfreeze history.",
            TokenHistoryUi.notKeptText(TokenHistoryKind.UNFREEZE, token),
        )
        assertNull(TokenHistoryUi.notKeptText(TokenHistoryKind.MINT, token))
        assertNull("no flag for it", TokenHistoryUi.notKeptText(TokenHistoryKind.CONFIG_UPDATE, token))
    }
}
