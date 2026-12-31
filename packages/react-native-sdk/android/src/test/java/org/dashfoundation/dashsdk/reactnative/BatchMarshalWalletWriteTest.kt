package org.dashfoundation.dashsdk.reactnative

import java.util.Collections
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.cancel
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonObject
import org.dashfoundation.dashsdk.batch.AbsentWait
import org.dashfoundation.dashsdk.batch.BatchResponseMetadata
import org.dashfoundation.dashsdk.batch.EntryState
import org.dashfoundation.dashsdk.batch.IdentityStateBeforeBlock
import org.dashfoundation.dashsdk.batch.ProofGuarantee
import org.dashfoundation.dashsdk.batch.StateBeforeBlockVerification
import org.dashfoundation.dashsdk.batch.StateEntry
import org.dashfoundation.dashsdk.batch.StateKey
import org.dashfoundation.dashsdk.batch.StateValue
import org.dashfoundation.dashsdk.batch.StepEvidence
import org.dashfoundation.dashsdk.batch.StepWait
import org.dashfoundation.dashsdk.batch.VerifiedTransactionReceipt
import org.dashfoundation.dashsdk.batch.WaitEvidence
import org.dashfoundation.dashsdk.batch.WalletWriteEvidence
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceResult
import org.dashfoundation.dashsdk.batch.WriteStep
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.wallet.WalletDrainOutcome
import org.dashfoundation.dashsdk.wallet.WalletDrainOutpoint
import org.dashfoundation.dashsdk.wallet.WalletDrainWithEvidence
import org.json.JSONArray
import org.json.JSONObject
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

/**
 * The evidence of a wallet write's waits, as the Kotlin SDK hands it to the module, in the shape
 * of `src/tokens.ts`. The expected shapes come from `wallet-write-evidence.json` (test
 * resources), the file the TypeScript tests read too, and which iOS's `DashSdkBatchMarshal` gives
 * for the same SDK values: one JavaScript shape on both platforms.
 */
class BatchMarshalWalletWriteTest {

    private val fixture = JSONObject(
        checkNotNull(javaClass.getResourceAsStream("/wallet-write-evidence.json")) { "the fixture is missing" }
            .bufferedReader()
            .use { it.readText() },
    )

    /** Each case's `js`, by its name, as plain Kotlin values. */
    private val expected: Map<String, Any?> = fixture.getJSONArray("cases").let { cases ->
        (0 until cases.length()).associate { index ->
            val case = cases.getJSONObject(index)
            case.getString("name") to canonical(case.get("js"))
        }
    }

    private val unreadableReason: String = fixture.getJSONArray("cases").let { cases ->
        (0 until cases.length()).map { cases.getJSONObject(it) }.single { it.getString("name") == "unreadable" }
            .getString("unreadableReason")
    }

    private fun metadata(height: ULong) = BatchResponseMetadata(height, 7u, 3u, 1_800_000_000_000uL + height, 16u, "dash-test-1")

    /** A wait whose block holds the transition, with the identity's balance at the block before. */
    private val fullWait = WaitEvidence(
        guarantee = ProofGuarantee.AffectedState,
        executionProved = true,
        ownerBalance = 1_000u,
        metadata = metadata(42u),
        receipt = VerifiedTransactionReceipt(42u, 0u, 123),
        stateBeforeBlock = StateBeforeBlockVerification.VerifiedIdentity(
            IdentityStateBeforeBlock(TokensBase58.encode(ByteArray(32) { 4 }), 900u, null),
            null,
            metadata(41u),
        ),
    )

    /** A wait with no receipt, no balance and no state before the block. */
    private val bareWait = WaitEvidence(
        guarantee = ProofGuarantee.ExecutionProved,
        executionProved = true,
        ownerBalance = null,
        metadata = metadata(43u),
        receipt = null,
        stateBeforeBlock = StateBeforeBlockVerification.NotInResponse,
    )

    private fun id(byte: Int) = TokensBase58.encode(ByteArray(32) { byte.toByte() })

    /** A waited step of [step] in block [height], with the keys of [entries] at the block before. */
    private fun waitedWithEntries(
        step: WriteStep,
        ownerBalance: ULong?,
        vararg entries: StateEntry,
        height: ULong = 44u,
    ) = StepEvidence(
        step,
        StepWait.Waited(
            WaitEvidence(
                guarantee = ProofGuarantee.AffectedState,
                executionProved = true,
                ownerBalance = ownerBalance,
                metadata = metadata(height),
                receipt = VerifiedTransactionReceipt(height, 0u, 2100),
                stateBeforeBlock = StateBeforeBlockVerification.VerifiedEntries(entries.toList(), ownerBalance, metadata(height - 1u)),
            ),
        ),
    )

    /** The domain step of a DPNS registration: its document did not exist at the block before. */
    private val dpnsDomain = waitedWithEntries(
        WriteStep.named("dpns_domain"),
        897_000u,
        StateEntry(StateKey.Document(id(0x0e), "domain", id(0x1b), false), EntryState.Absent),
        height = 46u,
    )

    /**
     * One batch of a seed pool run in block [height]: a shield from an asset lock, with its
     * receipt when [withReceipt], and no state before the block in the response.
     */
    private fun seedBatch(height: ULong, withReceipt: Boolean) = StepEvidence(
        WriteStep.ShieldFromAssetLock,
        StepWait.Waited(
            WaitEvidence(
                guarantee = ProofGuarantee.AffectedState,
                executionProved = withReceipt,
                ownerBalance = null,
                metadata = metadata(height),
                receipt = if (withReceipt) VerifiedTransactionReceipt(height, 0u, 2100) else null,
                stateBeforeBlock = StateBeforeBlockVerification.NotInResponse,
            ),
        ),
    )

    private fun available(vararg steps: StepEvidence) =
        WalletWriteEvidenceResult.Available(WalletWriteEvidence(steps.toList()))

    /** The SDK value of each case of the fixture, as the Kotlin SDK reads its `evidenceJson`. */
    private val hostValues: Map<String, WalletWriteEvidenceResult> = mapOf(
        "waited" to available(StepEvidence(WriteStep.IdentityTopUp, StepWait.Waited(fullWait))),
        "waitedWithoutReceipt" to available(StepEvidence(WriteStep.IdentityCreditTransfer, StepWait.Waited(bareWait))),
        "earlierResultAdopted" to available(
            StepEvidence(WriteStep.IdentityCreate, StepWait.Absent(AbsentWait.EarlierResultAdopted)),
        ),
        "provedByLaterRead" to available(
            StepEvidence(WriteStep.IdentityCreditWithdrawal, StepWait.Absent(AbsentWait.ProvedByLaterRead)),
        ),
        // A withdrawal proved by its effect alone: its nonce used and its withdrawal document stored.
        "effectProvedByLaterRead" to available(
            StepEvidence(WriteStep.IdentityCreditWithdrawal, StepWait.Absent(AbsentWait.EffectProvedByLaterRead)),
        ),
        "unknownStepAndReason" to available(
            StepEvidence(
                WriteStep.named("identity_later_step"),
                StepWait.Absent(
                    AbsentWait.Other(7, Json.parseToJsonElement("""{"note":"x","tag":7,"type":"later_reason"}""").jsonObject),
                ),
            ),
            StepEvidence(WriteStep.IdentityTopUp, StepWait.Waited(bareWait)),
        ),
        "tokenMinted" to available(
            waitedWithEntries(
                WriteStep.named("token_mint"),
                5_000u,
                StateEntry(StateKey.TokenBalance(id(0x0a), id(0x0b)), EntryState.Value(StateValue.TokenAmount(100u))),
            ),
        ),
        "documentReplaced" to available(
            waitedWithEntries(
                WriteStep.named("document_replace"),
                null,
                StateEntry(StateKey.Document(id(0x0c), "note", id(0x0d), false), EntryState.Absent),
            ),
        ),
        "dataContractCreated" to available(
            waitedWithEntries(
                WriteStep.named("data_contract_create"),
                880_000u,
                StateEntry(StateKey.IdentityCreditBalance(id(0x0b)), EntryState.Value(StateValue.Credits(900_000u))),
            ),
        ),
        // A DPNS registration's three steps, in the order they were sent.
        "dpnsRegistered" to available(
            waitedWithEntries(
                WriteStep.named("dpns_expiring_preorder_delete"),
                899_000u,
                StateEntry(StateKey.IdentityCreditBalance(id(0x0b)), EntryState.Value(StateValue.Credits(900_000u))),
            ),
            waitedWithEntries(
                WriteStep.named("dpns_preorder"),
                898_000u,
                StateEntry(StateKey.IdentityCreditBalance(id(0x0b)), EntryState.Value(StateValue.Credits(899_000u))),
                height = 45u,
            ),
            dpnsDomain,
        ),
        // A registration that revealed a preorder an earlier call sent: its preorder step has no wait.
        "dpnsPreorderAdopted" to available(
            StepEvidence(WriteStep.named("dpns_preorder"), StepWait.Absent(AbsentWait.EarlierResultAdopted)),
            dpnsDomain,
        ),
        // A spend from the shielded pool: the spent note's nullifier and the credited address at the block before.
        "shieldedUnshielded" to available(
            waitedWithEntries(
                WriteStep.named("unshield"),
                null,
                StateEntry(StateKey.CreditPoolNullifier("2a".repeat(32)), EntryState.Absent),
                StateEntry(
                    StateKey.AddressBalance("00" + "3c".repeat(20)),
                    EntryState.Value(StateValue.AddressFunds(3u, 50_000u)),
                ),
            ),
        ),
        // A create from the pool whose wait returned nothing; proved reads later found the identity, not
        // which transition created it.
        "identityCreatedFromPoolEffectProvedLater" to available(
            StepEvidence(
                WriteStep.named("identity_create_from_shielded_pool"),
                StepWait.Absent(AbsentWait.EffectProvedByLaterRead),
            ),
        ),
        // A seed pool run of three batches: three steps of one name, in the order they were sent.
        "seedBatches" to available(seedBatch(50u, true), seedBatch(51u, true), seedBatch(52u, false)),
        // A token pool write whose wait came back with the affected state only: no receipt, not proved executed.
        "tokenPoolTransferWithoutReceipt" to available(
            StepEvidence(
                WriteStep.TokenShieldedTransferWithShieldedFee,
                StepWait.Waited(
                    WaitEvidence(
                        guarantee = ProofGuarantee.AffectedState,
                        executionProved = false,
                        ownerBalance = null,
                        metadata = metadata(47u),
                        receipt = null,
                        stateBeforeBlock = StateBeforeBlockVerification.VerifiedEntries(
                            listOf(
                                StateEntry(StateKey.TokenPoolNullifier(id(0x0a), "2b".repeat(32)), EntryState.Absent),
                                StateEntry(StateKey.CreditPoolNullifier("2c".repeat(32)), EntryState.Absent),
                            ),
                            null,
                            metadata(46u),
                        ),
                    ),
                ),
            ),
        ),
        // A drain refused as spending a consumed lock, whose lock a proved read then showed consumed.
        "drainLockEffectProvedLater" to available(
            StepEvidence(WriteStep.ShieldFromAssetLock, StepWait.Absent(AbsentWait.EffectProvedByLaterRead)),
        ),
        // A DashPay send whose request a proved read of the same call found on Platform.
        "contactRequestAdopted" to available(
            StepEvidence(WriteStep.named("dashpay_contact_request"), StepWait.Absent(AbsentWait.EarlierResultAdopted)),
        ),
        // A DashPay send the wallet tracked as sent already: no step, which never says nothing was sent.
        "contactRequestTracked" to available(),
        // A DashPay profile create: its document did not exist at the block before.
        "profileCreated" to available(
            waitedWithEntries(
                WriteStep.named("dashpay_profile_create"),
                null,
                StateEntry(StateKey.Document(id(0x0e), "profile", id(0x1c), false), EntryState.Absent),
            ),
        ),
        // A claim whose identity a proved read found after a submission of this call with no known result.
        "invitationClaimEffectProvedLater" to available(
            StepEvidence(WriteStep.IdentityCreate, StepWait.Absent(AbsentWait.EffectProvedByLaterRead)),
        ),
        // A private contact request paid from the shielded pool: the spent note's nullifier was absent at the block before.
        "privateContactRequestPaid" to available(
            waitedWithEntries(
                WriteStep.named("dashpay_private_contact_request"),
                null,
                StateEntry(StateKey.CreditPoolNullifier("2d".repeat(32)), EntryState.Absent),
                height = 48u,
            ),
        ),
        // A request through a key exchange whose wait came back with the affected state only.
        "keyExchangeRequestPaidWithoutReceipt" to available(
            StepEvidence(
                WriteStep.named("dashpay_key_exchange_contact_request"),
                StepWait.Waited(
                    WaitEvidence(
                        guarantee = ProofGuarantee.AffectedState,
                        executionProved = false,
                        ownerBalance = null,
                        metadata = metadata(49u),
                        receipt = null,
                        stateBeforeBlock = StateBeforeBlockVerification.VerifiedEntries(
                            listOf(StateEntry(StateKey.CreditPoolNullifier("2e".repeat(32)), EntryState.Absent)),
                            null,
                            metadata(48u),
                        ),
                    ),
                ),
            ),
        ),
        // A private document entry paid from the shielded pool, with two spent notes.
        "privateDocumentEntryCreated" to available(
            waitedWithEntries(
                WriteStep.named("private_document_create"),
                null,
                StateEntry(StateKey.CreditPoolNullifier("2f".repeat(32)), EntryState.Absent),
                StateEntry(StateKey.CreditPoolNullifier("30".repeat(32)), EntryState.Absent),
                height = 50u,
            ),
        ),
        // What an erase that submitted nothing gives: valid evidence, with no step.
        "noSteps" to available(),
        // The Kotlin SDK keeps an identity id as the text Rust wrote; this one is not base58.
        "malformedIdentity" to available(
            StepEvidence(
                WriteStep.IdentityTopUp,
                StepWait.Waited(
                    fullWait.copy(
                        stateBeforeBlock = StateBeforeBlockVerification.VerifiedIdentity(
                            IdentityStateBeforeBlock("0OIl0OIl", 900u, null),
                            null,
                            metadata(41u),
                        ),
                    ),
                ),
            ),
        ),
        "notWritten" to WalletWriteEvidenceResult.NotWritten,
        "unreadable" to WalletWriteEvidenceResult.Unreadable(unreadableReason),
    )

    @Test
    fun shouldHaveAnSdkValueForEveryCaseOfTheFixture() {
        assertEquals(expected.keys, hostValues.keys)
    }

    /**
     * Every case, the steps in order, an unknown step name and reason as they came, `null` for no
     * receipt, and `unreadable` for evidence an id of which does not convert.
     */
    @Test
    fun shouldGiveEachEvidenceTheShapeTheFixtureNames() {
        for ((name, host) in hostValues) {
            val given = canonical(BatchMarshal.walletWriteEvidence(host))
            assertEquals(name, matching(expected[name], given), given)
        }
    }

    /**
     * Malformed identity data inside evidence the SDK read gives `unreadable` with why, and the
     * write's value beside it: the paid write is not rejected.
     */
    @Test
    fun shouldGiveUnreadableAndKeepTheValueWhenAnIdentityInTheEvidenceDoesNotConvert() {
        val result = BatchMarshal.walletWriteResult("1900", hostValues.getValue("malformedIdentity"))
        assertEquals("1900", result["value"])
        @Suppress("UNCHECKED_CAST")
        val evidence = result["evidence"] as Map<String, Any?>
        assertEquals("unreadable", evidence["kind"])
        val reason = evidence["reason"] as String
        assertTrue(reason, reason.contains("is not base58 text"))
    }

    /**
     * An evidence with no steps (an erase that submitted nothing) is valid evidence: it crosses as
     * `available` with no steps, never as `notWritten` or `unreadable`.
     */
    @Test
    fun shouldPassEvidenceWithNoStepsOnAsAvailable() {
        val result = BatchMarshal.walletWriteResult(mapOf("kind" to "notSubmitted"), hostValues.getValue("noSteps"))
        assertEquals(mapOf("kind" to "available", "steps" to emptyList<Any?>()), result["evidence"])
        assertEquals(mapOf("kind" to "notSubmitted"), result["value"])
    }

    /** Any failure converting the evidence is the evidence's, an [Error] included. */
    @Test
    fun shouldGiveUnreadableForAnyFailureToConvert() {
        for (failure in listOf(BridgeException("bad id"), IllegalStateException("bad state"), StackOverflowError("deep"))) {
            val given = BatchMarshal.evidenceOrUnreadable { throw failure }
            assertEquals(failure.toString(), "unreadable", given["kind"])
            assertTrue(given["reason"] as String, (given["reason"] as String).contains(failure.toString()))
        }
    }

    /** A cancellation while the evidence converts stays a cancellation: it is not the evidence's. */
    @Test
    fun shouldLetACancellationThroughUnchanged() {
        val cancelled = CancellationException("the module went away")
        try {
            BatchMarshal.evidenceOrUnreadable { throw cancelled }
            fail("expected the CancellationException")
        } catch (e: CancellationException) {
            assertSame(cancelled, e)
        }
    }

    /** The value always comes back, beside whatever the evidence is, missing and unreadable included. */
    @Test
    fun shouldPassTheValueOnBesideEveryEvidence() {
        val paid = mapOf("identityId" to "04".repeat(32), "newBalance" to "1900")
        for ((name, host) in hostValues) {
            val given = canonical(BatchMarshal.walletWriteResult(paid, host))
            assertEquals(name, matching(canonical(mapOf("value" to paid, "evidence" to expected[name])), given), given)
            assertEquals(name, "1900", BatchMarshal.walletWriteResult("1900", host)["value"])
        }
    }

    /** A step with no evidence and a wait with no receipt cross as fields set to `null`, never left out. */
    @Test
    fun shouldWriteNullForNoReceiptAndNoBalance() {
        val step = (BatchMarshal.walletWriteEvidence(hostValues.getValue("waitedWithoutReceipt"))["steps"] as List<*>).single()
        @Suppress("UNCHECKED_CAST")
        val evidence = ((step as Map<String, Any?>)["wait"] as Map<String, Any?>)["evidence"] as Map<String, Any?>
        assertTrue(evidence.containsKey("receipt"))
        assertEquals(null, evidence["receipt"])
        assertTrue(evidence.containsKey("ownerBalance"))
        assertEquals(null, evidence["ownerBalance"])
    }

    // ── A module torn down while a write runs ──────────────────────────

    private val worker = Executors.newSingleThreadExecutor()

    @After
    fun stopWorker() {
        worker.shutdownNow()
    }

    /**
     * The module's scope is cancelled (`invalidate`) while a write's native call runs. The Kotlin
     * SDK hands the completed write back to the cancelled caller (`opReturningCompletedResult`),
     * and the conversion does not suspend, so the promise resolves with the value and its evidence
     * and is never rejected as if nothing had been sent.
     */
    @Test
    fun shouldResolveAWriteThatCompletesAfterItsModuleWasTornDown() {
        val settled = Collections.synchronizedList(mutableListOf<Pair<String, Any?>>())
        val done = CountDownLatch(1)
        val target = object : PromiseTarget {
            override fun resolve(value: Any?) {
                settled += "resolve" to canonical(value)
                done.countDown()
            }

            override fun reject(error: Throwable) {
                settled += "reject" to error.javaClass.simpleName
                done.countDown()
            }
        }
        val running = CountDownLatch(1)
        val release = CountDownLatch(1)
        val scope = CoroutineScope(SupervisorJob() + worker.asCoroutineDispatcher())
        scope.launchSettlingOnce(target, { _, _ -> }) {
            running.countDown()
            // The native call: it blocks and cannot see the cancellation.
            release.await(5, TimeUnit.SECONDS)
            BatchMarshal.walletWriteResult("1900", hostValues.getValue("provedByLaterRead"))
        }
        assertTrue("running", running.await(5, TimeUnit.SECONDS))
        scope.cancel()
        release.countDown()
        assertTrue("settled", done.await(5, TimeUnit.SECONDS))
        worker.submit {}.get(5, TimeUnit.SECONDS)
        assertEquals(
            listOf("resolve" to canonical(mapOf("value" to "1900", "evidence" to expected["provedByLaterRead"]))),
            settled.toList(),
        )
    }

    /**
     * The drain's order in its module: the arguments are read and the manager is looked up before
     * the native drain, so a rejection comes only from them, or from a teardown before the call
     * started, and nothing was started then. A native drain that ran is never turned into a
     * rejection: torn down while it runs, the promise still resolves with its outcome beside its
     * evidence (here a failed drain's, with none). The fakes stand where the module's helper
     * reads, looks up and calls; the module itself needs a React context the JVM tests lack.
     */
    @Test
    fun shouldRejectADrainOnlyBeforeItsNativeCallAndResolveOneThatRan() {
        class Settled : PromiseTarget {
            val calls = Collections.synchronizedList(mutableListOf<Pair<String, Any?>>())
            val done = CountDownLatch(1)

            override fun resolve(value: Any?) {
                calls += "resolve" to canonical(value)
                done.countDown()
            }

            override fun reject(error: Throwable) {
                calls += "reject" to error
                done.countDown()
            }
        }
        val entered = java.util.concurrent.atomic.AtomicInteger(0)
        val failed = WalletDrainOutcome(
            WalletDrainOutcome.State.Pending,
            WalletDrainOutpoint(ByteArray(32) { 5 }, 1),
            DashSdkError.PlatformWallet.WalletOperation("drain not finished"),
        )
        fun nativeDrain(): WalletDrainWithEvidence {
            entered.incrementAndGet()
            return WalletDrainWithEvidence(failed, null)
        }

        // What `registry.get` throws for an id that names no open manager.
        fun lookUpClosedManager() {
            throw BridgeException("managerId names no open manager")
        }

        // Torn down before the call started: rejected, and the native drain was never entered.
        val tornDown = Settled()
        val closed = CoroutineScope(SupervisorJob() + worker.asCoroutineDispatcher()).apply { cancel() }
        closed.launchSettlingOnce(tornDown, { _, _ -> }) { ShieldedMarshal.drainWithEvidence(nativeDrain()) }
        assertTrue("settled", tornDown.done.await(5, TimeUnit.SECONDS))

        // A manager that is no longer open: the lookup rejects, before the native drain.
        val unknown = Settled()
        CoroutineScope(SupervisorJob() + worker.asCoroutineDispatcher()).launchSettlingOnce(unknown, { _, _ -> }) {
            lookUpClosedManager()
            ShieldedMarshal.drainWithEvidence(nativeDrain())
        }
        assertTrue("settled", unknown.done.await(5, TimeUnit.SECONDS))
        worker.submit {}.get(5, TimeUnit.SECONDS)
        assertEquals(0, entered.get())
        assertTrue(tornDown.calls.toString(), tornDown.calls.single().let { (kind, error) -> kind == "reject" && error is CancellationException })
        assertTrue(unknown.calls.toString(), unknown.calls.single().let { (kind, error) -> kind == "reject" && error is BridgeException })

        // Torn down while the native drain runs: it resolves with what the SDK returned.
        val ran = Settled()
        val running = CountDownLatch(1)
        val release = CountDownLatch(1)
        val scope = CoroutineScope(SupervisorJob() + worker.asCoroutineDispatcher())
        scope.launchSettlingOnce(ran, { _, _ -> }) {
            running.countDown()
            // The native call: it blocks and cannot see the cancellation.
            release.await(5, TimeUnit.SECONDS)
            ShieldedMarshal.drainWithEvidence(nativeDrain())
        }
        assertTrue("running", running.await(5, TimeUnit.SECONDS))
        scope.cancel()
        release.countDown()
        assertTrue("settled", ran.done.await(5, TimeUnit.SECONDS))
        worker.submit {}.get(5, TimeUnit.SECONDS)
        assertEquals(1, entered.get())
        assertEquals(
            listOf("resolve" to canonical(mapOf("outcome" to ShieldedMarshal.drainOutcome(failed), "evidence" to null))),
            ran.calls.toList(),
        )
    }

    internal companion object {
        /**
         * [expected], with each `reason` of `"*"` (any non-empty text: the platforms word it
         * differently) taken from [given] where that is non-empty text.
         */
        fun matching(expected: Any?, given: Any?): Any? = when {
            expected is Map<*, *> && given is Map<*, *> -> expected.entries.associate { (key, item) ->
                val actual = given[key]
                key as String to when {
                    key == "reason" && item == "*" && actual is String && actual.isNotEmpty() -> actual
                    else -> matching(item, actual)
                }
            }
            expected is List<*> && given is List<*> && expected.size == given.size ->
                expected.zip(given) { item, actual -> matching(item, actual) }
            else -> expected
        }

        /** JSON and the module's plain values in one form: maps, lists, strings, booleans, doubles and `null`. */
        fun canonical(value: Any?): Any? = when (value) {
            null, JSONObject.NULL -> null
            is JSONObject -> value.keys().asSequence().associateWith { canonical(value.get(it)) }
            is JSONArray -> (0 until value.length()).map { canonical(value.get(it)) }
            is Map<*, *> -> value.entries.associate { (key, item) -> key as String to canonical(item) }
            is List<*> -> value.map(::canonical)
            is Number -> value.toDouble()
            else -> value
        }
    }
}
