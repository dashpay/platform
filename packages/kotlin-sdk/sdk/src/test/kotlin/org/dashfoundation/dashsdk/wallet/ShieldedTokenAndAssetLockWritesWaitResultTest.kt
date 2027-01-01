package org.dashfoundation.dashsdk.wallet

import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.UUID
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.dashfoundation.dashsdk.batch.AbsentWait
import org.dashfoundation.dashsdk.batch.BlockingNative
import org.dashfoundation.dashsdk.batch.StepEvidence
import org.dashfoundation.dashsdk.batch.StepWait
import org.dashfoundation.dashsdk.batch.WalletWriteEvidence
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures.Flag
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures.Slot
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures.cases
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceResult
import org.dashfoundation.dashsdk.batch.WalletWriteResult
import org.dashfoundation.dashsdk.batch.WriteStep
import org.dashfoundation.dashsdk.batch.resultReachingACancelledCaller
import org.dashfoundation.dashsdk.batch.sendWithWaitResult
import org.dashfoundation.dashsdk.batch.waitResultSlot
import org.dashfoundation.dashsdk.batch.walletWriteEvidenceOf
import org.dashfoundation.dashsdk.batch.walletWriteEvidenceResult
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.ffi.AssetLockBuiltBridge
import org.dashfoundation.dashsdk.ffi.SeedPoolProgressBridge
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertThrows
import org.junit.Test

/**
 * The writes of a token's shielded pool and the shielded writes that hold an asset lock, with an
 * evidence form. Each `...WithWaitResult` twin runs its plain form's body asking for the evidence:
 * the plain form asks for none and returns what it always returned; the twin returns the same
 * value (or nothing) with the evidence, an evidence with no steps, `NotWritten` or `Unreadable`,
 * and never fails the write for it. The wallet drain, which reports a failure in its outcome
 * instead of throwing, has evidence only beside an outcome with no error. JVM tests cannot build
 * a `PlatformWalletManager`, so the shared bodies are driven with stand-ins for the JNI calls.
 */
class ShieldedTokenAndAssetLockWritesWaitResultTest {
    private val walletId = ByteArray(32) { 1 }
    private val contractId = ByteArray(32) { 2 }
    private val identityId = ByteArray(32) { 3 }
    private val recipient = ByteArray(43) { 4 }
    private val txid = ByteArray(32) { 5 }
    private val operationId = UUID(1, 2)

    /** A stand-in for the token pool writes: each flag call answers from [flag], the shield fills [slot]. */
    private class FakeTokenWrites(
        private val flag: Flag = Flag(null),
        private val slot: Slot = Slot(null),
        private val block: () -> Unit = {},
    ) : ShieldedTokenPoolWritesNative {
        val handles = mutableListOf<Long>()

        override fun purchaseFromPool(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, contractId: ByteArray,
            tokenPosition: Int, tokenCount: Long, totalAgreedPrice: Long, wantWaitResult: Boolean,
        ): String? {
            block()
            handles += resolverHandle
            return flag.answer(wantWaitResult)
        }

        override fun transfer(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, contractId: ByteArray,
            tokenPosition: Int, recipientRaw43: ByteArray, amount: Long, wantWaitResult: Boolean,
        ): String? = flag.answer(wantWaitResult)

        override fun unshield(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, contractId: ByteArray,
            tokenPosition: Int, recipientIdentityId: ByteArray, amount: Long, wantWaitResult: Boolean,
        ): String? = flag.answer(wantWaitResult)

        override fun transferFromIdentity(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, identityId: ByteArray,
            contractId: ByteArray, tokenPosition: Int, recipientRaw43: ByteArray, amount: Long,
            identitySignerHandle: Long, wantWaitResult: Boolean,
        ): String? {
            handles += resolverHandle
            handles += identitySignerHandle
            return flag.answer(wantWaitResult)
        }

        override fun unshieldFromIdentity(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, identityId: ByteArray,
            contractId: ByteArray, tokenPosition: Int, recipientIdentityId: ByteArray, amount: Long,
            identitySignerHandle: Long, wantWaitResult: Boolean,
        ): String? = flag.answer(wantWaitResult)

        override fun burnFromPoolFromIdentity(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, identityId: ByteArray,
            contractId: ByteArray, tokenPosition: Int, amount: Long, identitySignerHandle: Long,
            wantWaitResult: Boolean,
        ): String? = flag.answer(wantWaitResult)

        override fun shieldFromIdentity(
            managerHandle: Long, walletId: ByteArray, shieldedAccount: Int, identityId: ByteArray,
            contractId: ByteArray, tokenPosition: Int, amount: Long, identitySignerHandle: Long,
            waitResultOut: Array<String?>?,
        ): Long {
            block()
            slot.fill(waitResultOut)
            // A balance above Long.MAX_VALUE crosses as its two's-complement Long.
            return -1L
        }

        override fun purchaseToPoolFromIdentity(
            managerHandle: Long, walletId: ByteArray, shieldedAccount: Int, identityId: ByteArray,
            contractId: ByteArray, tokenPosition: Int, tokenCount: Long, totalAgreedPrice: Long,
            identitySignerHandle: Long, wantWaitResult: Boolean,
        ): String? = flag.answer(wantWaitResult)

        override fun mintToPoolFromIdentity(
            managerHandle: Long, walletId: ByteArray, shieldedAccount: Int, identityId: ByteArray,
            contractId: ByteArray, tokenPosition: Int, amount: Long, publicNote: String?,
            identitySignerHandle: Long, wantWaitResult: Boolean,
        ): String? = flag.answer(wantWaitResult)
    }

    /** A stand-in for the asset-lock writes; the drain returns [drained] and fills [slot]. */
    private class FakeAssetLockWrites(
        private val flag: Flag = Flag(null),
        private val slot: Slot = Slot(null),
        private val drained: ByteArray = completedDrain(),
        private val block: () -> Unit = {},
    ) : ShieldedAssetLockWritesNative {
        val handles = mutableListOf<Long>()
        val bridges = mutableListOf<Any?>()
        val targets = mutableListOf<Long>()

        override fun fundFromAssetLock(
            managerHandle: Long, walletId: ByteArray, fundingAccountIndex: Int, amountDuffs: Long,
            recipientRaw43: ByteArray, surplusOutput: ByteArray?, coreSignerHandle: Long,
            onAssetLockBuilt: AssetLockBuiltBridge?, wantWaitResult: Boolean,
        ): String? {
            block()
            handles += coreSignerHandle
            bridges += onAssetLockBuilt
            return flag.answer(wantWaitResult)
        }

        override fun resumeFundFromAssetLock(
            managerHandle: Long, walletId: ByteArray, outPointTxid: ByteArray, outPointVout: Int,
            recipientRaw43: ByteArray, surplusOutput: ByteArray?, coreSignerHandle: Long, wantWaitResult: Boolean,
        ): String? = flag.answer(wantWaitResult)

        override fun seedPoolNotes(
            managerHandle: Long, walletId: ByteArray, account: Int, targetTotalNotes: Long, fundingAccountIndex: Int,
            coreSignerHandle: Long, progressBridge: SeedPoolProgressBridge?, wantWaitResult: Boolean,
        ): String? {
            bridges += progressBridge
            targets += targetTotalNotes
            return flag.answer(wantWaitResult)
        }

        override fun fundFromWalletDrain(
            managerHandle: Long, walletId: ByteArray, operationId: ByteArray, accountIndex: Int,
            recipientRaw43: ByteArray, minimumLockDuffs: Long, minimumRecipientCredits: Long, coreSignerHandle: Long,
            waitResultOut: Array<String?>?,
        ): ByteArray {
            block()
            handles += coreSignerHandle
            slot.fill(waitResultOut)
            return drained
        }
    }

    /** Runs a write that returns nothing, plain then twin, for each evidence case. */
    private fun checkTokenFlag(call: (FakeTokenWrites, Boolean) -> String?) {
        for (case in cases) {
            val flag = Flag(case.text)
            val native = FakeTokenWrites(flag = flag)
            assertNull(call(native, false))
            case.expect(walletWriteEvidenceResult(call(native, true)))
            flag.assertPlainThenAsked()
        }
    }

    private fun checkAssetLockFlag(call: (FakeAssetLockWrites, Boolean) -> String?) {
        for (case in cases) {
            val flag = Flag(case.text)
            val native = FakeAssetLockWrites(flag = flag)
            assertNull(call(native, false))
            case.expect(walletWriteEvidenceResult(call(native, true)))
            flag.assertPlainThenAsked()
        }
    }

    @Test
    fun `should return each token pool write's evidence only from the twin`() {
        checkTokenFlag { native, want ->
            sendShieldedTokenPurchaseFromPool(7, { 8 }, walletId, contractId, 0, 5u, 9u, 0, want, native)
        }
        checkTokenFlag { native, want ->
            sendShieldedTokenTransfer(7, { 8 }, walletId, contractId, 0, recipient, 5u, 0, want, native)
        }
        checkTokenFlag { native, want ->
            sendShieldedTokenUnshield(7, { 8 }, walletId, contractId, 0, identityId, 5u, 0, want, native)
        }
        checkTokenFlag { native, want ->
            sendShieldedTokenTransferFromIdentity(
                7, { 8 }, { 6 }, walletId, identityId, contractId, 0, recipient, 5u, 0, want, native,
            )
        }
        checkTokenFlag { native, want ->
            sendShieldedTokenUnshieldFromIdentity(
                7, { 8 }, { 6 }, walletId, identityId, contractId, 0, identityId, 5u, 0, want, native,
            )
        }
        checkTokenFlag { native, want ->
            sendShieldedTokenBurnFromPoolFromIdentity(7, { 8 }, { 6 }, walletId, identityId, contractId, 0, 5u, 0, want, native)
        }
        checkTokenFlag { native, want ->
            sendShieldedTokenPurchaseToPoolFromIdentity(
                7, { 6 }, walletId, identityId, contractId, 0, 5u, 9u, 0, want, native,
            )
        }
        checkTokenFlag { native, want ->
            sendShieldedTokenMintToPoolFromIdentity(7, { 6 }, walletId, identityId, contractId, 0, 5u, "note", 0, want, native)
        }
    }

    @Test
    fun `should return the token shield's balance with the evidence`() {
        for (case in cases) {
            val slot = Slot(case.text)
            val native = FakeTokenWrites(slot = slot)
            assertEquals(
                ULong.MAX_VALUE,
                sendShieldedTokenShieldFromIdentity(7, { 6 }, walletId, identityId, contractId, 0, 5u, 0, null, native),
            )
            sendWithWaitResult {
                sendShieldedTokenShieldFromIdentity(7, { 6 }, walletId, identityId, contractId, 0, 5u, 0, it, native)
            }.let {
                assertEquals(ULong.MAX_VALUE, it.value)
                case.expect(it.evidence)
            }
            slot.assertPlainThenAsked()
        }
    }

    @Test
    fun `should return each asset-lock write's evidence only from the twin`() {
        checkAssetLockFlag { native, want ->
            sendShieldedFundFromAssetLock(7, { 8 }, walletId, recipient, 100_000, 0, null, null, want, native)
        }
        checkAssetLockFlag { native, want ->
            sendShieldedResumeFundFromAssetLock(7, { 8 }, walletId, txid, 1, recipient, null, want, native)
        }
        checkAssetLockFlag { native, want ->
            sendSeedShieldedPoolNotes(7, { 8 }, walletId, 250, 0, 0, null, want, native)
        }
    }

    /**
     * A target the pool already meets, zero included, is the wallet's to answer with a run that
     * sends nothing: zero reaches the native call in both forms, and only a negative target, which
     * the unsigned cast cannot carry, is refused before it.
     */
    @Test
    fun `should hand a zero seed target to the wallet in both forms`() {
        val native = FakeAssetLockWrites(flag = Flag("""{"steps":[]}"""))
        assertNull(sendSeedShieldedPoolNotes(7, { 8 }, walletId, 0, 0, 0, null, false, native))
        assertEquals(
            WalletWriteEvidenceResult.Available(WalletWriteEvidence(emptyList())),
            walletWriteEvidenceResult(sendSeedShieldedPoolNotes(7, { 8 }, walletId, 0, 0, 0, null, true, native)),
        )
        assertEquals(listOf(0L, 0L), native.targets)
        val refused = runCatching {
            sendSeedShieldedPoolNotes(7, { 8 }, walletId, -1, 0, 0, null, true, native)
        }.exceptionOrNull()
        assertEquals(IllegalArgumentException::class, refused?.let { it::class })
        assertEquals(listOf(0L, 0L), native.targets)
    }

    /** The callbacks still cross as their bridges, the twin's as the plain form's. */
    @Test
    fun `should pass the asset lock and progress callbacks as the plain form always did`() {
        val native = FakeAssetLockWrites()
        sendShieldedFundFromAssetLock(7, { 8 }, walletId, recipient, 100_000, 0, null, null, true, native)
        sendShieldedFundFromAssetLock(7, { 8 }, walletId, recipient, 100_000, 0, null, {}, true, native)
        sendSeedShieldedPoolNotes(7, { 8 }, walletId, 250, 0, 0, null, true, native)
        sendSeedShieldedPoolNotes(7, { 8 }, walletId, 250, 0, 0, { _, _, _, _ -> }, true, native)
        assertNull(native.bridges[0])
        assertNotNull(native.bridges[1])
        assertNull(native.bridges[2])
        assertNotNull(native.bridges[3])
    }

    /**
     * A seed run sends one transition per batch, so its evidence has one `shield_from_asset_lock`
     * step per batch in the order they were sent: the lookup by step finds the first, the list holds
     * all. A run that found the pool at its target sent nothing and has no steps.
     */
    @Test
    fun `should read a seed run's batches in the order they were sent`() {
        fun batch(height: Int) = WalletWriteEvidenceFixtures.WAITED
            .substringAfter("""{"steps":[""").substringBeforeLast("]}")
            .replace("\"token_mint\"", "\"shield_from_asset_lock\"")
            .replace("\"height\":42", "\"height\":$height")
        val read = walletWriteEvidenceOf("""{"steps":[${batch(1)},${batch(2)},${batch(3)}]}""")
        val evidence = (read as WalletWriteEvidenceResult.Available).evidence
        assertEquals(List(3) { WriteStep.ShieldFromAssetLock }, evidence.steps.map { it.step })
        val heights = evidence.steps.map { ((it.wait as StepWait.Waited).evidence.metadata.height) }
        assertEquals(listOf(1uL, 2uL, 3uL), heights)
        assertEquals(1uL, evidence.waitEvidenceFor(WriteStep.ShieldFromAssetLock)?.metadata?.height)

        assertEquals(
            WalletWriteEvidenceResult.Available(WalletWriteEvidence(emptyList())),
            walletWriteEvidenceOf("""{"steps":[]}"""),
        )
    }

    /**
     * A drain or a resume of a drain's lock can complete with no wait of this call. The wallet gives
     * the step one of two reasons: the lock proved consumed by an earlier attempt before anything was
     * sent, or a refusal as already consumed after this call submitted, with a read that proves only
     * the effect. Both are read as the wallet writes them, and a reason this version does not know
     * reads as [AbsentWait.Other].
     */
    @Test
    fun `should read a drain's absent waits as the wallet writes them`() {
        fun absent(type: String, tag: Int) = walletWriteEvidenceOf(
            """{"steps":[{"step":"shield_from_asset_lock","wait_result":null,""" +
                """"absent":{"type":"$type","tag":$tag}}]}""",
        )
        for ((reason, read) in listOf(
            AbsentWait.EarlierResultAdopted to absent("earlier_result_adopted", 0),
            AbsentWait.EffectProvedByLaterRead to absent("effect_proved_by_later_read", 2),
        )) {
            assertEquals(
                WalletWriteEvidenceResult.Available(
                    WalletWriteEvidence(listOf(StepEvidence(WriteStep.ShieldFromAssetLock, StepWait.Absent(reason)))),
                ),
                read,
            )
        }
        val unknown = absent("lock_consumed_by_some_submission", 3)
        val wait = (unknown as WalletWriteEvidenceResult.Available).evidence.steps.single().wait
        assertEquals(AbsentWait.Other::class, ((wait as StepWait.Absent).reason)::class)
    }

    /**
     * The drain does not throw: its outcome carries a failure. Its twin hands back the outcome the
     * plain form returns, with the evidence only when that outcome has no error.
     */
    @Test
    fun `should hand the drain's evidence back only beside an outcome with no error`() {
        for (case in cases) {
            val slot = Slot(case.text)
            val native = FakeAssetLockWrites(slot = slot)
            val plain = runWalletDrain(7, { 8 }, walletId, operationId, 0, recipient, null, null, null, native)
            assertEquals(WalletDrainOutcome.State.Completed, plain.state)
            assertNull(plain.error)
            val out = waitResultSlot()
            val twin = walletDrainWithEvidence(
                runWalletDrain(7, { 8 }, walletId, operationId, 0, recipient, null, null, out, native),
                out,
                null,
            )
            assertEquals(WalletDrainOutcome.State.Completed, twin.outcome.state)
            assertEquals(plain.outpoint, twin.outcome.outpoint)
            val evidence = twin.evidence
            assertNotNull("a drain with no error has its evidence read", evidence)
            case.expect(evidence!!)
            slot.assertPlainThenAsked()
        }
        // A failed drain: whatever the slot holds, the outcome's error stands and there is no evidence.
        val failed = FakeAssetLockWrites(slot = Slot(WalletWriteEvidenceFixtures.WAITED), drained = failedDrain())
        val out = waitResultSlot()
        val twin = walletDrainWithEvidence(
            runWalletDrain(7, { 8 }, walletId, operationId, 0, recipient, null, null, out, failed),
            out,
            null,
        )
        assertEquals(WalletDrainOutcome.State.Pending, twin.outcome.state)
        assertNotNull(twin.outcome.error)
        assertNull(twin.evidence)
    }

    /** The handles are read when the native call is made, after the arguments were checked. */
    @Test
    fun `should read the handles only after the arguments are checked`() {
        val read = mutableListOf<String>()
        val refusals = listOf(
            runCatching {
                sendShieldedTokenPurchaseFromPool(7, { read += "resolver"; 8 }, walletId, contractId, 70_000, 5u, 9u, 0, true, FakeTokenWrites())
            },
            runCatching {
                sendShieldedTokenTransferFromIdentity(
                    7, { read += "resolver"; 8 }, { read += "signer"; 6 }, walletId, identityId, contractId, 0,
                    ByteArray(42), 5u, 0, true, FakeTokenWrites(),
                )
            },
            runCatching {
                sendShieldedTokenShieldFromIdentity(
                    7, { read += "signer"; 6 }, walletId, ByteArray(31), contractId, 0, 5u, 0, waitResultSlot(),
                    FakeTokenWrites(),
                )
            },
            runCatching {
                sendShieldedFundFromAssetLock(7, { read += "resolver"; 8 }, walletId, recipient, 0, 0, null, null, true, FakeAssetLockWrites())
            },
            runCatching {
                runWalletDrain(7, { read += "resolver"; 8 }, walletId, operationId, 0, ByteArray(42), null, null, waitResultSlot(), FakeAssetLockWrites())
            },
        )
        for (refusal in refusals) {
            assertEquals(IllegalArgumentException::class, refusal.exceptionOrNull()?.let { it::class })
        }
        assertEquals(emptyList<String>(), read)

        val tokens = FakeTokenWrites()
        sendShieldedTokenTransferFromIdentity(
            7, { read += "resolver"; 8 }, { read += "signer"; 6 }, walletId, identityId, contractId, 0, recipient, 5u,
            0, false, tokens,
        )
        assertEquals(listOf(8L, 6L), tokens.handles)
        val locks = FakeAssetLockWrites()
        runWalletDrain(7, { read += "drain resolver"; 8 }, walletId, operationId, 0, recipient, null, null, null, locks)
        assertEquals(listOf(8L), locks.handles)
        assertEquals(listOf("resolver", "signer", "drain resolver"), read)
    }

    /**
     * The purchase from the pool moved from `teardownGate.op` to `opReturningCompletedResult`: a
     * purchase that completes after its caller was cancelled now hands back its return, and the
     * twin its evidence, instead of a cancellation, with and without a teardown gate.
     */
    @Test
    fun `should hand a completed token purchase to a cancelled caller`() {
        for (gate in listOf(TeardownGate(), null)) {
            for (twin in listOf(true, false)) {
                val blocking = BlockingNative()
                val native = FakeTokenWrites(flag = Flag(WalletWriteEvidenceFixtures.WAITED), block = blocking::block)
                val received = resultReachingACancelledCaller(blocking) {
                    gate.opReturningCompletedResult {
                        val text = sendShieldedTokenPurchaseFromPool(7, { 8 }, walletId, contractId, 0, 5u, 9u, 0, twin, native)
                        if (twin) walletWriteEvidenceResult(text) else Unit
                    }
                }
                assertEquals(if (twin) WalletWriteEvidenceFixtures.waited else Unit, received)
            }
            gate?.let { runBlocking { withTimeout(5_000) { it.closeAndAwait() } } }
        }
    }

    /**
     * The funding from an asset lock, its resume, the seed of the pool and the wallet drain moved
     * from `teardownGate.op` to `opReturningCompletedResult`, which runs the same `withOp` and so
     * keeps teardown waiting for the call: a funding that completes after its caller was cancelled
     * now hands back its return, the drain its outcome, and the twins their evidence.
     */
    @Test
    fun `should hand a completed asset-lock write to a cancelled caller`() {
        for (gate in listOf(TeardownGate(), null)) {
            for (twin in listOf(true, false)) {
                val blocking = BlockingNative()
                val native = FakeAssetLockWrites(flag = Flag(WalletWriteEvidenceFixtures.WAITED), block = blocking::block)
                val received = resultReachingACancelledCaller(blocking) {
                    gate.opReturningCompletedResult {
                        val text = sendShieldedFundFromAssetLock(
                            7, { 8 }, walletId, recipient, 100_000, 0, null, null, twin, native,
                        )
                        if (twin) walletWriteEvidenceResult(text) else Unit
                    }
                }
                assertEquals(if (twin) WalletWriteEvidenceFixtures.waited else Unit, received)

                val drainBlocking = BlockingNative()
                val drains = FakeAssetLockWrites(slot = Slot(WalletWriteEvidenceFixtures.WAITED), block = drainBlocking::block)
                val drained = resultReachingACancelledCaller(drainBlocking) {
                    val out = if (twin) waitResultSlot() else null
                    val outcome = gate.opReturningCompletedResult {
                        runWalletDrain(7, { 8 }, walletId, operationId, 0, recipient, null, null, out, drains)
                    }
                    if (out != null) walletDrainWithEvidence(outcome, out, null) else outcome
                }
                if (twin) {
                    drained as WalletDrainWithEvidence
                    assertEquals(WalletDrainOutcome.State.Completed, drained.outcome.state)
                    assertEquals(WalletWriteEvidenceFixtures.waited, drained.evidence)
                } else {
                    assertEquals(WalletDrainOutcome.State.Completed, (drained as WalletDrainOutcome).state)
                }
            }
            gate?.let { runBlocking { withTimeout(5_000) { it.closeAndAwait() } } }
        }
    }

    /**
     * The drain's twin never trades a decoded outcome for an [OutOfMemoryError]: evidence the heap
     * cannot hold leaves the real outcome with `NotWritten`; a pair it cannot hold falls back to the
     * one built before dispatch (pending, Rust's prepared handback failure, no evidence), for a
     * drain that succeeded and for one that failed alike; with none prepared, the OOM propagates,
     * as `unresolvedOrPrepared` does for the plain form.
     */
    @Test
    fun `should fall back to the prepared pair when the heap cannot hold the drain's`() {
        val completed = WalletDrainOutcome.decode(completedDrain())
        val failed = WalletDrainOutcome.decode(failedDrain())
        val prepared = WalletDrainWithEvidence(
            WalletDrainOutcome.unresolved(DashSdkError.InternalError("prepared")),
            null,
        )
        val text = arrayOf<String?>(WalletWriteEvidenceFixtures.WAITED)
        val noPair: (WalletDrainOutcome, WalletWriteEvidenceResult?) -> WalletDrainWithEvidence =
            { _, _ -> throw OutOfMemoryError("heap") }
        val noEvidence: (String?) -> WalletWriteEvidenceResult = { throw OutOfMemoryError("heap") }

        val unheld = walletDrainWithEvidence(completed, text, prepared, read = noEvidence)
        assertSame(completed, unheld.outcome)
        assertEquals(WalletWriteEvidenceResult.NotWritten, unheld.evidence)
        assertSame(prepared, walletDrainWithEvidence(completed, text, prepared, pair = noPair))
        assertSame(prepared, walletDrainWithEvidence(failed, text, prepared, pair = noPair))
        assertNull(walletDrainWithEvidence(failed, text, prepared).evidence)
        assertThrows(OutOfMemoryError::class.java) {
            walletDrainWithEvidence(completed, text, null, pair = noPair)
        }
    }

    /** The twin's result is an ordinary [WalletWriteResult]; the drain's is its own pair. */
    @Test
    fun `should give the drain twin the plain outcome itself`() {
        val outcome = WalletDrainOutcome.decode(completedDrain())
        val paired = walletDrainWithEvidence(outcome, arrayOf(WalletWriteEvidenceFixtures.WAITED), null)
        assertSame(outcome, paired.outcome)
        assertEquals(WalletWriteEvidenceFixtures.waited, paired.evidence)
        val (same, evidence) = paired
        assertSame(outcome, same)
        assertEquals(paired.evidence, evidence)
        // A token shield's twin keeps the shape every other wallet write has.
        assertEquals(
            WalletWriteResult(ULong.MAX_VALUE, WalletWriteEvidenceFixtures.waited),
            sendWithWaitResult {
                sendShieldedTokenShieldFromIdentity(
                    7, { 6 }, walletId, identityId, contractId, 0, 5u, 0, it,
                    FakeTokenWrites(slot = Slot(WalletWriteEvidenceFixtures.WAITED)),
                )
            },
        )
    }

    private companion object {
        /** A packed drain outcome as `rs-unified-sdk-jni` packs it (`WalletDrainOutcome.HEADER_SIZE`). */
        fun packedDrain(state: Int, errorCode: Int, message: String): ByteArray {
            val text = message.toByteArray(Charsets.UTF_8)
            return ByteBuffer.allocate(WalletDrainOutcome.HEADER_SIZE + text.size)
                .order(ByteOrder.LITTLE_ENDIAN)
                .put(state.toByte())
                .put(1)
                .put(ByteArray(32) { 6 })
                .putInt(0)
                .putInt(errorCode)
                .putInt(0)
                .putInt(0)
                .putInt(0)
                .put(0)
                .put(0)
                .put(ByteArray(36))
                .put(0)
                .put(text)
                .array()
        }

        fun completedDrain(): ByteArray = packedDrain(state = 2, errorCode = 0, message = "")

        /** A drain that failed after its lock was built: pending, with Rust's error beside it. */
        fun failedDrain(): ByteArray = packedDrain(state = 1, errorCode = 1_017, message = "unconfirmed")
    }
}
