package org.dashfoundation.dashsdk.batch

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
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

    /**
     * Every step this SDK knows is one the wallet names, and reads back as written. The names are
     * read from the wallet's own source (`WriteStep::name` in `packages/rs-platform-wallet/src/write_evidence.rs`),
     * so a name this SDK knows that the wallet dropped or spells differently fails this test instead
     * of never matching unnoticed.
     *
     * A step the wallet names that this SDK lacks does not fail it. The wallet gains steps in its own
     * pull requests, ahead of the SDK forms that return them, and until then such a step reads as
     * [WriteStep.Other], which [should_keep_a_step_name_this_version_does_not_know] covers.
     */
    @Test
    fun should_know_only_steps_the_wallet_names() {
        val rust = rustStepNames().toSet()
        assertTrue("the wallet's step names were read from its source", rust.isNotEmpty())
        assertEquals("steps this SDK knows that the wallet does not name", emptySet<String>(), WriteStep.knownNames - rust)
        for (name in WriteStep.knownNames) {
            val step = BatchJson.walletWriteEvidence(steps(waited.replace("identity_top_up", name))).steps.single().step
            assertFalse("$name is known", step is WriteStep.Other)
            assertEquals(name, step.name)
            assertSame(step, WriteStep.named(name))
        }
    }

    /**
     * The names `WriteStep::name` writes, in the order of its match, a name rustfmt put in a block
     * (`=> { "..." }`) included.
     */
    private fun rustStepNames(): List<String> {
        val source = locate("packages/rs-platform-wallet/src/write_evidence.rs").readText()
        val impl = source.substringAfter("impl WriteStep {").substringBefore("\n}\n")
        return Regex("""Self::\w+ => \{?\s*"([a-z_]+)"""").findAll(impl).map { it.groupValues[1] }.toList()
    }

    private fun locate(path: String): java.io.File {
        var dir: java.io.File? = java.io.File(System.getProperty("user.dir") ?: ".").absoluteFile
        while (dir != null) {
            val candidate = java.io.File(dir, path)
            if (candidate.isFile) return candidate
            dir = dir.parentFile
        }
        error("could not locate $path from ${System.getProperty("user.dir")}")
    }

    /**
     * The third reason, tag 2: an effect a later read proved without attributing it. It reads by
     * name, not as [AbsentWait.Other], and is not the strong [AbsentWait.ProvedByLaterRead].
     */
    @Test
    fun should_read_an_effect_proved_by_a_later_read_by_name() {
        val step = """{"step":"identity_credit_withdrawal","wait_result":null,""" +
            """"absent":{"type":"effect_proved_by_later_read","tag":2}}"""
        assertEquals(
            StepEvidence(WriteStep.IdentityCreditWithdrawal, StepWait.Absent(AbsentWait.EffectProvedByLaterRead)),
            BatchJson.walletWriteEvidence(steps(step)).steps.single(),
        )
    }

    /**
     * Every absent reason the wallet names (`AbsentWait::name` and `tag` in
     * `packages/rs-platform-wallet/src/write_evidence.rs`) reads here as a named reason, never as
     * [AbsentWait.Other]: a reason the wallet adds fails this test until this SDK names it.
     */
    @Test
    fun should_name_every_absent_reason_the_wallet_names() {
        val impl = locate("packages/rs-platform-wallet/src/write_evidence.rs").readText()
            .substringAfter("impl AbsentWait {").substringBefore("\n}\n")
        val names = Regex("""Self::(\w+) => "([a-z_]+)",""")
            .findAll(impl.substringAfter("fn name").substringBefore("fn tag"))
            .associate { it.groupValues[1] to it.groupValues[2] }
        val tags = Regex("""Self::(\w+) => (\d+),""")
            .findAll(impl.substringAfter("fn tag"))
            .associate { it.groupValues[1] to it.groupValues[2].toInt() }
        assertEquals("every reason has a name and a tag", names.keys, tags.keys)
        assertEquals(setOf("EarlierResultAdopted", "ProvedByLaterRead", "EffectProvedByLaterRead"), names.keys)
        for ((variant, name) in names) {
            val step = """{"step":"identity_create","wait_result":null,""" +
                """"absent":{"type":"$name","tag":${tags.getValue(variant)}}}"""
            val reason = (BatchJson.walletWriteEvidence(steps(step)).steps.single().wait as StepWait.Absent).reason
            assertFalse("$name is named", reason is AbsentWait.Other)
            assertEquals(variant, reason::class.simpleName)
        }
    }

    /** A later wallet adds steps: one this version does not know is kept as written, its wait read. */
    @Test
    fun should_keep_a_step_name_this_version_does_not_know() {
        val read = BatchJson.walletWriteEvidence(steps(waited.replace("identity_top_up", "shielded_note_spend"), adopted))

        assertEquals(StepEvidence(WriteStep.Other("shielded_note_spend"), StepWait.Waited(evidence)), read.steps[0])
        assertEquals("shielded_note_spend", read.steps[0].step.name)
        assertEquals(WriteStep.IdentityCreate, read.steps[1].step)
    }

    /**
     * A reason this version does not know is kept whole, and so is a known name under another
     * tag or the converse: both discriminators must be known, as for every tagged value.
     */
    @Test
    fun should_keep_an_absent_reason_this_version_does_not_know() {
        for ((reason, tag) in listOf(
            """{"type":"replayed_from_store","tag":3,"since":40}""" to 3,
            """{"type":"replayed_from_store","tag":2,"since":40}""" to 2,
            """{"type":"earlier_result_adopted","tag":5}""" to 5,
            """{"type":"later_read","tag":1}""" to 1,
            """{"type":"effect_proved_by_later_read","tag":1}""" to 1,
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
     * The write went through before its evidence is read, and its result code says so: text
     * that is not the object reads as unreadable evidence, with what did not read, and never
     * as a failure of the write. A step that leaves out either of its keys is such text, not a
     * step with no evidence.
     */
    @Test
    fun should_read_text_that_breaks_the_contract_as_unreadable_evidence() {
        for (text in listOf(
            "",
            "not json",
            "{}",
            steps("""{"step":"identity_top_up","wait_result":null,"absent":null}"""),
            steps("""{"step":"identity_top_up","wait_result":$waitResult}"""),
            steps("""{"step":"identity_create","absent":{"type":"earlier_result_adopted","tag":0}}"""),
        )) {
            val read = walletWriteEvidenceOf(text)
            assertTrue("$text: $read", read is WalletWriteEvidenceResult.Unreadable)
            assertTrue((read as WalletWriteEvidenceResult.Unreadable).reason.isNotEmpty())
            assertNull(read.evidenceOrNull)
        }
        assertEquals(
            WalletWriteEvidenceResult.Available(
                WalletWriteEvidence(listOf(StepEvidence(WriteStep.Other("shielded_note_spend"), StepWait.Waited(evidence)))),
            ),
            walletWriteEvidenceOf(steps(waited.replace("identity_top_up", "shielded_note_spend"))),
        )
    }

    /**
     * A write's success is its result code's, never the evidence pointer's: a successful write
     * that handed back no evidence (a bug Rust logs) has none, and no failure is made of it.
     */
    @Test
    fun should_read_no_evidence_from_a_success_that_returned_none() {
        assertEquals(WalletWriteEvidenceResult.NotWritten, walletWriteEvidenceOf(null))
        assertNull(WalletWriteEvidenceResult.NotWritten.evidenceOrNull)
        val unexpected = { what: String, cause: Throwable ->
            throw AssertionError("no failure is made of a success without evidence: $what", cause)
        }
        assertEquals(WalletWriteEvidenceResult.NotWritten, walletWriteEvidenceResult(null, unexpected))
    }

    /** Rust writes no steps for a success that made no write; that is evidence, and empty. */
    @Test
    fun should_read_evidence_with_no_steps() {
        assertEquals(
            WalletWriteEvidenceResult.Available(WalletWriteEvidence(emptyList())),
            walletWriteEvidenceOf("""{"steps": []}"""),
        )
    }

    /** A value and unreadable evidence: the value comes back, and nothing is thrown. */
    @Test
    fun should_return_the_value_beside_unreadable_or_missing_evidence() {
        val unexpected = { what: String, cause: Throwable ->
            throw AssertionError("no failure is made of the evidence: $what", cause)
        }
        val unreadable = walletWriteResult(arrayOf("{}"), unexpected) { 7L }
        assertEquals(7L, unreadable.value)
        assertTrue(unreadable.evidence is WalletWriteEvidenceResult.Unreadable)

        assertEquals(
            WalletWriteResult(7L, WalletWriteEvidenceResult.NotWritten),
            walletWriteResult(arrayOf<String?>(null), unexpected) { 7L },
        )
        assertEquals(
            WalletWriteResult(7L, WalletWriteEvidenceResult.Available(WalletWriteEvidence(listOf(StepEvidence(WriteStep.IdentityTopUp, StepWait.Waited(evidence)))))),
            walletWriteResult(arrayOf<String?>(steps(waited)), unexpected) { 7L },
        )
    }

    /**
     * A failure to build the result after the write went through (here the value itself, standing
     * for a balance the heap cannot box) is read inside the hand-back guard and carries its class.
     */
    @Test
    fun should_build_the_value_inside_the_hand_back_guard() {
        val classed = IllegalStateException("handed back")
        val thrown = runCatching {
            walletWriteResult(arrayOf<String?>(null), { _, _ -> throw classed }) { throw OutOfMemoryError("heap") }
        }.exceptionOrNull()
        assertSame(classed, thrown)
    }

    /** A registration's identity id is compared and hashed by content, as Swift's `Data` is. */
    @Test
    fun should_compare_results_by_the_content_of_an_array_value() {
        val first = WalletWriteResult(ByteArray(32) { 8 }, WalletWriteEvidenceResult.NotWritten)
        val same = WalletWriteResult(ByteArray(32) { 8 }, WalletWriteEvidenceResult.NotWritten)
        val other = WalletWriteResult(ByteArray(32) { 9 }, WalletWriteEvidenceResult.NotWritten)

        assertEquals(first, same)
        assertEquals(first.hashCode(), same.hashCode())
        assertNotEquals(first, other)
        assertNotEquals(first, WalletWriteResult(ByteArray(32) { 8 }, WalletWriteEvidenceResult.Unreadable("x")))
        assertEquals(WalletWriteResult(7L, WalletWriteEvidenceResult.NotWritten), WalletWriteResult(7L, WalletWriteEvidenceResult.NotWritten))
        val (value, read) = first
        assertSame(first.value, value)
        assertEquals(WalletWriteEvidenceResult.NotWritten, read)
        assertTrue(first.toString(), first.toString().startsWith("WalletWriteResult(value=[8, 8,"))
    }

    /** Rust's `WriteEvidence::wait_of`: the first step of a name that this call waited for. */
    @Test
    fun should_find_the_wait_of_a_step() {
        val read = BatchJson.walletWriteEvidence(steps(adopted, waited))

        assertEquals(evidence, read.waitEvidenceFor(WriteStep.IdentityTopUp))
        assertNull(read.waitEvidenceFor(WriteStep.IdentityCreate))
        assertNull(read.waitEvidenceFor(WriteStep.IdentityCreditWithdrawal))
    }
}
