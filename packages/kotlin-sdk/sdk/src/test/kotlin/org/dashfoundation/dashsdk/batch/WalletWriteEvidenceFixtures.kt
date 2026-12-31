package org.dashfoundation.dashsdk.batch

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue

/**
 * Stand-ins for a wallet write's evidence as its native call hands it back, for the tests of
 * the `...WithWaitResult` forms. JVM tests never load the native library.
 */
internal object WalletWriteEvidenceFixtures {
    /**
     * A credit transfer's one step with no wait of this call, which a proved block made afterwards
     * holds, as Rust writes it.
     */
    const val PROVED_LATER: String =
        """{"steps":[{"step":"identity_credit_transfer","wait_result":null,""" +
            """"absent":{"type":"proved_by_later_read","tag":1}}]}"""

    /** [PROVED_LATER] read. */
    val provedLater = WalletWriteEvidenceResult.Available(
        WalletWriteEvidence(
            listOf(StepEvidence(WriteStep.IdentityCreditTransfer, StepWait.Absent(AbsentWait.ProvedByLaterRead))),
        ),
    )

    /**
     * An identity create's step with no wait of this call, whose effect proved reads made afterwards
     * showed, as Rust writes it for a funded registration or an invitation claim.
     */
    const val EFFECT_PROVED_LATER: String =
        """{"steps":[{"step":"identity_create","wait_result":null,""" +
            """"absent":{"type":"effect_proved_by_later_read","tag":2}}]}"""

    /** [EFFECT_PROVED_LATER] read. */
    val effectProvedLater = WalletWriteEvidenceResult.Available(
        WalletWriteEvidence(
            listOf(StepEvidence(WriteStep.IdentityCreate, StepWait.Absent(AbsentWait.EffectProvedByLaterRead))),
        ),
    )

    /** A step whose wait this call holds, with every piece a wait can carry, as Rust writes it. */
    val WAITED: String =
        """{"steps":[{"step":"token_mint","wait_result":{"guarantee":{"type":"affected_state","tag":1},""" +
            """"execution_proved":true,"owner_balance":1000,"metadata":{"height":42,"core_chain_locked_height":7,""" +
            """"epoch":3,"time_ms":1800000000042,"protocol_version":16,"chain_id":"dash-test-1"},""" +
            """"receipt":{"block_height":42,"code":0,"gas_used":123},""" +
            """"state_before_block":{"type":"not_in_response","tag":0}},"absent":null}]}"""

    /** [WAITED] read. */
    val waited = WalletWriteEvidenceResult.Available(
        WalletWriteEvidence(
            listOf(
                StepEvidence(
                    WriteStep.TokenMint,
                    StepWait.Waited(
                        WaitEvidence(
                            guarantee = ProofGuarantee.AffectedState,
                            executionProved = true,
                            ownerBalance = 1_000u,
                            metadata = BatchResponseMetadata(42u, 7u, 3u, 1_800_000_000_042u, 16u, "dash-test-1"),
                            receipt = VerifiedTransactionReceipt(42u, 0u, 123),
                            stateBeforeBlock = StateBeforeBlockVerification.NotInResponse,
                        ),
                    ),
                ),
            ),
        ),
    )

    /** What a stand-in hands back, and what the method must make of it. */
    class Case(val text: String?, val expect: (WalletWriteEvidenceResult) -> Unit)

    /**
     * Evidence with a wait, evidence of a step with none, evidence with no steps (a call that made
     * no write of its own: it is evidence, never "not written"), none written (a bug Rust logs),
     * and text that is not the object.
     *
     * The forms these cases run through hand the text to the reader without looking at it, so the
     * cases cover what the reader makes of each shape, not what a given write returns. Which absent
     * reasons a write can give is in its documentation and pinned in that write's own test.
     */
    val cases: List<Case> = listOf(
        Case(WAITED) { assertEquals(waited, it) },
        Case(PROVED_LATER) { assertEquals(provedLater, it) },
        Case("""{"steps":[]}""") { assertEquals(WalletWriteEvidenceResult.Available(WalletWriteEvidence(emptyList())), it) },
        Case(null) { assertEquals(WalletWriteEvidenceResult.NotWritten, it) },
        Case("""{"steps":[{"step":"identity_top_up","wait_result":null}]}""") {
            assertTrue("$it", it is WalletWriteEvidenceResult.Unreadable)
        },
    )

    /** What a stand-in native call was handed, and the text it puts into the slot. */
    class Slot(private val text: String?) {
        val seen = mutableListOf<Array<String?>?>()

        fun fill(out: Array<String?>?) {
            seen += out
            out?.set(0, text)
        }

        /** The plain form passed no slot, the evidence form one of one element. */
        fun assertPlainThenAsked() {
            assertEquals(2, seen.size)
            assertNull("the plain form asks for no evidence", seen[0])
            assertEquals(1, seen[1]?.size)
        }
    }

    /** What a stand-in for a write that returns nothing was asked, and the text it returns. */
    class Flag(private val text: String?) {
        val seen = mutableListOf<Boolean>()

        fun answer(wanted: Boolean): String? {
            seen += wanted
            return if (wanted) text else null
        }

        fun assertPlainThenAsked() {
            assertEquals(listOf(false, true), seen)
        }
    }
}
