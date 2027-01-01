package org.dashfoundation.example.ui.tokens

import org.dashfoundation.dashsdk.queries.ContractWithSerialization
import org.dashfoundation.dashsdk.tokens.TokenConfigUpdateOutcome
import org.dashfoundation.dashsdk.tokens.TokenProposedConfigChange
import org.dashfoundation.example.services.tokens.GroupActionProposal
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Who may co-sign a proposal from the co-sign screen, and a configuration update's wording. */
class CoSignEligibilityTest {

    private fun proposal(type: String, params: String) = GroupActionProposal.parse(
        """{"actionId":"a","type":"$type","proposer":"p","tokenContractPosition":0,"closed":false,"params":$params}""",
    )!!

    /** As `platform_wallet_token_pending_group_actions` writes it. */
    private val configUpdate = proposal(
        "configUpdate",
        """{"description":"Max Supply: 5000","changeItemTag":0,""" +
            """"changeItemPayloadJson":"{\"newMaxSupply\":\"5000\"}","publicNote":null}""",
    )

    private val notReplayable = proposal(
        "configUpdate",
        """{"description":"Perpetual Distribution","changeItemTag":null,"changeItemPayloadJson":null,"publicNote":null}""",
    )

    private fun eligibility(
        proposal: GroupActionProposal,
        isMember: Boolean = true,
        hasSigned: Boolean = false,
        isProposer: Boolean = false,
        signers: SignerListState = SignerListState.LOADED,
    ) = coSignEligibility(proposal, isMember, hasSigned, isProposer, signers)

    @Test
    fun `should hand a proposed configuration change back as Rust returned it`() {
        assertEquals(TokenProposedConfigChange(0, """{"newMaxSupply":"5000"}"""), configUpdate.proposedConfigChange)
        assertEquals("Config Update", configUpdate.displayLabel)
        assertEquals("Max Supply: 5000", configUpdate.summary)
        assertTrue(configUpdate.isCoSignSupported)
        // The proposal crosses a navigation route as text.
        assertEquals(
            configUpdate.proposedConfigChange,
            GroupActionProposal.parse(configUpdate.rawJson)?.proposedConfigChange,
        )

        assertNull(notReplayable.proposedConfigChange)
        assertFalse(notReplayable.isCoSignSupported)
        assertNull(proposal("mint", """{"changeItemTag":0,"changeItemPayloadJson":"{}"}""").proposedConfigChange)
    }

    @Test
    fun `should let a member who has not signed co-sign a configuration update`() {
        assertEquals(CoSignEligibility(true, "Co-sign", null), eligibility(configUpdate))
    }

    @Test
    fun `should refuse a configuration update whose signature could be a second one`() {
        assertFalse(eligibility(configUpdate, isProposer = true).canSign)
        assertFalse(eligibility(configUpdate, hasSigned = true).canSign)
        assertFalse(eligibility(configUpdate, isMember = false).canSign)
        assertEquals(
            "Checking who signed this proposal.",
            eligibility(configUpdate, signers = SignerListState.LOADING).disabledReason,
        )
        assertTrue(
            eligibility(configUpdate, signers = SignerListState.FAILED).disabledReason!!.contains("could not be loaded"),
        )
        assertTrue(eligibility(notReplayable).disabledReason!!.contains("can't be co-signed"))
    }

    @Test
    fun `should keep the other proposal types as they were`() {
        val mint = proposal("mint", """{"amount":"5"}""")
        assertTrue(eligibility(mint, signers = SignerListState.FAILED).canSign)
        assertEquals("Re-sign as proposer", eligibility(mint, isProposer = true).buttonLabel)
        assertFalse(eligibility(proposal("directPurchase", "{}")).canSign)
    }

    @Test
    fun `should say whether the signature applied the change`() {
        val applied = TokenConfigUpdateOutcome.Applied(ContractWithSerialization("{}", null))
        assertTrue(coSignedConfigNotice(TokenConfigUpdateOutcome.Pending, null).message.contains("waits for more"))
        assertTrue(coSignedConfigNotice(applied, null).message.endsWith("The change is applied."))
        val notStored = coSignedConfigNotice(TokenConfigUpdateOutcome.AppliedNotRefreshed(3, "no node"), "no node")
        assertTrue(notStored.message.contains("applied, but the updated contract could not be saved"))
        assertTrue(notStored.message.contains("no node"))
    }
}
