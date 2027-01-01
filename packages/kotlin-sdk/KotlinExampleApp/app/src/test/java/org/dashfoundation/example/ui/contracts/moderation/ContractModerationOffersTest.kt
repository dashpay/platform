package org.dashfoundation.example.ui.contracts.moderation

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.moderation.ContractDocumentTypeModerationOffer
import org.dashfoundation.dashsdk.moderation.ContractFeeClaimEligibility
import org.dashfoundation.dashsdk.moderation.ContractFeePot
import org.dashfoundation.dashsdk.moderation.ContractFeeShareOwed
import org.dashfoundation.dashsdk.moderation.ContractIdentityModerationOffer
import org.dashfoundation.dashsdk.moderation.ContractModerationOffer
import org.dashfoundation.dashsdk.moderation.ContractModeratorRole
import org.dashfoundation.dashsdk.moderation.ContractModeratorsPotTeam
import org.dashfoundation.dashsdk.moderation.ContractUserModerationAction
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Who the loaded wallets may moderate and claim as, merged from Rust's answers. */
class ContractModerationOffersTest {

    private fun type(name: String, restore: Boolean) = ContractDocumentTypeModerationOffer(
        documentTypeName = name, delete = true, deleteWithinSeconds = null, restore = restore,
        changeableFields = emptyList(), settledDeletion = null,
    )

    private fun identity(
        id: String,
        actions: List<ContractUserModerationAction> = emptyList(),
        types: List<ContractDocumentTypeModerationOffer> = emptyList(),
        approves: Boolean = false,
    ) = ContractIdentityModerationOffer(id, ContractModeratorRole.OWNER, actions, types, approves)

    private fun offer(vararg identities: ContractIdentityModerationOffer) =
        ContractModerationOffer("contract", ContractModeratorsPotTeam.DECLARED, identities.toList())

    @Test
    fun `should keep the other wallets' answers when one fails or is not loaded`() = runTest {
        val answers = askWallets(listOf("w1", "w2", "w3")) { wallet ->
            when (wallet) {
                "w1" -> suspend { "yes" }
                "w2" -> suspend { throw IllegalStateException("no node") }
                else -> null
            }
        }
        assertEquals(listOf("w1" to "yes"), answers.answers)
        assertEquals("no node", answers.errorText)
        assertEquals(1, answers.unloaded)
        assertEquals(2, answers.asked)
    }

    @Test
    fun `should drop the answer to a superseded question`() = runTest(UnconfinedTestDispatcher()) {
        val loader = WalletAnswersLoader<String>()
        val slow = CompletableDeferred<String>()
        launch { loader.reload(listOf("w"), { true }) { suspend { slow.await() } } }
        loader.reload(listOf("w"), { true }) { suspend { "new" } }
        slow.complete("old")
        assertEquals(listOf("w" to "new"), loader.answers?.answers)
        assertFalse(loader.isLoading)
    }

    @Test
    fun `should offer each control only to the identities Rust lists for it`() {
        val offers = ModerationOffers(
            WalletAnswers(
                listOf(
                    "w1" to offer(
                        identity("user", actions = listOf(ContractUserModerationAction.BAN)),
                        identity("docs", types = listOf(type("post", restore = true), type("note", restore = false))),
                    ),
                    "w2" to offer(identity("team", approves = true)),
                ),
                asked = 2,
            ),
        )
        assertEquals(listOf("user"), offers.userModerators.map { it.identityId })
        assertEquals(listOf("docs"), offers.documentModerators("note").map { it.identityId })
        assertEquals(listOf("docs"), offers.restorers("post").map { it.identityId })
        assertTrue(offers.restorers("note").isEmpty())
        assertEquals(listOf("team.w2"), offers.approvers.map { it.id })
        assertEquals(listOf("note", "post"), offers.documentTypeNames)
        assertFalse(offers.nobodyModerates)
    }

    @Test
    fun `should say nobody moderates only when a wallet was asked and answered`() {
        assertTrue(ModerationOffers(WalletAnswers(listOf("w" to offer()), asked = 1)).nobodyModerates)
        assertFalse(ModerationOffers(null).nobodyModerates)
        assertFalse(ModerationOffers(WalletAnswers(errors = listOf("no node"), asked = 1)).nobodyModerates)
        assertFalse(ModerationOffers(WalletAnswers(unloaded = 1)).nobodyModerates)
        assertTrue(ModerationOffers(WalletAnswers()).noLinkedWallet)
        assertFalse(ModerationOffers(WalletAnswers(unloaded = 1)).noLinkedWallet)
    }

    @Test
    fun `should list who may claim each pot and what a fee share holding is owed`() {
        val answers = WalletAnswers(
            listOf(
                "w1" to ContractFeeClaimEligibility(
                    "contract", listOf("a", "b"), listOf(ContractFeeShareOwed("a", 5uL)), listOf("a"),
                    ContractModeratorsPotTeam.DECLARED,
                ),
            ),
        )
        assertEquals(
            listOf(FeePotClaimant("a", "w1", 5uL), FeePotClaimant("b", "w1", null)),
            feePotClaimants(ContractFeePot.OWNER, answers),
        )
        assertEquals(listOf(FeePotClaimant("a", "w1", null)), feePotClaimants(ContractFeePot.MODERATORS, answers))
        assertTrue(feePotClaimants(ContractFeePot.OWNER, null).isEmpty())
        assertNull(answers.errorText)
    }
}
