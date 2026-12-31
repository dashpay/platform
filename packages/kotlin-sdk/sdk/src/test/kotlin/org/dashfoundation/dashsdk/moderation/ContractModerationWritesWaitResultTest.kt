package org.dashfoundation.dashsdk.moderation

import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.dashfoundation.dashsdk.batch.BlockingNative
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures.Slot
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures.cases
import org.dashfoundation.dashsdk.batch.WalletWriteResult
import org.dashfoundation.dashsdk.batch.resultReachingACancelledCaller
import org.dashfoundation.dashsdk.batch.sendWithWaitResult
import org.dashfoundation.dashsdk.wallet.ContractModerationWritesNative
import org.dashfoundation.dashsdk.wallet.TeardownGate
import org.dashfoundation.dashsdk.wallet.opReturningCompletedResult
import org.dashfoundation.dashsdk.wallet.sendContractDocumentDeletion
import org.dashfoundation.dashsdk.wallet.sendContractDocumentFieldsChange
import org.dashfoundation.dashsdk.wallet.sendContractDocumentRestore
import org.dashfoundation.dashsdk.wallet.sendSettledDeletionProposal
import org.dashfoundation.dashsdk.wallet.sendTeamActionApproval
import org.dashfoundation.dashsdk.wallet.sendUserModeration
import org.junit.Assert.assertEquals
import org.junit.Test

/**
 * The six contract moderation writes: each `...WithWaitResult` twin runs its plain form's body
 * with a slot for the evidence. The plain form passes none and returns what it always returned;
 * the twin returns the same value with the evidence, an evidence with no steps, `NotWritten` or
 * `Unreadable`, and never fails the write for it. JVM tests cannot build a
 * `ManagedPlatformWallet`, so the shared bodies are driven with a stand-in for the JNI calls.
 */
class ContractModerationWritesWaitResultTest {
    private val moderator = ByteArray(32) { 2 }
    private val contract = ByteArray(32) { 1 }
    private val target = ByteArray(32) { 3 }
    private val reason = ContractModerationReasonInput(text = "spam")

    private class FakeWrites(private val slot: Slot, private val block: () -> Unit = {}) : ContractModerationWritesNative {
        val suspendedUntil = mutableListOf<Pair<Boolean, Long>>()

        override fun userModerate(
            walletHandle: Long, moderatorIdentityId: ByteArray, contractId: ByteArray, targetIdentityId: ByteArray,
            action: Int, hasSuspendUntil: Boolean, suspendUntilMs: Long, reasonText: String,
            reasonDocumentId: ByteArray?, signerHandle: Long, waitResultOut: Array<String?>?,
        ): String {
            block()
            suspendedUntil += hasSuspendUntil to suspendUntilMs
            slot.fill(waitResultOut)
            return MODERATED
        }

        override fun documentDelete(
            walletHandle: Long, moderatorIdentityId: ByteArray, contractId: ByteArray, documentTypeName: String,
            documentId: ByteArray, reasonText: String, reasonDocumentId: ByteArray?, signerHandle: Long,
            waitResultOut: Array<String?>?,
        ): String {
            slot.fill(waitResultOut)
            return DELETION
        }

        override fun documentRestore(
            walletHandle: Long, moderatorIdentityId: ByteArray, contractId: ByteArray, documentTypeName: String,
            documentBytes: ByteArray, signerHandle: Long, waitResultOut: Array<String?>?,
        ): String {
            slot.fill(waitResultOut)
            return RESTORE
        }

        override fun documentChangeFields(
            walletHandle: Long, moderatorIdentityId: ByteArray, contractId: ByteArray, documentTypeName: String,
            documentId: ByteArray, fieldsJson: String, reasonText: String, reasonDocumentId: ByteArray?,
            signerHandle: Long, waitResultOut: Array<String?>?,
        ): String {
            slot.fill(waitResultOut)
            return FIELDS_CHANGE
        }

        override fun documentProposeSettledDeletion(
            walletHandle: Long, moderatorIdentityId: ByteArray, contractId: ByteArray, documentTypeName: String,
            documentId: ByteArray, reasonText: String, reasonDocumentId: ByteArray?, signerHandle: Long,
            waitResultOut: Array<String?>?,
        ): String {
            slot.fill(waitResultOut)
            return TEAM_ACTION
        }

        override fun teamActionApprove(
            walletHandle: Long, moderatorIdentityId: ByteArray, contractId: ByteArray, actionId: ByteArray,
            signerHandle: Long, waitResultOut: Array<String?>?,
        ): String {
            slot.fill(waitResultOut)
            return TEAM_ACTION
        }
    }

    /** Runs [plain] then [twin] against one stand-in and checks both against [expected]. */
    private fun <T> check(
        expected: T,
        plain: (FakeWrites) -> T,
        twin: (FakeWrites) -> WalletWriteResult<T>,
    ) {
        for (case in cases) {
            val slot = Slot(case.text)
            val native = FakeWrites(slot)
            assertEquals(expected, plain(native))
            twin(native).let {
                assertEquals(expected, it.value)
                case.expect(it.evidence)
            }
            slot.assertPlainThenAsked()
        }
    }

    @Test
    fun `should return each moderation's value alone from the plain form and with the evidence from the twin`() {
        val action = ContractUserModerationAction.entries.first()
        check(
            ContractModerationJson.moderatedUser(MODERATED),
            { sendUserModeration(1, moderator, contract, target, action, 5uL, reason, 9, null, it) },
            { native -> sendWithWaitResult { sendUserModeration(1, moderator, contract, target, action, 5uL, reason, 9, it, native) } },
        )
        check(
            ContractModerationJson.documentDeletion(DELETION),
            { sendContractDocumentDeletion(1, moderator, contract, "post", target, reason, 9, null, it) },
            { native -> sendWithWaitResult { sendContractDocumentDeletion(1, moderator, contract, "post", target, reason, 9, it, native) } },
        )
        check(
            ContractModerationJson.documentRestore(RESTORE),
            { sendContractDocumentRestore(1, moderator, contract, "post", byteArrayOf(1), 9, null, it) },
            { native -> sendWithWaitResult { sendContractDocumentRestore(1, moderator, contract, "post", byteArrayOf(1), 9, it, native) } },
        )
        check(
            ContractModerationJson.fieldsChange(FIELDS_CHANGE),
            { sendContractDocumentFieldsChange(1, moderator, contract, "post", target, "{}", reason, 9, null, it) },
            { native ->
                sendWithWaitResult { sendContractDocumentFieldsChange(1, moderator, contract, "post", target, "{}", reason, 9, it, native) }
            },
        )
        check(
            ContractModerationJson.teamActionSignature(TEAM_ACTION),
            { sendSettledDeletionProposal(1, moderator, contract, "post", target, reason, 9, null, it) },
            { native -> sendWithWaitResult { sendSettledDeletionProposal(1, moderator, contract, "post", target, reason, 9, it, native) } },
        )
        check(
            ContractModerationJson.teamActionSignature(TEAM_ACTION),
            { sendTeamActionApproval(1, moderator, contract, target, 9, null, it) },
            { native -> sendWithWaitResult { sendTeamActionApproval(1, moderator, contract, target, 9, it, native) } },
        )
    }

    /** The suspension's end crosses as it did: a flag and the time, 0 without one. */
    @Test
    fun `should pass the suspension end as the plain form always did`() {
        val native = FakeWrites(Slot(null))
        val action = ContractUserModerationAction.entries.first()
        sendUserModeration(1, moderator, contract, target, action, null, reason, 9, null, native)
        sendWithWaitResult { sendUserModeration(1, moderator, contract, target, action, 7uL, reason, 9, it, native) }
        assertEquals(listOf(false to 0L, true to 7L), native.suspendedUntil)
    }

    /**
     * A moderation that completes after its caller was cancelled still hands back its value, and
     * the twin its evidence, through the gate both forms open, with and without a teardown gate.
     */
    @Test
    fun `should hand a completed moderation to a cancelled caller`() {
        val action = ContractUserModerationAction.entries.first()
        for (gate in listOf(TeardownGate(), null)) {
            for (twin in listOf(true, false)) {
                val blocking = BlockingNative()
                val native = FakeWrites(Slot(WalletWriteEvidenceFixtures.WAITED), blocking::block)
                val received = resultReachingACancelledCaller(blocking) {
                    gate.opReturningCompletedResult {
                        if (twin) {
                            sendWithWaitResult { sendUserModeration(1, moderator, contract, target, action, null, reason, 9, it, native) }
                        } else {
                            sendUserModeration(1, moderator, contract, target, action, null, reason, 9, null, native)
                        }
                    }
                }
                val expected = ContractModerationJson.moderatedUser(MODERATED)
                assertEquals(if (twin) WalletWriteResult(expected, WalletWriteEvidenceFixtures.waited) else expected, received)
            }
            gate?.let { runBlocking { withTimeout(5_000) { it.closeAndAwait() } } }
        }
    }

    private companion object {
        const val ID1 = "4vJ9JU1bJJE96FWSJKvHsmmFADCg4gpZQff4P3bkLKi"
        const val ID2 = "8qbHbw2BbbTHBW1sbeqakYXVKRQM8Ne7pLK7m6CVfeR"
        const val ID3 = "CktRuQ2mttgRGkXJtyksdKHjUdc2C4TgDzyB98oEzy8"
        const val ID9 = "cGfHiC6Kgg3FpFZvgwGcswsCRtp4aBP2fzuXRQPizuN"
        const val MODERATED =
            """{"contractId":"$ID1","identityId":"$ID2","status":{"lists":["banlist"],"banned":true,""" +
                """"banReason":{"code":null,"text":"spam"}}}"""
        const val DELETION = """{"contractId":"$ID1","documentTypeName":"post","documentId":"$ID3","removal":null}"""
        const val TEAM_ACTION = """{"contractId":"$ID1","actionId":"$ID9","status":"active"}"""
        val FIELDS_CHANGE = """{"contractId":"$ID1","documentTypeName":"post","document":{"${'$'}id":"$ID3","flag":false}}"""
        const val RESTORE =
            """{"contractId":"$ID1","documentTypeName":"post","documentId":"$ID3","removal":""" +
                """{"documentId":"$ID3","documentOwnerId":"$ID2","moderatorId":"$ID9",""" +
                """"reason":{"code":null,"text":"off topic"},"removedAt":1700000000000,""" +
                """"documentHash":"abababababababababababababababababababababababababababababababab","keptFields":{}}}"""
    }
}
