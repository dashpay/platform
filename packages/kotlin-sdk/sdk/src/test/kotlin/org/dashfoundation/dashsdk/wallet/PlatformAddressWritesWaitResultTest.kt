package org.dashfoundation.dashsdk.wallet

import java.nio.ByteBuffer
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.dashfoundation.dashsdk.batch.BlockingNative
import org.dashfoundation.dashsdk.batch.WalletWriteEvidence
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures.Slot
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures.cases
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceResult
import org.dashfoundation.dashsdk.batch.WalletWriteResult
import org.dashfoundation.dashsdk.batch.resultReachingACancelledCaller
import org.dashfoundation.dashsdk.batch.sendWithWaitResult
import org.dashfoundation.dashsdk.batch.walletWriteEvidenceResult
import org.dashfoundation.dashsdk.batch.waitResultSlot
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/**
 * The Platform address writes with an evidence form: the funding and the resume to this wallet's
 * typed destinations, the resume to a lock's recorded recipients, the refund of an unpayable
 * external funding and the withdrawal within a fee limit. Each `...WithWaitResult` twin runs its
 * plain form's body with a slot for the evidence. The plain form passes none and returns what it
 * always returned; the twin returns the same value with the evidence, an evidence with no steps,
 * `NotWritten` or `Unreadable`, and never fails the write for it. JVM tests cannot build a
 * `ManagedPlatformWallet`, so the shared bodies are driven with a stand-in for the JNI calls.
 */
class PlatformAddressWritesWaitResultTest {
    private val txid = ByteArray(32) { 7 }
    private val destinations = listOf(PlatformAddressDestinationFunding(PlatformAddressDestination(ByteArray(33) { 2 }), null))

    /** The changeset every stand-in returns: one P2PKH address and its balance. */
    private val updated = listOf(ManagedPlatformWallet.UpdatedBalance(0, ByteArray(20) { 4 }, 5_000))

    private class FakeWrites(private val slot: Slot, private val block: () -> Unit = {}) : PlatformAddressWritesNative {
        val calls = mutableListOf<String>()

        private fun answer(call: String, out: Array<String?>?): ByteArray {
            calls += call
            slot.fill(out)
            return CHANGESET
        }

        override fun fundFromAssetLockToDestinations(
            walletHandle: Long, amountDuffs: Long, hasMaxFeeDuffs: Boolean, maxFeeDuffs: Long, accountIndex: Int,
            platformAccountIndex: Int, recipientsBlob: ByteArray, signerHandle: Long, coreSignerHandle: Long,
            waitResultOut: Array<String?>?,
        ): ByteArray {
            block()
            return answer("fund $hasMaxFeeDuffs $maxFeeDuffs", waitResultOut)
        }

        override fun resumeFundFromAssetLockToDestinations(
            walletHandle: Long, outPointTxid: ByteArray, outPointVout: Int, platformAccountIndex: Int,
            recipientsBlob: ByteArray, signerHandle: Long, coreSignerHandle: Long, waitResultOut: Array<String?>?,
        ): ByteArray = answer("resume $outPointVout", waitResultOut)

        override fun resumeFundFromAssetLockToRecordedRecipients(
            walletHandle: Long, outPointTxid: ByteArray, outPointVout: Int, signerHandle: Long, coreSignerHandle: Long,
            waitResultOut: Array<String?>?,
        ): ByteArray = answer("recorded $outPointVout", waitResultOut)

        override fun refundUnpayableExternalFunding(
            walletHandle: Long, outPointTxid: ByteArray, outPointVout: Int, confirmedRecipientsBlob: ByteArray,
            signerHandle: Long, coreSignerHandle: Long, waitResultOut: Array<String?>?,
        ): ByteArray = answer("refund $outPointVout", waitResultOut).let { EMPTY_CHANGESET }

        override fun withdrawWithinFeeLimit(
            walletHandle: Long, accountIndex: Int, coreAddress: String, coreFeePerByte: Int, maxFeeCredits: Long,
            signerHandle: Long, resolverHandle: Long, waitResultOut: Array<String?>?,
        ): ByteArray = answer("withdraw $maxFeeCredits $signerHandle $resolverHandle", waitResultOut)
    }

    /** Runs [plain] then [twin] against one stand-in for each evidence case. */
    private fun check(
        plain: (FakeWrites) -> List<ManagedPlatformWallet.UpdatedBalance>,
        twin: (FakeWrites) -> WalletWriteResult<List<ManagedPlatformWallet.UpdatedBalance>>,
    ) {
        for (case in cases) {
            val slot = Slot(case.text)
            val native = FakeWrites(slot)
            assertEquals(updated, plain(native))
            twin(native).let {
                assertEquals(updated, it.value)
                case.expect(it.evidence)
            }
            slot.assertPlainThenAsked()
            assertEquals("both forms make the same call", native.calls[0], native.calls[1])
        }
    }

    @Test
    fun `should return a funding and its resume to typed destinations with the evidence`() {
        check(
            { sendAddressFundingToDestinations({ 1L }, 100_000, 0, 0, destinations, 2, 3, 900, null, it) },
            { native ->
                sendWithWaitResult { sendAddressFundingToDestinations({ 1L }, 100_000, 0, 0, destinations, 2, 3, 900, it, native) }
            },
        )
        check(
            { sendResumedAddressFundingToDestinations({ 1L }, txid, 1, 0, destinations, 2, 3, null, it) },
            { native -> sendWithWaitResult { sendResumedAddressFundingToDestinations({ 1L }, txid, 1, 0, destinations, 2, 3, it, native) } },
        )
    }

    @Test
    fun `should return a resume to recorded recipients and a withdrawal within a fee limit with the evidence`() {
        check(
            { sendResumeToRecordedRecipients({ 1L }, txid, 1, 2, 3, null, it) },
            { native -> sendWithWaitResult { sendResumeToRecordedRecipients({ 1L }, txid, 1, 2, 3, it, native) } },
        )
        check(
            { sendWithdrawalWithinFeeLimit(1, 0, "yAddress", 1, 40_000, 2, 3, null, it) },
            { native -> sendWithWaitResult { sendWithdrawalWithinFeeLimit(1, 0, "yAddress", 1, 40_000, 2, 3, it, native) } },
        )
    }

    /** The fee ceiling crosses as it did: a flag and the ceiling, 0 without one. */
    @Test
    fun `should pass the funding's fee ceiling as the plain form always did`() {
        val native = FakeWrites(Slot(null))
        sendAddressFundingToDestinations({ 1L }, 100_000, 0, 0, destinations, 2, 3, null, null, native)
        sendWithWaitResult { sendAddressFundingToDestinations({ 1L }, 100_000, 0, 0, destinations, 2, 3, 900, it, native) }
        assertEquals(listOf("fund false 0", "fund true 900"), native.calls)
    }

    /** A refund returns nothing: its twin returns the evidence alone. */
    @Test
    fun `should return a refund's evidence alone, with no steps for a refund that sent nothing`() {
        for (case in cases) {
            val slot = Slot(case.text)
            val native = FakeWrites(slot)
            sendExternalFundingRefund({ 1L }, txid, 1, destinations, 2, 3, null, native)
            val out = waitResultSlot()
            sendExternalFundingRefund({ 1L }, txid, 1, destinations, 2, 3, out, native)
            case.expect(walletWriteEvidenceResult(out[0]))
            slot.assertPlainThenAsked()
        }
        // A refund retried after its record could not be stored sent nothing and waited for
        // nothing: evidence with no steps, never "not written".
        val out = waitResultSlot()
        sendExternalFundingRefund({ 1L }, txid, 1, destinations, 2, 3, out, FakeWrites(Slot("""{"steps":[]}""")))
        val evidence = walletWriteEvidenceResult(out[0])
        assertEquals(WalletWriteEvidenceResult.Available(WalletWriteEvidence(emptyList())), evidence)
        assertNull(evidence.evidenceOrNull?.steps?.firstOrNull())
    }

    /**
     * A funding that completes after its caller was cancelled still hands back the balances, and
     * the twin its evidence, through the gate both forms open, with and without a teardown gate.
     */
    @Test
    fun `should hand a completed funding to a cancelled caller`() {
        for (gate in listOf(TeardownGate(), null)) {
            for (twin in listOf(true, false)) {
                val blocking = BlockingNative()
                val native = FakeWrites(Slot(WalletWriteEvidenceFixtures.WAITED), blocking::block)
                val received = resultReachingACancelledCaller(blocking) {
                    gate.opReturningCompletedResult {
                        if (twin) {
                            sendWithWaitResult { sendAddressFundingToDestinations({ 1L }, 100_000, 0, 0, destinations, 2, 3, null, it, native) }
                        } else {
                            sendAddressFundingToDestinations({ 1L }, 100_000, 0, 0, destinations, 2, 3, null, null, native)
                        }
                    }
                }
                assertEquals(if (twin) WalletWriteResult(updated, WalletWriteEvidenceFixtures.waited) else updated, received)
            }
            gate?.let { runBlocking { withTimeout(5_000) { it.closeAndAwait() } } }
        }
    }

    private companion object {
        val CHANGESET: ByteArray = ByteBuffer.allocate(4 + 29).apply {
            putInt(1)
            put(0)
            put(ByteArray(20) { 4 })
            putLong(5_000)
        }.array()

        val EMPTY_CHANGESET: ByteArray = ByteBuffer.allocate(4).putInt(0).array()
    }
}
