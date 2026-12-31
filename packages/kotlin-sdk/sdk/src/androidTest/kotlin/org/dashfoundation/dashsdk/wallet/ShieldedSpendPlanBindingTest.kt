package org.dashfoundation.dashsdk.wallet

import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import kotlinx.coroutines.runBlocking
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.config.SdkConfig
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.ffi.FundingNative
import org.dashfoundation.dashsdk.ffi.NativeLoader
import org.dashfoundation.dashsdk.ffi.ShieldedPlanTestHook
import org.dashfoundation.dashsdk.ffi.ShieldedSpendPlanData
import org.dashfoundation.dashsdk.persistence.DashDatabase
import org.dashfoundation.dashsdk.security.WalletStorage
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.AssumptionViolatedException
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith

/**
 * Binding-level coverage for the shielded spend plan exports
 * (`shieldedPlanSpend`, `shieldedPlanWithdrawal` and the four `…WithPlan`
 * spends), like [ShieldFromIdentityToRecipientBindingTest]. A mismatch
 * between a Kotlin `external` declaration and its JNI symbol or descriptor
 * surfaces here as `UnsatisfiedLinkError`. No network and no funds; only
 * the tests of a bound wallet create one, which has no notes.
 *
 *  - JNI marshalling checks (sign checks before the unsigned casts, the
 *    32-byte digest) throw [DashSDKException] with RAW code 1 naming the
 *    argument, before any FFI call; a zero amount or rate on a plan spend
 *    passes them and is left to Rust, while the plain spends keep refusing
 *    zero;
 *  - a well-formed call with dead manager handle 0 reaches the FFI's handle
 *    lookup and comes back as `ErrorInvalidHandle`;
 *  - the sweep rule (amount 0 with `sweepAll`) is Rust's: a sweep with an
 *    amount is `ErrorInvalidParameter` from the FFI, checked before the
 *    handle;
 *  - through the public manager on a live, empty manager, the FFI's wallet
 *    lookup names the wallet id it received;
 *  - through the public manager on a bound wallet with no notes, a
 *    transfer, an unshield and a withdrawal with a stale plan are refused as
 *    a changed plan, which only a plan export does, so each overload is
 *    shown to reach its plan export with its digest;
 *  - a Core address Rust cannot use is refused by the withdrawal planner as
 *    a wallet operation error;
 *  - a successful plan's object comes from the production native
 *    construction (its descriptor and field order) through the test-only
 *    [ShieldedPlanTestHook], skipped without the `test-hooks` build.
 *
 * The suite is skipped when the native library was built without shielded
 * support (`--no-shielded`), which has none of these exports.
 */
@RunWith(AndroidJUnit4::class)
class ShieldedSpendPlanBindingTest {

    private companion object {
        const val DEAD_HANDLE = 0L
        const val NO_RESOLVER = 0L

        /** `PlatformWalletFFIResultCode` values, shifted into the Kotlin range. */
        const val INVALID_HANDLE = DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 1
        const val INVALID_PARAMETER = DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 2
        const val NULL_POINTER = DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 3

        val WALLET = ByteArray(32) { 1 }
        val DIGEST = ByteArray(32) { 9 }

        /** A testnet P2PKH address (Base58Check). */
        const val CORE_ADDRESS = "yMqShkrgjTRuReBGFpQr7FozEF1QcNBBYA"

        /** A mainnet P2PKH address (Base58Check). */
        const val MAINNET_CORE_ADDRESS = "XcCqgonFHumq5uFigy6T5EPdwxX38wbUGo"

        /** A testnet P2PKH Platform address: twenty `0x11` bytes. */
        const val PLATFORM_ADDRESS = "tdash1kqg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zy6dv7vl"

        /** Pinned so the address types a spend may pay do not move with the network. */
        const val PINNED_PROTOCOL_VERSION = 14

        // BIP39 English test vector (all-zero entropy).
        const val TEST_MNEMONIC =
            "abandon abandon abandon abandon abandon abandon abandon abandon " +
                "abandon abandon abandon about"
    }

    @Before
    fun load() {
        NativeLoader.ensureLoaded()
        assumeTrue("the native library has no shielded support", Sdk.hasShielded())
    }

    private fun throwing(block: () -> Unit): DashSDKException =
        assertThrows(DashSDKException::class.java) { block() }

    private fun plan(
        walletId: ByteArray = WALLET,
        account: Int = 0,
        kind: Int = 0,
        amount: Long = 1_000L,
        sweepAll: Boolean = false,
        coreFeePerByte: Int = 0,
    ) = throwing {
        FundingNative.shieldedPlanSpend(
            DEAD_HANDLE, walletId, account, kind, amount, sweepAll, coreFeePerByte,
        )
    }

    private fun assertJniRejection(e: DashSDKException, argument: String) {
        assertEquals("JNI-side rejection carries raw code 1: ${e.message}", 1, e.code)
        assertTrue(
            "the rejection must name $argument, got: ${e.message}",
            e.message.orEmpty().contains(argument),
        )
    }

    @Test
    fun shouldRejectNegativePlanInputsBeforeTheFfi() {
        assertJniRejection(plan(amount = -1L), "amount")
        assertJniRejection(plan(account = -1), "account")
        assertJniRejection(plan(coreFeePerByte = -1), "coreFeePerByte")
        assertJniRejection(plan(kind = 256), "kind")
        assertJniRejection(plan(walletId = ByteArray(31)), "walletId")
    }

    @Test
    fun shouldLeaveTheSweepRuleToRust() {
        // A sweep with an amount is refused by the FFI before the handle.
        val withAmount = plan(amount = 1L, sweepAll = true)
        assertEquals("sweep with amount: ${withAmount.message}", INVALID_PARAMETER, withAmount.code)
        // A well-formed sweep and an unknown kind byte: the kind is also Rust's.
        val sweep = plan(amount = 0L, sweepAll = true)
        assertEquals("sweep: ${sweep.message}", INVALID_HANDLE, sweep.code)
        val unknownKind = plan(kind = 3)
        assertEquals("kind 3: ${unknownKind.message}", INVALID_PARAMETER, unknownKind.code)
    }

    private fun planWithdrawal(
        account: Int = 0,
        toCoreAddress: String = CORE_ADDRESS,
        amount: Long = 1_000L,
        sweepAll: Boolean = false,
        coreFeePerByte: Int = 1,
    ) = throwing {
        FundingNative.shieldedPlanWithdrawal(
            DEAD_HANDLE, WALLET, account, toCoreAddress, amount, sweepAll, coreFeePerByte,
        )
    }

    @Test
    fun shouldBridgeTheDestinationAwareWithdrawalPlan() {
        assertJniRejection(planWithdrawal(amount = -1L), "amount")
        assertJniRejection(planWithdrawal(account = -1), "account")
        assertJniRejection(planWithdrawal(coreFeePerByte = -1), "coreFeePerByte")
        assertJniRejection(
            throwing {
                FundingNative.shieldedPlanWithdrawal(
                    DEAD_HANDLE, ByteArray(31), 0, CORE_ADDRESS, 1_000L, false, 1,
                )
            },
            "walletId",
        )
        // The sweep rule is Rust's, checked before the handle; a well-formed
        // plan, a sweep included, reaches the handle lookup.
        val withAmount = planWithdrawal(amount = 1L, sweepAll = true)
        assertEquals("sweep with amount: ${withAmount.message}", INVALID_PARAMETER, withAmount.code)
        val sweep = planWithdrawal(amount = 0L, sweepAll = true)
        assertEquals("sweep: ${sweep.message}", INVALID_HANDLE, sweep.code)
        val exact = planWithdrawal()
        assertEquals("exact: ${exact.message}", INVALID_HANDLE, exact.code)
    }

    @Test
    fun shouldReachTheFfiInvalidHandlePathForAWellFormedPlan() {
        for (kind in listOf(0, 1, 2, 4)) {
            val e = plan(kind = kind, coreFeePerByte = if (kind == 2) 1 else 0)
            assertEquals("kind $kind: ${e.message}", INVALID_HANDLE, e.code)
        }
    }

    @Test
    fun shouldRejectAMisSizedPlanDigestOnEverySpend() {
        for (digest in listOf(ByteArray(31), ByteArray(33))) {
            assertJniRejection(
                throwing {
                    FundingNative.shieldedTransferWithPlan(
                        DEAD_HANDLE, WALLET, NO_RESOLVER, 0, ByteArray(43), 1_000L, null, digest,
                        false,
                    )
                },
                "planDigest",
            )
            assertJniRejection(
                throwing {
                    FundingNative.shieldedUnshieldWithPlan(
                        DEAD_HANDLE, WALLET, NO_RESOLVER, 0, "tdash1x", 1_000L, digest,
                    )
                },
                "planDigest",
            )
            assertJniRejection(
                throwing {
                    FundingNative.shieldedIdentityTopUpFromPoolWithPlan(
                        DEAD_HANDLE, WALLET, NO_RESOLVER, 0, ByteArray(32), 1_000L, digest,
                    )
                },
                "planDigest",
            )
            assertJniRejection(
                throwing {
                    FundingNative.shieldedWithdrawWithPlan(
                        DEAD_HANDLE, WALLET, NO_RESOLVER, 0, "yXaddr", 1_000L, 1, digest,
                    )
                },
                "planDigest",
            )
        }
    }

    @Test
    fun shouldKeepThePlainSpendChecksOnThePlanSpends() {
        assertJniRejection(
            throwing {
                FundingNative.shieldedTransferWithPlan(
                    DEAD_HANDLE, WALLET, NO_RESOLVER, 0, ByteArray(42), 1_000L, null, DIGEST,
                    false,
                )
            },
            "recipientRaw43",
        )
        assertJniRejection(
            throwing {
                FundingNative.shieldedUnshieldWithPlan(
                    DEAD_HANDLE, WALLET, NO_RESOLVER, -1, "tdash1x", 1_000L, DIGEST,
                )
            },
            "account",
        )
        assertJniRejection(
            throwing {
                FundingNative.shieldedIdentityTopUpFromPoolWithPlan(
                    DEAD_HANDLE, WALLET, NO_RESOLVER, 0, ByteArray(32), -1L, DIGEST,
                )
            },
            "amount",
        )
        assertJniRejection(
            throwing {
                FundingNative.shieldedWithdrawWithPlan(
                    DEAD_HANDLE, WALLET, NO_RESOLVER, 0, "yXaddr", 1_000L, -1, DIGEST,
                )
            },
            "coreFeePerByte",
        )
    }

    @Test
    fun shouldLeaveAZeroAmountOrRateOnAPlanSpendToRust() {
        // The plain spends still refuse zero at the boundary.
        assertJniRejection(
            throwing {
                FundingNative.shieldedTransfer(
                    DEAD_HANDLE, WALLET, NO_RESOLVER, 0, ByteArray(43), 0L, null,
                    false,
                )
            },
            "amount",
        )
        assertJniRejection(
            throwing {
                FundingNative.shieldedWithdraw(
                    DEAD_HANDLE, WALLET, NO_RESOLVER, 0, "yXaddr", 1_000L, 0,
                    false,
                )
            },
            "coreFeePerByte",
        )
        // On the plan spends zero passes every JNI check and reaches the FFI,
        // whose first check after them is the resolver pointer.
        val calls = listOf<Pair<String, () -> Unit>>(
            "transfer, zero amount" to {
                FundingNative.shieldedTransferWithPlan(
                    DEAD_HANDLE, WALLET, NO_RESOLVER, 0, ByteArray(43), 0L, null, DIGEST,
                    false,
                )
            },
            "unshield, zero amount" to {
                FundingNative.shieldedUnshieldWithPlan(
                    DEAD_HANDLE, WALLET, NO_RESOLVER, 0, "tdash1x", 0L, DIGEST,
                )
            },
            "identity top-up, zero amount" to {
                FundingNative.shieldedIdentityTopUpFromPoolWithPlan(
                    DEAD_HANDLE, WALLET, NO_RESOLVER, 0, ByteArray(32), 0L, DIGEST,
                )
            },
            "withdraw, zero amount" to {
                FundingNative.shieldedWithdrawWithPlan(
                    DEAD_HANDLE, WALLET, NO_RESOLVER, 0, "yXaddr", 0L, 1, DIGEST,
                )
            },
            "withdraw, zero rate" to {
                FundingNative.shieldedWithdrawWithPlan(
                    DEAD_HANDLE, WALLET, NO_RESOLVER, 0, "yXaddr", 1_000L, 0, DIGEST,
                )
            },
        )
        for ((name, call) in calls) {
            val e = throwing(call)
            assertEquals("$name: ${e.message}", NULL_POINTER, e.code)
        }
    }

    @Test
    fun shouldReachTheFfiForWellFormedPlanSpends() {
        // Every JNI check passes; the FFI's first check after the digest is
        // the resolver pointer, so a null resolver names it. That shows each
        // call links and reaches an export's resolver slot; which export is
        // shown by shouldRunPlanSpendsThroughThePlanExports.
        val calls = listOf<Pair<String, () -> Unit>>(
            "transfer" to {
                FundingNative.shieldedTransferWithPlan(
                    DEAD_HANDLE, WALLET, NO_RESOLVER, 0, ByteArray(43), 1_000L, null, DIGEST,
                    false,
                )
            },
            "unshield" to {
                FundingNative.shieldedUnshieldWithPlan(
                    DEAD_HANDLE, WALLET, NO_RESOLVER, 0, "tdash1x", 1_000L, DIGEST,
                )
            },
            "identity top-up" to {
                FundingNative.shieldedIdentityTopUpFromPoolWithPlan(
                    DEAD_HANDLE, WALLET, NO_RESOLVER, 0, ByteArray(32), 1_000L, DIGEST,
                )
            },
            "withdraw" to {
                FundingNative.shieldedWithdrawWithPlan(
                    DEAD_HANDLE, WALLET, NO_RESOLVER, 0, "yXaddr", 1_000L, 1, DIGEST,
                )
            },
        )
        for ((name, call) in calls) {
            val e = throwing(call)
            assertEquals("$name: ${e.message}", NULL_POINTER, e.code)
            assertTrue(
                "$name must name the resolver, got: ${e.message}",
                e.message.orEmpty().contains("mnemonic_resolver_handle"),
            )
        }
    }

    @Test
    fun shouldForwardTheWalletIdToThePlanWalletSlot(): Unit = runBlocking {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val db = DashDatabase.createInMemory(context)
        val sdk = Sdk.create(SdkConfig(network = Network.TESTNET))
        try {
            PlatformWalletManager(sdk, Network.TESTNET, db, WalletStorage(context)).use { manager ->
                val e = assertThrows(DashSdkError::class.java) {
                    runBlocking {
                        manager.shieldedPlanSpend(
                            walletId = ByteArray(32) { 0x11 },
                            kind = ShieldedSpendKind.Transfer,
                            amount = ShieldedSpendAmount.Exact(1_000L),
                        )
                    }
                }
                val message = e.message.orEmpty()
                assertTrue(
                    "the wallet lookup must name the wallet id, got: $message",
                    message.contains("11".repeat(32)),
                )
            }
        } finally {
            runCatching { db.close() }
            runCatching { sdk.close() }
        }
    }

    @Test
    fun shouldIgnoreTheRateOfAPlanOtherThanAWithdrawal(): Unit = runBlocking {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val db = DashDatabase.createInMemory(context)
        val sdk = Sdk.create(SdkConfig(network = Network.TESTNET))
        try {
            PlatformWalletManager(sdk, Network.TESTNET, db, WalletStorage(context)).use { manager ->
                // A negative rate on a transfer plan is not refused as an
                // argument: it is sent as 0 and the call reaches the wallet
                // lookup, which names the wallet id.
                val e = assertThrows(DashSdkError::class.java) {
                    runBlocking {
                        manager.shieldedPlanSpend(
                            walletId = ByteArray(32) { 0x11 },
                            kind = ShieldedSpendKind.Transfer,
                            amount = ShieldedSpendAmount.Exact(1_000L),
                            coreFeePerByte = -5,
                        )
                    }
                }
                assertTrue(
                    "the wallet lookup must name the wallet id, got: ${e.message}",
                    e.message.orEmpty().contains("11".repeat(32)),
                )
                // A withdrawal's rate is still checked for its sign.
                assertThrows(IllegalArgumentException::class.java) {
                    runBlocking {
                        manager.shieldedPlanSpend(
                            walletId = WALLET,
                            kind = ShieldedSpendKind.Withdrawal,
                            amount = ShieldedSpendAmount.SweepAll,
                            coreFeePerByte = -1,
                        )
                    }
                }
                assertThrows(IllegalArgumentException::class.java) {
                    runBlocking {
                        manager.shieldedPlanWithdrawal(
                            walletId = WALLET,
                            toCoreAddress = CORE_ADDRESS,
                            amount = ShieldedSpendAmount.SweepAll,
                            coreFeePerByte = -1,
                        )
                    }
                }
            }
        } finally {
            runCatching { db.close() }
            runCatching { sdk.close() }
        }
    }

    @Test
    fun shouldForwardTheWalletIdToTheWithdrawalPlanWalletSlot(): Unit = runBlocking {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val db = DashDatabase.createInMemory(context)
        val sdk = Sdk.create(SdkConfig(network = Network.TESTNET))
        try {
            PlatformWalletManager(sdk, Network.TESTNET, db, WalletStorage(context)).use { manager ->
                val e = assertThrows(DashSdkError::class.java) {
                    runBlocking {
                        manager.shieldedPlanWithdrawal(
                            walletId = ByteArray(32) { 0x22 },
                            toCoreAddress = CORE_ADDRESS,
                            amount = ShieldedSpendAmount.Exact(1_000_000L),
                            coreFeePerByte = 1,
                        )
                    }
                }
                assertTrue(
                    "the wallet lookup must name the wallet id, got: ${e.message}",
                    e.message.orEmpty().contains("22".repeat(32)),
                )
            }
        } finally {
            runCatching { db.close() }
            runCatching { sdk.close() }
        }
    }

    /**
     * Runs [block] with a manager and the id of a wallet bound to its
     * shielded account 0, which has no notes. The mnemonic stays in memory:
     * the test leaves none in [WalletStorage].
     */
    private fun withBoundWallet(
        block: suspend (PlatformWalletManager, ByteArray) -> Unit,
    ): Unit = runBlocking {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val db = DashDatabase.createInMemory(context)
        val sdk = Sdk.create(
            SdkConfig(network = Network.TESTNET, platformVersion = PINNED_PROTOCOL_VERSION),
        )
        val storeDir = File(context.cacheDir, "plan-dispatch-${System.nanoTime()}")
        assertTrue(storeDir.mkdirs())
        try {
            PlatformWalletManager(sdk, Network.TESTNET, db, WalletStorage(context)).use { manager ->
                manager.configureShielded(File(storeDir, "shielded.sqlite").absolutePath)
                val walletId = manager.createWallet(
                    mnemonic = TEST_MNEMONIC,
                    name = "plan-dispatch",
                    createDefaultAccounts = true,
                    mnemonicStorage = MnemonicStorage.HOST_HELD,
                ).walletId
                manager.bindShielded(walletId, listOf(0))
                block(manager, walletId)
            }
        } finally {
            storeDir.deleteRecursively()
            runCatching { db.close() }
            runCatching { sdk.close() }
        }
    }

    private fun stalePlan(
        kind: ShieldedSpendKind,
        amount: Long,
        coreFeePerByte: Int = 0,
        digest: ByteArray = DIGEST,
    ) = ShieldedSpendPlan(
        kind = kind,
        coreFeePerByte = coreFeePerByte,
        amount = amount,
        recipientAmount = amount,
        fee = 1L,
        totalInput = amount + 1L,
        totalDebited = amount + 1L,
        noteCount = 1,
        digest = digest,
    )

    /**
     * The resolver checks above show that each plan spend links, not that
     * it reaches its plan export: both exports of a spend meet the same
     * checks before the plan is used. Here a bound wallet with no notes is
     * asked to run stale plans through the public overloads. Only a plan
     * export turns an empty selection into a changed plan; the plain
     * transfer, run the same way, reports the missing notes instead.
     * Offline: the refusal comes before anything is built or sent.
     *
     * The identity top-up is not here: both of its exports ask the network
     * for its protocol version before they look at the notes. Its overload is
     * covered by shouldSendThePlanDigestOfEveryPublicOverload.
     */
    @Test
    fun shouldRunPlanSpendsThroughThePlanExports() = withBoundWallet { manager, walletId ->
        val recipient = requireNotNull(manager.shieldedDefaultAddress(walletId)) {
            "a bound wallet has a default shielded address"
        }
        val amount = 1_000L
        // Within the protocol's withdrawal bounds, which are checked first.
        val withdrawal = 10_000_000L
        val rate = 1
        val planned = listOf<Pair<String, suspend () -> Unit>>(
            "transfer" to {
                manager.shieldedTransfer(
                    walletId, recipient, amount,
                    plan = stalePlan(ShieldedSpendKind.Transfer, amount),
                )
            },
            "unshield" to {
                manager.shieldedUnshield(
                    walletId, PLATFORM_ADDRESS, amount,
                    plan = stalePlan(ShieldedSpendKind.Unshield, amount),
                )
            },
            "withdraw" to {
                manager.shieldedWithdraw(
                    walletId, CORE_ADDRESS, withdrawal, rate,
                    plan = stalePlan(ShieldedSpendKind.Withdrawal, withdrawal, rate),
                )
            },
        )
        for ((name, spend) in planned) {
            val refused = runCatching { spend() }.exceptionOrNull()
            assertTrue(
                "$name: a stale plan on an empty wallet is a changed plan, got: $refused",
                refused is DashSdkError.PlatformWallet.ShieldedPlanChanged,
            )
        }

        val plain = runCatching {
            manager.shieldedTransfer(walletId, recipient, amount)
        }.exceptionOrNull()
        assertTrue("the plain transfer of an empty wallet fails", plain != null)
        assertFalse(
            "the plain transfer must not report a changed plan, got: $plain",
            plain is DashSdkError.PlatformWallet.ShieldedPlanChanged,
        )
    }

    /**
     * Only the `…WithPlan` natives read a digest, and they refuse one that is
     * not 32 bytes before any FFI call, so that refusal shows each public
     * overload takes the plan call and hands it the plan's digest.
     */
    @Test
    fun shouldSendThePlanDigestOfEveryPublicOverload(): Unit = runBlocking {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val db = DashDatabase.createInMemory(context)
        val sdk = Sdk.create(SdkConfig(network = Network.TESTNET))
        try {
            PlatformWalletManager(sdk, Network.TESTNET, db, WalletStorage(context)).use { manager ->
                val amount = 1_000L
                fun shortPlan(kind: ShieldedSpendKind, coreFeePerByte: Int = 0) =
                    stalePlan(kind, amount, coreFeePerByte, digest = ByteArray(31))
                val spends = listOf<Pair<String, suspend () -> Unit>>(
                    "transfer" to {
                        manager.shieldedTransfer(
                            WALLET, ByteArray(43), amount,
                            plan = shortPlan(ShieldedSpendKind.Transfer),
                        )
                    },
                    "unshield" to {
                        manager.shieldedUnshield(
                            WALLET, PLATFORM_ADDRESS, amount,
                            plan = shortPlan(ShieldedSpendKind.Unshield),
                        )
                    },
                    "identity top-up" to {
                        manager.shieldedIdentityTopUpFromPool(
                            WALLET, ByteArray(32), amount,
                            plan = shortPlan(ShieldedSpendKind.IdentityTopUp),
                        )
                    },
                    "withdraw" to {
                        manager.shieldedWithdraw(
                            WALLET, CORE_ADDRESS, amount, 1,
                            plan = shortPlan(ShieldedSpendKind.Withdrawal, coreFeePerByte = 1),
                        )
                    },
                )
                for ((name, spend) in spends) {
                    val refused = runCatching { spend() }.exceptionOrNull()
                    assertTrue(
                        "$name must be refused for its plan digest, got: $refused",
                        refused is DashSdkError && refused.message.orEmpty().contains("planDigest"),
                    )
                }
            }
        } finally {
            runCatching { db.close() }
            runCatching { sdk.close() }
        }
    }

    @Test
    fun shouldReportAnUnusableCoreAddressAsAWalletOperationError() =
        withBoundWallet { manager, walletId ->
            for (address in listOf("not an address", MAINNET_CORE_ADDRESS)) {
                val refused = runCatching {
                    manager.shieldedPlanWithdrawal(
                        walletId = walletId,
                        toCoreAddress = address,
                        amount = ShieldedSpendAmount.Exact(10_000_000L),
                        coreFeePerByte = 1,
                    )
                }.exceptionOrNull()
                assertTrue(
                    "$address: got $refused",
                    refused is DashSdkError.PlatformWallet.WalletOperation,
                )
                assertTrue(
                    "$address: the refusal must be about the address, got: ${refused?.message}",
                    refused?.message.orEmpty().contains("core address"),
                )
            }
        }

    @Test
    fun shouldRequireARateForAWithdrawalPlan(): Unit = runBlocking {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val db = DashDatabase.createInMemory(context)
        val sdk = Sdk.create(SdkConfig(network = Network.TESTNET))
        try {
            PlatformWalletManager(sdk, Network.TESTNET, db, WalletStorage(context)).use { manager ->
                assertThrows(IllegalArgumentException::class.java) {
                    runBlocking {
                        manager.shieldedPlanSpend(
                            walletId = WALLET,
                            kind = ShieldedSpendKind.Withdrawal,
                            amount = ShieldedSpendAmount.SweepAll,
                        )
                    }
                }
            }
        } finally {
            runCatching { db.close() }
            runCatching { sdk.close() }
        }
    }

    /**
     * A real plan needs spendable notes, so the tests above stop before the
     * native code builds a [ShieldedSpendPlanData]. The test hook builds one
     * through the same function the production export calls, from a plan
     * whose fields are all distinct, so a wrong constructor descriptor, a
     * swapped field or a field narrowed to an `Int` fails here. Skipped when
     * the native library was built without the `test-hooks` cargo feature
     * (`./build_android.sh --test-hooks`), unless the run passes
     * `-PrequireTestHooks=true` (as CI does): then a missing hook fails it.
     */
    @Test
    fun shouldBuildAPlanThroughTheNativeConstruction() {
        val data = try {
            ShieldedPlanTestHook.nativeShieldedSpendPlanData()
        } catch (e: UnsatisfiedLinkError) {
            val required = InstrumentationRegistry.getArguments()
                .getString("requireTestHooks")
                ?.toBoolean() == true
            if (required) {
                throw AssertionError(
                    "requireTestHooks is set but the library has no test hook; " +
                        "build with ./build_android.sh --test-hooks",
                    e,
                )
            }
            throw AssumptionViolatedException(
                "library built without the test-hooks feature; run ./build_android.sh --test-hooks",
                e,
            )
        }
        val expectedDigest = ByteArray(32) { it.toByte() }
        assertEquals(2, data.kind)
        assertEquals(7, data.coreFeePerByte)
        assertEquals(10_000_000_001L, data.amount)
        assertEquals(20_000_000_002L, data.recipientAmount)
        assertEquals(30_000_000_003L, data.fee)
        assertEquals(40_000_000_004L, data.totalInput)
        assertEquals(50_000_000_005L, data.totalDebited)
        assertEquals(6, data.noteCount)
        assertArrayEquals(expectedDigest, data.digest)

        val plan = ShieldedSpendPlan.fromNative(data)
        assertEquals(ShieldedSpendKind.Withdrawal, plan.kind)
        assertEquals(7, plan.coreFeePerByte)
        assertEquals(10_000_000_001L, plan.amount)
        assertEquals(20_000_000_002L, plan.recipientAmount)
        assertEquals(30_000_000_003L, plan.fee)
        assertEquals(40_000_000_004L, plan.totalInput)
        assertEquals(50_000_000_005L, plan.totalDebited)
        assertEquals(6, plan.noteCount)
        assertArrayEquals(expectedDigest, plan.digest)
    }
}
