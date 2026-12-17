package org.dashfoundation.example.ui.dashpay

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The create-invitation amount check: Rust's minimum, and no figure in its
 * place while it is not known. Mirrors the iOS `InvitationMinimumTests`.
 */
class InvitationMinimumTest {
    private val maximum = 26_000_000L

    @Test
    fun shouldTakeAnAmountFromRustsMinimumToTheMaximum() {
        val minimum = InvitationMinimum.Known(514_611L)
        assertNull(acceptedInvitationDuffs("0.003", minimum, maximum))
        assertNull(acceptedInvitationDuffs("0.0051461", minimum, maximum))
        assertEquals(514_611L, acceptedInvitationDuffs("0.00514611", minimum, maximum))
        assertEquals(3_000_000L, acceptedInvitationDuffs("0.03", minimum, maximum))
        assertEquals(maximum, acceptedInvitationDuffs("0.26", minimum, maximum))
        assertNull(acceptedInvitationDuffs("0.26000001", minimum, maximum))
    }

    @Test
    fun shouldTakeNoAmountWhileTheMinimumIsNotKnown() {
        for (minimum in listOf(InvitationMinimum.Loading, InvitationMinimum.Failed("offline"))) {
            assertNull(acceptedInvitationDuffs("0.03", minimum, maximum))
        }
    }

    @Test
    fun shouldNameRustsMinimumOrWhyThereIsNone() {
        assertTrue(
            invitationMinimumNote(InvitationMinimum.Known(514_611L), maximum)
                .startsWith("Between 0.00514611 and 0.26 DASH."),
        )
        assertEquals(
            "The minimum could not be read from the network (offline).",
            invitationMinimumNote(InvitationMinimum.Failed("offline."), maximum),
        )
    }
}
