package org.dashfoundation.example.ui.components

import org.dashfoundation.dashsdk.wallet.WithdrawalPayout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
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

    @Test
    fun `should name both amounts of the smallest withdrawal`() {
        val payout = WithdrawalPayout(coreFee, payout = 1_000_000L)
        assertNull(WithdrawalPayoutText.problem(minimum, payout, minimum))
        assertEquals(
            "Withdrawal submitted. Withdrawn: 0.0002836 DASH. Core fee: 0.0002736 DASH. " +
                "Arrives at the address: 0.00001 DASH.",
            WithdrawalPayoutText.submitted(minimum, payout),
        )
    }

    @Test
    fun `should name both amounts of a usual withdrawal`() {
        val payout = WithdrawalPayout(coreFee, payout = 972_640_000L)
        assertNull(WithdrawalPayoutText.problem(1_000_000_000L, payout, minimum))
        assertEquals(
            "Withdrawal submitted. Withdrawn: 0.01 DASH. Core fee: 0.0002736 DASH. " +
                "Arrives at the address: 0.0097264 DASH.",
            WithdrawalPayoutText.submitted(1_000_000_000L, payout),
        )
    }

    @Test
    fun `should say why an amount is too small`() {
        val nothing = WithdrawalPayout(coreFee, payout = 0L)
        assertEquals(
            "The smallest withdrawal is 0.0002836 DASH. It includes the Core fee of 0.0002736 DASH.",
            WithdrawalPayoutText.problem(27_000_000L, nothing, minimum),
        )
        assertEquals(
            "The amount does not cover the Core fee of 0.0002736 DASH.",
            WithdrawalPayoutText.problem(27_000_000L, nothing, minimum = null),
        )
        // Covers the fee, but leaves less than Platform pays out.
        assertNotNull(WithdrawalPayoutText.problem(minimum - 1, WithdrawalPayout(coreFee, 999_000L), minimum))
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
