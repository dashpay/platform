package org.dashfoundation.dashsdk.reactnative

import org.dashfoundation.dashsdk.batch.BatchResponseMetadata
import org.dashfoundation.dashsdk.batch.IdentityStateBeforeBlock
import org.dashfoundation.dashsdk.batch.ProofGuarantee
import org.dashfoundation.dashsdk.batch.StateBeforeBlockVerification
import org.dashfoundation.dashsdk.batch.VerifiedTransactionReceipt
import org.dashfoundation.dashsdk.batch.WaitEvidence
import org.dashfoundation.dashsdk.batch.WaitEvidenceResult
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceResult
import org.dashfoundation.dashsdk.reactnative.BatchMarshalWalletWriteTest.Companion.canonical
import org.dashfoundation.dashsdk.reactnative.BatchMarshalWalletWriteTest.Companion.matching
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The evidence of a vote signed with a stored voting key (a typed write of the Kotlin SDK), as the
 * SDK hands it to the module, in the shape of `src/tokens.ts`: `WaitEvidenceResult`, the vote's one
 * wait or the wallet writes' two reasons for none. The expected shapes are the `typedWrites` of
 * `wallet-write-evidence.json`, which the TypeScript tests and iOS's `DashSdkBatchMarshal` are held
 * to as well.
 */
class BatchMarshalTypedWriteTest {

    private val fixture = JSONObject(
        checkNotNull(javaClass.getResourceAsStream("/wallet-write-evidence.json")) { "the fixture is missing" }
            .bufferedReader()
            .use { it.readText() },
    )

    /** Each typed case's `js`, by its name, as plain Kotlin values. */
    private val expected: Map<String, Any?> = fixture.getJSONArray("typedWrites").let { cases ->
        (0 until cases.length()).associate { index ->
            val case = cases.getJSONObject(index)
            case.getString("name") to canonical(case.get("js"))
        }
    }

    private fun metadata(height: ULong) = BatchResponseMetadata(height, 7u, 3u, 1_800_000_000_000uL + height, 16u, "dash-test-1")

    /** The SDK value of each typed case, as the Kotlin SDK reads its `evidenceJson`. */
    private val hostValues: Map<String, WaitEvidenceResult> = mapOf(
        "voteWaited" to WaitEvidenceResult.Available(
            WaitEvidence(
                guarantee = ProofGuarantee.AffectedState,
                executionProved = true,
                ownerBalance = null,
                metadata = metadata(120u),
                receipt = VerifiedTransactionReceipt(120u, 0u, 1000),
                stateBeforeBlock = StateBeforeBlockVerification.NotInResponse,
            ),
        ),
        // The Kotlin SDK keeps an identity id as the text Rust wrote; this one is not base58.
        "voteMalformedIdentity" to WaitEvidenceResult.Available(
            WaitEvidence(
                guarantee = ProofGuarantee.AffectedState,
                executionProved = false,
                ownerBalance = null,
                metadata = metadata(121u),
                receipt = null,
                stateBeforeBlock = StateBeforeBlockVerification.VerifiedIdentity(
                    IdentityStateBeforeBlock("0OIl0OIl", 900u, null),
                    null,
                    metadata(120u),
                ),
            ),
        ),
        "voteNotWritten" to WalletWriteEvidenceResult.NotWritten,
        "voteUnreadable" to WalletWriteEvidenceResult.Unreadable("wait_result.execution_proved: missing"),
    )

    @Test
    fun shouldHaveAHostValueForEveryTypedCase() {
        assertEquals(expected.keys, hostValues.keys)
    }

    /** Every case, the wait whole, `null` for no receipt, and the two reasons as a wallet write's. */
    @Test
    fun shouldGiveEachVoteEvidenceTheShapeTheFixtureNames() {
        for ((name, host) in hostValues) {
            val given = canonical(BatchMarshal.waitEvidenceResult(host))
            assertEquals(name, matching(expected[name], given), given)
        }
    }

    /**
     * Malformed identity data inside evidence the SDK read gives `unreadable` with why: the vote
     * went through, and its promise is not rejected (issue 8191).
     */
    @Test
    fun shouldGiveUnreadableWhenAnIdentityInTheVoteEvidenceDoesNotConvert() {
        val given = BatchMarshal.waitEvidenceResult(hostValues.getValue("voteMalformedIdentity"))
        assertEquals("unreadable", given["kind"])
        val reason = given["reason"] as String
        assertTrue(reason, reason.contains("is not base58 text"))
    }

    /** A missing or unreadable evidence is a result, in the wallet writes' words: never thrown. */
    @Test
    fun shouldGiveTheWalletWritesReasonsForNoEvidence() {
        assertEquals(mapOf("kind" to "notWritten"), BatchMarshal.waitEvidenceResult(WalletWriteEvidenceResult.NotWritten))
        assertEquals(
            BatchMarshal.walletWriteEvidence(WalletWriteEvidenceResult.Unreadable("x")),
            BatchMarshal.waitEvidenceResult(WalletWriteEvidenceResult.Unreadable("x")),
        )
    }
}
