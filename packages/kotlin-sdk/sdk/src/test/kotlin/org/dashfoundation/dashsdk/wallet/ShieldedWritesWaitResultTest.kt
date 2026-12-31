package org.dashfoundation.dashsdk.wallet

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
import org.dashfoundation.dashsdk.batch.walletWriteEvidenceOf
import org.dashfoundation.dashsdk.batch.walletWriteEvidenceResult
import org.dashfoundation.dashsdk.identity.IdentityPubkey
import org.dashfoundation.dashsdk.identity.KeyPurpose
import org.dashfoundation.dashsdk.identity.KeyType
import org.dashfoundation.dashsdk.identity.SecurityLevel
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/**
 * The shielded spends and shields with an evidence form. Each `...WithWaitResult` twin runs its
 * plain form's body asking for the evidence: the plain form asks for none and returns what it
 * always returned; the twin returns the same value (or nothing) with the evidence, an evidence
 * with no steps, `NotWritten` or `Unreadable`, and never fails the write for it. The plan forms
 * whose evidence form waits on the bridging rule never ask. JVM tests cannot build a
 * `PlatformWalletManager`, so the shared bodies are driven with a stand-in for the JNI calls.
 */
class ShieldedWritesWaitResultTest {
    private val walletId = ByteArray(32) { 1 }
    private val recipient = ByteArray(43) { 2 }
    private val identityId = ByteArray(32) { 3 }
    private val newIdentityId = ByteArray(32) { 9 }
    private val plan = ShieldedSpendPlan(
        kind = ShieldedSpendKind.Transfer, coreFeePerByte = 0, amount = 5, recipientAmount = 5, fee = 1,
        totalInput = 6, totalDebited = 6, noteCount = 1, digest = ByteArray(32) { 4 },
    )
    private val tipRecipient = ShieldedTipRecipient(identityId, recipient)
    private val key = IdentityPubkey(
        keyId = 0,
        keyType = KeyType.ECDSA_HASH160,
        purpose = KeyPurpose.AUTHENTICATION,
        securityLevel = SecurityLevel.MASTER,
        pubkeyBytes = ByteArray(20) { 7 },
    )

    /** A stand-in: each flag call answers from [flag], each slot call fills [slot]. */
    private class FakeWrites(
        private val flag: Flag = Flag(null),
        private val slot: Slot = Slot(null),
        private val block: () -> Unit = {},
    ) : ShieldedWritesNative {
        val planned = mutableListOf<String>()
        val handles = mutableListOf<Long>()

        override fun transfer(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, recipientRaw43: ByteArray,
            amount: Long, memoText: String?, wantWaitResult: Boolean,
        ): String? {
            block()
            handles += resolverHandle
            return flag.answer(wantWaitResult)
        }

        override fun transferWithPlan(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, recipientRaw43: ByteArray,
            amount: Long, memoText: String?, planDigest: ByteArray, wantWaitResult: Boolean,
        ): String? = flag.answer(wantWaitResult)

        override fun unshield(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, toPlatformAddress: String,
            amount: Long, wantWaitResult: Boolean,
        ): String? = flag.answer(wantWaitResult)

        override fun unshieldWithPlan(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, toPlatformAddress: String,
            amount: Long, planDigest: ByteArray,
        ) {
            planned += "unshield"
        }

        override fun identityTopUpFromPool(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, identityId: ByteArray,
            amount: Long, wantWaitResult: Boolean,
        ): String? = flag.answer(wantWaitResult)

        override fun identityTopUpFromPoolWithPlan(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, identityId: ByteArray,
            amount: Long, planDigest: ByteArray,
        ) {
            planned += "top-up"
        }

        override fun withdraw(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, toCoreAddress: String,
            amount: Long, coreFeePerByte: Int, wantWaitResult: Boolean,
        ): String? = flag.answer(wantWaitResult)

        override fun withdrawWithPlan(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, toCoreAddress: String,
            amount: Long, coreFeePerByte: Int, planDigest: ByteArray,
        ) {
            planned += "withdrawal"
        }

        override fun sendTip(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, sourceIdentityId: ByteArray?,
            sourceAccount: Int, username: String, expectedIdentityId: ByteArray, expectedAddress: ByteArray,
            contactIdentityId: ByteArray?, amount: Long, memoText: String?, wantWaitResult: Boolean,
        ): String? = flag.answer(wantWaitResult)

        override fun sendTipWithPlan(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, sourceIdentityId: ByteArray?,
            sourceAccount: Int, username: String, expectedIdentityId: ByteArray, expectedAddress: ByteArray,
            contactIdentityId: ByteArray?, amount: Long, memoText: String?, planDigest: ByteArray,
        ) {
            planned += "tip"
        }

        override fun shieldFromIdentity(
            managerHandle: Long, walletId: ByteArray, shieldedAccount: Int, identityId: ByteArray, amount: Long,
            signerIdentityHandle: Long, waitResultOut: Array<String?>?,
        ): Long {
            block()
            slot.fill(waitResultOut)
            return 70_000
        }

        override fun identityCreateFromPool(
            managerHandle: Long, walletId: ByteArray, resolverHandle: Long, account: Int, identityIndex: Int,
            pubkeysBlob: ByteArray, denomination: Long, fallbackAddress: ByteArray, signerAddressHandle: Long,
            waitResultOut: Array<String?>?,
        ): ByteArray {
            slot.fill(waitResultOut)
            // The success payload: tag 0, the new id, the delivery class and the retry flag.
            return byteArrayOf(0) + ByteArray(32) { 9 } + byteArrayOf(0, 0)
        }

        override fun shieldWithP2pqkh(
            managerHandle: Long, walletId: ByteArray, shieldedAccount: Int, paymentAccount: Int, amount: Long,
            hasMaxFeeCredits: Boolean, maxFeeCredits: Long, signerHandle: Long, resolverHandle: Long,
            wantWaitResult: Boolean,
        ): String? {
            planned += "shield limit=$hasMaxFeeCredits/$maxFeeCredits"
            return flag.answer(wantWaitResult)
        }
    }

    /** Runs a write that returns nothing, plain then twin, for each evidence case. */
    private fun checkFlag(call: (FakeWrites, Boolean) -> String?) {
        for (case in cases) {
            val flag = Flag(case.text)
            val native = FakeWrites(flag = flag)
            assertNull(call(native, false))
            case.expect(walletWriteEvidenceResult(call(native, true)))
            flag.assertPlainThenAsked()
        }
    }

    @Test
    fun `should return each pool spend's evidence only from the twin`() {
        checkFlag { native, want ->
            sendShieldedTransfer(7, { 8 }, walletId, recipient, 5, 0, null, null, want, native)
        }
        checkFlag { native, want ->
            sendShieldedTransfer(7, { 8 }, walletId, recipient, 5, 0, "memo", plan, want, native)
        }
        checkFlag { native, want ->
            sendShieldedUnshield(7, { 8 }, walletId, "tdash1qx", 5, 0, PoolSpend.Selected(want), native)
        }
        checkFlag { native, want ->
            sendShieldedIdentityTopUpFromPool(7, { 8 }, walletId, identityId, 5, 0, PoolSpend.Selected(want), native)
        }
        checkFlag { native, want ->
            sendShieldedWithdraw(7, { 8 }, walletId, "yCore", 5, 1, 0, PoolSpend.Selected(want), native)
        }
        checkFlag { native, want ->
            sendShieldedTipPayment(
                7, { 8 }, walletId, ShieldedTipSource.Account(0), "alice", tipRecipient, 5, null, null,
                PoolSpend.Selected(want), native,
            )
        }
        checkFlag { native, want ->
            sendShieldWithP2pqkh(
                7, { 5 }, { 6 }, walletId, 5, 0, 0, ShieldFeeLimit.Credits(40_000, want), native,
            )
        }
    }

    /** A plan spend whose evidence form waits on the bridging rule asks for none and gets none. */
    @Test
    fun `should send the held plan spends without evidence`() {
        val native = FakeWrites(flag = Flag(WalletWriteEvidenceFixtures.WAITED))
        val spend = PoolSpend.Planned(plan)
        assertNull(sendShieldedUnshield(7, { 8 }, walletId, "tdash1qx", 5, 0, spend, native))
        assertNull(sendShieldedIdentityTopUpFromPool(7, { 8 }, walletId, identityId, 5, 0, spend, native))
        assertNull(sendShieldedWithdraw(7, { 8 }, walletId, "yCore", 5, 1, 0, spend, native))
        assertNull(
            sendShieldedTipPayment(
                7, { 8 }, walletId, ShieldedTipSource.Account(0), "alice", tipRecipient, 5, null, null, spend, native,
            ),
        )
        assertEquals(listOf("unshield", "top-up", "withdrawal", "tip"), native.planned)
    }

    /** The shield without a fee limit asks for no evidence; with one it passes the limit as before. */
    @Test
    fun `should pass the shield's fee limit as the plain form always did`() {
        val native = FakeWrites()
        assertNull(sendShieldWithP2pqkh(7, { 5 }, { 6 }, walletId, 5, 0, 0, ShieldFeeLimit.None, native))
        sendShieldWithP2pqkh(7, { 5 }, { 6 }, walletId, 5, 0, 0, ShieldFeeLimit.Credits(40_000, false), native)
        assertEquals(listOf("shield limit=false/0", "shield limit=true/40000"), native.planned)
    }

    @Test
    fun `should return the shield from an identity and the identity create with the evidence`() {
        for (case in cases) {
            val shield = Slot(case.text)
            val shields = FakeWrites(slot = shield)
            assertEquals(70_000L, sendShieldFromIdentity(7, { 5 }, walletId, identityId, 5, 0, null, shields))
            sendWithWaitResult { sendShieldFromIdentity(7, { 5 }, walletId, identityId, 5, 0, it, shields) }.let {
                assertEquals(70_000L, it.value)
                case.expect(it.evidence)
            }
            shield.assertPlainThenAsked()

            val create = Slot(case.text)
            val creates = FakeWrites(slot = create)
            assertArrayEquals(
                newIdentityId,
                sendShieldedIdentityCreateFromPool(7, { 8 }, { 5 }, walletId, 0, listOf(key), 10, ByteArray(33), 0, null, creates),
            )
            sendWithWaitResult {
                sendShieldedIdentityCreateFromPool(7, { 8 }, { 5 }, walletId, 0, listOf(key), 10, ByteArray(33), 0, it, creates)
            }.let {
                assertArrayEquals(newIdentityId, it.value)
                case.expect(it.evidence)
            }
            create.assertPlainThenAsked()
        }
    }

    /**
     * The identity create's step may be absent with `effect_proved_by_later_read`: proved reads found
     * an identity at the derived id holding every submitted key, which another create with the same
     * keys would also leave. Kotlin reads that reason as the wallet writes it; a reason it does not
     * know reads as [AbsentWait.Other].
     */
    @Test
    fun `should read the identity create's absent wait as the wallet writes it`() {
        val proved = walletWriteEvidenceOf(
            """{"steps":[{"step":"identity_create_from_shielded_pool","wait_result":null,""" +
                """"absent":{"type":"effect_proved_by_later_read","tag":2}}]}""",
        )
        assertEquals(
            WalletWriteEvidenceResult.Available(
                WalletWriteEvidence(
                    listOf(StepEvidence(WriteStep.IdentityCreateFromShieldedPool, StepWait.Absent(AbsentWait.EffectProvedByLaterRead))),
                ),
            ),
            proved,
        )
        val unknown = walletWriteEvidenceOf(
            """{"steps":[{"step":"identity_create_from_shielded_pool","wait_result":null,""" +
                """"absent":{"type":"an_identity_with_these_keys_exists","tag":3}}]}""",
        )
        val wait = (unknown as WalletWriteEvidenceResult.Available).evidence.steps.single().wait
        assertEquals(AbsentWait.Other::class, ((wait as StepWait.Absent).reason)::class)
    }

    /** The handles are read when the native call is made, after the arguments were checked. */
    @Test
    fun `should read the handles only after the arguments are checked`() {
        val read = mutableListOf<String>()
        val refusal = runCatching {
            sendShieldedTransfer(7, { read += "resolver"; 8 }, walletId, ByteArray(42), 5, 0, null, null, true, FakeWrites())
        }.exceptionOrNull()
        assertEquals(IllegalArgumentException::class, refusal?.let { it::class })
        assertEquals(emptyList<String>(), read)
        val native = FakeWrites()
        sendShieldedTransfer(7, { read += "resolver"; 8 }, walletId, recipient, 5, 0, null, null, false, native)
        assertEquals(listOf("resolver"), read)
        assertEquals(listOf(8L), native.handles)
    }

    /**
     * A transfer that completes after its caller was cancelled still hands back its evidence, and
     * the plain form returns normally, with and without a teardown gate.
     */
    @Test
    fun `should hand a completed transfer to a cancelled caller`() {
        for (gate in listOf(TeardownGate(), null)) {
            for (twin in listOf(true, false)) {
                val blocking = BlockingNative()
                val native = FakeWrites(flag = Flag(WalletWriteEvidenceFixtures.WAITED), block = blocking::block)
                val received = resultReachingACancelledCaller(blocking) {
                    gate.opReturningCompletedResult {
                        val text = sendShieldedTransfer(7, { 8 }, walletId, recipient, 5, 0, null, null, twin, native)
                        if (twin) walletWriteEvidenceResult(text) else Unit
                    }
                }
                assertEquals(if (twin) WalletWriteEvidenceFixtures.waited else Unit, received)
            }
            gate?.let { runBlocking { withTimeout(5_000) { it.closeAndAwait() } } }
        }
    }

    /**
     * The shield from an identity moved from `teardownGate.op` to `opReturningCompletedResult`: a
     * shield that completes after its caller was cancelled now hands back its balance, and the
     * twin its evidence, instead of a cancellation.
     */
    @Test
    fun `should hand a completed shield from an identity to a cancelled caller`() {
        for (gate in listOf(TeardownGate(), null)) {
            for (twin in listOf(true, false)) {
                val blocking = BlockingNative()
                val native = FakeWrites(slot = Slot(WalletWriteEvidenceFixtures.WAITED), block = blocking::block)
                val received = resultReachingACancelledCaller(blocking) {
                    gate.opReturningCompletedResult {
                        if (twin) {
                            sendWithWaitResult { sendShieldFromIdentity(7, { 5 }, walletId, identityId, 5, 0, it, native) }
                        } else {
                            sendShieldFromIdentity(7, { 5 }, walletId, identityId, 5, 0, null, native)
                        }
                    }
                }
                assertEquals(if (twin) WalletWriteResult(70_000L, WalletWriteEvidenceFixtures.waited) else 70_000L, received)
            }
            gate?.let { runBlocking { withTimeout(5_000) { it.closeAndAwait() } } }
        }
    }
}
