package org.dashfoundation.example.ui.wallet

import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.wallet.ShieldedShieldPreflight
import org.dashfoundation.example.testing.nativeWalletError
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** What Send says about a shield from the Platform balance: Rust's figures, compared to the amount. */
class PlatformShieldQuoteTest {

    private fun quote(canShield: Boolean, max: Long, reason: String? = null) = PlatformShieldQuote.Known(
        ShieldedShieldPreflight(
            canShield = canShield,
            accountBalanceCredits = 1_000,
            usableBalanceCredits = 900,
            feeReserveCredits = 100,
            maxShieldableCredits = max,
            reason = reason,
        ),
    )

    @Test
    fun `should allow every amount up to Rust's maximum`() {
        assertNull(quote(true, 800).refusal(null))
        assertNull(quote(true, 800).refusal(800))
        assertTrue(quote(true, 100_000_000_000).refusal(100_000_000_001)!!.contains("1 DASH"))
    }

    @Test
    fun `should show Rust's reason when the account cannot shield`() {
        assertEquals("too little", quote(false, 0, "too little").refusal(1))
        assertEquals("too little", quote(false, 0, "too little").refusal(null))
        assertTrue(quote(false, 0).refusal(1)!!.isNotEmpty())
    }

    @Test
    fun `should refuse while the preflight gave no answer`() {
        assertTrue(PlatformShieldQuote.Failed("offline").refusal(1)!!.contains("offline"))
    }

    @Test
    fun `should name both fees and that nothing was sent`() {
        val refused = nativeWalletError(
            116,
            """{"feeCredits":300000000000,"maxFeeCredits":200000000000}""",
            PaymentDelivery.NOT_SENT,
        )
        val text = feeAboveLimitText(refused as DashSdkError.PlatformWallet.AddressFeeAboveLimit)
        assertTrue(text, text.contains("3 DASH") && text.contains("2 DASH") && text.contains("Nothing was sent."))
    }
}
