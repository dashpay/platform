package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.JavaOnlyArray
import com.facebook.react.bridge.JavaOnlyMap
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.yield
import org.dashfoundation.dashsdk.wallet.MasternodeSource
import org.dashfoundation.dashsdk.wallet.MasternodeWithdrawalKeys
import org.dashfoundation.dashsdk.wallet.MasternodeWithdrawalSigningKey
import org.dashfoundation.dashsdk.wallet.PlatformAddressSyncPass
import org.dashfoundation.dashsdk.wallet.PlatformMasternode
import org.dashfoundation.dashsdk.wallet.SpvSubProgress
import org.dashfoundation.dashsdk.wallet.SpvSyncProgressData
import org.dashfoundation.dashsdk.wallet.SpvSyncState
import org.dashfoundation.dashsdk.wallet.WalletSyncEvent
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

/** The sync area's conversions and argument readers ([SyncResults], [SyncEvents], [SpvStart], [SyncArgs]). */
class SyncResultsTest {

    private val managerId = "manager-1"

    @Test
    fun `should convert the SPV progress with every state name and each part present or null`() {
        val headers = SpvSubProgress(SpvSyncState.SYNCING, currentHeight = 1_200_000, targetHeight = 1_250_000, percentage = 0.96)
        val progress = SpvSyncProgressData(
            overallState = SpvSyncState.WAITING_FOR_CONNECTIONS,
            overallPercentage = 0.5,
            headers = headers,
            filterHeaders = null,
            filters = null,
            masternodes = SpvSubProgress(SpvSyncState.SYNCED, 10, 10, 1.0),
        )

        assertEquals(
            mapOf(
                "overallState" to "waitingForConnections",
                "overallPercentage" to 0.5,
                "headers" to mapOf(
                    "state" to "syncing",
                    "currentHeight" to 1_200_000.0,
                    "targetHeight" to 1_250_000.0,
                    "percentage" to 0.96,
                ),
                "filterHeaders" to null,
                "filters" to null,
                "masternodes" to mapOf("state" to "synced", "currentHeight" to 10.0, "targetHeight" to 10.0, "percentage" to 1.0),
            ),
            SyncResults.spvProgress(progress),
        )
        assertEquals(
            listOf("waitForEvents", "waitingForConnections", "syncing", "synced", "error"),
            SpvSyncState.entries.map(SyncResults::spvState),
        )
    }

    @Test
    fun `should send the SPV progress and tip events with the manager id`() {
        val event = SyncEvents.spvProgress(managerId, SpvSyncProgressData.EMPTY)

        assertEquals("spvProgress", event["type"])
        assertEquals(managerId, event["managerId"])
        assertEquals("waitForEvents", event["overallState"])
        assertNull(event["headers"])
        assertEquals(
            mapOf("type" to "spvTip", "managerId" to managerId, "unixSeconds" to "1766000000"),
            SyncEvents.spvTip(managerId, 1_766_000_000),
        )
        assertEquals(
            mapOf("type" to "spvTip", "managerId" to managerId, "unixSeconds" to null),
            SyncEvents.spvTip(managerId, 0),
        )
    }

    /** The Kotlin SDK documents 0 as "not running / no headers"; the Swift SDK reports `nil`. */
    @Test
    fun `should read a tip of 0 as none`() {
        assertNull(SyncResults.tipSeconds(0))
        assertEquals("1", SyncResults.tipSeconds(1))
    }

    @Test
    fun `should convert the ban list JSON in its order, with 0 and a missing reason as null`() {
        val json = """
            [
              {"address":"https://192.0.2.5:443","banned":true,"banCount":2,"bannedUntilMs":1766000000000,"reason":"timeout"},
              {"address":"https://192.0.2.6:443","banned":false,"banCount":0,"bannedUntilMs":0,"reason":null},
              {"address":"https://192.0.2.7:443","banned":false,"banCount":1,"bannedUntilMs":0}
            ]
        """.trimIndent()

        assertEquals(
            listOf(
                mapOf(
                    "address" to "https://192.0.2.5:443",
                    "banned" to true,
                    "banCount" to 2.0,
                    "bannedUntilMs" to "1766000000000",
                    "reason" to "timeout",
                ),
                mapOf(
                    "address" to "https://192.0.2.6:443",
                    "banned" to false,
                    "banCount" to 0.0,
                    "bannedUntilMs" to null,
                    "reason" to null,
                ),
                mapOf(
                    "address" to "https://192.0.2.7:443",
                    "banned" to false,
                    "banCount" to 1.0,
                    "bannedUntilMs" to null,
                    "reason" to null,
                ),
            ),
            SyncResults.banInfo(json),
        )
    }

    @Test
    fun `should read no ban list JSON as an empty list`() {
        assertEquals(emptyList<Map<String, Any?>>(), SyncResults.banInfo(null))
        assertEquals(emptyList<Map<String, Any?>>(), SyncResults.banInfo("[]"))
    }

    @Test
    fun `should forward the Platform address results and pass ends, and nothing else`() {
        val result = WalletSyncEvent.PlatformAddressResult(
            walletId = ByteArray(32) { 0xaa.toByte() },
            success = false,
            foundCount = 3,
            absentCount = 17,
            checkpointHeight = 100,
            newSyncHeight = 250,
            newSyncTimestamp = 1_765_999_990,
            lastKnownRecentBlock = 248,
            errorMessage = "timeout",
            passId = 9,
        )

        assertEquals(
            mapOf(
                "type" to "platformAddressSyncWalletResult",
                "managerId" to managerId,
                "walletId" to "aa".repeat(32),
                "success" to false,
                "foundCount" to 3.0,
                "absentCount" to 17.0,
                "checkpointHeight" to "100",
                "newSyncHeight" to "250",
                "newSyncTimestamp" to "1765999990",
                "lastKnownRecentBlock" to "248",
                "errorMessage" to "timeout",
                "passId" to "9",
            ),
            SyncEvents.syncEvent(managerId, result),
        )
        assertEquals(
            mapOf(
                "type" to "platformAddressSyncCompleted",
                "managerId" to managerId,
                "passId" to "9",
                "syncUnixSeconds" to "1766000000",
                "walletCount" to 2.0,
            ),
            SyncEvents.syncEvent(managerId, WalletSyncEvent.PlatformAddressPassCompleted(1_766_000_000, 2, 9)),
        )
        // The last pass carries the id once, and its wallet results without it.
        val pass = SyncResults.platformAddressSyncEvent(PlatformAddressSyncPass(1_766_000_000, 9, listOf(result)))
        assertEquals("9", pass["passId"])
        assertEquals("1766000000", pass["syncUnixSeconds"])
        assertEquals(listOf(SyncResults.walletSyncResult(result)), pass["walletResults"])
        assertTrue("passId" !in SyncResults.walletSyncResult(result))
        // The shielded events go out from `DashSdk`, the rest from nobody.
        assertNull(SyncEvents.syncEvent(managerId, WalletSyncEvent.ShieldedPassCompleted(1, 1)))
        assertNull(SyncEvents.syncEvent(managerId, WalletSyncEvent.Generic("debug")))
        assertNull(SyncEvents.syncEvent(managerId, WalletSyncEvent.Error("failed")))
    }

    @Test
    fun `should read the startSpv config, the optional fields left out`() {
        val full = SpvStart.of(
            JavaOnlyMap.of(
                "dataDir", "/data/spv/testnet",
                "peers", JavaOnlyArray.of("192.0.2.1:19999", "192.0.2.2:19999"),
                "restrictToConfiguredPeers", true,
                "userAgent", "example/1.0",
                "startFromHeight", 1_200_000.0,
            ),
        )
        assertEquals(
            SpvStart("/data/spv/testnet", listOf("192.0.2.1:19999", "192.0.2.2:19999"), true, "example/1.0", 1_200_000),
            full,
        )

        val minimal = SpvStart.of(
            JavaOnlyMap.of("dataDir", "/data/spv", "peers", JavaOnlyArray(), "restrictToConfiguredPeers", false),
        )
        assertEquals(SpvStart("/data/spv", emptyList(), false, null, null), minimal)
    }

    /** A devnet has no seeds: with no peers given they are the masternodes its quorum service lists. */
    @Test
    fun `should look devnet peers up only when none are given and SPV is not restricted to them`() {
        fun start(peers: List<String>, restrict: Boolean) = SpvStart("/data/spv", peers, restrict, null, null)
        val unexpected: () -> List<String>? = { throw AssertionError("must not look peers up") }

        assertEquals(listOf("192.0.2.1:20001"), start(emptyList(), false).devnetPeers { listOf("192.0.2.1:20001") })
        assertEquals(listOf("192.0.2.9:20001"), start(listOf("192.0.2.9:20001"), true).devnetPeers(unexpected))
        assertEquals(emptyList<String>(), start(emptyList(), true).devnetPeers(unexpected))
        for (found in listOf(null, emptyList<String>())) {
            assertRefused("the devnet's quorum service lists no active masternode to connect SPV to") { start(emptyList(), false).devnetPeers { found } }
        }
    }

    @Test
    fun `should not start SPV when it was stopped during the peer lookup`() = runBlocking<Unit> {
        val starts = PendingSpvStarts()
        val calls = mutableListOf<String>()
        starts.stop { calls += "earlier stop" }
        try {
            starts.startAfter(lookup = { starts.stop { calls += "stop" } }, start = { calls += "start" })
            fail("expected a refusal")
        } catch (error: BridgeException) {
            assertTrue(error.message.orEmpty().startsWith("SPV was stopped while the devnet's peers were looked up"))
        }
        assertEquals(listOf("earlier stop", "stop"), calls)

        // A stop before the start does not count against it.
        starts.startAfter(lookup = { "peers" }, start = { calls += "start with $it" })
        assertEquals("start with peers", calls.last())
    }

    /** Past the lookup a stop must not return first, or SPV would come up after it. */
    @Test
    fun `should make a stop wait for a start that is past its peer lookup`() = runBlocking<Unit> {
        val starts = PendingSpvStarts()
        val calls = mutableListOf<String>()
        var stopping: Job? = null
        starts.startAfter(lookup = {}, start = {
            stopping = launch { starts.stop { calls += "stop" } }
            repeat(10) { yield() }
            calls += "started"
        })
        stopping?.join()
        assertEquals(listOf("started", "stop"), calls)
    }

    @Test
    fun `should refuse every bad startSpv field by name`() {
        fun config(vararg overrides: Any?): JavaOnlyMap {
            val values = linkedMapOf<String, Any?>(
                "dataDir" to "/data/spv",
                "peers" to JavaOnlyArray.of("192.0.2.1:19999"),
                "restrictToConfiguredPeers" to true,
            )
            for (index in overrides.indices step 2) {
                values[overrides[index] as String] = overrides[index + 1]
            }
            return JavaOnlyMap.of(*values.flatMap { listOf(it.key, it.value) }.toTypedArray())
        }

        assertRefused("config is missing") { SpvStart.of(null) }
        assertRefused("config.dataDir is missing") { SpvStart.of(config("dataDir", null)) }
        assertRefused("config.dataDir must be a string") { SpvStart.of(config("dataDir", 1.0)) }
        assertRefused("config.peers is missing") { SpvStart.of(config("peers", null)) }
        assertRefused("config.peers must be an array") { SpvStart.of(config("peers", "192.0.2.1:19999")) }
        assertRefused("config.peers[1] must be a string") {
            SpvStart.of(config("peers", JavaOnlyArray.of("192.0.2.1:19999", 19999.0)))
        }
        assertRefused("config.restrictToConfiguredPeers is missing") {
            SpvStart.of(config("restrictToConfiguredPeers", null))
        }
        assertRefused("config.restrictToConfiguredPeers must be a boolean") {
            SpvStart.of(config("restrictToConfiguredPeers", 1.0))
        }
        assertRefused("config.userAgent must be a string") { SpvStart.of(config("userAgent", false)) }
        assertRefused("config.startFromHeight must be a whole number") {
            SpvStart.of(config("startFromHeight", -1.0))
        }
    }

    @Test
    fun `should accept only the two signing key names`() {
        assertEquals(MasternodeWithdrawalSigningKey.OWNER, SyncArgs.signingKey("owner", "args.signingKey"))
        assertEquals(MasternodeWithdrawalSigningKey.TRANSFER, SyncArgs.signingKey("transfer", "args.signingKey"))
        assertRefused("args.signingKey must be 'owner' or 'transfer'") { SyncArgs.signingKey("voting", "args.signingKey") }
        assertEquals("owner", SyncResults.signingKeyName(MasternodeWithdrawalSigningKey.OWNER))
        assertEquals("transfer", SyncResults.signingKeyName(MasternodeWithdrawalSigningKey.TRANSFER))
    }

    @Test
    fun `should convert a masternode field for field with the iOS names`() {
        val node = PlatformMasternode(
            proTxHash = ByteArray(32) { 0x12 },
            hasRegistration = true,
            registrationHeight = 4_294_967_295,
            orderIndex = 1,
            typeIndex = 2,
            isEvonode = true,
            revoked = false,
            revocationReason = 0,
            status = 0,
            txCount = 3,
            collateralTxid = ByteArray(32) { it.toByte() },
            collateralVout = 1,
            ownerKeyHash = ByteArray(20) { 0x78 },
            votingKeyHash = null,
            serviceAddress = "192.0.2.7:19999",
            platformHttpPort = 1443,
            ownerAddress = "yOwner",
            votingAddress = null,
            operatorPublicKey = null,
            platformNodeId = ByteArray(20) { 0xbc.toByte() },
            payoutAddress = null,
            operatorPseudoAddress = null,
            platformNodeAddress = "yPlatform",
            operatorInWallet = true,
            operatorAccountType = 10,
            operatorKeyIndex = 0,
            platformInWallet = false,
            platformAccountType = 11,
            platformKeyIndex = 0,
            platformOwnershipChecked = true,
            source = MasternodeSource.TRACKED,
            label = "mine",
        )
        val row = SyncResults.masternode(node)
        assertEquals("12".repeat(32), row["proTxHash"])
        assertEquals(4_294_967_295.0, row["registrationHeight"])
        // The collateral txid, stored in wire order, is written in display
        // order; the proTxHash keeps the wire order the voting calls take.
        assertEquals((31 downTo 0).joinToString("") { "%02x".format(it) }, row["collateralTxid"])
        assertEquals(1.0, row["collateralVout"])
        assertEquals("78".repeat(20), row["ownerKeyHash"])
        assertEquals(1443.0, row["platformHTTPPort"])
        assertEquals("bc".repeat(20), row["platformNodeId"])
        assertEquals("tracked", row["source"])
        assertEquals("mine", row["label"])
        // Every field of `NativeMasternode`, none more.
        assertEquals(32, row.size)
    }

    @Test
    fun `should convert the withdrawal keys with the SDK's derived fields`() {
        assertEquals(
            mapOf(
                "ownerKeyIndex" to 3.0,
                "transferKeyInWallet" to true,
                "payoutAddress" to "yPayout",
                "canWithdraw" to true,
                "canChooseDestination" to true,
                "preferredSigningKey" to "transfer",
            ),
            SyncResults.withdrawalKeys(MasternodeWithdrawalKeys(3, true, "yPayout")),
        )
        assertEquals(
            mapOf(
                "ownerKeyIndex" to null,
                "transferKeyInWallet" to false,
                "payoutAddress" to null,
                "canWithdraw" to false,
                "canChooseDestination" to false,
                "preferredSigningKey" to null,
            ),
            SyncResults.withdrawalKeys(MasternodeWithdrawalKeys(null, false, null)),
        )
    }

    private fun assertRefused(expected: String, block: () -> Unit) {
        try {
            block()
            fail("expected a refusal: $expected")
        } catch (error: BridgeException) {
            assertTrue("${error.message} should start with $expected", error.message.orEmpty().startsWith(expected))
        }
    }
}
