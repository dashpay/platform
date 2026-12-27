package org.dashfoundation.dashsdk.wallet

import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.async
import kotlinx.coroutines.flow.filterIsInstance
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.config.SdkConfig
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.persistence.DashDatabase
import org.dashfoundation.dashsdk.security.WalletStorage
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith

/**
 * Instrumented coverage for the platform-address "sync now" bindings
 * ([PlatformWalletManager.syncPlatformAddressNow],
 * [PlatformWalletManager.isPlatformAddressSyncing],
 * [PlatformWalletManager.lastPlatformAddressSyncUnixSeconds]) — ports of
 * Swift's `PlatformWalletManagerAddressSync.swift`. A JNI symbol or
 * descriptor mismatch fails here as `UnsatisfiedLinkError`.
 *
 * The manager holds no wallets, so a pass makes no network request: it
 * walks an empty wallet set, stamps the last-sync time and fires the
 * completion event, exactly as a loop pass would. Requires an
 * emulator/device (native library).
 */
@RunWith(AndroidJUnit4::class)
class PlatformAddressSyncNowBindingTest {

    private val eventWaitMs = 30_000L

    private lateinit var db: DashDatabase
    private lateinit var walletStorage: WalletStorage
    private lateinit var sdk: Sdk

    @Before
    fun setUp() = runBlocking {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        db = DashDatabase.createInMemory(context)
        walletStorage = WalletStorage(context)
        // Testnet, no overrides → offline client build (no connection made).
        sdk = Sdk.create(SdkConfig(network = Network.TESTNET))
    }

    @After
    fun tearDown() {
        runCatching { db.close() }
        runCatching { sdk.close() }
    }

    @Test
    fun shouldStampTheLastSyncTimeWithoutStartingTheLoop() = runBlocking {
        PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { manager ->
            assertEquals(
                "a fresh manager has never completed a pass",
                0L,
                manager.lastPlatformAddressSyncUnixSeconds(),
            )

            manager.syncPlatformAddressNow()

            assertTrue(
                "the pass stamps the last-sync time",
                manager.lastPlatformAddressSyncUnixSeconds() > 0L,
            )
            assertFalse(
                "no pass is in flight once syncPlatformAddressNow returns",
                manager.isPlatformAddressSyncing(),
            )
            assertFalse(
                "a manual pass must not start the background loop",
                manager.isPlatformAddressSyncRunning(),
            )
        }
    }

    @Test
    fun shouldEmitPassCompletedForAManualPass() = runBlocking {
        PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { manager ->
            // Subscribe before the pass: syncEvents has no replay.
            val completed = async(start = CoroutineStart.UNDISPATCHED) {
                manager.syncEvents
                    .filterIsInstance<WalletSyncEvent.PlatformAddressPassCompleted>()
                    .first()
            }

            val passId = manager.syncPlatformAddressNow()

            val event = withTimeout(eventWaitMs) { completed.await() }
            assertEquals("the pass walked no wallets", 0, event.walletCount)
            assertTrue("a pass that ran has an id", passId > 0L)
            assertEquals("the event carries the id sync-now returned", passId, event.passId)
            assertEquals(
                "the manager keeps the pass with its id",
                passId,
                manager.lastPlatformAddressSyncEvent.value?.passId,
            )
            assertTrue(
                "a later pass gets a later id",
                manager.syncPlatformAddressNow() > passId,
            )
            assertEquals(
                "the event carries the stamped last-sync time",
                manager.lastPlatformAddressSyncUnixSeconds(),
                event.syncUnixSeconds,
            )
        }
    }

    @Test
    fun shouldThrowDashSdkErrorAfterClose() = runBlocking {
        val manager = PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage)
        manager.close()

        val calls: List<Pair<String, suspend () -> Unit>> = listOf(
            "syncPlatformAddressNow" to { manager.syncPlatformAddressNow() },
            "isPlatformAddressSyncing" to { manager.isPlatformAddressSyncing() },
            "lastPlatformAddressSyncUnixSeconds" to {
                manager.lastPlatformAddressSyncUnixSeconds()
            },
        )
        for ((name, call) in calls) {
            try {
                call()
                fail("$name must throw after close()")
            } catch (expected: DashSdkError) {
                // The destroyed handle fails inside the FFI.
            }
        }
    }
}
