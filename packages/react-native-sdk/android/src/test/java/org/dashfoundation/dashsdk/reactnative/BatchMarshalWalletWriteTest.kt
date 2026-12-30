package org.dashfoundation.dashsdk.reactnative

import java.util.Collections
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.cancel
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonObject
import org.dashfoundation.dashsdk.batch.AbsentWait
import org.dashfoundation.dashsdk.batch.BatchResponseMetadata
import org.dashfoundation.dashsdk.batch.IdentityStateBeforeBlock
import org.dashfoundation.dashsdk.batch.ProofGuarantee
import org.dashfoundation.dashsdk.batch.StateBeforeBlockVerification
import org.dashfoundation.dashsdk.batch.StepEvidence
import org.dashfoundation.dashsdk.batch.StepWait
import org.dashfoundation.dashsdk.batch.VerifiedTransactionReceipt
import org.dashfoundation.dashsdk.batch.WaitEvidence
import org.dashfoundation.dashsdk.batch.WalletWriteEvidence
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceResult
import org.dashfoundation.dashsdk.batch.WriteStep
import org.json.JSONArray
import org.json.JSONObject
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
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
        "unknownStepAndReason" to available(
            StepEvidence(
                WriteStep.named("identity_later_step"),
                StepWait.Absent(
                    AbsentWait.Other(7, Json.parseToJsonElement("""{"note":"x","tag":7,"type":"later_reason"}""").jsonObject),
                ),
            ),
            StepEvidence(WriteStep.IdentityTopUp, StepWait.Waited(bareWait)),
        ),
        "noSteps" to available(),
        "notWritten" to WalletWriteEvidenceResult.NotWritten,
        "unreadable" to WalletWriteEvidenceResult.Unreadable(unreadableReason),
    )

    @Test
    fun shouldHaveAnSdkValueForEveryCaseOfTheFixture() {
        assertEquals(expected.keys, hostValues.keys)
    }

    /** Every case, the steps in order, an unknown step name and reason as they came, `null` for no receipt. */
    @Test
    fun shouldGiveEachEvidenceTheShapeTheFixtureNames() {
        for ((name, host) in hostValues) {
            assertEquals(name, expected[name], canonical(BatchMarshal.walletWriteEvidence(host)))
        }
    }

    /** The value always comes back, beside whatever the evidence is, missing and unreadable included. */
    @Test
    fun shouldPassTheValueOnBesideEveryEvidence() {
        val paid = mapOf("identityId" to "04".repeat(32), "newBalance" to "1900")
        for ((name, host) in hostValues) {
            assertEquals(
                name,
                canonical(mapOf("value" to paid, "evidence" to expected[name])),
                canonical(BatchMarshal.walletWriteResult(paid, host)),
            )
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

    private companion object {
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
