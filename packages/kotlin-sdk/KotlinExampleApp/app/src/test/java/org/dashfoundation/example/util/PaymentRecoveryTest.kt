package org.dashfoundation.example.util

import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet.AssetLockBuiltOutPoint
import org.dashfoundation.example.testing.consensusRefusal
import org.dashfoundation.example.testing.nativeWalletError
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** The app's recovery policy over the native payment class; the SDK only marshals the class. */
class PaymentRecoveryTest {

    private val held: ByteArray = ByteArray(32) { 7 } + byteArrayOf(2, 0, 0, 0)

    private fun native(code: Int, delivery: Int, retryable: Boolean, lock: ByteArray? = null) =
        DashSdkError.fromNative(
            DashSDKException(
                DashSdkError.PLATFORM_WALLET_CODE_OFFSET + code,
                "detail",
                0,
                0,
                delivery,
                retryable,
                lock,
            ),
        )

    @Test
    fun shouldDecideTheRecoveryFromThePaymentClassAlone() {
        // The same code under each class: the class decides, not the type.
        assertEquals(PaymentRecovery.Retry, PaymentRecovery.of(native(6, 1, true)))
        assertEquals(PaymentRecovery.Wait, PaymentRecovery.of(native(6, 1, false)))
        assertEquals(PaymentRecovery.Reconcile, PaymentRecovery.of(native(6, 2, false)))
        assertEquals(
            PaymentRecovery.Resume(AssetLockBuiltOutPoint.fromRawBytes(held)),
            PaymentRecovery.of(native(6, 3, false, held)),
        )
        // Unknown class (4) and rs-sdk-ffi errors carry none. A network
        // error or timeout is retryable as a category (a read), yet never
        // offers a payment's retry.
        assertEquals(PaymentRecovery.Unconfirmed, PaymentRecovery.of(native(6, 4, false)))
        assertEquals(PaymentRecovery.Unconfirmed, PaymentRecovery.of(DashSdkError.Timeout("x")))
        assertEquals(PaymentRecovery.Unconfirmed, PaymentRecovery.of(DashSdkError.NetworkError("x")))
        assertEquals(PaymentRecovery.Unconfirmed, PaymentRecovery.of(IllegalStateException("x")))
    }

    @Test
    fun shouldShowTheClassSuggestionText() {
        assertEquals("Nothing was sent. You can try again.", PaymentRecovery.Retry.suggestion)
        assertEquals(
            "Nothing was sent. This request cannot go through as it is.",
            PaymentRecovery.Wait.suggestion,
        )
        listOf(
            PaymentRecovery.Wait,
            PaymentRecovery.Reconcile,
            PaymentRecovery.Resume(AssetLockBuiltOutPoint.fromRawBytes(held)),
            PaymentRecovery.Unconfirmed,
        ).forEach {
            assertFalse("$it must not invite a retry", it.suggestion.lowercase().contains("try again"))
        }
    }

    /** The code says which rule answered, not what was sent: the class keeps deciding that. */
    @Test
    fun shouldShowTheConsensusCodeWhateverTheClassIs() {
        for (delivery in listOf(PaymentDelivery.MAYBE_SENT, PaymentDelivery.NOT_SENT, null)) {
            val refusal = consensusRefusal("rule changed", 10246, delivery)
            val shown = "rule changed\n\nConsensus error code: 10246"
            assertEquals(shown, errorMessageWithCode(refusal))
            val failure = PaymentFailure.of(refusal)
            assertEquals(shown, failure.detail)
            assertTrue(failure.message.endsWith(shown))

            val withoutCode = PaymentFailure.of(nativeWalletError(99, "rule changed", delivery))
            assertEquals(withoutCode.copy(detail = shown), failure)
            assertEquals(withoutCode.holdsSlot, failure.holdsSlot)
        }
        assertEquals("boom", errorMessageWithCode(IllegalStateException("boom")))
        assertNull(errorMessageWithCode(IllegalStateException()))
        assertEquals("Consensus error code: 7", errorMessageWithCode(consensusRefusal("", 7, null)))
    }

    /** A held invitation voucher is reclaimed; every other class reads as it always does. */
    @Test
    fun shouldTellAnInvitationVoucherToBeReclaimed() {
        val resume = PaymentRecovery.Resume(AssetLockBuiltOutPoint.fromRawBytes(held))
        assertTrue(resume.invitationVoucherSuggestion.contains("Reclaim the voucher"))
        assertFalse(resume.invitationVoucherSuggestion.contains("Resume"))
        listOf(PaymentRecovery.Retry, PaymentRecovery.Wait, PaymentRecovery.Reconcile, PaymentRecovery.Unconfirmed)
            .forEach { assertEquals(it.suggestion, it.invitationVoucherSuggestion) }
    }
}
