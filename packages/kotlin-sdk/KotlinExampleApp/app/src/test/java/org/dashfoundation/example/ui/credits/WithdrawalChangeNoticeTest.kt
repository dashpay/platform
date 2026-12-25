package org.dashfoundation.example.ui.credits

import org.dashfoundation.dashsdk.wallet.P2pqkhWithdrawalPreflight
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** A withdrawal goes only with the amount and the fee the user saw. */
class WithdrawalChangeNoticeTest {
    private val shown = P2pqkhWithdrawalPreflight(true, netWithdrawable = 900, estimatedFee = 100, reason = null)

    @Test
    fun `should send what was shown`() {
        assertNull(withdrawalChangeNotice(shown, shown.copy()))
    }

    @Test
    fun `should ask again when the amount or the fee changed`() {
        assertTrue(withdrawalChangeNotice(shown, shown.copy(netWithdrawable = 901))!!.contains("Nothing was sent"))
        assertTrue(withdrawalChangeNotice(shown, shown.copy(estimatedFee = 99))!!.contains("Nothing was sent"))
    }

    @Test
    fun `should say why the account can no longer withdraw`() {
        val refused = P2pqkhWithdrawalPreflight(false, 0, 0, reason = "too little")
        assertTrue(withdrawalChangeNotice(shown, refused)!!.contains("too little"))
    }
}
