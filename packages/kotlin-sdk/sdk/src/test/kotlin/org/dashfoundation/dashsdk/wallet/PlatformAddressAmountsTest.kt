package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * Decoding of the amount preflight `rs-unified-sdk-jni/src/platform_address_amounts.rs`
 * returns, and the typed error of an amount outside the range.
 */
@RunWith(RobolectricTestRunner::class)
class PlatformAddressAmountsTest {

    @Test
    fun shouldDecodeAWithdrawableAmountWithItsFeeAndRange() {
        val preflight = WithdrawalAmountPreflight.decode(
            """{"canWithdraw":true,"amount":500,"estimatedFee":20,"inputCount":2,
               "minWithdrawable":100,"maxWithdrawable":900,"reason":null}""",
        )
        assertTrue(preflight.canWithdraw)
        assertEquals(500L, preflight.amount)
        assertEquals(20L, preflight.estimatedFee)
        assertEquals(2L, preflight.inputCount)
        assertEquals(100L, preflight.minWithdrawable)
        assertEquals(900L, preflight.maxWithdrawable)
        assertNull(preflight.reason)
    }

    @Test
    fun shouldDecodeAnAmountOutsideTheRangeWithRustsReasonAndUnknownBounds() {
        val preflight = WithdrawalAmountPreflight.decode(
            """{"canWithdraw":false,"amount":0,"estimatedFee":0,"inputCount":0,
               "minWithdrawable":null,"maxWithdrawable":7,"reason":"more than the account holds"}""",
        )
        assertFalse(preflight.canWithdraw)
        assertNull(preflight.minWithdrawable)
        assertEquals(7L, preflight.maxWithdrawable)
        assertEquals("more than the account holds", preflight.reason)
    }

    @Test
    fun shouldTypeAnAmountOutsideTheRangeAsWithdrawalAmountOutOfRange() {
        val native = DashSDKException(
            DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 92,
            "the amount is below the minimum withdrawal",
        )
        val mapped = DashSdkError.fromNative(native)
        assertTrue("$mapped", mapped is DashSdkError.PlatformWallet.WithdrawalAmountOutOfRange)
        assertEquals(native.message, mapped.message)
    }
}
