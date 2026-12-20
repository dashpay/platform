package org.dashfoundation.dashsdk.reactnative

import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.dpns.DpnsManagerSyncSummary
import org.dashfoundation.dashsdk.dpns.DpnsMarketplaceName
import org.dashfoundation.dashsdk.dpns.DpnsMarketplaceSyncSummary
import org.dashfoundation.dashsdk.dpns.DpnsNameAdded
import org.dashfoundation.dashsdk.dpns.DpnsNameDeparted
import org.dashfoundation.dashsdk.dpns.DpnsNameGiveUpChoices
import org.dashfoundation.dashsdk.dpns.DpnsNameGiveUpMethod
import org.dashfoundation.dashsdk.dpns.DpnsNameGivenUp
import org.dashfoundation.dashsdk.dpns.DpnsNameHistoryEvent
import org.dashfoundation.dashsdk.dpns.DpnsNameHistoryKind
import org.dashfoundation.dashsdk.dpns.DpnsNameSaleStatus
import org.dashfoundation.dashsdk.dpns.DpnsNameState
import org.dashfoundation.dashsdk.dpns.DpnsPriceChange
import org.dashfoundation.dashsdk.identity.IdentityRegistration
import org.dashfoundation.dashsdk.persistence.entities.DpnsNameEntity
import org.json.JSONException
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test

class NamesResultsTest {
    private val doc = ByteArray(32) { 0xdd.toByte() }
    private val owner = ByteArray(32) { 0xbb.toByte() }
    private val other = ByteArray(32) { 0xcc.toByte() }

    @Test
    fun shouldReadOnlyTheTwoGiveUpMethods() {
        assertEquals(DpnsNameGiveUpMethod.DELETE, NamesResults.giveUpMethod("delete", "args.method"))
        assertEquals(DpnsNameGiveUpMethod.TOMBSTONE, NamesResults.giveUpMethod("tombstone", "args.method"))
        val error = assertThrows(BridgeException::class.java) { NamesResults.giveUpMethod("Delete", "args.method") }
        assertEquals("args.method must be 'delete' or 'tombstone'", error.message)
    }

    /** A `ULong` price takes the whole unsigned range, above `Long.MAX_VALUE` too, and nothing but digits. */
    @Test
    fun shouldReadCreditsAcrossTheWholeUnsignedRange() {
        assertEquals(0uL, NamesResults.credits("0", "priceCredits"))
        assertEquals(9_223_372_036_854_775_808uL, NamesResults.credits("9223372036854775808", "priceCredits"))
        assertEquals(ULong.MAX_VALUE, NamesResults.credits("18446744073709551615", "priceCredits"))
        val tooBig = assertThrows(BridgeException::class.java) {
            NamesResults.credits("18446744073709551616", "priceCredits")
        }
        assertEquals("priceCredits does not fit an unsigned 64-bit number", tooBig.message)
        for (text in listOf("", "-1", "+1", "1.5", " 1", "1e3")) {
            val error = assertThrows(BridgeException::class.java) { NamesResults.credits(text, "expectedPriceCredits") }
            assertEquals("expectedPriceCredits is not an unsigned decimal string", error.message)
        }
    }

    /** The SDK reads a cap of 0 as no cap, so a stated "0" is refused rather than paying the current fund. */
    @Test
    fun shouldRefuseAStatedZeroContestFundCap() {
        assertEquals(1L, NamesResults.maxContestFund("1"))
        assertEquals(Long.MAX_VALUE, NamesResults.maxContestFund("9223372036854775807"))
        for (zero in listOf("0", "00")) {
            val error = assertThrows(BridgeException::class.java) { NamesResults.maxContestFund(zero) }
            assertEquals(
                "maxContestFund cannot be \"0\": the SDK reads 0 as no cap and pays the current fund; omit it for that",
                error.message,
            )
        }
        val negative = assertThrows(BridgeException::class.java) { NamesResults.maxContestFund("-1") }
        assertEquals("maxContestFund is not an unsigned decimal string", negative.message)
    }

    /** The Room database is shared by every network's manager: an identity's rows of another network are left out. */
    @Test
    fun shouldKeepOnlyTheStoredNamesOfTheManagersNetwork() {
        fun row(network: Network, label: String) = DpnsNameEntity(
            networkRaw = network.ffiValue,
            label = label,
            normalizedLabel = label.lowercase(),
            identityId = owner,
        )
        val rows = listOf(row(Network.TESTNET, "Bob"), row(Network.MAINNET, "Carol"), row(Network.TESTNET, "Alice"))
        assertEquals(
            listOf("Bob", "Alice"),
            NamesResults.storedNames(rows, Network.TESTNET).map { it["label"] },
        )
        assertEquals(listOf("Carol"), NamesResults.storedNames(rows, Network.MAINNET).map { it["label"] })
    }

    @Test
    fun shouldWriteTheSyncTimeUnsigned() {
        assertEquals(
            mapOf("success" to 2, "errors" to 1, "syncUnixSeconds" to "18446744073709551615"),
            NamesResults.syncSummary(DpnsManagerSyncSummary(successCount = 2, errorCount = 1, syncUnixSeconds = -1L)),
        )
    }

    /** The store's read contract: marketplace fields mean nothing while no document id is stored. */
    @Test
    fun shouldGiveNoMarketplaceStateForAStoredNameWithoutADocumentId() {
        val row = DpnsNameEntity(
            networkRaw = 1,
            label = "Alice",
            normalizedLabel = "a11ce",
            acquiredAt = 1_765_000_000_000L,
            identityId = owner,
            priceCredits = 5_000L,
            saleStatusRaw = 0,
        )
        assertEquals(
            mapOf(
                "label" to "Alice",
                "normalizedLabel" to "a11ce",
                "parentDomainName" to "dash",
                "normalizedParentDomainName" to "dash",
                "acquiredAt" to "1765000000000",
                "documentId" to null,
                "priceCredits" to null,
                "saleStatus" to null,
                "counterpartyId" to null,
            ),
            NamesResults.storedName(row),
        )
    }

    @Test
    fun shouldReadAStoredNamesSaleStatusAsTheSwiftModelDoes() {
        val tracked = DpnsNameEntity(
            networkRaw = 1,
            label = "Alice",
            normalizedLabel = "a11ce",
            identityId = owner,
            documentId = doc,
            priceCredits = 5_000L,
        )
        val owned = NamesResults.storedName(tracked)
        assertEquals("owned", owned["saleStatus"])
        assertEquals("5000", owned["priceCredits"])
        assertEquals("dd".repeat(32), owned["documentId"])

        val sold = NamesResults.storedName(tracked.copy(saleStatusRaw = 1, counterpartyIdentityId = other))
        assertEquals("sold", sold["saleStatus"])
        assertEquals("cc".repeat(32), sold["counterpartyId"])
        val transferred = tracked.copy(saleStatusRaw = 2, counterpartyIdentityId = other)
        assertEquals("transferred", NamesResults.storedName(transferred)["saleStatus"])

        // A departed row without its counterparty, or a status this version
        // does not know, is unreadable: no status rather than `owned`.
        assertEquals(null, NamesResults.storedName(tracked.copy(saleStatusRaw = 1))["saleStatus"])
        val unknown = tracked.copy(saleStatusRaw = 7, counterpartyIdentityId = other)
        assertEquals(null, NamesResults.storedName(unknown)["saleStatus"])
    }

    @Test
    fun shouldCopyContestedLabelsAndTheRefreshCount() {
        assertEquals(
            mapOf("labels" to listOf("a11ce", "b0b"), "refreshedCount" to 2),
            NamesResults.contested(IdentityRegistration.ContestedDpnsSnapshot(listOf("a11ce", "b0b"), 2)),
        )
    }

    @Test
    fun shouldConvertGiveUpChoicesAndResults() {
        assertEquals(
            mapOf("documentId" to "dd".repeat(32), "canDelete" to false, "canTombstone" to true),
            NamesResults.giveUpChoices(DpnsNameGiveUpChoices(doc, canDelete = false, canTombstone = true)),
        )
        assertEquals(
            mapOf("documentId" to "dd".repeat(32), "method" to "tombstone", "tombstoneId" to "cc".repeat(32)),
            NamesResults.givenUp(DpnsNameGivenUp(doc, DpnsNameGiveUpMethod.TOMBSTONE, other)),
        )
        assertEquals(
            mapOf("documentId" to "dd".repeat(32), "method" to "delete", "tombstoneId" to null),
            NamesResults.givenUp(DpnsNameGivenUp(doc, DpnsNameGiveUpMethod.DELETE, null)),
        )
    }

    /** Rust's 0 for a time the document lacks stays as the Kotlin SDK keeps it. */
    @Test
    fun shouldKeepZeroDocumentTimesAndAnUnsignedPrice() {
        val name = DpnsMarketplaceName(
            documentId = doc,
            ownerId = owner,
            recordsIdentityId = null,
            label = "Alice",
            normalizedLabel = "a11ce",
            priceCredits = ULong.MAX_VALUE,
            createdAtMs = 1_765_000_000_000L,
            updatedAtMs = 0L,
            transferredAtMs = 0L,
        )
        assertEquals(
            mapOf(
                "documentId" to "dd".repeat(32),
                "ownerId" to "bb".repeat(32),
                "recordsIdentityId" to null,
                "label" to "Alice",
                "normalizedLabel" to "a11ce",
                "priceCredits" to "18446744073709551615",
                "createdAtMs" to "1765000000000",
                "updatedAtMs" to "0",
                "transferredAtMs" to "0",
            ),
            NamesResults.marketplaceName(name),
        )
        assertEquals(null, NamesResults.marketplaceName(name.copy(priceCredits = null))["priceCredits"])
    }

    @Test
    fun shouldConvertATrackedNameState() {
        val row = DpnsNameState(
            documentId = doc,
            walletIdentityId = owner,
            label = "Alice",
            normalizedLabel = "a11ce",
            priceCredits = null,
            status = DpnsNameSaleStatus.SOLD,
            counterpartyId = other,
            createdAtMs = 1L,
            updatedAtMs = 2L,
            transferredAtMs = 3L,
            lastSyncedAtMs = 4L,
        )
        assertEquals(
            mapOf(
                "documentId" to "dd".repeat(32),
                "walletIdentityId" to "bb".repeat(32),
                "label" to "Alice",
                "normalizedLabel" to "a11ce",
                "priceCredits" to null,
                "status" to "sold",
                "counterpartyId" to "cc".repeat(32),
                "createdAtMs" to "1",
                "updatedAtMs" to "2",
                "transferredAtMs" to "3",
                "lastSyncedAtMs" to "4",
            ),
            NamesResults.nameState(row),
        )
    }

    @Test
    fun shouldNameEveryHistoryKind() {
        val event = DpnsNameHistoryEvent(DpnsNameHistoryKind.PURCHASED, 5L, 774_044L, 5_000UL, owner, other)
        assertEquals(
            mapOf(
                "kind" to "purchased",
                "atMs" to "5",
                "blockHeight" to "774044",
                "priceCredits" to "5000",
                "fromId" to "bb".repeat(32),
                "toId" to "cc".repeat(32),
            ),
            NamesResults.historyEvent(event),
        )
        assertEquals(
            listOf("registered", "priceSet", "purchased", "transferred"),
            DpnsNameHistoryKind.entries.map {
                NamesResults.historyEvent(DpnsNameHistoryEvent(it, 0L, null, null, null, null))["kind"]
            },
        )
    }

    @Test
    fun shouldConvertAMarketplaceSyncSummaryInOrder() {
        val summary = DpnsMarketplaceSyncSummary(
            tracked = 3,
            added = listOf(DpnsNameAdded(owner, "Alice")),
            departed = listOf(DpnsNameDeparted(owner, "Bob", doc, DpnsNameSaleStatus.TRANSFERRED, other)),
            pricesChanged = listOf(DpnsPriceChange(doc, "Carol", null, 7UL)),
            syncUnixMs = 9L,
        )
        assertEquals(
            mapOf(
                "tracked" to 3,
                "added" to listOf(mapOf("identityId" to "bb".repeat(32), "label" to "Alice")),
                "departed" to listOf(
                    mapOf(
                        "identityId" to "bb".repeat(32),
                        "label" to "Bob",
                        "documentId" to "dd".repeat(32),
                        "status" to "transferred",
                        "counterpartyId" to "cc".repeat(32),
                    ),
                ),
                "pricesChanged" to listOf(
                    mapOf(
                        "documentId" to "dd".repeat(32),
                        "label" to "Carol",
                        "previousPriceCredits" to null,
                        "currentPriceCredits" to "7",
                    ),
                ),
                "syncUnixMs" to "9",
            ),
            NamesResults.marketplaceSyncSummary(summary),
        )
    }

    /** Rust's availability JSON for a valid label, and for an invalid one, which has no normalized form. */
    @Test
    fun shouldReadTheAvailabilityJsonRustWrites() {
        val valid = """{"label":"alice","valid":true,"available":false,"normalizedLabel":"a11ce",""" +
            """"isContested":true,"message":"taken","contestedNote":"x"}"""
        assertEquals(
            mapOf(
                "available" to false,
                "valid" to true,
                "isContested" to true,
                "normalizedLabel" to "a11ce",
                "message" to "taken",
            ),
            NamesResults.availability(valid),
        )
        val invalid = """{"label":"a","valid":false,"available":false,"message":"bad","requirements":[]}"""
        assertEquals(
            mapOf(
                "available" to false,
                "valid" to false,
                "isContested" to null,
                "normalizedLabel" to null,
                "message" to "bad",
            ),
            NamesResults.availability(invalid),
        )
        assertThrows(JSONException::class.java) { NamesResults.availability("""{"valid":true}""") }
    }

    @Test
    fun shouldReadUsernamesInOrderWithAnOptionalRecordsIdentity() {
        val json = """[{"label":"Alice","normalizedLabel":"a11ce","fullName":"Alice.dash","ownerId":"A1",""" +
            """"recordsIdentityId":"R1"},""" +
            """{"label":"Bob","normalizedLabel":"b0b","fullName":"Bob.dash","ownerId":"B2"}]"""
        assertEquals(
            listOf(
                mapOf(
                    "label" to "Alice",
                    "normalizedLabel" to "a11ce",
                    "fullName" to "Alice.dash",
                    "ownerId" to "A1",
                    "recordsIdentityId" to "R1",
                ),
                mapOf(
                    "label" to "Bob",
                    "normalizedLabel" to "b0b",
                    "fullName" to "Bob.dash",
                    "ownerId" to "B2",
                    "recordsIdentityId" to null,
                ),
            ),
            NamesResults.usernames(json),
        )
    }

    @Test
    fun shouldTakeTheResolvedIdentityIdAsRustWritesIt() {
        assertEquals("4EfA9Jrvv3", NamesResults.resolvedIdentityId("""{"identityId":"4EfA9Jrvv3"}"""))
    }
}
