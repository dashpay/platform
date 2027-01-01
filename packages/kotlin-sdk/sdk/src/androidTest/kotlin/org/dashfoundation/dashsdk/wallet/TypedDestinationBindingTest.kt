package org.dashfoundation.dashsdk.wallet

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.ffi.AssetLockBuiltBridge
import org.dashfoundation.dashsdk.ffi.CreditsNative
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.ffi.NativeLoader
import org.dashfoundation.dashsdk.ffi.WalletManagerNative
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith

/**
 * Binding-level coverage for the JNI exports that pay typed Platform-address
 * destinations (`walletPlatformAddressTransferTyped`, the four
 * `wallet*FundFromAssetLock*Typed`, `transferCreditsToAddressesTyped`), with
 * the no-wallet discipline of [FundFromAssetLockBindingTest]: a symbol or
 * descriptor mismatch surfaces here as `UnsatisfiedLinkError`, a malformed
 * row frame is refused by JNI (raw code 1), and a well-formed frame crosses
 * into the FFI with the dead handle 0 and fails there. The rows carry a
 * 33-byte P2PQKH destination, so the frame is pinned to carry the length.
 */
@RunWith(AndroidJUnit4::class)
class TypedDestinationBindingTest {

    private val p2pqkh = PlatformAddressDestination(byteArrayOf(0x02) + ByteArray(32) { 0x33 })
    private val p2pkh = PlatformAddressDestination(byteArrayOf(0x00) + ByteArray(20) { 0x11 })

    private val creditBlob = encodeDestinationCredits(
        listOf(PlatformAddressDestinationCredit(p2pqkh, 500L)),
    )
    private val fundingBlob = encodeDestinationFundings(
        listOf(
            PlatformAddressDestinationFunding(p2pqkh, 500L),
            PlatformAddressDestinationFunding(p2pkh, null),
        ),
    )

    @Before
    fun loadNative() = NativeLoader.ensureLoaded()

    private fun assertJniRejection(e: DashSDKException, branch: String) {
        assertEquals("JNI-side rejection carries raw code 1: ${e.message}", 1, e.code)
        assertTrue(
            "the rejection must name the $branch branch, got: ${e.message}",
            e.message.orEmpty().startsWith(branch),
        )
    }

    private fun assertReachedFfi(e: DashSDKException) {
        assertTrue(
            "must fail inside the FFI (code >= ${DashSdkError.PLATFORM_WALLET_CODE_OFFSET}), " +
                "got ${e.code}: ${e.message}",
            e.code >= DashSdkError.PLATFORM_WALLET_CODE_OFFSET,
        )
    }

    private fun fundingCalls(blob: ByteArray): List<() -> Unit> = listOf(
        { WalletManagerNative.walletFundFromAssetLockTyped(0L, 100_000L, false, 0L, 0, 0, blob, 0L, 0L, null) },
        {
            WalletManagerNative.walletResumeFundFromAssetLockTyped(
                0L, ByteArray(32), 0, 0, blob, 0L, 0L,
                null,
            )
        },
        {
            WalletManagerNative.walletFundFromAssetLockExternalTyped(
                0L, 100_000L, false, 0L, 0, 0, blob, 0L, 0L, AssetLockBuiltBridge { },
            )
        },
        {
            WalletManagerNative.walletResumeFundFromAssetLockExternalTyped(
                0L, ByteArray(32), 0, 0, blob, 0L, 0L,
            )
        },
    )

    @Test
    fun shouldReachTheFfiWithWellFormedTypedRows() {
        assertReachedFfi(
            assertThrows(DashSDKException::class.java) {
                WalletManagerNative.walletPlatformAddressTransferTyped(0L, 0, creditBlob, 0L)
            },
        )
        assertReachedFfi(
            assertThrows(DashSDKException::class.java) {
                CreditsNative.transferCreditsToAddressesTyped(0L, ByteArray(32), creditBlob, 0L, null)
            },
        )
        for (call in fundingCalls(fundingBlob)) {
            assertReachedFfi(assertThrows(DashSDKException::class.java) { call() })
        }
    }

    @Test
    fun shouldRefuseATruncatedTypedFrameBeforeTheFfi() {
        // The row's length byte says 33, so cutting the last address byte
        // leaves a frame that does not hold its row.
        val truncatedCredits = creditBlob.copyOfRange(0, 4 + 1 + 32)
        assertJniRejection(
            assertThrows(DashSDKException::class.java) {
                WalletManagerNative.walletPlatformAddressTransferTyped(0L, 0, truncatedCredits, 0L)
            },
            "outputs blob",
        )
        assertJniRejection(
            assertThrows(DashSDKException::class.java) {
                CreditsNative.transferCreditsToAddressesTyped(0L, ByteArray(32), truncatedCredits, 0L, null)
            },
            "outputsBlob",
        )
        val truncatedFundings = fundingBlob.copyOfRange(0, fundingBlob.size - 1)
        for (call in fundingCalls(truncatedFundings)) {
            assertJniRejection(assertThrows(DashSDKException::class.java) { call() }, "recipients blob")
        }
    }
}
