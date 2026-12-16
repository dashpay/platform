package org.dashfoundation.dashsdk.wallet

import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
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
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.AssumptionViolatedException
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith

/**
 * Binding-level coverage for the shielded spend plan exports
 * (`shieldedPlanSpend` and the four `…WithPlan` spends), with the
 * no-wallet discipline of [ShieldFromIdentityToRecipientBindingTest]. A
 * mismatch between a Kotlin `external` declaration and its JNI symbol or
 * descriptor surfaces here as `UnsatisfiedLinkError`. No network, no
 * wallet, no funds.
 *
 *  - JNI marshalling checks (sign checks before the unsigned casts, the
 *    32-byte digest) throw [DashSDKException] with RAW code 1 naming the
 *    argument, before any FFI call;
 *  - a well-formed call with dead manager handle 0 reaches the FFI's handle
 *    lookup and comes back as `ErrorInvalidHandle`;
 *  - the sweep rule (amount 0 with `sweepAll`) is Rust's: a sweep with an
 *    amount is `ErrorInvalidParameter` from the FFI, checked before the
 *    handle;
 *  - through the public manager on a live, empty manager, the FFI's wallet
 *    lookup names the wallet id it received;
 *  - a successful plan's object comes from the production native
 *    construction (its descriptor and field order) through the test-only
 *    [ShieldedPlanTestHook], skipped without the `test-hooks` build.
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
    }

    @Before
    fun load() {
        NativeLoader.ensureLoaded()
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
                    DEAD_HANDLE, WALLET, NO_RESOLVER, 0, "yXaddr", 1_000L, 0, DIGEST,
                )
            },
            "coreFeePerByte",
        )
    }

    @Test
    fun shouldReachTheFfiForWellFormedPlanSpends() {
        // Every JNI check passes; the FFI's first check after the digest is
        // the resolver pointer, so a null resolver names it. That pins the
        // `_with_plan` export each call reaches and its resolver slot.
        val calls = listOf<Pair<String, () -> Unit>>(
            "transfer" to {
                FundingNative.shieldedTransferWithPlan(
                    DEAD_HANDLE, WALLET, NO_RESOLVER, 0, ByteArray(43), 1_000L, null, DIGEST,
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
        assumeTrue("the native library has no shielded support", Sdk.hasShielded())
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
