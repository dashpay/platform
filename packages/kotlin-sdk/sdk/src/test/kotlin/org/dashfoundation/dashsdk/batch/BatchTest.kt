package org.dashfoundation.dashsdk.batch

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.DocumentActionNotPermitted
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

class BatchTest {
    private val id = "1".repeat(32)
    private val receipt = """{"block_height":23,"code":0,"gas_used":100}"""
    private val pending = """
        {"intent_id":"aa","attempts":[{"id":"aa","form":"split"},{"id":"bb","form":"legacy"}],
         "state":{"type":"unresolved","tag":0},"identity_id":"owner","first_contract":"contract",
         "nonces":[{"contract_id":"contract","first":4,"last":5}],
         "held_nonces":[{"contract_id":"contract","first":4,"last":5}],
         "consumed_nonces":[],"notes_spent_elsewhere":["cc"],
         "may_still_execute":true,"never_sent":false}
    """.trimIndent()

    /** A record with Rust's two answers as given, whatever its state. */
    private fun answering(record: String, mayStillExecute: Boolean, neverSent: Boolean = false) = record
        .replace("\"may_still_execute\":true", "\"may_still_execute\":$mayStillExecute")
        .replace("\"never_sent\":false", "\"never_sent\":$neverSent")

    @Test
    fun shouldOmitSignedBytesFromDiagnostics() {
        val transaction = "ff00abcd"
        val witness = "0080cdef"
        val attempt = BatchIntent.Attempt("aa", "split", transaction, witness)
        val intent = BatchIntent("aa", listOf(attempt), BatchIntent.State.Unresolved)
        val success = BatchJson.outcome(result()).copy(intent = intent)
        val failure = BatchError.FailedAfterSigning("timeout", intent)
        for (text in listOf(attempt.toString(), success.toString(), failure.toString())) {
            assertFalse(text.contains(transaction))
            assertFalse(text.contains(witness))
        }
        assertEquals("Attempt(id=aa, form=split)", attempt.toString())
    }

    @Test
    fun shouldKeepTheSignedPairAndReadOlderRecords() {
        val json = pending.replace(""""form":"split"""", """"form":"split","transaction":"ff00","witness":"0080"""")
        val attempts = BatchJson.resolved(json).attempts
        assertEquals("aa", attempts.first().id)
        assertArrayEquals(byteArrayOf(-1, 0), attempts.first().transaction)
        assertArrayEquals(byteArrayOf(0, -128), attempts.first().witness)
        assertNull(attempts.last().transaction)
        assertNull(attempts.last().witness)
        val success = BatchJson.outcome("""${result().dropLast(1)},"intent":$json}""")
        assertEquals(attempts, success.intent?.attempts)
    }

    @Test
    fun shouldReadTheNativeIdAndOptionalReceiptWithoutDecodingTheWitness() {
        val pair = BatchJson.transition("""{"id":"ab","transaction":"ff00","witness":"0080","receipt":$receipt}""")
        assertArrayEquals(byteArrayOf(-85), pair.id)
        assertArrayEquals(byteArrayOf(-1, 0), pair.transaction)
        assertArrayEquals(byteArrayOf(0, -128), pair.witness)
        assertEquals(23uL, pair.receipt?.blockHeight)
        val legacy = BatchJson.transition("""{"id":"cd","transaction":"00","witness":null}""")
        assertNull(legacy.witness)
        assertNull(legacy.receipt)
    }

    private fun result(
        proof: String = receipt,
        kind: String = """{"type":"token_transfer","tag":10}""",
        key: String = """{"type":"token_balance","tag":2,"token_id":"token","identity_id":"owner"}""",
        state: String = """{"type":"absent","tag":1}""",
        value: String = """{"type":"token_amount","tag":2,"amount":5}""",
        guarantee: String = """{"type":"affected_state","tag":1}""",
        before: String = """{"type":"not_in_response","tag":0}""",
    ) = """
        {"items":[{"item_index":0,"kind":$kind,"entries":[{"key":$key,"state":$state}]},
                  {"item_index":1,"kind":{"type":"document_create","tag":0},"entries":[]}],
         "batch_entries":[{"key":$key,"state":{"type":"value","tag":0,"value":$value}}],
         "guarantee":$guarantee,"owner_balance":18446744073709551615,
         "metadata":{"height":30,"core_chain_locked_height":12,"epoch":2,
                     "time_ms":99,"protocol_version":16,"chain_id":"local"},
         "receipt":$proof,"state_before_block":$before}
    """.trimIndent()

    @Test
    fun should_read_the_state_before_the_block_beside_the_outcome() {
        val verified = """
            {"type":"verified","tag":2,
             "items":[{"item_index":0,"kind":{"type":"token_transfer","tag":10},
                       "entries":[{"key":{"type":"token_balance","tag":2,"token_id":"token","identity_id":"owner"},
                                   "state":{"type":"value","tag":0,"value":{"type":"token_amount","tag":2,"amount":9}}}]}],
             "batch_entries":[],"owner_balance":null,
             "metadata":{"height":29,"core_chain_locked_height":12,"epoch":2,
                         "time_ms":98,"protocol_version":16,"chain_id":"local"}}
        """.trimIndent()
        val outcome = BatchJson.outcome(result(before = verified))
        val expected = BatchStateBeforeBlock(
            items = listOf(
                BatchItemResult(
                    0u,
                    BatchItemKind.TokenTransfer,
                    listOf(StateEntry(StateKey.TokenBalance("token", "owner"), EntryState.Value(StateValue.TokenAmount(9u)))),
                ),
            ),
            batchEntries = emptyList(),
            ownerBalance = null,
            metadata = BatchResponseMetadata(29u, 12u, 2u, 98u, 16u, "local"),
        )
        assertEquals(StateBeforeBlockVerification.Verified(expected), outcome.stateBeforeBlock)
        // The outcome's own final state is unchanged beside it.
        assertEquals(30uL, outcome.metadata.height)
        assertEquals(EntryState.Absent, outcome.items.first().entries.single().state)

        assertEquals(StateBeforeBlockVerification.NotInResponse, BatchJson.outcome(result()).stateBeforeBlock)
        assertEquals(
            StateBeforeBlockVerification.NotReadable,
            BatchJson.outcome(result(before = """{"type":"not_readable","tag":1}""")).stateBeforeBlock,
        )
        // A value this SDK does not model keeps its whole object, and a known
        // name under another tag is not that value.
        for ((raw, tag) in listOf("""{"type":"other","tag":255,"debug":"x"}""" to 255, """{"type":"verified","tag":7}""" to 7)) {
            assertEquals(
                StateBeforeBlockVerification.Other(tag, Json.parseToJsonElement(raw).jsonObject),
                BatchJson.outcome(result(before = raw)).stateBeforeBlock,
            )
        }
        // The wallet's envelope carries it the same way.
        val wallet = BatchJson.outcome("""{"result":${result(before = verified)},"intent":$pending}""")
        assertEquals(outcome.stateBeforeBlock, wallet.stateBeforeBlock)
    }

    private val beforeMetadata = """{"height":29,"core_chain_locked_height":12,"epoch":2,
        "time_ms":98,"protocol_version":16,"chain_id":"local"}"""

    private fun evidence(before: String, receipt: String = this.receipt) = """
        {"guarantee":{"type":"affected_state","tag":1},"execution_proved":true,
         "owner_balance":null,
         "metadata":{"height":30,"core_chain_locked_height":12,"epoch":2,
                     "time_ms":99,"protocol_version":16,"chain_id":"local"},
         "receipt":$receipt,"state_before_block":$before}
    """.trimIndent()

    @Test
    fun should_read_the_wait_evidence_of_a_typed_write() {
        val read = BatchJson.waitEvidence(evidence("""{"type":"not_in_response","tag":0}"""))
        assertEquals(
            WaitEvidence(
                guarantee = ProofGuarantee.AffectedState,
                executionProved = true,
                ownerBalance = null,
                metadata = BatchResponseMetadata(30u, 12u, 2u, 99u, 16u, "local"),
                receipt = VerifiedTransactionReceipt(23uL, 0u, 100),
                stateBeforeBlock = StateBeforeBlockVerification.NotInResponse,
            ),
            read,
        )
        assertNull(BatchJson.waitEvidence(evidence("""{"type":"not_readable","tag":1}""", "null")).receipt)
        assertEquals(42, TypedWaitResult(42, WaitEvidenceResult.Available(read)).value)
        assertThrows(NoSuchElementException::class.java) {
            BatchJson.waitEvidence(evidence("""{"type":"not_in_response","tag":0}""").replace(""""execution_proved":true,""", ""))
        }
    }

    /**
     * A typed write (a vote) that succeeded returns its evidence, or why there is none, and the
     * reader never throws for it: no text is [WalletWriteEvidenceResult.NotWritten], text that is
     * not the object is [WalletWriteEvidenceResult.Unreadable] with what did not read. These are
     * the wallet writes' own reasons, read the same way for both families.
     */
    @Test
    fun should_read_a_typed_writes_evidence_or_why_there_is_none_without_throwing() {
        val text = evidence("""{"type":"not_in_response","tag":0}""")
        val read = BatchJson.waitEvidence(text)
        assertEquals(WaitEvidenceResult.Available(read), waitEvidenceResultOf(text))
        assertEquals(WaitEvidenceResult.Available(read), waitEvidenceResult(text))

        // Missing: the same reason a wallet write gives for none.
        assertSame(WalletWriteEvidenceResult.NotWritten, waitEvidenceResultOf(null))
        assertSame(walletWriteEvidenceOf(null), waitEvidenceResult(null))

        // Unreadable: a field missing, a value of the wrong shape, text that is not JSON.
        for (broken in listOf(
            text.replace(""""execution_proved":true,""", ""),
            text.replace(""""height":30""", """"height":"thirty""""),
            "not json",
        )) {
            val unreadable = waitEvidenceResult(broken)
            assertTrue("$broken -> $unreadable", unreadable is WalletWriteEvidenceResult.Unreadable)
            assertTrue((unreadable as WalletWriteEvidenceResult.Unreadable).reason.isNotBlank())
        }
        assertTrue(
            (waitEvidenceResult(text.replace(""""execution_proved":true,""", "")) as WalletWriteEvidenceResult.Unreadable)
                .reason.startsWith("java.util.NoSuchElementException"),
        )
    }

    /**
     * [evidenceOrThrow] gives the evidence that read, and throws for none through the native
     * handback failure. Without the native library (the plain JVM) that failure cannot load, so
     * what is thrown is the linkage error of that path; with it (`-PhostJniLibs`) it is the
     * handback failure, whose class is checked. Never an ordinary error: the instrumented
     * `FfiSmokeTest.evidenceOrThrowThrowsTheHandbackFailure` checks the class on a device.
     */
    @Test
    fun should_give_the_evidence_or_throw_as_the_votes_did_before() {
        val read = BatchJson.waitEvidence(evidence("""{"type":"not_in_response","tag":0}"""))
        assertSame(read, WaitEvidenceResult.Available(read).evidenceOrThrow())
        for (none in listOf<WaitEvidenceResult>(
            WalletWriteEvidenceResult.NotWritten,
            WalletWriteEvidenceResult.Unreadable("broken"),
        )) {
            when (val thrown = assertThrows(Throwable::class.java) { none.evidenceOrThrow() }) {
                is LinkageError -> Unit
                is DashSdkError -> {
                    assertEquals("$none", PaymentDelivery.MAYBE_SENT, thrown.delivery)
                    assertFalse("$none", thrown.isRetryable)
                    assertFalse("$none", thrown.isPlatformRefusal)
                }
                else -> throw AssertionError("$none threw $thrown, not the handback failure", thrown)
            }
        }
    }

    @Test
    fun should_read_each_shape_of_the_state_before_a_typed_write() {
        val metadata = BatchResponseMetadata(29u, 12u, 2u, 98u, 16u, "local")
        val transfer = """{"type":"verified_balance_transfer","tag":3,
            "sender":{"identity_id":"a","balance":18446744073709551615,"revision":null},
            "recipient":{"identity_id":"b","balance":null,"revision":null},
            "owner_balance":null,"metadata":$beforeMetadata}"""
        val identity = """{"type":"verified_identity","tag":4,
            "identity":{"identity_id":"a","balance":5,"revision":3},
            "owner_balance":7,"metadata":$beforeMetadata}"""
        val entries = """{"type":"verified_entries","tag":5,"entries":[
            {"key":{"type":"address_balance","tag":12,"address":"00aa"},
             "state":{"type":"value","tag":0,"value":{"type":"address_funds","tag":9,"nonce":4,"balance":18446744073709551615}}},
            {"key":{"type":"identity_revision","tag":11,"identity_id":"a"},
             "state":{"type":"value","tag":0,"value":{"type":"revision","tag":8,"revision":2}}},
            {"key":{"type":"credit_pool_nullifier","tag":13,"nullifier":"bb"},"state":{"type":"absent","tag":1}}],
            "owner_balance":null,"metadata":$beforeMetadata}"""
        for ((before, expected) in listOf(
            transfer to StateBeforeBlockVerification.VerifiedBalanceTransfer(
                IdentityStateBeforeBlock("a", ULong.MAX_VALUE, null),
                IdentityStateBeforeBlock("b", null, null),
                null,
                metadata,
            ),
            identity to StateBeforeBlockVerification.VerifiedIdentity(IdentityStateBeforeBlock("a", 5u, 3u), 7u, metadata),
            entries to StateBeforeBlockVerification.VerifiedEntries(
                listOf(
                    StateEntry(StateKey.AddressBalance("00aa"), EntryState.Value(StateValue.AddressFunds(4u, ULong.MAX_VALUE))),
                    StateEntry(StateKey.IdentityRevision("a"), EntryState.Value(StateValue.Revision(2u))),
                    StateEntry(StateKey.CreditPoolNullifier("bb"), EntryState.Absent),
                ),
                null,
                metadata,
            ),
        )) {
            assertEquals(expected, BatchJson.waitEvidence(evidence(before)).stateBeforeBlock)
        }
        // A batch's before side reads as it does beside a batch outcome.
        val batch = """{"type":"verified","tag":2,"items":[],"batch_entries":[],"owner_balance":null,"metadata":$beforeMetadata}"""
        assertEquals(
            StateBeforeBlockVerification.Verified(BatchStateBeforeBlock(emptyList(), emptyList(), null, metadata)),
            BatchJson.waitEvidence(evidence(batch)).stateBeforeBlock,
        )
    }

    @Test
    fun should_refuse_an_outcome_without_its_state_before_the_block() {
        val missing = result().replace(""","state_before_block":{"type":"not_in_response","tag":0}""", "")
        assertThrows(NoSuchElementException::class.java) { BatchJson.outcome(missing) }
    }

    /**
     * A batch whose native call succeeded went out and was not refused, so it is never thrown as a
     * failure: the call returns its result, or why there is none, in the other writes' words.
     */
    @Test
    fun should_return_the_result_of_a_call_that_succeeded_or_say_why_there_is_none() = runTest {
        val sdk = result()
        val wallet = """{"result":$sdk,"intent":$pending}"""
        for (text in listOf(sdk, wallet)) {
            assertEquals(
                BatchOutcome.Available(BatchJson.outcome(text)),
                null.submitBatch(emptyList()) { _, _ -> text },
            )
        }

        assertSame(WalletWriteEvidenceResult.NotWritten, null.submitBatch(emptyList()) { _, _ -> null })

        for ((broken, part) in listOf(
            "not json" to "not json",
            "{}" to "items",
            sdk.replace(""","state_before_block":{"type":"not_in_response","tag":0}""", "") to "state_before_block",
            """{"result":$sdk,"intent":{"intent_id":"aa"}}""" to "state",
            """{"result":{},"intent":$pending}""" to "items",
        )) {
            val outcome = null.submitBatch(emptyList()) { _, _ -> broken }
            assertTrue("$broken -> $outcome", outcome is WalletWriteEvidenceResult.Unreadable)
            val reason = (outcome as WalletWriteEvidenceResult.Unreadable).reason
            assertTrue("$reason does not name $part", reason.contains(part))
        }
    }

    @Test
    fun should_return_an_outcome_that_does_not_read_even_if_cancelled_during_the_native_call() = runTest {
        var observed: BatchOutcome? = null
        val operation = launch {
            val caller = coroutineContext[Job]!!
            observed = null.submitBatch(emptyList()) { _, _ ->
                caller.cancel()
                null
            }
        }
        operation.join()
        assertSame(WalletWriteEvidenceResult.NotWritten, observed)
    }

    @Test
    fun should_never_treat_an_incomplete_envelope_as_an_unsigned_sdk_error() {
        for (text in listOf("{}", """{"error":null}""", """{"intent":null}""", """{"intent":$pending}""")) {
            val error = BatchJson.failure(text, "native")
            assertEquals(BatchError.UnreadableOutcome("native"), error)
            assertEquals(true, error.mayStillExecute)
        }
    }

    @Test
    fun should_distinguish_null_fields_from_missing_or_unreadable_fields() = runTest {
        assertEquals(BatchError.SdkError("native"), BatchJson.failure("""{"error":null,"intent":null}""", "native"))
        for (text in listOf("{", """{"error":{},"intent":null}""", """{"error":null,"intent":{}}""")) {
            try {
                null.submitBatch(emptyList()) { _, slot ->
                    slot[0] = text
                    throw DashSDKException(1, "native")
                }
                error("Expected an unreadable report")
            } catch (e: BatchException) {
                assertEquals(true, e.mayStillExecute)
                assertEquals(text, e.errorJson)
            }
        }
    }

    @Test
    fun should_read_pending_records_and_each_recovery_outcome() = runTest {
        val intent = BatchJson.pending("[$pending]").single()
        assertEquals("contract", intent.firstContract)
        assertEquals(BatchJson.outcome("""{"result":${result()},"intent":$pending}""").intent, intent)
        assertEquals(intent, null.batchCall(BatchJson::resolved) { pending })
        assertEquals(true, intent.mayStillExecute)
        val included = """{"type":"included","tag":1,"attempt_id":"aa","receipt":$receipt}"""
        val consumed = """{"type":"first_nonce_consumed","tag":2}"""
        for ((state, expected) in listOf(
            included to BatchIntent.State.Included("aa", VerifiedTransactionReceipt(23u, 0u, 100)),
            consumed to BatchIntent.State.FirstNonceConsumed,
        )) {
            val resolved = pending.replace("""{"type":"unresolved","tag":0}""", state)
                .replace(""""held_nonces":[{"contract_id":"contract","first":4,"last":5}]""", """"held_nonces":[]""")
            val outcome = null.batchCall(BatchJson::resolved) { answering(resolved, mayStillExecute = false) }
            assertEquals(expected, outcome.state)
            assertEquals(false, outcome.mayStillExecute)
            assertEquals(emptyList<BatchIntent.NonceRange>(), outcome.heldNonces)
        }
    }

    @Test
    fun should_not_treat_a_missing_record_as_proof_that_a_batch_was_never_sent() = runTest {
        try {
            null.batchCall(BatchJson::resolved) {
                throw DashSDKException(1111, "unknown intent", null, PaymentDelivery.MAYBE_SENT)
            }
            error("Expected a lookup failure")
        } catch (e: BatchException) {
            assertEquals(DashSdkError.PlatformWallet.PendingBatchNotFound::class, e.underlying::class)
            assertNull(e.error.intent)
            assertEquals(true, e.mayStillExecute)
        }
    }

    @Test
    fun should_use_native_delivery_for_the_same_store_error_on_submission_and_resolution() = runTest {
        for (delivery in listOf(PaymentDelivery.NOT_SENT, PaymentDelivery.MAYBE_SENT)) {
            try {
                null.batchCall(BatchJson::resolved) {
                    throw DashSDKException(1110, "store unavailable", null, delivery)
                }
                error("Expected a store failure")
            } catch (e: BatchException) {
                assertNull(e.errorJson)
                assertEquals(delivery, e.underlying.delivery)
                assertEquals(delivery == PaymentDelivery.MAYBE_SENT, e.mayStillExecute)
            }
        }
    }

    @Test
    fun should_keep_a_native_maybe_sent_warning_even_with_a_terminal_record() = runTest {
        val terminal = pending.replace("unresolved", "first_nonce_consumed").replace("\"tag\":0", "\"tag\":2")
        try {
            null.batchCall(BatchJson::resolved) { slot ->
                slot[0] = """{"error":null,"intent":$terminal}"""
                throw DashSDKException(1113, "resolution failed", null, PaymentDelivery.MAYBE_SENT)
            }
            error("Expected a recovery failure")
        } catch (e: BatchException) {
            assertEquals(BatchIntent.State.FirstNonceConsumed, e.error.intent?.state)
            assertEquals("the record agrees with its error", true, e.error.intent?.mayStillExecute)
            assertEquals(true, e.mayStillExecute)
        }
    }

    private val terminalStates = listOf(
        """{"type":"included","tag":1,"attempt_id":"aa","receipt":{"block_height":42,"code":40105,"gas_used":9}}""",
        """{"type":"first_nonce_consumed","tag":2}""",
    )
    private val futureState = """{"type":"future_state","tag":7}"""

    private fun recordIn(state: String) = pending.replace("""{"type":"unresolved","tag":0}""", state)

    /** What a failed wallet submission throws for [envelope] under Rust's class. */
    private suspend fun failedSubmission(envelope: String?, delivery: PaymentDelivery?): BatchException = try {
        null.submitBatch(emptyList()) { _, slot ->
            slot[0] = envelope
            throw DashSDKException(1006, "native", null, delivery)
        }
        error("Expected a failed submission")
    } catch (e: BatchException) {
        e
    }

    private val paidReceipt = """{"block_height":42,"code":40105,"gas_used":9}"""

    private fun refused(receipt: String, paid: Boolean) =
        """{"type":"refused","tag":1,"consensus_code":40105,"consensus_kind":"state","message":"duplicate",
            "item_index":1,"receipt":$receipt,"proved_included_paid":$paid}"""

    private fun missingDetail(receipt: String, paid: Boolean) =
        """{"type":"missing_detail","tag":2,"code":40105,"message":"hint","item_index":null,
            "receipt":$receipt,"proved_included_paid":$paid}"""

    /**
     * Rust's answer in the record is passed on beside every state and every
     * class, also where they seem to say otherwise. `BatchMarshallingTests` of
     * SwiftDashSDK holds the same.
     */
    private suspend fun assertTheRecordDecides(error: String, type: Class<out BatchError>) {
        for (state in terminalStates + futureState + """{"type":"unresolved","tag":0}""") {
            for (delivery in listOf(PaymentDelivery.MAYBE_SENT, PaymentDelivery.NOT_SENT, null)) {
                for (answer in listOf(true, false)) {
                    val record = answering(recordIn(state), mayStillExecute = answer)
                    val e = failedSubmission("""{"error":$error,"intent":$record}""", delivery)
                    assertEquals(type, e.error::class.java)
                    assertEquals("$type in $state under $delivery", answer, e.mayStillExecute)
                    assertEquals("the record agrees with its error", answer, e.error.intent?.mayStillExecute)
                }
            }
        }
    }

    /** A call written before `mayStillExecute` was an argument must not turn into a "no". */
    @Test
    fun should_keep_the_meaning_of_a_record_built_by_position() {
        val record = BatchIntent(
            "aa", emptyList(), BatchIntent.State.Unresolved, null, null, null, null, null, null, false,
        )
        assertFalse(record.neverSent)
        assertTrue(record.mayStillExecute)
    }

    @Test
    fun should_read_a_record_without_rusts_answers_as_unreadable() = runTest {
        for (field in listOf("\"may_still_execute\":true", "\"never_sent\":false")) {
            val without = pending.replace(field, "\"absent\":0")
            for (delivery in listOf(PaymentDelivery.MAYBE_SENT, PaymentDelivery.NOT_SENT)) {
                val e = failedSubmission("""{"error":null,"intent":$without}""", delivery)
                assertEquals(BatchError.UnreadableOutcome::class, e.error::class)
                assertTrue(e.mayStillExecute)
            }
        }
    }

    @Test
    fun should_say_a_batch_refused_in_a_block_can_no_longer_execute() = runTest {
        val record = answering(recordIn(terminalStates.first()), mayStillExecute = false)
        val e = failedSubmission(
            """{"error":${refused(paidReceipt, true)},"intent":$record}""", PaymentDelivery.MAYBE_SENT,
        )
        assertTrue((e.error as BatchError.Refused).refusal.provedIncludedPaid)
        assertEquals(PaymentDelivery.MAYBE_SENT, e.underlying.delivery)
        assertFalse(e.mayStillExecute)
    }

    @Test
    fun should_say_a_batch_refused_without_a_proof_may_still_execute() = runTest {
        val e = failedSubmission(
            """{"error":${refused("null", false)},"intent":$pending}""", PaymentDelivery.MAYBE_SENT,
        )
        assertFalse((e.error as BatchError.Refused).refusal.provedIncludedPaid)
        assertTrue(e.mayStillExecute)
    }

    @Test
    fun should_let_the_record_decide_for_a_refused_submission() = runTest {
        assertTheRecordDecides(refused("null", false), BatchError.Refused::class.java)
    }

    @Test
    fun should_let_the_record_decide_for_a_refusal_with_missing_detail() = runTest {
        assertTheRecordDecides(missingDetail("null", false), BatchError.MissingDetail::class.java)
        assertTheRecordDecides(missingDetail(paidReceipt, true), BatchError.MissingDetail::class.java)
    }

    @Test
    fun should_let_the_record_decide_when_execution_was_not_proved() = runTest {
        assertTheRecordDecides(
            """{"type":"execution_not_proved","tag":3,"message":"state only"}""", BatchError.ExecutionNotProved::class.java,
        )
    }

    @Test
    fun should_let_the_record_decide_for_a_node_reported_shortfall() = runTest {
        assertTheRecordDecides(
            """{"type":"insufficient_balance","tag":0,"required":15,"found":2}""", BatchError.InsufficientBalance::class.java,
        )
    }

    @Test
    fun should_let_the_record_decide_for_an_untyped_or_unknown_failure_after_sending() = runTest {
        assertTheRecordDecides("null", BatchError.FailedAfterSigning::class.java)
        assertTheRecordDecides("""{"type":"future_error","tag":99}""", BatchError.Other::class.java)
    }

    @Test
    fun should_say_a_batch_signed_and_never_sent_cannot_execute() = runTest {
        for (error in listOf("null", """{"type":"future_error","tag":99}""")) {
            val unsent = answering(pending, mayStillExecute = false, neverSent = true)
            val notSent = failedSubmission("""{"error":$error,"intent":$unsent}""", PaymentDelivery.NOT_SENT)
            assertEquals(BatchIntent.State.Unresolved, notSent.error.intent?.state)
            assertEquals(true, notSent.error.intent?.neverSent)
            assertEquals("the record agrees with its error", false, notSent.error.intent?.mayStillExecute)
            assertFalse(notSent.mayStillExecute)
            val kept = failedSubmission("""{"error":$error,"intent":$pending}""", PaymentDelivery.MAYBE_SENT)
            assertEquals(false, kept.error.intent?.neverSent)
            assertTrue(kept.mayStillExecute)
        }
    }

    @Test
    fun should_say_an_unreadable_report_may_still_execute_whatever_the_class() = runTest {
        for (delivery in listOf(PaymentDelivery.NOT_SENT, PaymentDelivery.MAYBE_SENT, null)) {
            val e = failedSubmission("{", delivery)
            assertEquals(BatchError.UnreadableOutcome::class, e.error::class)
            assertTrue("$delivery", e.mayStillExecute)
        }
    }

    @Test
    fun should_let_the_native_class_decide_for_a_failed_submission_without_a_record() = runTest {
        val shortfall = """{"error":{"type":"insufficient_balance","tag":0,"required":15,"found":2},"intent":null}"""
        for (envelope in listOf(null, """{"error":null,"intent":null}""", shortfall)) {
            assertFalse(failedSubmission(envelope, PaymentDelivery.NOT_SENT).mayStillExecute)
            assertFalse(failedSubmission(envelope, null).mayStillExecute)
            // How the JNI bridge reports an outcome it could not hand back.
            assertTrue(failedSubmission(envelope, PaymentDelivery.MAYBE_SENT).mayStillExecute)
        }
    }

    @Test
    fun should_let_the_native_class_decide_for_a_failed_resolution_without_a_record() = runTest {
        for (envelope in listOf("""{"error":null,"intent":null}""", null)) {
            for (delivery in listOf(PaymentDelivery.MAYBE_SENT, null, PaymentDelivery.NOT_SENT)) {
                try {
                    null.batchCall(BatchJson::resolved) { slot ->
                        slot[0] = envelope
                        throw DashSDKException(1113, "resolution failed", null, delivery)
                    }
                    error("Expected a recovery failure")
                } catch (e: BatchException) {
                    assertEquals("$envelope under $delivery", delivery != PaymentDelivery.NOT_SENT, e.mayStillExecute)
                }
            }
        }
    }

    @Test
    fun should_preserve_the_record_on_a_failed_resolution() = runTest {
        val envelope = """{"error":null,"intent":$pending}"""
        try {
            null.batchCall(BatchJson::resolved) { slot ->
                slot[0] = envelope
                throw DashSDKException(1113, "proof unavailable", null, PaymentDelivery.MAYBE_SENT)
            }
            error("Expected a recovery failure")
        } catch (e: BatchException) {
            assertEquals(true, e.mayStillExecute)
            assertEquals(DashSdkError.PlatformWallet.PendingBatchResolution::class, e.underlying::class)
            assertEquals(envelope, e.errorJson)
            assertEquals(BatchJson.resolved(pending), e.error.intent)
        }
    }

    @Test
    fun should_return_the_outcome_in_two_parts() {
        val sdk = BatchJson.outcome(result())
        val wallet = BatchJson.outcome("""{"result":${result("null")},"intent":$pending}""")
        assertEquals(VerifiedTransactionReceipt(23uL, 0u, 100), sdk.receipt)
        assertNull(sdk.intent)
        assertNull(wallet.receipt)
        assertEquals(sdk.copy(receipt = null, intent = wallet.intent), wallet)
        assertEquals(ProofGuarantee.AffectedState, wallet.guarantee)
        assertEquals(ULong.MAX_VALUE, wallet.ownerBalance)
        assertEquals(BatchResponseMetadata(30u, 12u, 2u, 99u, 16u, "local"), wallet.metadata)
        assertEquals(listOf(BatchItemKind.TokenTransfer, BatchItemKind.DocumentCreate), sdk.items.map { it.kind })
        assertEquals(listOf(0u, 1u), sdk.items.map { it.itemIndex })
        assertEquals(EntryState.Absent, sdk.items.first().entries.single().state)
        assertEquals(StateKey.TokenBalance("token", "owner"), sdk.batchEntries.single().key)
        assertEquals(EntryState.Value(StateValue.TokenAmount(5u)), sdk.batchEntries.single().state)
        val intent = requireNotNull(wallet.intent)
        assertEquals(BatchIntent.State.Unresolved, intent.state)
        assertEquals(listOf("split", "legacy"), intent.attempts.map { it.form })
        assertEquals(intent.nonces, intent.heldNonces)
        assertEquals(BatchIntent.NonceRange("contract", 4u, 5u), intent.heldNonces!!.single())
        assertEquals(listOf("cc"), intent.notesSpentElsewhere)
    }

    @Test
    fun should_deliver_a_kind_the_sdk_does_not_model_as_other() {
        for ((type, tag) in listOf("other" to 255, "future_kind" to 99, "value" to 99, "future_kind" to 0)) {
            val raw = """{"type":"$type","tag":$tag,"wire_tag":42,"bytes":"ff","data":{"x":1}}"""
            val payload = Json.parseToJsonElement(raw).jsonObject
            val output = BatchJson.outcome(result(receipt, raw, raw, raw, raw, raw))
            val item = output.items.first()
            assertEquals(BatchItemKind.Other(tag, payload), item.kind)
            assertEquals(StateKey.Other(tag, payload), item.entries.single().key)
            assertEquals(EntryState.Other(tag, payload), item.entries.single().state)
            assertEquals(EntryState.Value(StateValue.Other(tag, payload)), output.batchEntries.single().state)
            assertEquals(ProofGuarantee.Other(tag, payload), output.guarantee)
        }
    }

    @Test
    fun should_fail_locally_below_the_floor_and_never_split_a_batch() = runTest {
        val items = BatchBuilder().add(BatchItem.TokenBurn(id, 0u, 5u))
            .add(BatchItem.DocumentDelete(id, "note", id)).build()
        var calls = 0
        val envelope = """{"error":{"type":"insufficient_balance","tag":0,"required":15,"found":2},"intent":null}"""
        try {
            null.submitBatch(items) { json, error ->
                calls++
                val sent = Json.parseToJsonElement(json).jsonArray
                assertEquals(
                    listOf("token_burn", "document_delete"),
                    sent.map { it.jsonObject.getValue("kind").jsonPrimitive.content },
                )
                error[0] = envelope
                throw DashSDKException(5, "balance below floor")
            }
            error("Expected a typed failure")
        } catch (e: BatchException) {
            assertEquals(BatchError.InsufficientBalance(15u, 2u, null), e.error)
            assertEquals(envelope, e.errorJson)
            assertEquals("balance below floor", e.message)
        }
        assertEquals(1, calls)
    }

    @Test
    fun should_keep_the_index_and_amounts_of_an_admission_shortfall() {
        val text = """
            {"error":{"type":"refused","tag":1,"consensus_code":40210,"consensus_kind":"state",
                      "consensus_detail":null,"message":"insufficient balance","item_index":1,
                      "required":24000000,"found":23000000,"receipt":null,"proved_included_paid":false},
             "intent":$pending}
        """
        val error = BatchJson.failure(text, "refused") as BatchError.Refused
        assertEquals(BatchIntent.State.Unresolved, error.intent?.state)
        assertNull(error.refusal.receipt)
        assertFalse(error.refusal.provedIncludedPaid)
        with(error.refusal.hints) {
            assertEquals(40210u, consensusCode)
            assertEquals(1u, itemIndex)
            assertEquals(24_000_000uL, required)
            assertEquals(23_000_000uL, found)
        }
    }

    @Test
    fun should_read_a_refusal_with_consensus_detail() {
        val actor = "4vJ9JU1bJJE96FWSJKvHsmmFADCg4gpZQff4P3bkLKi"
        fun detail(reason: String) = """
            {"type":"documentActionNotPermitted","documentId":"$id","documentTypeName":"page",
             "action":"replace","actorId":"$actor","reason":"$reason"}
        """
        fun hints(detail: String, code: UInt = 40156u): BatchRefusal.Hints {
            val text = """
                {"error":{"type":"refused","tag":1,"consensus_code":$code,"consensus_kind":"state",
                          "consensus_detail":$detail,"message":"node hint","item_index":3,
                          "receipt":null,"proved_included_paid":false},"intent":null}
            """
            val error = BatchJson.failure(text, "native") as BatchError.Refused
            return error.refusal.hints.also {
                assertEquals(code, it.consensusCode)
                assertEquals("state", it.consensusKind)
                assertEquals("node hint", it.message)
                assertEquals(3u, it.itemIndex)
                assertNull(it.required)
                assertNull(it.found)
            }
        }
        for ((name, reason) in listOf(
            "FieldsNotGranted" to DocumentActionNotPermitted.Reason.FIELDS_NOT_GRANTED,
            "NotPermitted" to DocumentActionNotPermitted.Reason.NOT_PERMITTED,
        )) {
            assertEquals(
                DocumentActionNotPermitted(id, "page", "replace", actor, reason),
                hints(detail(name)).documentActionNotPermitted,
            )
        }
        for (invalid in listOf("null", "[]", "{}", detail("future"))) {
            assertNull(hints(invalid).documentActionNotPermitted)
        }
        assertNull(hints(detail("NotPermitted"), 40001u).documentActionNotPermitted)
    }

    @Test
    fun should_keep_unverified_node_hints_separate_from_a_paid_refusal() {
        val paid = """{"block_height":21,"code":8,"gas_used":70}"""
        val included = """
            {"intent_id":"aa","attempts":[{"id":"aa","form":"legacy"}],
             "state":{"type":"included","tag":1,"attempt_id":"aa","receipt":$paid},
             "may_still_execute":false,"never_sent":false}
        """
        for (proved in listOf(true, false)) {
            val text = """
                {"error":{"type":"refused","tag":1,"consensus_code":40001,"consensus_kind":"state",
                          "message":"node hint","item_index":3,"receipt":${if (proved) paid else "null"},
                          "proved_included_paid":$proved},"intent":${if (proved) included else pending}}
            """
            val error = BatchJson.failure(text, "native") as BatchError.Refused
            val expected = if (proved) VerifiedTransactionReceipt(21u, 8u, 70) else null
            assertEquals(BatchRefusal.Hints(40001u, "state", "node hint", 3u), error.refusal.hints)
            assertEquals(proved, error.refusal.provedIncludedPaid)
            assertEquals(expected, error.refusal.receipt)
            assertEquals(
                expected?.let { BatchIntent.State.Included("aa", it) } ?: BatchIntent.State.Unresolved,
                error.intent?.state,
            )
        }
    }

    /**
     * A refused batch's typed error carries the state around its receipt's
     * block as Rust wrote it, in both refusal forms, each side decoded as the
     * state before a block is; a pair that does not decode, or none, leaves the
     * refusal and its receipt as they are.
     */
    @Test
    fun should_read_the_state_around_a_refused_batchs_block_beside_its_receipt() {
        val paid = """{"block_height":42,"code":8,"gas_used":9}"""
        fun side(height: Int, balance: Int) = """{"type":"verified","tag":2,"items":[],"batch_entries":[],
            "owner_balance":$balance,"metadata":{"height":$height,"core_chain_locked_height":12,"epoch":2,
            "time_ms":98,"protocol_version":16,"chain_id":"local"}}"""
        val pairJson = """{"before":${side(41, 10000)},"after":${side(42, 9991)}}"""
        fun verified(height: Int, balance: Int) = StateBeforeBlockVerification.Verified(
            BatchStateBeforeBlock(
                emptyList(), emptyList(), balance.toULong(),
                BatchResponseMetadata(height.toULong(), 12u, 2u, 98u, 16u, "local"),
            ),
        )
        val pair = RefusalStateAroundBlock(verified(41, 10000), verified(42, 9991))
        fun refused(state: String) = """
            {"error":{"type":"refused","tag":1,"consensus_code":40001,"consensus_kind":"state",
                      "message":"node hint","item_index":3,"receipt":$paid,"state_around_block":$state,
                      "proved_included_paid":true},"intent":$pending}
        """
        fun missingDetail(state: String) = """
            {"error":{"type":"missing_detail","tag":2,"code":8,"message":"node hint","item_index":null,
                      "receipt":$paid,"state_around_block":$state,"proved_included_paid":true},
             "intent":$pending}
        """

        val refusal = (BatchJson.failure(refused(pairJson), "native") as BatchError.Refused).refusal
        assertEquals(pair, refusal.stateAroundBlock)
        assertEquals(VerifiedTransactionReceipt(42u, 8u, 9), refusal.receipt)
        val missing = BatchJson.failure(missingDetail(pairJson), "native") as BatchError.MissingDetail
        assertEquals(pair, missing.stateAroundBlock)
        assertEquals(VerifiedTransactionReceipt(42u, 8u, 9), missing.receipt)

        for (unreadable in listOf("null", "{}", "[]", """{"before":${side(41, 1)}}""")) {
            val refused = BatchJson.failure(refused(unreadable), "native") as BatchError.Refused
            assertNull(unreadable, refused.refusal.stateAroundBlock)
            assertEquals(42uL, refused.refusal.receipt?.blockHeight)
            val missingOne = BatchJson.failure(missingDetail(unreadable), "native") as BatchError.MissingDetail
            assertNull(unreadable, missingOne.stateAroundBlock)
            assertEquals(42uL, missingOne.receipt?.blockHeight)
        }
    }

    @Test
    fun should_preserve_a_signed_intent_without_a_typed_error() = runTest {
        try {
            null.submitBatch(emptyList()) { _, error ->
                error[0] = """{"error":null,"intent":$pending}"""
                throw DashSDKException(8, "timeout")
            }
            error("Expected a signed intent")
        } catch (e: BatchException) {
            val failure = e.error as BatchError.FailedAfterSigning
            assertEquals("timeout", failure.underlyingMessage)
            assertEquals(BatchIntent.State.Unresolved, failure.intent.state)
            assertEquals(listOf("aa", "bb"), failure.intent.attempts.map { it.id })
        }
    }

    @Test
    fun should_preserve_proved_inclusion_after_an_untyped_failure() {
        val included = """
            {"intent_id":"aa","attempts":[{"id":"aa","form":"legacy"}],
             "state":{"type":"included","tag":1,"attempt_id":"aa","receipt":$receipt},
             "may_still_execute":false,"never_sent":false}
        """
        val error = BatchJson.failure("""{"error":null,"intent":$included}""", "proof unavailable")
            as BatchError.FailedAfterSigning
        assertEquals("proof unavailable", error.underlyingMessage)
        assertEquals(BatchIntent.State.Included("aa", VerifiedTransactionReceipt(23u, 0u, 100)), error.intent.state)
    }

    @Test
    fun should_keep_maybe_sent_when_the_intent_cannot_be_returned() = runTest {
        try {
            null.submitBatch(emptyList()) { _, _ ->
                throw DashSDKException(1002, "cannot return outcome", null, PaymentDelivery.MAYBE_SENT)
            }
            error("Expected a failure without an envelope")
        } catch (e: BatchException) {
            assertNull(e.error.intent)
            assertEquals(PaymentDelivery.MAYBE_SENT, e.underlying.delivery)
        }
    }

    @Test
    fun should_keep_the_delivered_envelope_when_jni_falls_back_to_a_runtime_exception() = runTest {
        val envelope = """{"error":null,"intent":$pending}"""
        val fallback = RuntimeException("native timeout")
        try {
            null.submitBatch(emptyList()) { _, error ->
                error[0] = envelope
                throw fallback
            }
            error("Expected a signed failure")
        } catch (e: BatchException) {
            assertEquals(envelope, e.errorJson)
            assertEquals(BatchIntent.State.Unresolved, e.error.intent?.state)
            assertEquals("native timeout", e.message)
            assertSame(fallback, e.underlying.cause)
        }
    }

    @Test
    fun should_propagate_cancellation_and_plain_failures_without_an_envelope() = runTest {
        for (cause in listOf(CancellationException("cancelled"), IllegalStateException("wallet closed"))) {
            try {
                null.submitBatch(emptyList()) { _, error ->
                    if (cause is CancellationException) error[0] = """{"error":null,"intent":$pending}"""
                    throw cause
                }
                error("Expected the original failure")
            } catch (e: Exception) {
                assertEquals(cause::class, e::class)
                assertEquals(cause.message, e.message)
            }
        }
    }

    @Test
    fun should_keep_unknown_typed_errors_and_their_signed_intents() {
        for ((type, tag) in listOf("future_error" to 99, "other" to 255, "refused" to 99)) {
            val raw = """{"type":"$type","tag":$tag,"detail":{"value":42}}"""
            val error = BatchJson.failure("""{"error":$raw,"intent":$pending}""", "native")
            assertEquals(BatchError.Other(tag, Json.parseToJsonElement(raw).jsonObject, error.intent), error)
            assertEquals(BatchIntent.State.Unresolved, error.intent?.state)
        }
    }

    @Test
    fun should_return_a_signed_failure_even_if_cancelled_during_the_native_call() = runTest {
        var observed: BatchError? = null
        val operation = launch {
            val caller = coroutineContext[Job]!!
            try {
                null.submitBatch(emptyList()) { _, error ->
                    error[0] = """{"error":null,"intent":$pending}"""
                    caller.cancel()
                    throw DashSDKException(8, "timeout")
                }
            } catch (e: BatchException) {
                observed = e.error
            }
        }
        operation.join()
        assertEquals(BatchIntent.State.Unresolved, observed?.intent?.state)
    }

    @Test
    fun should_decode_commitments_pricing_and_optional_group_power() {
        val state = """{"type":"commitment","tag":2,"stored":"ac","matches_item":false}"""
        val pricing = """{"type":"token_pricing_schedule","tag":4,"pricing":{"type":"single_price","tag":0,"price":3}}"""
        val result = BatchJson.outcome(result(state = state, value = pricing))
        assertEquals(EntryState.Commitment("ac", false), result.items.first().entries.single().state)
        assertEquals(
            EntryState.Value(StateValue.TokenPricingSchedule(TokenPricing.SinglePrice(3u))),
            result.batchEntries.single().state,
        )
        val power = """{"type":"group_signer_power","tag":5,"member_power":7,"total_power":null}"""
        assertEquals(
            EntryState.Value(StateValue.GroupSignerPower(7u, null)),
            BatchJson.outcome(result(value = power)).batchEntries.single().state,
        )
    }

    @Test
    fun should_decode_missing_detail_execution_not_proved_and_untyped_failures() {
        val missing = """
            {"error":{"type":"missing_detail","tag":2,"code":55,"message":"hint","item_index":null,
                      "receipt":null,"proved_included_paid":false},"intent":$pending}
        """
        val detail = BatchJson.failure(missing, "native") as BatchError.MissingDetail
        assertEquals(BatchIntent.State.Unresolved, detail.intent?.state)
        assertEquals(BatchError.MissingDetail(55u, "hint", null, null, false, detail.intent), detail)
        val strict = """{"error":{"type":"execution_not_proved","tag":3,"message":"state only"},"intent":null}"""
        assertEquals(BatchError.ExecutionNotProved("state only", null), BatchJson.failure(strict, "native"))
        assertEquals(BatchError.SdkError("invalid input"), BatchJson.failure(null, "invalid input"))
    }

    @Test
    fun should_encode_every_input_kind_as_the_list_read_by_the_rust_ffi() {
        val payment = TokenPaymentInfo(3u, id, 4u, 5u, GasFeesPaidBy.PreferContractOwner)
        val items = listOf(
            BatchItem.DocumentCreate(
                id, "note", JsonObject(mapOf("title" to JsonPrimitive("first note"))), "01".repeat(32), 3u, payment,
            ),
            BatchItem.DocumentReplace(id, "note", id, JsonObject(emptyMap())),
            BatchItem.DocumentDelete(id, "note", id),
            BatchItem.DocumentTransfer(id, "note", id, id),
            BatchItem.DocumentUpdatePrice(id, "note", id, 4u),
            BatchItem.DocumentPurchase(id, "note", id, 4u),
            BatchItem.TokenMint(id, 2u, 1u, id, group = GroupActionInfo(1u, true)),
            BatchItem.TokenBurn(id, 2u, 1u, group = GroupActionInfo(1u, false, id)),
            BatchItem.TokenTransfer(id, 2u, ULong.MAX_VALUE, id, """note "A""""),
            BatchItem.TokenFreeze(id, 2u, id),
            BatchItem.TokenUnfreeze(id, 2u, id),
            BatchItem.TokenDestroyFrozenFunds(id, 2u, id),
            BatchItem.TokenClaim(id, 2u, TokenDistribution.PreProgrammed),
            BatchItem.TokenEmergencyAction(id, 2u, EmergencyAction.Pause),
            BatchItem.TokenSetPrice(id, 2u, TokenPricing.SetPrices(listOf(TokenPriceTier(10u, 12u)))),
            BatchItem.TokenSetPrice(id, 2u, TokenPricing.SinglePrice(9u)),
            BatchItem.TokenSetPrice(id, 2u, null),
            BatchItem.TokenDirectPurchase(id, 2u, 8u, 10u),
        )
        val expected = requireNotNull(javaClass.getResource("/golden/batch_items.json")).readText()
        assertEquals(Json.parseToJsonElement(expected), Json.parseToJsonElement(BatchJson.encode(items)))
    }
}
