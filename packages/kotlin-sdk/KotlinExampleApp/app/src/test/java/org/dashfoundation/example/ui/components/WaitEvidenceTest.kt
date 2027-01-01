package org.dashfoundation.example.ui.components

import org.dashfoundation.dashsdk.batch.BatchResponseMetadata
import org.dashfoundation.dashsdk.batch.EntryState
import org.dashfoundation.dashsdk.batch.ProofGuarantee
import org.dashfoundation.dashsdk.batch.StateBeforeBlockVerification
import org.dashfoundation.dashsdk.batch.StateEntry
import org.dashfoundation.dashsdk.batch.StateKey
import org.dashfoundation.dashsdk.batch.VerifiedTransactionReceipt
import org.dashfoundation.dashsdk.batch.WaitEvidence
import org.dashfoundation.dashsdk.batch.WaitEvidenceResult
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceResult
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** The wording of the evidence a typed write hands back. */
class WaitEvidenceTest {

    private val metadata = BatchResponseMetadata(100uL, 5u, 1u, 1_000uL, 16u, "chain")

    private fun rows(
        proved: Boolean = true,
        receipt: VerifiedTransactionReceipt? = VerifiedTransactionReceipt(100uL, 0u, 42),
        before: StateBeforeBlockVerification = StateBeforeBlockVerification.NotInResponse,
    ) = waitEvidenceRows(
        WaitEvidence(
            if (proved) ProofGuarantee.ExecutionProved else ProofGuarantee.AffectedState,
            proved, null, metadata, receipt, before,
        ),
    ).associate { it.testTag to it.value }

    @Test
    fun `should show the guarantee, the block, the receipt and the state before the block`() {
        val entry = StateEntry(StateKey.IdentityRevision("voter"), EntryState.Absent)
        val shown = rows(before = StateBeforeBlockVerification.VerifiedEntries(listOf(entry), null, metadata.copy(height = 99uL)))
        assertEquals("The proof shows the execution", shown["waitEvidence.guarantee"])
        assertEquals("Yes", shown["waitEvidence.executionProved"])
        assertTrue(shown["waitEvidence.block"]!!.startsWith("100, "))
        assertEquals("Code 0, gas 42, block 100", shown["waitEvidence.receipt"])
        assertTrue(shown["waitEvidence.stateBefore"]!!.startsWith("Block 99: "))
        assertTrue(shown["waitEvidence.stateBefore"]!!.contains("voter"))
        assertFalse("no balance was read", shown.containsKey("waitEvidence.ownerBalance"))
    }

    @Test
    fun `should not claim an execution the evidence does not prove`() {
        val shown = rows(proved = false, receipt = null)
        assertEquals("No", shown["waitEvidence.executionProved"])
        assertTrue(shown["waitEvidence.guarantee"]!!.contains("not the execution"))
        assertEquals("None", shown["waitEvidence.receipt"])
        assertEquals("Not proved by the node", shown["waitEvidence.stateBefore"])
    }

    @Test
    fun `should say that a write without readable evidence went through`() {
        for (missing in listOf(WalletWriteEvidenceResult.NotWritten, WalletWriteEvidenceResult.Unreadable("no height"))) {
            assertTrue(waitEvidenceUnavailableText(missing)!!.startsWith("The write went through"))
        }
        val evidence = WaitEvidence(ProofGuarantee.ExecutionProved, true, null, metadata, null, StateBeforeBlockVerification.NotReadable)
        assertNull(waitEvidenceUnavailableText(WaitEvidenceResult.Available(evidence)))
    }
}
