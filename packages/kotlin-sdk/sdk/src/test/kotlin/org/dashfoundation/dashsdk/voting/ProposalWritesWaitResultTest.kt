package org.dashfoundation.dashsdk.voting

import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.withTimeout
import org.dashfoundation.dashsdk.batch.BlockingNative
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures.Slot
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures.cases
import org.dashfoundation.dashsdk.batch.WalletWriteResult
import org.dashfoundation.dashsdk.batch.resultReachingACancelledCaller
import org.dashfoundation.dashsdk.persistence.toBase58String
import org.dashfoundation.dashsdk.wallet.TeardownGate
import org.junit.Assert.assertEquals
import org.junit.Test

/**
 * The decision proposal and multiple choice proposal writes: each `...WithWaitResult` twin is its
 * plain form's call with a slot for the evidence. The plain form passes none and returns what it
 * always returned; the twin returns the same value with the evidence, an evidence with no steps,
 * `NotWritten` or `Unreadable`, and never fails the write for it.
 */
class ProposalWritesWaitResultTest {
    private val owner = ByteArray(32) { 2 }
    private val proposalId = ByteArray(32) { 4 }
    private val decision = DecisionProposalParams(
        title = "t", description = "d", passPercent = 51, minimumTurnoutPercent = 10, endDateMs = 9,
    )
    private val multipleChoice = MultipleChoiceProposalParams(title = "t", url = "https://dash.org", open = true)

    /** The id the stand-ins write back into the out-array, as the JNI does. */
    private val writtenId = ByteArray(32) { 7 }

    private class FakeDecisionWrites(private val slot: Slot, private val block: () -> Unit = {}) : DecisionProposalWritesNative {
        override fun create(
            walletHandle: Long, ownerId: ByteArray, title: String, description: String, url: String?, passPercent: Int,
            minimumTurnoutPercent: Int, endDateMs: Long, signerHandle: Long, outProposalId: ByteArray,
            waitResultOut: Array<String?>?,
        ): String {
            block()
            outProposalId.fill(7)
            slot.fill(waitResultOut)
            return DOCUMENT
        }

        override fun edit(
            walletHandle: Long, ownerId: ByteArray, proposalId: ByteArray, title: String?, description: String?,
            url: String?, removeUrl: Boolean, signerHandle: Long, waitResultOut: Array<String?>?,
        ): String {
            slot.fill(waitResultOut)
            return EDITED
        }
    }

    private class FakeMultipleChoiceWrites(private val slot: Slot) : MultipleChoiceProposalWritesNative {
        override fun create(
            walletHandle: Long, ownerId: ByteArray, title: String, descriptionDocumentId: ByteArray?,
            descriptionDocumentContractId: ByteArray?, descriptionDocumentType: String?, url: String?, open: Boolean,
            signerHandle: Long, outProposalId: ByteArray, waitResultOut: Array<String?>?,
        ): String {
            outProposalId.fill(7)
            slot.fill(waitResultOut)
            return DOCUMENT
        }

        override fun edit(
            walletHandle: Long, ownerId: ByteArray, proposalId: ByteArray, title: String?,
            descriptionDocumentId: ByteArray?, descriptionDocumentContractId: ByteArray?,
            descriptionDocumentType: String?, removeDescriptionDocument: Boolean, url: String?, removeUrl: Boolean,
            signerHandle: Long, waitResultOut: Array<String?>?,
        ): String {
            slot.fill(waitResultOut)
            return EDITED
        }

        override fun enterChoice(
            walletHandle: Long, ownerId: ByteArray, proposalId: ByteArray, title: String, description: String?,
            signerHandle: Long, outChoiceId: ByteArray, waitResultOut: Array<String?>?,
        ): String {
            outChoiceId.fill(7)
            slot.fill(waitResultOut)
            return DOCUMENT
        }
    }

    @Test
    fun `should return a decision proposal create and edit with the evidence`() = runTest {
        for (case in cases) {
            val create = Slot(case.text)
            val creates = DecisionProposalTransactions(null, FakeDecisionWrites(create))
            val created = CreatedDecisionProposal(writtenId.toBase58String(), DOCUMENT)
            assertEquals(created, creates.create(1, owner, decision, 9))
            creates.createWithWaitResult(1, owner, decision, 9).let {
                assertEquals(created, it.value)
                case.expect(it.evidence)
            }
            create.assertPlainThenAsked()

            val edit = Slot(case.text)
            val edits = DecisionProposalTransactions(null, FakeDecisionWrites(edit))
            val change = DecisionProposalEdit(title = "new")
            assertEquals(EDITED, edits.edit(1, owner, proposalId, change, 9))
            edits.editWithWaitResult(1, owner, proposalId, change, 9).let {
                assertEquals(EDITED, it.value)
                case.expect(it.evidence)
            }
            edit.assertPlainThenAsked()
        }
    }

    @Test
    fun `should return a multiple choice create, edit and choice with the evidence`() = runTest {
        for (case in cases) {
            val create = Slot(case.text)
            val creates = MultipleChoiceProposalTransactions(null, FakeMultipleChoiceWrites(create))
            val created = CreatedMultipleChoiceProposal(writtenId.toBase58String(), DOCUMENT)
            assertEquals(created, creates.create(1, owner, multipleChoice, 9))
            creates.createWithWaitResult(1, owner, multipleChoice, 9).let {
                assertEquals(created, it.value)
                case.expect(it.evidence)
            }
            create.assertPlainThenAsked()

            val edit = Slot(case.text)
            val edits = MultipleChoiceProposalTransactions(null, FakeMultipleChoiceWrites(edit))
            val change = MultipleChoiceProposalEdit(title = "new")
            assertEquals(EDITED, edits.edit(1, owner, proposalId, change, 9))
            edits.editWithWaitResult(1, owner, proposalId, change, 9).let {
                assertEquals(EDITED, it.value)
                case.expect(it.evidence)
            }
            edit.assertPlainThenAsked()

            val choice = Slot(case.text)
            val choices = MultipleChoiceProposalTransactions(null, FakeMultipleChoiceWrites(choice))
            val entered = EnteredProposalChoice(writtenId.toBase58String(), DOCUMENT)
            val params = ProposalChoiceParams(title = "yes")
            assertEquals(entered, choices.enterChoice(1, owner, proposalId, params, 9))
            choices.enterChoiceWithWaitResult(1, owner, proposalId, params, 9).let {
                assertEquals(entered, it.value)
                case.expect(it.evidence)
            }
            choice.assertPlainThenAsked()
        }
    }

    /**
     * A proposal create that completes after its caller was cancelled still hands back the
     * proposal, and the twin its evidence, with and without a teardown gate.
     */
    @Test
    fun `should hand a completed decision proposal create to a cancelled caller`() {
        for (gate in listOf(TeardownGate(), null)) {
            for (twin in listOf(true, false)) {
                val blocking = BlockingNative()
                val writes = DecisionProposalTransactions(
                    gate,
                    FakeDecisionWrites(Slot(WalletWriteEvidenceFixtures.WAITED), blocking::block),
                )
                val received = resultReachingACancelledCaller(blocking) {
                    if (twin) writes.createWithWaitResult(1, owner, decision, 9) else writes.create(1, owner, decision, 9)
                }
                val created = CreatedDecisionProposal(writtenId.toBase58String(), DOCUMENT)
                assertEquals(if (twin) WalletWriteResult(created, WalletWriteEvidenceFixtures.waited) else created, received)
            }
            gate?.let { runBlocking { withTimeout(5_000) { it.closeAndAwait() } } }
        }
    }

    private companion object {
        const val DOCUMENT = """{"title":"t"}"""
        const val EDITED = """{"title":"new"}"""
    }
}
