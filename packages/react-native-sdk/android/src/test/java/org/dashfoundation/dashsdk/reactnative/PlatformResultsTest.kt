package org.dashfoundation.dashsdk.reactnative

import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.queries.NodeReportedTransitionError
import org.dashfoundation.dashsdk.queries.NodeTransitionStatus
import org.dashfoundation.dashsdk.queries.OwnerTransactionsInBlock
import org.dashfoundation.dashsdk.queries.PlatformBlock
import org.dashfoundation.dashsdk.queries.PlatformBlockList
import org.dashfoundation.dashsdk.queries.PlatformBlockTransaction
import org.dashfoundation.dashsdk.queries.ProtocolVersionInfo
import org.dashfoundation.dashsdk.queries.TransitionStatusByHash
import org.dashfoundation.dashsdk.services.DataManager
import org.dashfoundation.dashsdk.wallet.CoreWalletStateSnapshot
import org.dashfoundation.dashsdk.wallet.IdentitySyncConfigSnapshot
import org.dashfoundation.dashsdk.wallet.IdentityWalletStateSnapshot
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.PlatformAddressProviderStateSnapshot
import org.dashfoundation.dashsdk.wallet.PlatformAddressSyncConfigSnapshot
import org.dashfoundation.dashsdk.wallet.TrackedAssetLockSnapshot
import org.dashfoundation.dashsdk.wallet.WalletIdentityRow
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

/** The platform area's conversions ([PlatformResults]), with no device and no native library. */
class PlatformResultsTest {

    private val transaction = PlatformBlockTransaction(
        hash = "aa".repeat(32),
        code = 0,
        executed = true,
        gasUsed = 12_345,
        resultData = "",
        type = "IdentityCreditTransfer",
        ownerId = "5DbLwAxGBzUzo81VewMUwn4b5P4bpv9FNFybi25XB5Bk",
    )

    private fun assertRefused(expected: String, block: () -> Unit) {
        try {
            block()
            fail("expected a refusal: $expected")
        } catch (error: BridgeException) {
            assertEquals(expected, error.message)
        }
    }

    @Test
    fun shouldReadThePrefundedBalanceAsTheDecimalStringIosGives() {
        assertEquals("0", PlatformResults.prefundedBalance("""{"balance":0}"""))
        assertEquals("1234", PlatformResults.prefundedBalance("""{"balance":1234}"""))
        assertEquals(
            "18446744073709551615",
            PlatformResults.prefundedBalance("""{"balance":18446744073709551615}"""),
        )
        assertRefused("prefundedSpecializedBalance returned unexpected JSON: {\"balance\":-1}") {
            PlatformResults.prefundedBalance("""{"balance":-1}""")
        }
        assertRefused("prefundedSpecializedBalance returned unexpected JSON: 12") {
            PlatformResults.prefundedBalance("12")
        }
    }

    @Test
    fun shouldWriteTheIdsAsTheJsonArrayTheKotlinSdkTakes() {
        assertEquals("""["ab","cd"]""", PlatformResults.jsonArrayOf(listOf("ab", "cd")))
        assertEquals("[]", PlatformResults.jsonArrayOf(emptyList()))
        assertEquals("""["a\"b"]""", PlatformResults.jsonArrayOf(listOf("a\"b")))
    }

    @Test
    fun shouldReadEveryQuorumModeAndRefuseAnyOther() {
        assertEquals(Sdk.QuorumMode.AUTO, PlatformResults.quorumMode("auto", "mode"))
        assertEquals(Sdk.QuorumMode.SPV, PlatformResults.quorumMode("spv", "mode"))
        assertEquals(Sdk.QuorumMode.TRUSTED, PlatformResults.quorumMode("trusted", "mode"))
        assertRefused("mode must be 'auto', 'spv' or 'trusted'") { PlatformResults.quorumMode("AUTO", "mode") }
    }

    @Test
    fun shouldNameEveryQuorumSource() {
        assertEquals("trusted", PlatformResults.quorumSource(Sdk.QuorumSource.TRUSTED))
        assertEquals("spv", PlatformResults.quorumSource(Sdk.QuorumSource.SPV))
        assertEquals("custom", PlatformResults.quorumSource(Sdk.QuorumSource.CUSTOM))
    }

    @Test
    fun shouldReadEveryDataCategoryAndRefuseAnyOther() {
        val names = listOf(
            "wallets", "transactions", "identities", "dpns", "dashpay",
            "contracts", "tokens", "platformAddresses", "shielded", "assetLocks",
        )
        assertEquals(
            DataManager.Category.entries.toList(),
            names.map { PlatformResults.dataCategory(it, "category") },
        )
        try {
            PlatformResults.dataCategory("all", "category")
            fail("expected a refusal")
        } catch (error: BridgeException) {
            assertTrue(error.message!!.startsWith("category must be one of 'wallets'"))
        }
    }

    @Test
    fun shouldWriteBlockHeightsAndTimesAsDecimalStrings() {
        val block = PlatformBlock(
            height = Long.MAX_VALUE,
            hash = "bb".repeat(32),
            timeMs = -1,
            coreChainLockedHeight = 2_000_000,
            appHash = "cc".repeat(32),
            proposerProTxHash = "dd".repeat(32),
            transactions = listOf(transaction),
        )
        assertEquals(
            mapOf(
                "proved" to true,
                "blocks" to listOf(
                    mapOf(
                        "height" to "9223372036854775807",
                        "hash" to "bb".repeat(32),
                        // Rust's u64 crosses JNI bit for bit: written unsigned.
                        "timeMs" to "18446744073709551615",
                        "coreChainLockedHeight" to 2_000_000.0,
                        "appHash" to "cc".repeat(32),
                        "proposerProTxHash" to "dd".repeat(32),
                        "transactions" to listOf(
                            mapOf(
                                "hash" to "aa".repeat(32),
                                "code" to 0.0,
                                "executed" to true,
                                "gasUsed" to "12345",
                                "resultData" to "",
                                "type" to "IdentityCreditTransfer",
                                "ownerId" to "5DbLwAxGBzUzo81VewMUwn4b5P4bpv9FNFybi25XB5Bk",
                            ),
                        ),
                    ),
                ),
            ),
            PlatformResults.blocks(PlatformBlockList(proved = true, blocks = listOf(block))),
        )
    }

    @Test
    fun shouldKeepAnOwnersTransactionsWithTheirHeight() {
        val answer = PlatformResults.ownerTransactions(
            OwnerTransactionsInBlock(proved = false, height = 42, transactions = listOf(transaction.copy(ownerId = null))),
        )
        assertEquals(false, answer["proved"])
        assertEquals("42", answer["height"])
        @Suppress("UNCHECKED_CAST")
        val rows = answer["transactions"] as List<Map<String, Any?>>
        assertNull(rows.single()["ownerId"])
    }

    @Test
    fun shouldNameEveryNodeTransitionStatusWithAbsentFieldsNull() {
        val names = NodeTransitionStatus.Status.entries.map {
            PlatformResults.nodeTransitionStatus(NodeTransitionStatus(proved = false, status = it))["status"]
        }
        assertEquals(listOf("committed", "pending", "unknown"), names)
        val failed = PlatformResults.nodeTransitionStatus(
            NodeTransitionStatus(
                proved = false,
                status = NodeTransitionStatus.Status.COMMITTED,
                height = 7,
                error = NodeReportedTransitionError(code = 40100, message = "refused"),
                nodeHeight = 9,
            ),
        )
        assertEquals(
            mapOf(
                "proved" to false,
                "status" to "committed",
                "height" to "7",
                "error" to mapOf("code" to 40100.0, "message" to "refused", "consensusError" to null),
                "nodeHeight" to "9",
            ),
            failed,
        )
        val pending = PlatformResults.nodeTransitionStatus(
            NodeTransitionStatus(proved = false, status = NodeTransitionStatus.Status.PENDING),
        )
        assertNull(pending["height"])
        assertNull(pending["error"])
        assertNull(pending["nodeHeight"])
        assertTrue(pending.containsKey("error"))
    }

    @Test
    fun shouldNameEveryStatusByHashAndCarryTheProvedBlock() {
        val names = TransitionStatusByHash.Status.entries.map {
            PlatformResults.transitionStatusByHash(TransitionStatusByHash(proved = false, status = it))["status"]
        }
        assertEquals(listOf("inBlock", "committedNotProved", "committedRefuted", "pending", "unknown"), names)
        val inBlock = PlatformResults.transitionStatusByHash(
            TransitionStatusByHash(
                proved = true,
                status = TransitionStatusByHash.Status.IN_BLOCK,
                blockHeight = 100,
                blockHash = "ee".repeat(32),
                blockTimeMs = 1_700_000_000_000,
                transaction = transaction,
            ),
        )
        assertEquals(true, inBlock["proved"])
        assertEquals("100", inBlock["blockHeight"])
        assertEquals("ee".repeat(32), inBlock["blockHash"])
        assertEquals("1700000000000", inBlock["blockTimeMs"])
        assertEquals(PlatformResults.blockTransaction(transaction), inBlock["transaction"])
        assertEquals(9, inBlock.size)
        assertNull(inBlock["height"])
        assertNull(inBlock["nodeHeight"])
    }

    @Test
    fun shouldWriteStorageCountsAsDecimalStrings() {
        assertEquals(mapOf("model" to "wallets", "count" to "3"), PlatformResults.storageCount("wallets", 3))
    }

    @Test
    fun shouldGiveTheInMemorySummaryAsNumbers() {
        assertEquals(
            mapOf(
                "identitiesCount" to 2.0,
                "watchedCount" to 1.0,
                "lastScannedIndex" to 3.0,
                "trackedAssetLocksCount" to 0.0,
            ),
            PlatformResults.inMemorySummary(
                ManagedPlatformWallet.InMemorySummary(
                    identitiesCount = 2,
                    watchedCount = 1,
                    lastScannedIndex = 3,
                    trackedAssetLocksCount = 0,
                ),
            ),
        )
    }

    @Test
    fun shouldNameEveryIdentityStatus() {
        val names = ManagedPlatformWallet.IdentityStatus.entries.map {
            PlatformResults.identityState(
                ManagedPlatformWallet.IdentityState(ByteArray(32) { 0x0b }, index = 4, watched = true, status = it),
            )["status"]
        }
        assertEquals(listOf("unknown", "pendingCreation", "active", "failedCreation", "notFound"), names)
        val state = PlatformResults.identityState(
            ManagedPlatformWallet.IdentityState(
                ByteArray(32) { 0x0b },
                index = 4,
                watched = false,
                status = ManagedPlatformWallet.IdentityStatus.ACTIVE,
            ),
        )
        assertEquals("0b".repeat(32), state["identityId"])
        assertEquals(4.0, state["index"])
        assertEquals(false, state["watched"])
    }

    @Test
    fun shouldCopyTheProtocolVersionInfoAndStatisticsAsTheIosShapes() {
        assertEquals(
            mapOf(
                "verifiedVersion" to null,
                "effectiveVersion" to 12.0,
                "maximumSupportedVersion" to 12.0,
                "newerProtocolAvailable" to false,
                "zeroPriceIsFree" to null,
            ),
            PlatformResults.protocolVersionInfo(ProtocolVersionInfo(null, 12, 12, false)),
        )
        assertEquals(
            true,
            PlatformResults.protocolVersionInfo(ProtocolVersionInfo(16, 16, 16, false, true))["zeroPriceIsFree"],
        )
        assertEquals(
            mapOf("identities" to "1", "documents" to "2", "contracts" to "3", "tokenBalances" to "4"),
            PlatformResults.dataStatistics(DataManager.DataStatistics(1, 2, 3, 4)),
        )
    }

    @Test
    fun shouldWriteTheSnapshotsWithTheir64BitValuesAsDecimalStrings() {
        assertEquals(
            mapOf(
                "intervalSeconds" to "18446744073709551615",
                "watchListSize" to 3.0,
                "lastEventUnixSeconds" to "1700000000",
            ),
            PlatformResults.platformAddressSyncConfig(
                PlatformAddressSyncConfigSnapshot(ULong.MAX_VALUE, 3, 1_700_000_000u),
            ),
        )
        assertEquals(
            mapOf("intervalSeconds" to "60", "queueDepth" to 0.0),
            PlatformResults.identitySyncConfig(IdentitySyncConfigSnapshot(60u, 0)),
        )
        assertEquals(
            mapOf("syncedHeight" to 10.0, "lastProcessedHeight" to 9.0),
            PlatformResults.coreWalletState(CoreWalletStateSnapshot(10, 9)),
        )
        assertEquals(
            mapOf("lastScannedIndex" to 4294967295.0, "scanPending" to true),
            PlatformResults.identityWalletState(
                IdentityWalletStateSnapshot(0xFFFF_FFFFL, true),
            ),
        )
        assertEquals(
            mapOf(
                "initialized" to true,
                "accountsWatched" to 1.0,
                "foundCount" to 2.0,
                "knownBalancesCount" to 3.0,
                "watermarkHeight" to 4.0,
            ),
            PlatformResults.platformAddressProviderState(
                PlatformAddressProviderStateSnapshot(true, 1, 2, 3, 4),
            ),
        )
    }

    @Test
    fun shouldCopyATrackedAssetLockAndAWalletIdentityRow() {
        val lock = TrackedAssetLockSnapshot(
            outpointTxid = ByteArray(32) { it.toByte() },
            outpointVout = 1,
            lockType = 0,
            status = 3,
            registrationIndex = 2,
            instantLockPresent = true,
            chainLockHeight = 100,
            identityRecipient = null,
            identityRecipientUnassigned = false,
        )
        assertEquals(
            mapOf(
                "outpointTxid" to (31 downTo 0).joinToString("") { "%02x".format(it) },
                "outpointVout" to 1.0,
                "lockType" to 0.0,
                "status" to 3.0,
                "registrationIndex" to 2.0,
                "instantLockPresent" to true,
                "chainLockHeight" to 100.0,
                "identityRecipient" to null,
                "identityRecipientUnassigned" to false,
            ),
            PlatformResults.trackedAssetLock(lock),
        )
        assertEquals(
            mapOf("registrationIndex" to 7.0, "identityId" to "22".repeat(32)),
            PlatformResults.walletIdentityRow(
                WalletIdentityRow(7, ByteArray(32) { 0x22 }),
            ),
        )
    }
}
