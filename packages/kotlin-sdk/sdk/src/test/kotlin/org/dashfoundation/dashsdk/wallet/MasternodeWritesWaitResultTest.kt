package org.dashfoundation.dashsdk.wallet

import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.dashfoundation.dashsdk.batch.BlockingNative
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures.Slot
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures.cases
import org.dashfoundation.dashsdk.batch.WalletWriteResult
import org.dashfoundation.dashsdk.batch.resultReachingACancelledCaller
import org.dashfoundation.dashsdk.batch.sendWithWaitResult
import org.dashfoundation.dashsdk.voting.VoteChoice
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The manager's masternode writes: the contested-resource vote, the withdrawal of a wallet-owned
 * masternode and that of a tracked one. Each `...WithWaitResult` twin runs its plain form's body
 * with a slot for the evidence. The plain form passes none and returns the number it always
 * returned; the twin returns the same number with the evidence, an evidence with no steps,
 * `NotWritten` or `Unreadable`, and never fails the write for it. JVM tests cannot build a
 * `PlatformWalletManager`, so the shared bodies are driven with stand-ins for the JNI calls and
 * the gate.
 */
class MasternodeWritesWaitResultTest {
    private val walletId = ByteArray(32) { 1 }
    private val proTxHash = ByteArray(32) { 2 }

    private fun vote(slot: Slot, block: () -> Unit = {}) =
        MasternodeVoteNativeCall { _, _, _, _, _, _, _, choice, contender, _, _, _, out ->
            block()
            assertEquals(0, choice)
            assertEquals("contender", contender)
            slot.fill(out)
            3L
        }

    private fun castVote(native: MasternodeVoteNativeCall, out: Array<String?>?): Long = sendMasternodeVote(
        7, walletId, proTxHash, "contract", "domain", "parentNameAndLabel", listOf("dash", "alice"),
        VoteChoice.TowardsIdentity("contender"), null, 8, out, native,
    )

    @Test
    fun `should return the signing key's index alone from the plain vote and with the evidence from the twin`() {
        for (case in cases) {
            val slot = Slot(case.text)
            val native = vote(slot)
            assertEquals(3L, castVote(native, null))
            sendWithWaitResult { castVote(native, it) }.let {
                assertEquals(3L, it.value)
                case.expect(it.evidence)
            }
            slot.assertPlainThenAsked()
        }
    }

    @Test
    fun `should return the remaining balance of a masternode withdrawal with the evidence`() {
        for (case in cases) {
            val slot = Slot(case.text)
            val owners = mutableListOf<Boolean>()
            val native = MasternodeWithdrawNativeCall { _, _, _, _, ownerKey, _, _, _, _, out ->
                owners += ownerKey
                slot.fill(out)
                Long.MAX_VALUE
            }
            fun withdraw(out: Array<String?>?) = sendMasternodeWithdraw(
                7, walletId, proTxHash, 1_000, MasternodeWithdrawalSigningKey.OWNER, null, null, 8, out, native,
            )
            assertEquals(Long.MAX_VALUE, withdraw(null))
            sendWithWaitResult { withdraw(it) }.let {
                assertEquals(Long.MAX_VALUE, it.value)
                case.expect(it.evidence)
            }
            slot.assertPlainThenAsked()
            assertEquals(listOf(true, true), owners)
        }
    }

    /** The tracked withdrawal returns the balance with the evidence and zeroes its key copy. */
    @Test
    fun `should return a tracked withdrawal's balance with the evidence and zero the key it passed`() {
        for (case in cases) {
            val slot = Slot(case.text)
            val keys = mutableListOf<ByteArray>()
            val native = TrackedMasternodeWithdrawNativeCall { _, _, _, role, keyUtf8, _, out ->
                assertEquals(MasternodeKeyRole.OWNER.ffiValue, role)
                assertEquals("secret", String(keyUtf8, Charsets.UTF_8))
                keys += keyUtf8
                slot.fill(out)
                42L
            }
            fun withdraw(out: Array<String?>?) =
                sendTrackedMasternodeWithdraw(7, proTxHash, 1_000, MasternodeKeyRole.OWNER, "secret", null, out, native)
            assertEquals(42L, withdraw(null))
            sendWithWaitResult { withdraw(it) }.let {
                assertEquals(42L, it.value)
                case.expect(it.evidence)
            }
            slot.assertPlainThenAsked()
            assertEquals(2, keys.size)
            assertTrue("the key's UTF-8 copy is zeroed after each call", keys.all { copy -> copy.all { it == 0.toByte() } })
        }
    }

    /**
     * A vote that completes after its caller was cancelled still hands back the key index, and the
     * twin its evidence, through the gate both forms open, with and without a teardown gate. The
     * plain vote ran on `teardownGate.op` before, which dropped a recorded vote's index for a
     * cancelled caller.
     */
    @Test
    fun `should hand a completed vote to a cancelled caller`() {
        for (gate in listOf(TeardownGate(), null)) {
            for (twin in listOf(true, false)) {
                val blocking = BlockingNative()
                val native = vote(Slot(WalletWriteEvidenceFixtures.WAITED), blocking::block)
                val received = resultReachingACancelledCaller(blocking) {
                    gate.opReturningCompletedResult {
                        if (twin) sendWithWaitResult { castVote(native, it) } else castVote(native, null)
                    }
                }
                assertEquals(if (twin) WalletWriteResult(3L, WalletWriteEvidenceFixtures.waited) else 3L, received)
            }
            gate?.let { runBlocking { withTimeout(5_000) { it.closeAndAwait() } } }
        }
    }
}
