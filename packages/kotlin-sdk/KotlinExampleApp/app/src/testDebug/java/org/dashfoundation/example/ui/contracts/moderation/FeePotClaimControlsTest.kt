package org.dashfoundation.example.ui.contracts.moderation

import androidx.compose.foundation.layout.Column
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.hasAnyDescendant
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import org.dashfoundation.dashsdk.moderation.ContractFeeClaimEligibility
import org.dashfoundation.dashsdk.moderation.ContractFeePot
import org.dashfoundation.dashsdk.moderation.ContractFeePotState
import org.dashfoundation.dashsdk.moderation.ContractFeePots
import org.dashfoundation.dashsdk.moderation.ContractFeeShareOwed
import org.dashfoundation.dashsdk.moderation.ContractModeratorsPotTeam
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
                FeePotClaimControls(ContractFeePot.OWNER, claimants, null, {}, { it }, canClaim, isClaiming = false, onClaim)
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

    /** Reload and the read after a claim take the pots off the screen while they run. */
    @Test
    fun `should keep the picked claimant over a reload of the same contract only`() {
        val pot = ContractFeePotState(15uL, null, null, null)
        val loaded = ModerationLoad.Loaded(ContractFeePots(owner = pot, moderators = pot))
        val eligibility = ContractFeeClaimEligibility(
            contractId = "c",
            ownerPotClaimants = listOf("a", "b"),
            feeShareOwed = listOf(ContractFeeShareOwed("a", 0uL), ContractFeeShareOwed("b", 15uL)),
            moderatorsPotClaimants = emptyList(),
            moderatorsPotTeam = ContractModeratorsPotTeam.NO_MODERATION,
        )
        var contractId by mutableStateOf("c")
        var load by mutableStateOf<ModerationLoad<ContractFeePots?>>(loaded)
        val claimed = mutableListOf<String>()
        compose.setContent {
            Column {
                FeePotRows(
                    contractId = contractId,
                    load = load,
                    answers = WalletAnswers(listOf("w" to eligibility)),
                    label = { it },
                    canClaim = true,
                    isClaiming = { false },
                    onClaim = { _, claimant -> claimed += claimant.identityId },
                )
            }
        }
        // What is shown and who claims are the same claimant's.
        fun claimShown(identityId: String, owed: String) {
            compose.waitForIdle()
            for ((tag, text) in listOf("claimant.owner" to identityId, "feeShareOwed" to owed)) {
                compose.onNode(
                    hasTestTag("contractModeration.feePots.$tag") and (hasText(text) or hasAnyDescendant(hasText(text))),
                    useUnmergedTree = true,
                ).assertExists()
            }
            compose.onNodeWithTag("contractModeration.feePots.claim.owner").performClick()
            compose.waitForIdle()
            assertEquals(identityId, claimed.last())
        }

        claimShown("a", "0")
        compose.onNodeWithTag("contractModeration.feePots.claimant.owner").performClick()
        compose.onNodeWithTag("contractModeration.feePots.claimant.owner.b.w").performClick()
        claimShown("b", "15")
        load = ModerationLoad.Loading
        compose.waitForIdle()
        compose.onNodeWithTag("contractModeration.feePots.claim.owner").assertDoesNotExist()
        load = loaded
        claimShown("b", "15")
        contractId = "other"
        claimShown("a", "0")
        assertEquals(4, claimed.size)
    }
}
