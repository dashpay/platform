package org.dashfoundation.example.ui.components

import org.dashfoundation.dashsdk.wallet.WithdrawalPayout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/**
 * What the withdrawal forms say about the Core fee and about what arrives
 * (← `WithdrawalPayoutTextTests.swift`). The amounts are those of protocol
 * version 16 at 144 duffs per byte.
 */
class WithdrawalPayoutTextTest {
    private val coreFee = 27_360_000L
    private val minimum = 28_360_000L

    private fun payout(credits: Long) = WithdrawalPayout(coreFee, payout = credits, minimum = minimum)

    @Test
    fun `should name both amounts of the smallest withdrawal`() {
        assertNull(WithdrawalPayoutText.problem(minimum, payout(1_000_000L)))
        assertEquals(
            "Withdrawal submitted. Withdrawn: 0.0002836 DASH. Core fee: 0.0002736 DASH. " +
                "Arrives at the address: 0.00001 DASH.",
            WithdrawalPayoutText.submitted(minimum, payout(1_000_000L)),
        )
    }

    @Test
    fun `should name both amounts of a usual withdrawal`() {
        assertNull(WithdrawalPayoutText.problem(1_000_000_000L, payout(972_640_000L)))
        assertEquals(
            "Withdrawal submitted. Withdrawn: 0.01 DASH. Core fee: 0.0002736 DASH. " +
                "Arrives at the address: 0.0097264 DASH.",
            WithdrawalPayoutText.submitted(1_000_000_000L, payout(972_640_000L)),
        )
    }

    @Test
    fun `should say that an amount is too small`() {
        // The second covers the fee, and is still below what Platform accepts.
        for ((amount, arrives) in listOf(27_000_000L to 0L, 28_000_000L to 640_000L)) {
            assertEquals(
                "The smallest withdrawal is 0.0002836 DASH. It includes the Core fee of 0.0002736 DASH.",
                WithdrawalPayoutText.problem(amount, payout(arrives)),
            )
        }
    }

    @Test
    fun `should name no fee where none comes out of the amount`() {
        val whole = WithdrawalPayout(coreFee = 0L, payout = 999_000L, minimum = 1_000_000L)
        assertEquals(
            "The smallest withdrawal is 0.00001 DASH.",
            WithdrawalPayoutText.problem(999_999L, whole),
        )
        assertNull(WithdrawalPayoutText.problem(1_000_000L, whole))
    }

    @Test
    fun `should still name the amount without a payout`() {
        assertEquals(
            "Withdrawal submitted. Withdrawn: 0.01 DASH.",
            WithdrawalPayoutText.submitted(1_000_000_000L, payout = null),
        )
    }

    @Test
    fun `should name the rate the fee is paid at`() {
        assertEquals(
            "From protocol version 14 the Core fee at 144 duffs/byte comes out of the amount.",
            WithdrawalPayoutText.coreFeeNote(144),
        )
    }
}
