package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.JavaOnlyArray
import com.facebook.react.bridge.JavaOnlyMap
import java.util.Date
import org.dashfoundation.dashsdk.persistence.UInt64Value
import org.dashfoundation.dashsdk.persistence.entities.TokenBalanceEntity
import org.dashfoundation.dashsdk.persistence.entities.TokenEntity
import org.dashfoundation.dashsdk.persistence.entities.TokenHistoryEventEntity
import org.dashfoundation.dashsdk.queries.ContractGroupInfo
import org.dashfoundation.dashsdk.queries.ContractWithSerialization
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
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

/** The tokens module's argument readers and its conversions of the Kotlin SDK's values. */
class TokensMarshalTest {

    private val identityHex = "bb".repeat(32)
    private val identityBase58 = "DdqGmK5uamYN5vmuZrzpQhKeehLdwtPLVJdhu5P2iJKC"
    private val recipientHex = "cd".repeat(32)
    private val recipientBase58 = "ErNbLjU6E8tSbZH3REsMeTDP3Z8G52k6YedWwvBpAJ7v"
    private val actionHex = "ab".repeat(32)
    private val actionBase58 = "CZ8YUVdk7znjrUmnb5n7kgySk9yRAsQDYmyCxzfSky9t"

    private fun args(vararg keysAndValues: Any?) = TokensArgs(JavaOnlyMap.of(*keysAndValues), "args")

    private fun refused(expected: String, read: () -> Unit) {
        try {
            read()
            fail("expected a BridgeException: $expected")
        } catch (error: BridgeException) {
            assertEquals(expected, error.message)
        }
    }

    // ── Base58 ─────────────────────────────────────────────────────────

    /** The vectors of Bitcoin Core's `base58_encode_decode.json`. */
    private val vectors = listOf(
        "" to "",
        "61" to "2g",
        "626262" to "a3gV",
        "636363" to "aPEr",
        "73696d706c792061206c6f6e6720737472696e67" to "2cFupjhnEsSn59qHXstmK2ffpLv2",
        "00eb15231dfceb60925886b67d065299925915aeb172c06647" to "1NS17iag9jJgTHD1VXjvLCEnZuQ3rJDE9L",
        "516b6fcd0f" to "ABnLTmg",
        "bf4f89001e670274dd" to "3SEo3LWLoPntC",
        "572e4794" to "3EFU7m",
        "ecac89cad93923c02321" to "EJDM8drfXA6uyA",
        "10c8511e" to "Rt5zm",
        "00000000000000000000" to "1111111111",
    )

    @Test
    fun shouldEncodeAndDecodeBase58AsBitcoinDoes() {
        for ((hex, text) in vectors) {
            assertEquals(hex, text, TokensBase58.encode(Marshal.bytes(hex, "vector")))
            assertEquals(text, hex, Marshal.hex(TokensBase58.decode(text)!!))
        }
        assertEquals(identityBase58, TokensBase58.encode(Marshal.bytes(identityHex, "id")))
        assertEquals("11111111111111111111111111111112", TokensBase58.encode(Marshal.bytes("00".repeat(31) + "01", "id")))
    }

    @Test
    fun shouldDecodeNoTextOutsideTheBase58Alphabet() {
        for (text in listOf("0", "O", "I", "l", "abc!", "é")) {
            assertNull(text, TokensBase58.decode(text))
        }
    }

    // ── Arguments ──────────────────────────────────────────────────────

    @Test
    fun shouldReadUnsignedAmountsOverTheFullSixtyFourBitRange() {
        assertEquals(ULong.MAX_VALUE, args("amount", "18446744073709551615").ulong("amount"))
        assertEquals(0uL, args("amount", "0").ulong("amount"))
        refused("args.amount does not fit in an unsigned 64-bit integer") { args("amount", "18446744073709551616").ulong("amount") }
        refused("args.amount is not an unsigned decimal string") { args("amount", "-1").ulong("amount") }
        refused("args.amount is not an unsigned decimal string") { args("amount", "1e3").ulong("amount") }
        refused("args.amount must be a string") { args("amount", 5.0).ulong("amount") }
        refused("args.amount is missing") { args().ulong("amount") }
    }

    @Test
    fun shouldReadAStartTimeOverTheFullUnsignedRangeTheKotlinSdkNowTakes() {
        assertEquals(ULong.MAX_VALUE, args("startTimeMs", "18446744073709551615").optULong("startTimeMs"))
        assertEquals(9223372036854775808uL, args("startTimeMs", "9223372036854775808").optULong("startTimeMs"))
        assertNull(args().optULong("startTimeMs"))
        refused("args.startTimeMs does not fit in an unsigned 64-bit integer") {
            args("startTimeMs", "18446744073709551616").optULong("startTimeMs")
        }
    }

    @Test
    fun shouldReadPositionsFromZeroTo65535Only() {
        assertEquals(65535, args("tokenPosition", 65535.0).uint16("tokenPosition"))
        refused("args.tokenPosition must be a whole number from 0 to 65535") { args("tokenPosition", 65536.0).uint16("tokenPosition") }
        refused("args.tokenPosition must be a whole number from 0 to 65535") { args("tokenPosition", 1.5).uint16("tokenPosition") }
        refused("args.tokenPosition must be a number") { args("tokenPosition", "0").uint16("tokenPosition") }
    }

    @Test
    fun shouldReadBooleansAndRefuseOtherTypes() {
        assertEquals(true, args("allow", true).bool("allow"))
        refused("args.allow must be a boolean") { args("allow", 1.0).bool("allow") }
        refused("args.allow must be a boolean") { args("allow", "true").bool("allow") }
        refused("args.allow is missing") { args("allow", null).bool("allow") }
    }

    @Test
    fun shouldRequireANullableFieldToBePresentSoAMissingOneIsNotReadAsNull() {
        assertNull(args("maxSupply", null).nullableULong("maxSupply"))
        assertEquals(5000uL, args("maxSupply", "5000").nullableULong("maxSupply"))
        refused("args.maxSupply is missing (null to remove)") { args().nullableULong("maxSupply") }
        refused("args.identityId is missing (null to remove)") { args().nullableId("identityId") }
        refused("args.position is missing (null to remove)") { args().nullableCount("position") }
        assertNull(args("position", null).nullableCount("position"))
    }

    @Test
    fun shouldReadIdListsAndRefuseAnElementByItsIndex() {
        val ids = tokensIdList(JavaOnlyArray.of(identityHex, recipientHex), "tokenIds")
        assertArrayEquals(Marshal.bytes(recipientHex, "id"), ids[1])
        refused("tokenIds[1] must be a string") { tokensIdList(JavaOnlyArray.of(identityHex, 1.0), "tokenIds") }
        refused("tokenIds[0] must be 32 bytes, got 1") { tokensIdList(JavaOnlyArray.of("ab"), "tokenIds") }
        refused("tokenIds is missing") { tokensIdList(null, "tokenIds") }
    }

    @Test
    fun shouldReadTheGroupActionModesAndDefaultAnOmittedOneToTheSdksNone() {
        assertEquals(GroupAction.None, TokensMarshal.optionalGroupAction(args()))
        assertEquals(
            GroupAction.Propose(3),
            TokensMarshal.optionalGroupAction(args("groupAction", JavaOnlyMap.of("kind", "propose", "position", 3.0))),
        )
        val sign = TokensMarshal.optionalGroupAction(
            args(
                "groupAction",
                JavaOnlyMap.of("kind", "signExisting", "position", 1.0, "actionId", actionHex, "actionIsProposer", false),
            ),
        )
        assertEquals(GroupAction.SignExisting(1, Marshal.bytes(actionHex, "id"), false), sign)
        refused("args.groupAction.kind must be \"none\", \"propose\" or \"signExisting\"") {
            TokensMarshal.optionalGroupAction(args("groupAction", JavaOnlyMap.of("kind", "vote")))
        }
    }

    @Test
    fun shouldMapDistributionTypesAndGroupStatuses() {
        assertEquals(TokenDistributionType.ONCE_PER_IDENTITY, TokensMarshal.distributionType("oncePerIdentity", "d"))
        assertEquals(0, TokensMarshal.groupStatus("active", "s"))
        assertEquals(1, TokensMarshal.groupStatus("closed", "s"))
        refused("s must be \"active\" or \"closed\"") { TokensMarshal.groupStatus("pending", "s") }
    }

    @Test
    fun shouldReadGroupPositionsAndPageSizesAsTheKotlinSdksIntAndLeaveTheRangeToTheSdk() {
        // The Kotlin SDK refuses a position or page size Platform cannot hold.
        assertEquals(100000, args("groupContractPosition", 100000.0).count("groupContractPosition"))
        assertEquals(65536, args("count", 65536.0).optCount("count"))
        assertNull(args("count", null).optCount("count"))
        assertEquals(GroupAction.Propose(70000), TokensMarshal.groupAction(args("kind", "propose", "position", 70000.0)))
        refused("args.count must be a whole number from 0 to 2147483647") { args("count", -1.0).optCount("count") }
        refused("args.count must be a whole number from 0 to 2147483647") { args("count", 1.5).optCount("count") }
    }

    @Test
    fun shouldNameTokenHistoryCasesAsSwiftDoesWithTheSameRefusalAsIos() {
        assertEquals(TokenHistoryKind.DESTROY_FROZEN_FUNDS, TokensMarshal.historyKind("destroyFrozenFunds", "args.kind"))
        assertEquals(TokenHistoryKind.DIRECT_PRICING, TokensMarshal.historyKind("directPricing", "args.kind"))
        assertEquals(TokenHistoryRole.SUBJECT, TokensMarshal.historyRole("subject", "args.role"))
        assertEquals(TokenHistoryEmergencyAction.RESUME, TokensMarshal.emergencyAction("resume", "args.action"))
        refused("args.role must be one of \"actor\", \"subject\"") { TokensMarshal.historyRole("owner", "args.role") }
        refused("args.action must be one of \"pause\", \"resume\"") { TokensMarshal.emergencyAction("Pause", "args.action") }
        refused(
            "kind must be one of \"mint\", \"burn\", \"transfer\", \"claim\", \"directPricing\", \"directPurchase\", " +
                "\"freeze\", \"unfreeze\", \"destroyFrozenFunds\", \"emergencyAction\", \"configUpdate\"",
        ) {
            TokensMarshal.historyKind("mints", "kind")
        }
    }

    @Test
    fun shouldReadEveryConfigChangeKindIntoTheKotlinSdksChange() {
        val id = Marshal.bytes(identityHex, "id")
        assertEquals(TokenConfigChange.MaxSupply(5000uL), TokensMarshal.configChange(args("kind", "maxSupply", "maxSupply", "5000")))
        assertEquals(TokenConfigChange.MaxSupply(null), TokensMarshal.configChange(args("kind", "maxSupply", "maxSupply", null)))
        assertEquals(
            TokenConfigChange.MarketplaceTradeMode(TokenTradeMode.TRADEABLE),
            TokensMarshal.configChange(args("kind", "marketplaceTradeMode", "tradeMode", "Tradeable")),
        )
        assertEquals(
            TokenConfigChange.NewTokensDestinationIdentity(id),
            TokensMarshal.configChange(args("kind", "newTokensDestinationIdentity", "identityId", identityHex)),
        )
        assertEquals(
            TokenConfigChange.MintingAllowChoosingDestination(true),
            TokensMarshal.configChange(args("kind", "mintingAllowChoosingDestination", "allow", true)),
        )
        assertEquals(
            TokenConfigChange.MainControlGroup(null),
            TokensMarshal.configChange(args("kind", "mainControlGroup", "position", null)),
        )
        assertEquals(
            TokenConfigChange.MinimumPoolNotesForOutgoing(ULong.MAX_VALUE),
            TokensMarshal.configChange(args("kind", "minimumPoolNotesForOutgoing", "minimumPoolNotes", "18446744073709551615")),
        )
        assertEquals(
            TokenConfigChange.ActionTakers(TokenConfigRuleItem.MANUAL_MINTING, TokenActionTakers.Group(0)),
            TokensMarshal.configChange(
                args("kind", "actionTakers", "item", "manualMinting", "takers", JavaOnlyMap.of("kind", "group", "position", 0.0)),
            ),
        )
        assertEquals(
            TokenConfigChange.ActionTakers(TokenConfigRuleItem.FREEZE_ADMIN_GROUP, TokenActionTakers.Identity(id)),
            TokensMarshal.configChange(
                args(
                    "kind", "actionTakers", "item", "freezeAdminGroup",
                    "takers", JavaOnlyMap.of("kind", "identity", "identityId", identityHex),
                ),
            ),
        )
        assertEquals(
            TokenConfigChange.Conventions(
                TokenConventions(mapOf("en" to TokenNameLocalization(true, "coin", "coins")), decimals = 2),
            ),
            TokensMarshal.configChange(
                args(
                    "kind", "conventions", "decimals", 2.0,
                    "localizations",
                    JavaOnlyMap.of("en", JavaOnlyMap.of("shouldCapitalize", true, "singularForm", "coin", "pluralForm", "coins")),
                ),
            ),
        )
        refused("args.tradeMode must be \"Tradeable\" or \"NotTradeable\"") {
            TokensMarshal.configChange(args("kind", "marketplaceTradeMode", "tradeMode", "tradeable"))
        }
        refused("args.localizations.en.pluralForm is missing") {
            TokensMarshal.configChange(
                args(
                    "kind", "conventions", "decimals", 2.0,
                    "localizations", JavaOnlyMap.of("en", JavaOnlyMap.of("shouldCapitalize", true, "singularForm", "coin")),
                ),
            )
        }
        refused("args.decimals must be a whole number from 0 to 255") {
            TokensMarshal.configChange(args("kind", "conventions", "decimals", 256.0, "localizations", JavaOnlyMap()))
        }
        try {
            TokensMarshal.configChange(args("kind", "actionTakers", "item", "mint", "takers", JavaOnlyMap.of("kind", "noOne")))
            fail("an unknown rule item must be refused")
        } catch (error: BridgeException) {
            assertTrue(error.message!!.startsWith("args.item must be one of \"conventionsControlGroup\", "))
        }
    }

    // ── Results ────────────────────────────────────────────────────────

    @Test
    fun shouldGiveTheProvedBalancesKeyedByHexIdentity() {
        assertEquals(
            mapOf(identityHex to "18446744073709551615", recipientHex to "5"),
            TokensMarshal.balances("{\"$identityBase58\":\"18446744073709551615\",\"$recipientBase58\":\"5\"}"),
        )
        assertEquals(emptyMap<String, Any?>(), TokensMarshal.balances("{}"))
        assertNull(TokensMarshal.balances(null))
    }

    @Test
    fun shouldReadGroupActionsWithHexIdsAndTheParamsTheirTypeHas() {
        val json = """
            [
              {"actionId":"$actionBase58","type":"mint","proposer":"$identityBase58","tokenContractPosition":2,
               "closed":false,"params":{"amount":"1000","recipient":"$recipientBase58","publicNote":null}},
              {"actionId":"$actionBase58","type":"configUpdate","proposer":"$identityBase58","tokenContractPosition":0,
               "closed":true,"params":{"description":"Max Supply: 5000","changeItemTag":0,
               "changeItemPayloadJson":"{\"newMaxSupply\":\"5000\"}","publicNote":"raise"}},
              {"actionId":"$actionBase58","type":"configUpdate","proposer":"$identityBase58","tokenContractPosition":0,
               "closed":false,"params":{"description":"Perpetual Distribution","changeItemTag":null,
               "changeItemPayloadJson":null,"publicNote":null}},
              {"actionId":"$actionBase58","type":"claim","proposer":"$identityBase58","tokenContractPosition":0,
               "closed":false,"params":{}},
              {"actionId":"$actionBase58","type":"setPrice","proposer":"$identityBase58","tokenContractPosition":0,
               "closed":false,"params":{"pricePerToken":null,"publicNote":null}}
            ]
        """.trimIndent()

        val actions = TokensMarshal.groupActions(json)

        assertEquals(
            mapOf(
                "actionId" to actionHex,
                "type" to "mint",
                "proposer" to identityHex,
                "tokenContractPosition" to 2,
                "closed" to false,
                "params" to mapOf("amount" to "1000", "recipient" to recipientHex, "publicNote" to null),
            ),
            actions[0],
        )
        assertEquals(
            mapOf(
                "description" to "Max Supply: 5000",
                "proposedChange" to mapOf("ffiTag" to 0, "payloadJson" to "{\"newMaxSupply\":\"5000\"}"),
                "publicNote" to "raise",
            ),
            actions[1]["params"],
        )
        assertEquals(
            mapOf("description" to "Perpetual Distribution", "proposedChange" to null, "publicNote" to null),
            actions[2]["params"],
        )
        assertEquals(emptyMap<String, Any?>(), actions[3]["params"])
        assertEquals(mapOf("pricePerToken" to null, "publicNote" to null), actions[4]["params"])
    }

    @Test
    fun shouldReadSignersWithHexIdsAndRefuseAMissingList() {
        assertEquals(
            listOf(mapOf("identityId" to identityHex, "power" to 3.0)),
            TokensMarshal.groupActionSigners("[{\"identityId\":\"$identityBase58\",\"power\":3}]"),
        )
        refused("groups.actionSigners returned no list") { TokensMarshal.groupActionSigners(null) }
        refused("identityId in the Kotlin SDK's answer is not base58 text") {
            TokensMarshal.groupActionSigners("[{\"identityId\":\"0OIl\",\"power\":3}]")
        }
    }

    @Test
    fun shouldGiveEachConfigUpdateOutcome() {
        assertEquals(mapOf("kind" to "pending"), TokensMarshal.configOutcome(TokenConfigUpdateOutcome.Pending))
        assertEquals(
            mapOf("kind" to "applied", "contractJson" to "{\"id\":\"x\"}", "serialization" to "0102"),
            TokensMarshal.configOutcome(
                TokenConfigUpdateOutcome.Applied(ContractWithSerialization("{\"id\":\"x\"}", byteArrayOf(1, 2))),
            ),
        )
        assertEquals(
            mapOf("kind" to "appliedNotRefreshed", "minimumVersion" to 4.0, "reason" to "stale"),
            TokensMarshal.configOutcome(TokenConfigUpdateOutcome.AppliedNotRefreshed(4, "stale")),
        )
    }

    @Test
    fun shouldGiveStoredRowsAsStoredWithHexIdsAndMillisecondDates() {
        val contract = Marshal.bytes(actionHex, "id")
        val token = TokenEntity(
            id = contract + byteArrayOf(0, 0, 0, 1),
            contractId = contract,
            position = 1,
            name = "coin",
            baseSupply = "100",
            maxSupply = "18446744073709551615",
            decimals = 2,
            createdAt = Date(1_766_000_000_000),
            lastUpdatedAt = Date(1_766_000_000_001),
            canManuallyMint = true,
        )
        val row = TokensMarshal.storedToken(token)
        assertEquals(actionHex + "00000001", row["rowId"])
        assertEquals("18446744073709551615", row["maxSupply"])
        assertEquals(true, row["canManuallyMint"])
        assertEquals("1766000000000", row["createdAtMs"])
        assertEquals("NotTradeable", row["tradeMode"])
        assertNull(row["newTokensDestinationIdentity"])

        val balance = TokensMarshal.storedBalance(
            TokenBalanceEntity(
                tokenId = actionBase58,
                identityId = Marshal.bytes(identityHex, "id"),
                balance = UInt64Value(ULong.MAX_VALUE),
                lastUpdated = Date(5),
                networkRaw = 1,
                tokenRef = token.id,
            ),
        )
        assertEquals("18446744073709551615", balance["balance"])
        assertEquals(identityHex, balance["identityId"])
        assertEquals(actionHex + "00000001", balance["tokenRowId"])
        assertEquals("5", balance["lastUpdatedMs"])
        assertNull(balance["lastSyncedAtMs"])

        val event = TokensMarshal.storedHistoryEvent(
            TokenHistoryEventEntity(
                id = "e1",
                eventType = "mint",
                blockHeight = 12,
                performedByIdentity = Marshal.bytes(identityHex, "id"),
                eventTimestamp = Date(7),
                createdAt = Date(8),
            ),
        )
        assertEquals("12", event["blockHeight"])
        assertEquals(identityHex, event["performedByIdentity"])
        assertEquals("7", event["eventTimestampMs"])
        assertTrue(event.containsKey("toIdentity"))
    }

    @Test
    fun shouldGiveSyncRowsWithHexIdsAndDecimalAmounts() {
        val row = IdentityTokenSyncRow(
            Marshal.bytes(identityHex, "id"), Marshal.bytes(recipientHex, "id"), ByteArray(32), ULong.MAX_VALUE, 3uL,
        )
        val snapshot = TokensMarshal.syncSnapshot(IdentityTokenSyncSnapshot(listOf(row), 1700000000uL))
        assertEquals("1700000000", snapshot["lastSyncUnixSeconds"])
        @Suppress("UNCHECKED_CAST")
        val first = (snapshot["rows"] as List<Map<String, Any?>>).single()
        assertEquals(identityHex, first["identityId"])
        assertEquals(recipientHex, first["tokenId"])
        assertEquals("00".repeat(32), first["contractId"])
        assertEquals("18446744073709551615", first["balance"])
        assertEquals("3", first["identityContractNonce"])
    }

    @Test
    fun shouldGiveAHistoryPageAsTheIosModuleWritesIt() {
        val id = Marshal.bytes(identityHex, "id")
        val other = Marshal.bytes(recipientHex, "id")
        val page = TokenHistoryPage(
            entries = listOf(
                TokenHistoryEntry(id, other, 1700000000000uL, ULong.MAX_VALUE, TokenHistoryEvent.Mint(5uL, other, null)),
                TokenHistoryEntry(
                    id, other, 1uL, 2uL,
                    TokenHistoryEvent.DirectPricing(
                        TokenHistoryPriceSchedule.SetPrices(listOf(TokenPriceTier(1uL, 10uL))), "n",
                    ),
                ),
                TokenHistoryEntry(
                    id, other, 1uL, 2uL, TokenHistoryEvent.EmergencyAction(TokenHistoryEmergencyAction.PAUSE, null),
                ),
                TokenHistoryEntry(id, other, 1uL, 2uL, TokenHistoryEvent.ConfigUpdate(4, "Max Supply: 5", null)),
            ),
            nextStartAfter = other,
        )
        val marshalled = TokensMarshal.historyPage(page)
        assertEquals(recipientHex, marshalled["nextStartAfter"])
        @Suppress("UNCHECKED_CAST")
        val entries = marshalled["entries"] as List<Map<String, Any?>>
        assertEquals(identityHex, entries[0]["documentId"])
        assertEquals(recipientHex, entries[0]["actorId"])
        assertEquals("1700000000000", entries[0]["createdAtMs"])
        assertEquals("18446744073709551615", entries[0]["blockHeight"])
        assertEquals(
            mapOf("kind" to "mint", "amount" to "5", "recipientId" to recipientHex, "note" to null),
            entries[0]["event"],
        )
        assertEquals(
            mapOf(
                "kind" to "directPricing",
                "priceSchedule" to mapOf(
                    "kind" to "setPrices",
                    "tiers" to listOf(mapOf("minimumAmount" to "1", "pricePerToken" to "10")),
                ),
                "note" to "n",
            ),
            entries[1]["event"],
        )
        assertEquals(mapOf("kind" to "emergencyAction", "action" to "pause", "note" to null), entries[2]["event"])
        assertEquals(
            mapOf("kind" to "configUpdate", "changeItemType" to 4.0, "description" to "Max Supply: 5", "note" to null),
            entries[3]["event"],
        )
        assertNull(TokensMarshal.historyPage(TokenHistoryPage(emptyList(), null))["nextStartAfter"])
    }

    @Test
    fun shouldGiveTheContractGroupInfoWithHexIds() {
        assertEquals(
            mapOf("ownerId" to identityHex, "adminIds" to listOf(recipientHex), "name" to "team", "description" to null),
            TokensMarshal.contractGroupInfo(ContractGroupInfo(identityBase58, listOf(recipientBase58), "team", null)),
        )
    }
}
