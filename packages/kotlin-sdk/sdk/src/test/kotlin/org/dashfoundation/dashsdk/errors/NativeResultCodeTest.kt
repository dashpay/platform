package org.dashfoundation.dashsdk.errors

import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class NativeResultCodeTest {

    /**
     * A platform-wallet code reads back as Rust numbers it, without the
     * offset the JNI bridge adds, whatever type it maps to: a dedicated type
     * (18, shielded spend unconfirmed), the top-level NotFound (7) and the
     * catch-all (85).
     */
    @Test
    fun shouldReportAPlatformWalletCodeWithoutTheJniOffset() {
        for (code in listOf(18, 7, 85)) {
            val error = DashSdkError.fromNative(
                DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + code, "wallet"),
            )
            assertEquals(
                NativeResultCode(NativeResultCode.Family.PLATFORM_WALLET, code),
                error.nativeResultCode,
            )
        }
    }

    /** An rs-sdk-ffi code reads back as it is, also one Kotlin maps to InternalError. */
    @Test
    fun shouldReportAnSdkCodeAsItIs() {
        for (code in listOf(3, 11, 99)) {
            val error = DashSdkError.fromNative(DashSDKException(code, "sdk"))
            assertEquals(NativeResultCode(NativeResultCode.Family.SDK, code), error.nativeResultCode)
        }
    }

    /**
     * Found through the cause chain, as for a copy kotlinx.coroutines'
     * stack-trace recovery makes with the original as its cause.
     */
    @Test
    fun shouldReadTheCodeOfARecoveredCopy() {
        val original = DashSdkError.fromNative(
            DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 86, "mismatch"),
        )
        val copy = DashSdkError.InternalError("mismatch", original)
        assertEquals(
            NativeResultCode(NativeResultCode.Family.PLATFORM_WALLET, 86),
            copy.nativeResultCode,
        )
    }

    /** An error Kotlin raised has no native result behind it. */
    @Test
    fun shouldHaveNoCodeForAnErrorKotlinRaised() {
        assertNull(DashSdkError.SerializationError("Unknown shielded tip recipient change 9").nativeResultCode)
    }
}
