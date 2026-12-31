package org.dashfoundation.dashsdk.identity

import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.withTimeout
import org.dashfoundation.dashsdk.batch.BlockingNative
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures.Slot
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures.cases
import org.dashfoundation.dashsdk.batch.WalletWriteResult
import org.dashfoundation.dashsdk.batch.resultReachingACancelledCaller
import org.dashfoundation.dashsdk.moderation.ContractFeePot
import org.dashfoundation.dashsdk.moderation.ContractModerationJson
import org.dashfoundation.dashsdk.wallet.FeeClaimNativeCall
import org.dashfoundation.dashsdk.wallet.TeardownGate
import org.dashfoundation.dashsdk.wallet.feeClaimWithEvidence
import org.dashfoundation.dashsdk.wallet.sendFeeClaim
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Test

/**
 * The data contract writes and the contract fee claim: each `...WithWaitResult` twin is its plain
 * form's call with a slot for the evidence. The plain form passes none and returns what it always
 * returned; the twin returns the same value with the evidence, an evidence with no steps,
 * `NotWritten` or `Unreadable`, and never fails the write for it.
 */
class ContractWritesWaitResultTest {
    private val owner = ByteArray(32) { 3 }
    private val contractId = ByteArray(32) { 4 }

    private class FakeContractWrites(private val slot: Slot, private val block: () -> Unit = {}) : DataContractWritesNative {
        override fun create(
            walletHandle: Long, ownerIdentityId: ByteArray, documentsSchemaJson: String, tokensSchemaJson: String?,
            groupsSchemaJson: String?, keywordsJson: String?, description: String?, configJson: String?,
            signerHandle: Long, waitResultOut: Array<String?>?,
        ): ByteArray {
            block()
            slot.fill(waitResultOut)
            return ByteArray(32) { 9 }
        }

        override fun update(
            walletHandle: Long, ownerIdentityId: ByteArray, contractId: ByteArray, documentsSchemaJson: String,
            tokensSchemaJson: String?, groupsSchemaJson: String?, keywordsJson: String?, description: String?,
            configJson: String?, expectedCurrentVersion: Long, signerHandle: Long, waitResultOut: Array<String?>?,
        ): ByteArray {
            block()
            slot.fill(waitResultOut)
            return contractId.copyOf()
        }
    }

    @Test
    fun `contract create and update return the contract id with the evidence`() = runTest {
        for (case in cases) {
            val create = Slot(case.text)
            val created = DataContracts(1, native = FakeContractWrites(create))
            assertArrayEquals(ByteArray(32) { 9 }, created.create(owner, "{}", signerHandle = 2))
            created.createWithWaitResult(owner, "{}", signerHandle = 2).let {
                assertArrayEquals(ByteArray(32) { 9 }, it.value)
                case.expect(it.evidence)
            }
            create.assertPlainThenAsked()

            val update = Slot(case.text)
            val updated = DataContracts(1, native = FakeContractWrites(update))
            assertArrayEquals(contractId, updated.update(owner, contractId, "{}", signerHandle = 2))
            updated.updateWithWaitResult(owner, contractId, "{}", signerHandle = 2).let {
                assertArrayEquals(contractId, it.value)
                case.expect(it.evidence)
            }
            update.assertPlainThenAsked()
        }
    }

    /** The fee claim's shared body: the plain form passes no slot, the twin reads the evidence. */
    @Test
    fun `the contract fee claim returns the claim with the evidence`() {
        for (case in cases) {
            val slot = Slot(case.text)
            val native = FeeClaimNativeCall { _, _, _, _, _, out -> slot.fill(out); CLAIM }
            val expected = ContractModerationJson.claimedFees(CLAIM)

            assertEquals(expected, sendFeeClaim(1, owner, contractId, ContractFeePot.OWNER, 2, null, native))
            feeClaimWithEvidence(1, owner, contractId, ContractFeePot.OWNER, 2, native).let {
                assertEquals(expected, it.value)
                case.expect(it.evidence)
            }
            slot.assertPlainThenAsked()
        }
    }

    /**
     * A contract create that completes after its caller was cancelled still hands back the id
     * and the evidence, in the twin and in the plain form, with and without a teardown gate.
     */
    @Test
    fun `a cancelled caller still receives a completed contract create`() {
        for (gate in listOf(TeardownGate(), null)) {
            for (twin in listOf(true, false)) {
                val blocking = BlockingNative()
                val slot = Slot(WalletWriteEvidenceFixtures.WAITED)
                val contracts = DataContracts(1, gate, FakeContractWrites(slot, blocking::block))
                val created = resultReachingACancelledCaller(blocking) {
                    if (twin) contracts.createWithWaitResult(owner, "{}", signerHandle = 2) else contracts.create(owner, "{}", signerHandle = 2)
                }
                assertEquals(
                    if (twin) WalletWriteResult(ByteArray(32) { 9 }, WalletWriteEvidenceFixtures.waited) else null,
                    if (twin) created else null,
                )
                if (!twin) assertArrayEquals(ByteArray(32) { 9 }, created as ByteArray)
            }
            gate?.let { runBlocking { withTimeout(5_000) { it.closeAndAwait() } } }
        }
    }

    private companion object {
        const val CLAIM =
            """{"contractId":"4vJ9JU1bJJE96FWSJKvHsmmFADCg4gpZQff4P3bkLKi","pot":"owner",""" +
                """"potAfterClaim":{"credits":5},"balances":[{"identityId":"CktRuQ2mttgRGkXJtyksdKHjUdc2C4TgDzyB98oEzy8","balance":9}]}"""
    }
}
