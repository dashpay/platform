package org.dashfoundation.example.ui.credits

import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.example.services.assetlock.UnfinishedLockRefusal
import org.dashfoundation.example.util.PaymentFailure
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** When the button of [TopUpIdentityFromCoreScreen] may start ([permitsTopUpSubmit]). */
class TopUpSubmitTest {

    private val lock = PaymentFailure.outPoint(ByteArray(32) { 1 }, 0)
    private val refusal = UnfinishedLockRefusal(UnfinishedLockRefusal.Payment.TOP_UP, listOf(lock))

    @Test
    fun `should start no new lock while a refusal waits for the user's decision`() {
        assertTrue(permitsTopUpSubmit(TopUpCoreMode.NEW_LOCK, 1, null, failure = null, refusal = null))
        assertFalse(permitsTopUpSubmit(TopUpCoreMode.NEW_LOCK, 1, null, failure = null, refusal = refusal))
        assertTrue(
            "resuming is a decision",
            permitsTopUpSubmit(TopUpCoreMode.EXISTING_LOCK, null, lock, failure = null, refusal = refusal),
        )
    }

    @Test
    fun `should need an amount for a new lock and a chosen lock for a resume`() {
        for (amount in listOf(null, 0L)) {
            assertFalse(permitsTopUpSubmit(TopUpCoreMode.NEW_LOCK, amount, null, failure = null, refusal = null))
        }
        assertFalse(permitsTopUpSubmit(TopUpCoreMode.EXISTING_LOCK, 1, null, failure = null, refusal = null))
    }

    @Test
    fun `should start nothing over a payment that may have gone through`() {
        val unclassified = PaymentFailure.of(DashSdkError.PlatformWallet.Generic(6, "unknown outcome", null))
        assertFalse(permitsTopUpSubmit(TopUpCoreMode.NEW_LOCK, 1, null, unclassified, refusal = null))
        assertFalse(permitsTopUpSubmit(TopUpCoreMode.EXISTING_LOCK, null, lock, unclassified, refusal = null))
    }
}
