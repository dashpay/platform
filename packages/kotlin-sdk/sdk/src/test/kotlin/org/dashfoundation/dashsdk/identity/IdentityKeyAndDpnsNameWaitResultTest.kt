package org.dashfoundation.dashsdk.identity

import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.withTimeout
import org.dashfoundation.dashsdk.batch.AbsentWait
import org.dashfoundation.dashsdk.batch.BlockingNative
import org.dashfoundation.dashsdk.batch.StepEvidence
import org.dashfoundation.dashsdk.batch.StepWait
import org.dashfoundation.dashsdk.batch.WalletWriteEvidence
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures.Flag
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures.Slot
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures.cases
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceResult
import org.dashfoundation.dashsdk.batch.WalletWriteResult
import org.dashfoundation.dashsdk.batch.WriteStep
import org.dashfoundation.dashsdk.batch.resultReachingACancelledCaller
import org.dashfoundation.dashsdk.wallet.TeardownGate
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/**
 * The identity update, the reviewed key limits update and the DPNS name registration: each
 * `...WithWaitResult` twin is its plain form's call asking for the evidence. The plain form asks
 * for none and returns what it always returned; the twin returns the same value with the
 * evidence, an evidence with no steps, `NotWritten` or `Unreadable`, and never fails the write
 * for it. A registration is the first write of several steps: they come in the order they were
 * sent, the delete only when one was sent, and an adopted preorder is an absent step.
 */
class IdentityKeyAndDpnsNameWaitResultTest {
    private val identityId = ByteArray(32) { 5 }
    private val key = IdentityPubkey(
        keyId = 3,
        keyType = KeyType.ECDSA_HASH160,
        purpose = KeyPurpose.AUTHENTICATION,
        securityLevel = SecurityLevel.HIGH,
        pubkeyBytes = ByteArray(20) { 7 },
    )
    private val reviewed = IdentityKeyLimitsUpdatePreview(
        identityId = identityId,
        keyId = 2,
        signingKeyId = 0,
        currentTotalBudget = 10u,
        currentExpiresAt = null,
        newTotalBudget = 20u,
        newExpiresAt = null,
    )

    @Test
    fun `should return an identity update's evidence only from the twin`() = runTest {
        for (case in cases) {
            val flag = Flag(case.text)
            val updates = IdentityUpdates(
                updateIdentityNative = UpdateIdentityNativeCall { _, _, _, _, _, _, _, wanted -> flag.answer(wanted) },
            )
            updates.update(1, identityId, listOf(key), emptyList(), signerHandle = 9)
            case.expect(updates.updateWithWaitResult(1, identityId, listOf(key), emptyList(), signerHandle = 9))
            flag.assertPlainThenAsked()
        }
    }

    @Test
    fun `should return a reviewed key limits update's evidence only from the twin`() = runTest {
        for (case in cases) {
            val flag = Flag(case.text)
            val seen = mutableListOf<Pair<Int, Long>>()
            val updates = IdentityUpdates(
                managerSignerHandle = { 9L },
                updateKeyLimitsAsReviewedNative = UpdateKeyLimitsAsReviewedNativeCall { _, _, keyId, _, signer, wanted ->
                    seen += keyId to signer
                    flag.answer(wanted)
                },
            )
            updates.updateKeyLimitsAsReviewed(1, reviewed)
            case.expect(updates.updateKeyLimitsAsReviewedWithWaitResult(1, reviewed))
            flag.assertPlainThenAsked()
            assertEquals(listOf(2 to 9L, 2 to 9L), seen)
        }
    }

    @Test
    fun `should return the registered name alone from the plain form and with the evidence from the twin`() = runTest {
        for (case in cases) {
            val slot = Slot(case.text)
            val registration = IdentityRegistration(registerDpnsNameNative = registering(slot))
            assertEquals(FULL_NAME, registration.registerDpnsName(1, identityId, "alice", 9))
            registration.registerDpnsNameWithWaitResult(1, identityId, "alice", 9).let {
                assertEquals(FULL_NAME, it.value)
                case.expect(it.evidence)
            }
            slot.assertPlainThenAsked()
        }
    }

    @Test
    fun `should list a registration's three steps in the order they were sent`() = runTest {
        val evidence = register(
            steps(waited("dpns_expiring_preorder_delete"), waited("dpns_preorder"), waited("dpns_domain")),
        )
        assertEquals(
            listOf(WriteStep.DpnsExpiringPreorderDelete, WriteStep.DpnsPreorder, WriteStep.DpnsDomain),
            evidence.steps.map { it.step },
        )
        assertEquals(WalletWriteEvidence(listOf(
            StepEvidence(WriteStep.DpnsExpiringPreorderDelete, wait),
            StepEvidence(WriteStep.DpnsPreorder, wait),
            StepEvidence(WriteStep.DpnsDomain, wait),
        )), evidence)
    }

    @Test
    fun `should list two steps when no expiring preorder was deleted, looked up by name`() = runTest {
        val evidence = register(steps(waited("dpns_preorder"), waited("dpns_domain")))
        assertEquals(listOf(WriteStep.DpnsPreorder, WriteStep.DpnsDomain), evidence.steps.map { it.step })
        assertNull(evidence.waitEvidenceFor(WriteStep.DpnsExpiringPreorderDelete))
        assertEquals((wait as StepWait.Waited).evidence, evidence.waitEvidenceFor(WriteStep.DpnsPreorder))
        assertEquals((wait as StepWait.Waited).evidence, evidence.waitEvidenceFor(WriteStep.DpnsDomain))
    }

    @Test
    fun `should read an adopted preorder as an absent step beside the domain's wait`() = runTest {
        val evidence = register(
            steps(
                """{"step":"dpns_preorder","wait_result":null,"absent":{"type":"earlier_result_adopted","tag":0}}""",
                waited("dpns_domain"),
            ),
        )
        assertEquals(
            WalletWriteEvidence(listOf(
                StepEvidence(WriteStep.DpnsPreorder, StepWait.Absent(AbsentWait.EarlierResultAdopted)),
                StepEvidence(WriteStep.DpnsDomain, wait),
            )),
            evidence,
        )
        assertNull("an adopted preorder holds no wait of this call", evidence.waitEvidenceFor(WriteStep.DpnsPreorder))
        assertEquals((wait as StepWait.Waited).evidence, evidence.waitEvidenceFor(WriteStep.DpnsDomain))
    }

    /**
     * A registration that completes after its caller was cancelled still hands back the name, and
     * the twin its evidence, with and without a teardown gate. The plain form ran on `gate.op`
     * before, which dropped a completed registration's name for a cancelled caller.
     */
    @Test
    fun `should hand a completed registration to a cancelled caller`() {
        for (gate in listOf(TeardownGate(), null)) {
            for (twin in listOf(true, false)) {
                val blocking = BlockingNative()
                val registration = IdentityRegistration(
                    gate = gate,
                    registerDpnsNameNative = registering(Slot(WalletWriteEvidenceFixtures.WAITED), blocking::block),
                )
                val received = resultReachingACancelledCaller(blocking) {
                    if (twin) {
                        registration.registerDpnsNameWithWaitResult(1, identityId, "alice", 9)
                    } else {
                        registration.registerDpnsName(1, identityId, "alice", 9)
                    }
                }
                assertEquals(if (twin) WalletWriteResult(FULL_NAME, WalletWriteEvidenceFixtures.waited) else FULL_NAME, received)
            }
            gate?.let { runBlocking { withTimeout(5_000) { it.closeAndAwait() } } }
        }
    }

    private fun registering(slot: Slot, block: () -> Unit = {}) =
        RegisterDpnsNameNativeCall { _, _, _, _, _, out ->
            block()
            slot.fill(out)
            FULL_NAME
        }

    /** The evidence a registration's twin returns when the wallet wrote [text]. */
    private suspend fun register(text: String): WalletWriteEvidence {
        val registration = IdentityRegistration(registerDpnsNameNative = registering(Slot(text)))
        val result = registration.registerDpnsNameWithWaitResult(1, identityId, "alice", 9)
        assertEquals(FULL_NAME, result.value)
        return (result.evidence as WalletWriteEvidenceResult.Available).evidence
    }

    private companion object {
        const val FULL_NAME = "alice.dash"

        /** [WalletWriteEvidenceFixtures.WAITED]'s one step, without the list around it. */
        val WAITED_STEP: String = WalletWriteEvidenceFixtures.WAITED.removePrefix("{\"steps\":[").removeSuffix("]}")

        /** The wait that step holds, read. */
        val wait: StepWait = WalletWriteEvidenceFixtures.waited.evidence.steps.single().wait

        fun waited(step: String): String = WAITED_STEP.replace("\"token_mint\"", "\"$step\"")

        fun steps(vararg steps: String): String = steps.joinToString(",", prefix = "{\"steps\":[", postfix = "]}")
    }
}
