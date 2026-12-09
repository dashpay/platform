package org.dashfoundation.dashsdk.wallet

import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.runBlocking
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.config.SdkConfig
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.ffi.NativeLoader
import org.dashfoundation.dashsdk.ffi.WalletManagerNative
import org.dashfoundation.dashsdk.persistence.DashDatabase
import org.dashfoundation.dashsdk.security.WalletStorage
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith

/**
 * Binding and consumer coverage for `coreWalletPooledSpendableBalance` and
 * `coreWalletPooledMaxSendable`.
 *
 * The binding half pins the Kotlin declarations to the JNI symbols and
 * descriptors (a mismatch is `UnsatisfiedLinkError` here, not in
 * production) and each trampoline rejection to raw code 1. A well-formed
 * call on a dead handle must fail inside the FFI instead, in the
 * platform-wallet code range. The messages double as argument-order pins.
 *
 * The consumer half drives the public [ManagedCoreWallet] methods on an
 * unfunded offline wallet: both answers are 0, a missing account and
 * negative arguments surface as typed [DashSdkError]s. That a funded
 * `pooledMaxSendable()` amount builds at the default rate, the input cap and
 * the dust floor are covered by the Rust `pooled_max_sendable_*` tests in
 * `rs-platform-wallet/src/wallet/core/transaction.rs`.
 */
@RunWith(AndroidJUnit4::class)
class CoreWalletPooledMaxSendableBindingTest {

    private val testMnemonic =
        "abandon abandon abandon abandon abandon abandon abandon abandon " +
            "abandon abandon abandon about"

    private fun balanceThrows(handle: Long, accountType: Int, accountIndex: Int): DashSDKException {
        NativeLoader.ensureLoaded()
        return assertThrows(DashSDKException::class.java) {
            WalletManagerNative.coreWalletPooledSpendableBalance(handle, accountType, accountIndex)
        }
    }

    private fun maxThrows(
        handle: Long,
        accountType: Int,
        accountIndex: Int,
        feeRate: Long,
    ): DashSDKException {
        NativeLoader.ensureLoaded()
        return assertThrows(DashSDKException::class.java) {
            WalletManagerNative.coreWalletPooledMaxSendable(handle, accountType, accountIndex, feeRate)
        }
    }

    private fun assertBoundary(e: DashSDKException, branch: String) {
        assertEquals("JNI-side rejection carries raw code 1", 1, e.code)
        assertTrue("must name $branch, got: ${e.message}", e.message.orEmpty().contains(branch))
    }

    @Test
    fun shouldRejectAnUnknownAccountTypeBeforeTheFfi() {
        assertBoundary(balanceThrows(0L, accountType = 42, accountIndex = 0), "accountType")
        assertBoundary(maxThrows(0L, accountType = 42, accountIndex = 0, feeRate = 0), "accountType")
    }

    @Test
    fun shouldRejectANegativeAccountIndexBeforeTheFfi() {
        assertBoundary(balanceThrows(0L, accountType = 3, accountIndex = -1), "accountIndex")
        assertBoundary(maxThrows(0L, accountType = 3, accountIndex = -1, feeRate = 0), "accountIndex")
    }

    @Test
    fun shouldRejectANegativeFeeRateBeforeTheFfi() {
        assertBoundary(maxThrows(0L, accountType = 3, accountIndex = 0, feeRate = -1), "feeRateSatPerKb")
    }

    @Test
    fun shouldReachTheFfiInvalidHandlePathForEveryAccountType() {
        // 0 BIP44, 1 BIP32, 2 CoinJoin, 3 AllSpendable: every arm passes the
        // boundary, and handle 0 is never a live core wallet.
        for (accountType in intArrayOf(0, 1, 2, 3)) {
            for (e in listOf(
                balanceThrows(0L, accountType, accountIndex = 0),
                maxThrows(0L, accountType, accountIndex = 0, feeRate = 0),
            )) {
                assertTrue(
                    "type $accountType must fail inside the FFI (code >= " +
                        "${DashSdkError.PLATFORM_WALLET_CODE_OFFSET}), got ${e.code}: ${e.message}",
                    e.code >= DashSdkError.PLATFORM_WALLET_CODE_OFFSET,
                )
            }
        }
    }

    /** Runs [block] on the Core wallet of a fresh, unfunded, offline testnet wallet. */
    private fun withUnfundedCoreWallet(block: (ManagedCoreWallet) -> Unit) = runBlocking {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val db = DashDatabase.createInMemory(context)
        val sdk = Sdk.create(SdkConfig(network = Network.TESTNET))
        try {
            PlatformWalletManager(sdk, Network.TESTNET, db, WalletStorage(context)).use { manager ->
                val created = manager.createWallet(
                    mnemonic = testMnemonic,
                    name = "pooled-max",
                    createDefaultAccounts = true,
                )
                val wallet = manager.wallet(forWalletId = created.walletId)
                assertNotNull("created wallet is addressable", wallet)
                wallet!!.coreWallet().use(block)
            }
        } finally {
            runCatching { db.close() }
            runCatching { sdk.close() }
        }
    }

    @Test
    fun shouldReportZeroForAnUnfundedWalletThroughThePublicApi() = withUnfundedCoreWallet { core ->
        assertEquals(0L, core.pooledSpendableBalance())
        assertEquals(0L, core.pooledMaxSendable())
        assertEquals(
            0L,
            core.pooledMaxSendable(feeRateSatPerKb = CoreTransactionBuilder.defaultFeeRateSatPerKb),
        )
        assertEquals(0L, core.pooledSpendableBalance(CoreTransactionBuilder.AccountType.BIP44))
    }

    @Test
    fun shouldMapAMissingAccountToATypedPlatformWalletError() = withUnfundedCoreWallet { core ->
        // A single named account is resolved strictly in Rust: BIP44 index 9
        // was never created, so both reads must fail, and the failure must
        // reach the caller mapped (not as a raw DashSDKException or a 0).
        val bip44 = CoreTransactionBuilder.AccountType.BIP44
        for ((name, call) in listOf<Pair<String, () -> Long>>(
            "pooledSpendableBalance" to { core.pooledSpendableBalance(bip44, accountIndex = 9) },
            "pooledMaxSendable" to { core.pooledMaxSendable(bip44, accountIndex = 9) },
        )) {
            val error = runCatching { call() }.exceptionOrNull()
            assertTrue(
                "$name on a missing account must throw DashSdkError.PlatformWallet, got: $error",
                error is DashSdkError.PlatformWallet,
            )
        }
    }

    @Test
    fun shouldMapNegativeArgumentsToInvalidParameter() = withUnfundedCoreWallet { core ->
        for ((name, call) in listOf<Pair<String, () -> Long>>(
            "pooledSpendableBalance(accountIndex = -1)" to { core.pooledSpendableBalance(accountIndex = -1) },
            "pooledMaxSendable(accountIndex = -1)" to { core.pooledMaxSendable(accountIndex = -1) },
            "pooledMaxSendable(feeRateSatPerKb = -1)" to { core.pooledMaxSendable(feeRateSatPerKb = -1) },
        )) {
            val error = runCatching { call() }.exceptionOrNull()
            assertTrue(
                "$name must throw DashSdkError.InvalidParameter, got: $error",
                error is DashSdkError.InvalidParameter,
            )
        }
    }
}
