package org.dashfoundation.dashsdk.batch

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonObject
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The evidence of a wallet write, read from the JSON `platform_wallet_*_with_wait_result`
 * writes. The texts are what `packages/rs-platform-wallet-ffi/src/wait_result/tests.rs` makes
 * Rust write, byte for byte (serde_json keeps the insertion order in this workspace).
 */
class WalletWriteEvidenceTest {
    private fun metadata(height: Int) =
        """{"height":$height,"core_chain_locked_height":7,"epoch":3,"time_ms":${1_800_000_000_000 + height},""" +
            """"protocol_version":16,"chain_id":"dash-test-1"}"""

    /**
     * `wait_result_to_json(&wait())`: a transition that executed in block 42, with the
     * identity's balance at the block before (id `[4; 32]`, in base58).
     */
    private val waitResult =
        """{"guarantee":{"type":"affected_state","tag":1},"execution_proved":true,"owner_balance":1000,""" +
            """"metadata":${metadata(42)},"receipt":{"block_height":42,"code":0,"gas_used":123},""" +
            """"state_before_block":{"type":"verified_identity","tag":4,"identity":{""" +
            """"identity_id":"GgBaCs3NCBuZN12kCJgAW63ydqohFkHEdfdEXBPzLHq","balance":900,"revision":null},""" +
            """"owner_balance":null,"metadata":${metadata(41)}}}"""

    private val waited = """{"step":"identity_top_up","wait_result":$waitResult,"absent":null}"""
    private val adopted =
        """{"step":"identity_create","wait_result":null,"absent":{"type":"earlier_result_adopted","tag":0}}"""
    private val readLater =
        """{"step":"identity_credit_withdrawal","wait_result":null,"absent":{"type":"proved_by_later_read","tag":1}}"""

    private fun steps(vararg steps: String) = """{"steps":[${steps.joinToString(",")}]}"""

    private val evidence = WaitEvidence(
        guarantee = ProofGuarantee.AffectedState,
        executionProved = true,
        ownerBalance = 1_000u,
        metadata = BatchResponseMetadata(42u, 7u, 3u, 1_800_000_000_042u, 16u, "dash-test-1"),
        receipt = VerifiedTransactionReceipt(42u, 0u, 123),
        stateBeforeBlock = StateBeforeBlockVerification.VerifiedIdentity(
            IdentityStateBeforeBlock("GgBaCs3NCBuZN12kCJgAW63ydqohFkHEdfdEXBPzLHq", 900u, null),
            null,
            BatchResponseMetadata(41u, 7u, 3u, 1_800_000_000_041u, 16u, "dash-test-1"),
        ),
    )

    /** The handback failure as Rust classes it; JVM tests never load the native library. */
    private val handback = { what: String, cause: Throwable ->
        DashSdkError.fromNative(
            DashSDKException(
                code = DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 5,
                message = what,
                consensusError = null,
                paymentDelivery = PaymentDelivery.MAYBE_SENT,
                retryable = false,
            ),
        ).also { it.addSuppressed(cause) }
    }

    @Test
    fun should_read_a_step_the_call_waited_for_with_the_parser_of_a_typed_write() {
        val read = BatchJson.walletWriteEvidence(steps(waited))

        assertEquals(
            WalletWriteEvidence(listOf(StepEvidence(WriteStep.IdentityTopUp, StepWait.Waited(evidence)))),
            read,
        )
        // One transition's evidence has one shape: what a typed write of the SDK returns.
        assertEquals(StepWait.Waited(BatchJson.waitEvidence(waitResult)), read.steps.single().wait)
    }

    @Test
    fun should_read_each_reason_a_step_has_no_wait() {
        assertEquals(
            StepEvidence(WriteStep.IdentityCreate, StepWait.Absent(AbsentWait.EarlierResultAdopted)),
            BatchJson.walletWriteEvidence(steps(adopted)).steps.single(),
        )
        assertEquals(
            StepEvidence(WriteStep.IdentityCreditWithdrawal, StepWait.Absent(AbsentWait.ProvedByLaterRead)),
            BatchJson.walletWriteEvidence(steps(readLater)).steps.single(),
        )
    }

    @Test
    fun should_keep_the_steps_in_the_order_they_were_sent() {
        val read = BatchJson.walletWriteEvidence(steps(adopted, waited, readLater))

        assertEquals(
            listOf(
                StepEvidence(WriteStep.IdentityCreate, StepWait.Absent(AbsentWait.EarlierResultAdopted)),
                StepEvidence(WriteStep.IdentityTopUp, StepWait.Waited(evidence)),
                StepEvidence(WriteStep.IdentityCreditWithdrawal, StepWait.Absent(AbsentWait.ProvedByLaterRead)),
            ),
            read.steps,
        )
    }

    /** Every name `platform_wallet::WriteStep::name` writes today is known, and reads back as written. */
    @Test
    fun should_know_every_step_the_wallet_names() {
        for (name in listOf(
            "identity_create",
            "identity_create_from_addresses",
            "identity_top_up",
            "identity_top_up_from_addresses",
            "identity_credit_transfer",
            "identity_credit_transfer_to_addresses",
            "identity_credit_withdrawal",
        )) {
            val step = BatchJson.walletWriteEvidence(steps(waited.replace("identity_top_up", name))).steps.single().step
            assertFalse("$name is known", step is WriteStep.Other)
            assertEquals(name, step.name)
            assertSame(step, WriteStep.named(name))
        }
    }

    /** A later wallet adds steps: one this version does not know is kept as written, its wait read. */
    @Test
    fun should_keep_a_step_name_this_version_does_not_know() {
        val read = BatchJson.walletWriteEvidence(steps(waited.replace("identity_top_up", "token_mint"), adopted))

        assertEquals(StepEvidence(WriteStep.Other("token_mint"), StepWait.Waited(evidence)), read.steps[0])
        assertEquals("token_mint", read.steps[0].step.name)
        assertEquals(WriteStep.IdentityCreate, read.steps[1].step)
    }

    /**
     * A reason this version does not know is kept whole, and so is a known name under another
     * tag or the converse: both discriminators must be known, as for every tagged value.
     */
    @Test
    fun should_keep_an_absent_reason_this_version_does_not_know() {
        for ((reason, tag) in listOf(
            """{"type":"replayed_from_store","tag":2,"since":40}""" to 2,
            """{"type":"earlier_result_adopted","tag":5}""" to 5,
            """{"type":"later_read","tag":1}""" to 1,
        )) {
            val step = """{"step":"identity_create","wait_result":null,"absent":$reason}"""
            assertEquals(
                StepWait.Absent(AbsentWait.Other(tag, Json.parseToJsonElement(reason).jsonObject)),
                BatchJson.walletWriteEvidence(steps(step)).steps.single().wait,
            )
        }
    }

    @Test
    fun should_refuse_an_object_that_breaks_the_contract() {
        for (text in listOf(
            "",
            "not json",
            "[]",
            "{}",
            """{"steps":null}""",
            """{"steps":{}}""",
            """{"steps":[1]}""",
            // A step without its name, or with a name that is not text.
            steps("""{"wait_result":null,"absent":{"type":"earlier_result_adopted","tag":0}}"""),
            steps("""{"step":7,"wait_result":null,"absent":{"type":"earlier_result_adopted","tag":0}}"""),
            // Both, neither, or one of the two left out.
            steps("""{"step":"identity_top_up","wait_result":$waitResult,"absent":{"type":"proved_by_later_read","tag":1}}"""),
            steps("""{"step":"identity_top_up","wait_result":null,"absent":null}"""),
            steps("""{"step":"identity_top_up","wait_result":$waitResult}"""),
            steps("""{"step":"identity_create","absent":{"type":"earlier_result_adopted","tag":0}}"""),
            // A wait that is not the SDK's shape, and a reason without its tag.
            steps(waited.replace(""""execution_proved":true,""", "")),
            steps("""{"step":"identity_top_up","wait_result":42,"absent":null}"""),
            steps("""{"step":"identity_create","wait_result":null,"absent":{"type":"earlier_result_adopted"}}"""),
        )) {
            assertTrue(text, runCatching { BatchJson.walletWriteEvidence(text) }.isFailure)
        }
        // An empty list breaks no rule of the object's shape; whether a write has steps is Rust's.
        assertEquals(WalletWriteEvidence(emptyList()), BatchJson.walletWriteEvidence(steps()))
    }

    /**
     * The write went through before its evidence is read: an object that does not read is
     * thrown with the handback class (may have been sent, not retryable) and the decode failure
     * kept, never as an error the app would send the write again for.
     */
    @Test
    fun should_report_unreadable_evidence_as_a_write_that_went_through() {
        for (text in listOf("", "{}", steps("""{"step":"identity_top_up","wait_result":null,"absent":null}"""))) {
            val error = assertThrows(DashSdkError::class.java) { walletWriteEvidenceOf(text, handback) }
            assertEquals(PaymentDelivery.MAYBE_SENT, error.delivery)
            assertFalse(error.isRetryable)
            assertEquals(1, error.suppressed.size)
        }
        assertEquals(
            WalletWriteEvidence(listOf(StepEvidence(WriteStep.Other("token_mint"), StepWait.Waited(evidence)))),
            walletWriteEvidenceOf(steps(waited.replace("identity_top_up", "token_mint")), handback),
        )
    }

    /**
     * A write's success is its result code's, never the evidence pointer's: a successful write
     * that handed back no evidence (a bug Rust logs) has none, and no failure is made of it.
     */
    @Test
    fun should_read_no_evidence_from_a_success_that_returned_none() {
        val unexpected = { what: String, cause: Throwable ->
            throw AssertionError("no failure is made of a success without evidence: $what", cause)
        }

        assertNull(walletWriteEvidenceOf(null, unexpected))
        assertNull(walletWriteEvidenceOf(null))
    }
}
