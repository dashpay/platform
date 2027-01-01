package org.dashfoundation.example.ui.credits

import org.dashfoundation.dashsdk.wallet.P2pqkhWithdrawalPreflight
import org.dashfoundation.dashsdk.wallet.WithdrawalAmountPreflight
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** The amount field of a withdrawal from Platform addresses, and what asks the user again. */
class PlannedWithdrawalTest {
    private val amount = WithdrawalAmountPreflight(true, 500, 10, 2, minWithdrawable = 100, maxWithdrawable = 900, null)

    @Test
    fun `should withdraw everything with an empty field and an amount otherwise`() {
        assertEquals(WithdrawalAmountInput.Everything, WithdrawalAmountInput.of(" "))
        assertEquals(WithdrawalAmountInput.Exact(50_000_000_000L), WithdrawalAmountInput.of("0.5"))
        for (text in listOf("x", "0", "-1", "1.2.3")) {
            assertEquals(text, WithdrawalAmountInput.Invalid, WithdrawalAmountInput.of(text))
        }
    }

    @Test
    fun `should send an amount that still costs what was shown`() {
        val shown = PlannedWithdrawal.Amount(amount)
        assertNull("another range is no change", withdrawalChangeNotice(shown, PlannedWithdrawal.Amount(amount.copy(maxWithdrawable = 800))))
    }

    @Test
    fun `should ask again when the fee of an amount changed or it is refused`() {
        val shown = PlannedWithdrawal.Amount(amount)
        val dearer = PlannedWithdrawal.Amount(amount.copy(estimatedFee = 11))
        assertTrue(withdrawalChangeNotice(shown, dearer)!!.contains("Nothing was sent"))
        val refused = PlannedWithdrawal.Amount(amount.copy(canWithdraw = false, reason = "above the maximum"))
        assertTrue(withdrawalChangeNotice(shown, refused)!!.contains("above the maximum"))
    }

    @Test
    fun `should name what leaves Platform for both kinds`() {
        assertEquals(500L, PlannedWithdrawal.Amount(amount).sentToCore)
        assertEquals(900L, PlannedWithdrawal.Everything(P2pqkhWithdrawalPreflight(true, 900, 10, null)).sentToCore)
    }
}
