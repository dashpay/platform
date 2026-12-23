package org.dashfoundation.example.ui.dashpay

import org.dashfoundation.dashsdk.tokens.InvitationAmountCheck
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * What the claim sheet says about an invitation's amount: the warning follows
 * Rust's check, and nothing is claimed about an amount that was not read.
 * Mirrors the iOS `InvitationAmountTests`.
 */
class InvitationAmountTest {
    private fun known(duffs: Long, mayBeTooSmall: Boolean) =
        InvitationAmount.Known(duffs, InvitationAmountCheck(696_739L, mayBeTooSmall))

    @Test
    fun shouldWarnOnlyWhenRustSaysTheInvitationMayBeTooSmall() {
        val small = known(480_000L, mayBeTooSmall = true)
        assertEquals("0.0048 DASH", invitationAmountText(small))
        val warning = invitationAmountWarning(small).orEmpty()
        assertTrue(warning, warning.contains("0.00696739 DASH"))
        assertTrue(warning, warning.contains("You can still try"))
        assertTrue(
            warning,
            warning.contains("If Platform refuses because the amount is too small, this attempt will not consume the invitation."),
        )

        assertNull(invitationAmountWarning(known(3_000_000L, mayBeTooSmall = false)))
    }

    @Test
    fun shouldNotWarnAboutAnAmountThatIsNotKnownOrChecked() {
        for (
            amount in listOf(
                InvitationAmount.Loading,
                InvitationAmount.Unavailable,
                InvitationAmount.Known(1L, null),
            )
        ) {
            assertNull(invitationAmountWarning(amount))
        }
    }

    @Test
    fun shouldNameBothAmountsOfARefusedClaim() {
        assertEquals(
            "This invitation holds 0.003 DASH, but a new identity needs 0.00465677 DASH. " +
                "This attempt did not consume the invitation. Ask the sender for a larger invitation.",
            invitationTooSmallMessage(300_000L, 465_677L),
        )
    }
}
