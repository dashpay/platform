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
import org.dashfoundation.dashsdk.persistence.DashDatabase
import org.dashfoundation.dashsdk.security.WalletStorage
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith

/**
 * Binding-level coverage for `FundingNative.sendShieldedTipWithPlan`, with
 * the no-wallet discipline of [ShieldedSpendPlanBindingTest]: the export
 * links with the descriptor Kotlin declares (a mismatch is an
 * `UnsatisfiedLinkError`), it keeps the plain tip's boundary checks, it
 * refuses a digest that is not 32 bytes with raw code 1 naming
 * `planDigest`, and a well-formed call reaches the FFI's `_with_plan`
 * export. No network, no wallet, no funds.
 */
@RunWith(AndroidJUnit4::class)
class ShieldedTipWithPlanBindingTest {

    private companion object {
        const val DEAD_HANDLE = 0L
        const val NO_RESOLVER = 0L

        /** `ErrorNullPointer`, shifted into the Kotlin range. */
        const val NULL_POINTER = DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 3

        val ID = ByteArray(32) { 1 }
        val ADDRESS = ByteArray(43) { 2 }
        val DIGEST = ByteArray(32) { 9 }
    }

    @Before
    fun load() {
        NativeLoader.ensureLoaded()
    }

    private fun send(
        sourceIdentityId: ByteArray? = null,
        sourceAccount: Int = 0,
        expectedAddress: ByteArray = ADDRESS,
        amount: Long = 1_000L,
        digest: ByteArray = DIGEST,
    ): DashSDKException = assertThrows(DashSDKException::class.java) {
        FundingNative.sendShieldedTipWithPlan(
            DEAD_HANDLE,
            ID,
            NO_RESOLVER,
            sourceIdentityId,
            sourceAccount,
            "alice",
            ID,
            expectedAddress,
            null,
            amount,
            null,
            digest,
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
    fun shouldRejectAMisSizedPlanDigestBeforeTheFfi() {
        assertJniRejection(send(digest = ByteArray(31)), "planDigest")
        assertJniRejection(send(digest = ByteArray(33)), "planDigest")
    }

    @Test
    fun shouldKeepThePlainTipChecks() {
        assertJniRejection(send(amount = -1L), "amount")
        assertJniRejection(send(sourceAccount = -1), "sourceAccount")
        assertJniRejection(send(sourceIdentityId = ByteArray(31)), "sourceIdentityId")
        assertJniRejection(send(expectedAddress = ByteArray(42)), "expectedAddress")
    }

    @Test
    fun shouldReachTheFfiForAWellFormedCall() {
        // The FFI's first check after the digest is the resolver pointer.
        val e = send()
        assertEquals("well-formed: ${e.message}", NULL_POINTER, e.code)
        assertTrue(
            "must name the resolver, got: ${e.message}",
            e.message.orEmpty().contains("mnemonic_resolver_handle"),
        )
    }

    /**
     * Only the plan native reads a digest, and it refuses one that is not 32
     * bytes before any FFI call, so that refusal shows the public overload
     * takes the plan call and hands it the plan's digest.
     */
    @Test
    fun shouldSendThePlanDigestOfThePublicOverload(): Unit = runBlocking {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val db = DashDatabase.createInMemory(context)
        val sdk = Sdk.create(SdkConfig(network = Network.TESTNET))
        try {
            PlatformWalletManager(sdk, Network.TESTNET, db, WalletStorage(context)).use { manager ->
                val amount = 1_000L
                val refused = runCatching {
                    manager.sendShieldedTip(
                        walletId = ID,
                        source = ShieldedTipSource.Account(0),
                        username = "alice",
                        expectedRecipient = ShieldedTipRecipient(ID, ADDRESS),
                        amount = amount,
                        plan = ShieldedSpendPlan(
                            kind = ShieldedSpendKind.Transfer,
                            coreFeePerByte = 0,
                            amount = amount,
                            recipientAmount = amount,
                            fee = 1L,
                            totalInput = amount + 1L,
                            totalDebited = amount + 1L,
                            noteCount = 1,
                            digest = ByteArray(31),
                        ),
                    )
                }.exceptionOrNull()
                assertTrue(
                    "the overload must be refused for its plan digest, got: $refused",
                    refused is DashSdkError && refused.message.orEmpty().contains("planDigest"),
                )
            }
        } finally {
            runCatching { db.close() }
            runCatching { sdk.close() }
        }
    }
}
