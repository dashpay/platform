package org.dashfoundation.dashsdk.wallet

import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.runBlocking
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.config.SdkConfig
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.persistence.DashDatabase
import org.dashfoundation.dashsdk.security.WalletStorage
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith

/**
 * The pending-operation exports through the real native library: the three
 * JNI symbols resolve, their arguments reach Rust, and Rust's refusal comes
 * back typed. Offline, as [WalletManagerRoundTripTest]: nothing is sent.
 */
@RunWith(AndroidJUnit4::class)
class PendingOperationsFfiTest {

    // BIP39 English test vector (all-zero entropy).
    private val testMnemonic =
        "abandon abandon abandon abandon abandon abandon abandon abandon " +
            "abandon abandon abandon about"

    private lateinit var db: DashDatabase
    private lateinit var walletStorage: WalletStorage
    private lateinit var sdk: Sdk

    @Before
    fun setUp() = runBlocking {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        db = DashDatabase.createInMemory(context)
        walletStorage = WalletStorage(context)
        sdk = Sdk.create(SdkConfig(network = Network.TESTNET))
    }

    @After
    fun tearDown() {
        runCatching { db.close() }
        runCatching { sdk.close() }
    }

    @Test
    fun shouldListNoPendingOperationsAndReportTheStoreOfANewWallet() = runBlocking {
        PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { manager ->
            val walletId = manager.createWallet(
                mnemonic = testMnemonic,
                name = "pending-operations",
                createDefaultAccounts = true,
            ).walletId

            // The manager is created without a store of the host's.
            assertEquals(PendingOperationStoreStatus.IN_MEMORY, manager.pendingOperationStoreStatus())
            assertEquals(emptyList<PendingOperation>(), manager.pendingOperations(walletId))
            assertNull(manager.lastResolvedPendingOperation.value)
        }
    }

    @Test
    fun shouldTypeRustsRefusalToGiveUpOnAnOperationItDoesNotHold() = runBlocking {
        PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { manager ->
            val walletId = manager.createWallet(
                mnemonic = testMnemonic,
                name = "pending-operations-abandon",
                createDefaultAccounts = true,
            ).walletId

            for (acknowledged in listOf(false, true)) {
                try {
                    manager.abandonPendingOperation(
                        walletId = walletId,
                        operationId = ByteArray(16) { 7 },
                        acknowledgingPossibleExecution = acknowledged,
                    )
                    fail("Rust takes no give-up on an operation it does not hold")
                } catch (e: DashSdkError.PlatformWallet.PendingOperationNotAbandoned) {
                    assertTrue(e.message.orEmpty().isNotEmpty())
                }
            }
            assertEquals(emptyList<PendingOperation>(), manager.pendingOperations(walletId))
        }
    }
}
