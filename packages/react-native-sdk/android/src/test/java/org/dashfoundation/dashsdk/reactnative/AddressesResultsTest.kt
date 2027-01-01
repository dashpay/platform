package org.dashfoundation.dashsdk.reactnative

import java.util.Date
import org.dashfoundation.dashsdk.credits.FundingInput
import org.dashfoundation.dashsdk.persistence.entities.AssetLockEntity
import org.dashfoundation.dashsdk.persistence.entities.PlatformAddressEntity
import org.dashfoundation.dashsdk.queries.AddressBalanceChange
import org.dashfoundation.dashsdk.queries.AddressLeafBoundary
import org.dashfoundation.dashsdk.queries.AddressPublicKeyEntry
import org.dashfoundation.dashsdk.queries.AddressStoredPublicKey
import org.dashfoundation.dashsdk.queries.AddressTreeElement
import org.dashfoundation.dashsdk.queries.AddressTrunkState
import org.dashfoundation.dashsdk.queries.BlockAddressBalanceChanges
import org.dashfoundation.dashsdk.queries.CompactedAddressChange
import org.dashfoundation.dashsdk.queries.CompactedBlockRange
import org.dashfoundation.dashsdk.queries.CreditOperation
import org.dashfoundation.dashsdk.wallet.BalanceHistoryEntry
import org.dashfoundation.dashsdk.wallet.CompactedBalanceHistoryEntry
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.P2pqkhAddress
import org.dashfoundation.dashsdk.wallet.P2pqkhAddressRecord
import org.dashfoundation.dashsdk.wallet.P2pqkhBalance
import org.dashfoundation.dashsdk.wallet.P2pqkhDiscovery
import org.dashfoundation.dashsdk.wallet.P2pqkhDiscoveryEnd
import org.dashfoundation.dashsdk.wallet.P2pqkhFunds
import org.dashfoundation.dashsdk.wallet.P2pqkhWithdrawalPreflight
import org.dashfoundation.dashsdk.wallet.PlatformAddressDestination
import org.dashfoundation.dashsdk.wallet.WithdrawalAmountPreflight
import org.dashfoundation.dashsdk.wallet.WithdrawalPayout
import org.dashfoundation.dashsdk.wallet.PlatformAddressBalanceHistory
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/** The Platform address area's results as the plain shapes of `NativeDashSdkAddresses.ts`. */
class AddressesResultsTest {

    private val hash = ByteArray(20) { 0x11 }
    private val hashHex = "11".repeat(20)

    @Test
    fun `should copy a stored platform address with unsigned numbers and millisecond dates`() {
        val row = PlatformAddressEntity(
            address = "tdash1k",
            addressType = 0,
            addressHash = hash,
            publicKey = byteArrayOf(0x02, 0x03),
            accountIndex = 0,
            addressIndex = 4,
            derivationPath = "m/9'/1'/17'/0'/0'/4",
            isUsed = true,
            balance = -1L,
            nonce = -1,
            firstSeenHeight = 7,
            lastSeenHeight = -2,
            walletId = ByteArray(32),
            createdAt = Date(1_000L),
            lastUpdated = Date(2_000L),
        )

        assertEquals(
            mapOf(
                "address" to "tdash1k",
                "addressType" to 0,
                "addressHash" to hashHex,
                "publicKey" to "0203",
                "accountIndex" to 0.0,
                "addressIndex" to 4.0,
                "derivationPath" to "m/9'/1'/17'/0'/0'/4",
                "isUsed" to true,
                "balance" to "18446744073709551615",
                "nonce" to 4_294_967_295.0,
                "firstSeenHeight" to 7.0,
                "lastSeenHeight" to "4294967294",
                "createdAtMs" to "1000",
                "lastUpdatedMs" to "2000",
            ),
            AddressesResults.platformAddressRow(row),
        )
    }

    @Test
    fun `should copy a balance and leave the fields the Kotlin SDK does not report null`() {
        assertEquals(
            mapOf("addressType" to 0, "hash" to hashHex, "credits" to "9"),
            AddressesResults.addressBalance(FundingInput(0, hash, 9L)),
        )
        assertEquals(
            listOf(
                mapOf(
                    "addressType" to 0,
                    "hash" to hashHex,
                    "balance" to "5",
                    "nonce" to null,
                    "accountIndex" to null,
                    "addressIndex" to null,
                ),
            ),
            AddressesResults.updatedBalances(listOf(ManagedPlatformWallet.UpdatedBalance(0, hash, 5L))),
        )
        assertEquals(
            mapOf(
                "canWithdraw" to false,
                "netWithdrawable" to "0",
                "estimatedFee" to "0",
                "reason" to "no funded addresses",
                "inputCount" to null,
                "minWithdrawable" to null,
                "maxWithdrawable" to null,
            ),
            AddressesResults.preflight(P2pqkhWithdrawalPreflight(false, 0L, 0L, "no funded addresses")),
        )
        assertNull(AddressesResults.preflight(P2pqkhWithdrawalPreflight(true, 900L, 100L, null))["reason"])
        assertEquals(
            mapOf("minInput" to "100000", "minOutput" to "500000"),
            AddressesResults.minAmounts(ManagedPlatformWallet.MinAmounts(100_000L, 500_000L)),
        )
        assertEquals(
            mapOf("coreFee" to "27360000", "payout" to "1000000", "minimum" to "28360000"),
            AddressesResults.withdrawalPayout(
                WithdrawalPayout(coreFee = 27_360_000L, payout = 1_000_000L, minimum = 28_360_000L),
            ),
        )
    }

    @Test
    fun `should convert the amount preflight with every field the Swift SDK reports`() {
        assertEquals(
            mapOf(
                "canWithdraw" to false,
                "netWithdrawable" to "0",
                "estimatedFee" to "0",
                "reason" to "more than the account holds",
                "inputCount" to 0.0,
                "minWithdrawable" to null,
                "maxWithdrawable" to "900",
            ),
            AddressesResults.amountPreflight(
                WithdrawalAmountPreflight(false, 0, 0, 0, null, 900, "more than the account holds"),
            ),
        )
        assertEquals("500", AddressesResults.amountPreflight(WithdrawalAmountPreflight(true, 500, 20, 2, 100, 900, null))["netWithdrawable"])
    }

    @Test
    fun `should convert the post-quantum addresses, records and balance`() {
        val address = P2pqkhAddress(ByteArray(32) { 0x0a }, PlatformAddressDestination(byteArrayOf(2) + ByteArray(32) { 0x0a }), "tdash1qexample")
        val addressMap = mapOf(
            "hash" to "0a".repeat(32),
            "destination" to "02" + "0a".repeat(32),
            "bech32m" to "tdash1qexample",
        )
        assertEquals(addressMap, AddressesResults.postQuantumAddress(address))
        assertEquals(
            mapOf(
                "address" to addressMap,
                "accountIndex" to 0.0,
                "keyClass" to 1.0,
                "keyType" to 5.0,
                "addressIndex" to 4_294_967_295.0,
                "funds" to mapOf("balance" to "500", "nonce" to 3.0, "asOfHeight" to "77"),
                "isUsed" to true,
            ),
            AddressesResults.postQuantumRecord(
                P2pqkhAddressRecord(address, 0, 1, 5, 4_294_967_295, P2pqkhFunds(500, 3, 77), true),
            ),
        )
        assertNull(AddressesResults.postQuantumRecord(P2pqkhAddressRecord(address, 0, 0, 5, 0, null, false))["funds"])
        assertEquals(
            mapOf("proven" to "500", "unprovenAddresses" to "2"),
            AddressesResults.postQuantumBalance(P2pqkhBalance(500, 2)),
        )
    }

    @Test
    fun `should convert a search for post-quantum addresses and keep Rust's word on the balance`() {
        assertEquals(
            mapOf("end" to "complete", "derived" to "40", "passes" to 3.0, "showsEveryCredit" to true),
            AddressesResults.postQuantumDiscovery(P2pqkhDiscovery(P2pqkhDiscoveryEnd.COMPLETE, 40, 3, true)),
        )
        // The flag is copied, not read from the end.
        assertEquals(
            mapOf("end" to "complete", "derived" to "0", "passes" to 0.0, "showsEveryCredit" to false),
            AddressesResults.postQuantumDiscovery(P2pqkhDiscovery(P2pqkhDiscoveryEnd.COMPLETE, 0, 0, false)),
        )
    }

    @Test
    fun `should name every end of a search as PostQuantumDiscoveryEnd does`() {
        assertEquals(
            listOf(
                "notEnded",
                "complete",
                "networkWithoutAddressType",
                "unresolved",
                "passLimit",
                "stopped",
                "syncClosed",
            ),
            P2pqkhDiscoveryEnd.entries.map(AddressesResults::postQuantumDiscoveryEnd),
        )
    }

    @Test
    fun `should name every balance history change kind`() {
        val history = PlatformAddressBalanceHistory(
            recent = listOf(
                BalanceHistoryEntry(10L, 0, hashHex, "tdash1a", BalanceHistoryEntry.Change.Set(3L)),
                BalanceHistoryEntry(9L, 0, hashHex, "tdash1a", BalanceHistoryEntry.Change.Added(2L)),
            ),
            compacted = listOf(
                CompactedBalanceHistoryEntry(1L, 4L, 0, hashHex, "tdash1a", CompactedBalanceHistoryEntry.Change.SetFinal(8L)),
                CompactedBalanceHistoryEntry(
                    5L,
                    8L,
                    0,
                    hashHex,
                    "tdash1a",
                    CompactedBalanceHistoryEntry.Change.Additions(3L, listOf(CompactedBalanceHistoryEntry.Addition(6L, 3L))),
                ),
            ),
            provedHeight = 12L,
        )

        val result = AddressesResults.balanceHistory(history)

        val recent = result["recent"] as List<*>
        assertEquals(mapOf("kind" to "set", "credits" to "3"), (recent[0] as Map<*, *>)["change"])
        assertEquals(mapOf("kind" to "added", "credits" to "2"), (recent[1] as Map<*, *>)["change"])
        val compacted = result["compacted"] as List<*>
        assertEquals(mapOf("kind" to "setFinal", "credits" to "8"), (compacted[0] as Map<*, *>)["change"])
        assertEquals(
            mapOf(
                "kind" to "additions",
                "total" to "3",
                "entries" to listOf(mapOf("blockHeight" to "6", "credits" to "3")),
            ),
            (compacted[1] as Map<*, *>)["change"],
        )
        assertEquals("12", result["provedHeight"])
    }

    @Test
    fun `should copy the type and the 32 byte hash of a post-quantum address in both history zones`() {
        val pqHashHex = "22".repeat(32)
        val history = PlatformAddressBalanceHistory(
            recent = listOf(BalanceHistoryEntry(10L, 2, pqHashHex, "tdash1qa", BalanceHistoryEntry.Change.Added(3L))),
            compacted = listOf(
                CompactedBalanceHistoryEntry(1L, 4L, 2, pqHashHex, "tdash1qa", CompactedBalanceHistoryEntry.Change.SetFinal(8L)),
            ),
            provedHeight = 12L,
        )

        val result = AddressesResults.balanceHistory(history)

        for (zone in listOf("recent", "compacted")) {
            val entry = (result[zone] as List<*>).single() as Map<*, *>
            assertEquals(2, entry["addressType"])
            assertEquals(pqHashHex, entry["hash"])
            assertEquals("tdash1qa", entry["address"])
        }
    }

    @Test
    fun `should copy an asset lock with the field the Kotlin SDK does not store as null`() {
        val row = AssetLockEntity(
            outPointHex = "ab:0",
            walletId = ByteArray(32),
            transactionBytes = byteArrayOf(0x01),
            fundingTypeRaw = 4,
            identityIndexRaw = -1,
            accountIndexRaw = 0,
            amountDuffs = 100_000L,
            statusRaw = 2,
            proofBytes = null,
            recipientPlatformAddressHash = hash,
            recipientPlatformAddressType = 0,
            createdAt = Date(5L),
            updatedAt = Date(6L),
            identityRecipientId = ByteArray(32) { 0x22 },
        )

        val result = AddressesResults.assetLockRow(row)

        assertEquals("01", result["transactionBytes"])
        assertEquals(4, result["fundingTypeRaw"])
        assertEquals(-1, result["identityIndexRaw"])
        assertEquals("100000", result["amountDuffs"])
        assertNull(result["proofBytes"])
        assertNull(result["recipientIsExternal"])
        assertEquals("22".repeat(32), result["identityRecipientId"])
        assertEquals("5", result["createdAtMs"])
        assertEquals(16, result.size)
    }

    @Test
    fun `should read the address info JSON with a not found address as null`() {
        assertEquals(
            mapOf("address" to "00$hashHex", "nonce" to 3.0, "balance" to "9"),
            AddressesResults.addressInfo("""{"addressHex":"00$hashHex","nonce":3,"balance":9,"found":true}"""),
        )
        assertNull(
            AddressesResults.addressInfo(
                """{"addressHex":"00$hashHex","nonce":4294967295,"balance":18446744073709551615,"found":false}""",
            ),
        )
        assertNull(AddressesResults.addressInfo(null))
    }

    @Test
    fun `should read the address infos JSON in its order with null numbers when not found`() {
        val json = """[{"addressHex":"aa","nonce":1,"balance":2,"found":true},""" +
            """{"addressHex":"bb","nonce":4294967295,"balance":18446744073709551615,"found":false}]"""

        assertEquals(
            listOf(
                mapOf("address" to "aa", "found" to true, "nonce" to 1.0, "balance" to "2"),
                mapOf("address" to "bb", "found" to false, "nonce" to null, "balance" to null),
            ),
            AddressesResults.addressInfos(json),
        )
        assertEquals(emptyList<Any>(), AddressesResults.addressInfos(null))
    }

    @Test
    fun `should copy public keys, the trunk and the balance changes`() {
        assertEquals(
            mapOf("address" to "ab", "publicKey" to null),
            AddressesResults.publicKeyEntry(AddressPublicKeyEntry(byteArrayOf(0xab.toByte()), null)),
        )
        assertEquals(
            mapOf("address" to "ab", "publicKey" to mapOf("keyType" to 12, "data" to "0102")),
            AddressesResults.publicKeyEntry(
                AddressPublicKeyEntry(byteArrayOf(0xab.toByte()), AddressStoredPublicKey(12, byteArrayOf(1, 2))),
            ),
        )
        assertEquals(
            mapOf(
                "checkpointHeight" to "100",
                "elements" to listOf(mapOf("key" to "aa", "nonce" to 1.0, "balance" to "2")),
                "leafBoundaries" to listOf(mapOf("key" to "bb", "hash" to "cc", "estimatedCount" to "7")),
            ),
            AddressesResults.trunkState(
                AddressTrunkState(
                    100L,
                    listOf(AddressTreeElement("aa", 1L, 2L)),
                    listOf(AddressLeafBoundary("bb", "cc", 7L)),
                ),
            ),
        )
        assertEquals(
            listOf(
                mapOf(
                    "blockHeight" to "3",
                    "changes" to listOf(
                        mapOf("address" to "aa", "operation" to "set", "credits" to "1"),
                        mapOf("address" to "bb", "operation" to "add", "credits" to "2"),
                    ),
                ),
            ),
            AddressesResults.recentChanges(
                listOf(
                    BlockAddressBalanceChanges(
                        3L,
                        listOf(
                            AddressBalanceChange("aa", CreditOperation.SET, 1L),
                            AddressBalanceChange("bb", CreditOperation.ADD, 2L),
                        ),
                    ),
                ),
            ),
        )
        assertEquals(
            listOf(
                mapOf(
                    "startBlockHeight" to "1",
                    "endBlockHeight" to "9",
                    "changes" to listOf(
                        mapOf("address" to "aa", "operation" to mapOf("kind" to "set", "credits" to "4")),
                        mapOf(
                            "address" to "bb",
                            "operation" to mapOf(
                                "kind" to "add",
                                "entries" to listOf(mapOf("blockHeight" to "2", "credits" to "5")),
                            ),
                        ),
                    ),
                ),
            ),
            AddressesResults.compactedChanges(
                listOf(
                    CompactedBlockRange(
                        1L,
                        9L,
                        listOf(
                            CompactedAddressChange("aa", CompactedAddressChange.Operation.SetCredits(4L)),
                            CompactedAddressChange(
                                "bb",
                                CompactedAddressChange.Operation.AddToCredits(listOf(CompactedAddressChange.Entry(2L, 5L))),
                            ),
                        ),
                    ),
                ),
            ),
        )
    }
}
