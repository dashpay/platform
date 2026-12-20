package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.JavaOnlyArray
import com.facebook.react.bridge.JavaOnlyMap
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
            ),
            SyncEvents.syncEvent(managerId, result),
        )
        assertEquals(
            mapOf(
                "type" to "platformAddressSyncCompleted",
                "managerId" to managerId,
                "syncUnixSeconds" to "1766000000",
                "walletCount" to 2.0,
            ),
            SyncEvents.syncEvent(managerId, WalletSyncEvent.PlatformAddressPassCompleted(1_766_000_000, 2)),
        )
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
        assertEquals("owner", SyncArgs.signingKey("owner", "args.signingKey"))
        assertEquals("transfer", SyncArgs.signingKey("transfer", "args.signingKey"))
        assertRefused("args.signingKey must be 'owner' or 'transfer'") { SyncArgs.signingKey("voting", "args.signingKey") }
    }

    @Test
    fun `should name the missing Kotlin SDK call of each call only iOS has`() {
        assertEquals(
            "masternodes is not available on Android: the Kotlin SDK has no PlatformWalletManager.masternodes",
            Unavailable.onAndroid("masternodes", "PlatformWalletManager.masternodes"),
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
