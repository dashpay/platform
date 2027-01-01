package org.dashfoundation.example.ui.contracts.moderation

import androidx.compose.foundation.layout.Column
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import org.dashfoundation.dashsdk.moderation.ContractFeePot
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/** The claim of a fee pot is offered to the identities Rust named, and to no other. */
@RunWith(RobolectricTestRunner::class)
class FeePotClaimControlsTest {

    @get:Rule
    val compose = createComposeRule()

    private fun show(claimants: List<FeePotClaimant>, canClaim: Boolean = true, onClaim: (FeePotClaimant) -> Unit = {}) =
        compose.setContent {
            // As in the screen's form section: without a column the rows cover the button.
            Column {
                FeePotClaimControls(ContractFeePot.OWNER, claimants, { it }, canClaim, isClaiming = false, onClaim)
            }
        }

    @Test
    fun `should offer no claim when no loaded identity may claim the pot`() {
        show(emptyList())
        compose.onNodeWithTag("contractModeration.feePots.claim.owner").assertDoesNotExist()
    }

    @Test
    fun `should claim as the only claimant and show what its holding is owed`() {
        var claimed: FeePotClaimant? = null
        val only = FeePotClaimant("identity", "wallet", 7uL)
        show(listOf(only)) { claimed = it }
        compose.onNodeWithTag("contractModeration.feePots.claimant.owner").assertDoesNotExist()
        compose.onNodeWithTag("contractModeration.feePots.feeShareOwed").assertExists()
        compose.onNodeWithTag("contractModeration.feePots.claim.owner").performClick()
        compose.waitForIdle()
        assertEquals(only, claimed)
    }

    @Test
    fun `should ask which of several claimants claims and wait while another request runs`() {
        show(listOf(FeePotClaimant("a", "w"), FeePotClaimant("b", "w")), canClaim = false)
        compose.onNodeWithTag("contractModeration.feePots.claimant.owner").assertExists()
        compose.onNodeWithTag("contractModeration.feePots.claim.owner").assertIsNotEnabled()
    }
}
