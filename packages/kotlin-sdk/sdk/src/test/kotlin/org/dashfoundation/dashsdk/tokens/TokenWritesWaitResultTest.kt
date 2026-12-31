package org.dashfoundation.dashsdk.tokens

import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.withTimeout
import org.dashfoundation.dashsdk.batch.BlockingNative
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures.cases
import org.dashfoundation.dashsdk.batch.WalletWriteResult
import org.dashfoundation.dashsdk.batch.resultReachingACancelledCaller
import org.dashfoundation.dashsdk.wallet.TeardownGate
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/**
 * Each token write's `...WithWaitResult` twin is its plain form's call asking for the evidence:
 * the plain form asks for none and returns what it always returned; the twin returns the same
 * value with the evidence, an evidence with no steps, `NotWritten` or `Unreadable`, and never
 * fails the write for it.
 */
class TokenWritesWaitResultTest {
    private val id = ByteArray(32) { 3 }
    private val contract = ByteArray(32) { 4 }
    private val other = ByteArray(32) { 5 }

    /** A stand-in for every token export: the slot or flag it was handed, and the text it gives back. */
    private class FakeTokenWrites(private val text: String?) : TokenWritesNative {
        val slots = mutableListOf<Array<String?>?>()
        val flags = mutableListOf<Boolean>()
        var block: () -> Unit = {}

        private fun slot(out: Array<String?>?, value: String?): String? {
            block()
            slots += out
            out?.set(0, text)
            return value
        }

        private fun flag(wanted: Boolean): String? {
            block()
            flags += wanted
            return if (wanted) text else null
        }

        override fun mint(
            walletHandle: Long, identityId: ByteArray, tokenContractId: ByteArray, tokenPosition: Int,
            issuedToIdentityId: ByteArray?, amount: Long, publicNote: String?,
            groupInfoKind: Int, groupInfoPosition: Int, groupInfoActionId: ByteArray?, groupInfoActionIsProposer: Boolean,
            signingKeyId: Int, signerHandle: Long, waitResultOut: Array<String?>?,
        ): String? = slot(waitResultOut, BALANCES)

        override fun burn(
            walletHandle: Long, identityId: ByteArray, tokenContractId: ByteArray, tokenPosition: Int,
            amount: Long, publicNote: String?,
            groupInfoKind: Int, groupInfoPosition: Int, groupInfoActionId: ByteArray?, groupInfoActionIsProposer: Boolean,
            signingKeyId: Int, signerHandle: Long, waitResultOut: Array<String?>?,
        ): String? = slot(waitResultOut, BALANCES)

        override fun transfer(
            walletHandle: Long, identityId: ByteArray, tokenContractId: ByteArray, tokenPosition: Int,
            recipientId: ByteArray, amount: Long, publicNote: String?,
            signingKeyId: Int, signerHandle: Long, waitResultOut: Array<String?>?,
        ): String? = slot(waitResultOut, BALANCES)

        override fun frozenFunds(
            kind: TokenWritesNative.FrozenFundsAction, walletHandle: Long, identityId: ByteArray,
            tokenContractId: ByteArray, tokenPosition: Int, frozenIdentityId: ByteArray, publicNote: String?,
            groupInfoKind: Int, groupInfoPosition: Int, groupInfoActionId: ByteArray?, groupInfoActionIsProposer: Boolean,
            signingKeyId: Int, signerHandle: Long, wantWaitResult: Boolean,
        ): String? = flag(wantWaitResult)

        override fun emergency(
            pause: Boolean, walletHandle: Long, identityId: ByteArray, tokenContractId: ByteArray,
            tokenPosition: Int, publicNote: String?,
            groupInfoKind: Int, groupInfoPosition: Int, groupInfoActionId: ByteArray?, groupInfoActionIsProposer: Boolean,
            signingKeyId: Int, signerHandle: Long, wantWaitResult: Boolean,
        ): String? = flag(wantWaitResult)

        override fun setPrice(
            walletHandle: Long, identityId: ByteArray, tokenContractId: ByteArray, tokenPosition: Int,
            pricePerToken: Long, publicNote: String?,
            groupInfoKind: Int, groupInfoPosition: Int, groupInfoActionId: ByteArray?, groupInfoActionIsProposer: Boolean,
            signingKeyId: Int, signerHandle: Long, wantWaitResult: Boolean,
        ): String? = flag(wantWaitResult)

        override fun setPriceTiers(
            walletHandle: Long, identityId: ByteArray, tokenContractId: ByteArray, tokenPosition: Int,
            minimumAmounts: LongArray, pricesPerToken: LongArray, publicNote: String?,
            groupInfoKind: Int, groupInfoPosition: Int, groupInfoActionId: ByteArray?, groupInfoActionIsProposer: Boolean,
            signerHandle: Long, wantWaitResult: Boolean,
        ): String? = flag(wantWaitResult)

        override fun purchase(
            walletHandle: Long, identityId: ByteArray, tokenContractId: ByteArray, tokenPosition: Int,
            amount: Long, expectedTotalCost: Long, signingKeyId: Int, signerHandle: Long, wantWaitResult: Boolean,
        ): String? = flag(wantWaitResult)

        override fun claim(
            walletHandle: Long, identityId: ByteArray, tokenContractId: ByteArray, tokenPosition: Int,
            distributionType: Int, publicNote: String?, signingKeyId: Int, signerHandle: Long, wantWaitResult: Boolean,
        ): String? = flag(wantWaitResult)

        override fun updateConfig(
            walletHandle: Long, identityId: ByteArray, tokenContractId: ByteArray, tokenPosition: Int,
            changeItemTag: Int, changeItemPayloadJson: String, publicNote: String?,
            groupInfoKind: Int, groupInfoPosition: Int, groupInfoActionId: ByteArray?, groupInfoActionIsProposer: Boolean,
            signingKeyId: Int, signerHandle: Long, waitResultOut: Array<String?>?,
        ): String? = slot(waitResultOut, PENDING)

        /** The plain forms passed no slot, the twins one of one element, in turn. */
        fun assertSlotsPlainThenAsked(writes: Int) {
            assertEquals(2 * writes, slots.size)
            for (i in 0 until writes) {
                assertNull("plain write $i asks for no evidence", slots[2 * i])
                assertEquals(1, slots[2 * i + 1]?.size)
            }
        }

        fun assertFlagsPlainThenAsked(writes: Int) {
            assertEquals(List(writes) { listOf(false, true) }.flatten(), flags)
        }
    }

    private fun tokens(native: TokenWritesNative, gate: TeardownGate? = null) = Tokens(1, gate, native)

    @Test
    fun `writes with a value return it with the evidence`() = runTest {
        for (case in cases) {
            val native = FakeTokenWrites(case.text)
            val tokens = tokens(native)
            val change = TokenConfigChange.MaxSupply(1_000u)

            assertEquals(BALANCES, tokens.mint(id, contract, 0, 5u, signingKeyId = 1, signerHandle = 2))
            tokens.mintWithWaitResult(id, contract, 0, 5u, signingKeyId = 1, signerHandle = 2).let {
                assertEquals(BALANCES, it.value)
                case.expect(it.evidence)
            }
            assertEquals(BALANCES, tokens.burn(id, contract, 0, 5u, signingKeyId = 1, signerHandle = 2))
            tokens.burnWithWaitResult(id, contract, 0, 5u, signingKeyId = 1, signerHandle = 2).let {
                assertEquals(BALANCES, it.value)
                case.expect(it.evidence)
            }
            assertEquals(BALANCES, tokens.transfer(id, contract, 0, other, 5u, signingKeyId = 1, signerHandle = 2))
            tokens.transferWithWaitResult(id, contract, 0, other, 5u, signingKeyId = 1, signerHandle = 2).let {
                assertEquals(BALANCES, it.value)
                case.expect(it.evidence)
            }
            assertEquals(TokenConfigUpdateOutcome.Pending, tokens.updateConfig(id, contract, 0, change, signingKeyId = 1, signerHandle = 2))
            tokens.updateConfigWithWaitResult(id, contract, 0, change, signingKeyId = 1, signerHandle = 2).let {
                assertEquals(TokenConfigUpdateOutcome.Pending, it.value)
                case.expect(it.evidence)
            }
            native.assertSlotsPlainThenAsked(4)
        }
    }

    /** The co-signing configuration update reaches the same export and has a twin too. */
    @Test
    fun `the co-signing configuration update returns its outcome with the evidence`() = runTest {
        for (case in cases) {
            val native = FakeTokenWrites(case.text)
            val tokens = tokens(native)
            val proposed = TokenProposedConfigChange(0, """{"newMaxSupply":"1000"}""")

            assertEquals(
                TokenConfigUpdateOutcome.Pending,
                tokens.updateConfig(id, contract, 0, proposed, groupPosition = 0, actionId = other, signerHandle = 2),
            )
            tokens.updateConfigWithWaitResult(id, contract, 0, proposed, groupPosition = 0, actionId = other, signerHandle = 2).let {
                assertEquals(TokenConfigUpdateOutcome.Pending, it.value)
                case.expect(it.evidence)
            }
            native.assertSlotsPlainThenAsked(1)
        }
    }

    @Test
    fun `writes that return nothing return the evidence alone`() = runTest {
        for (case in cases) {
            val native = FakeTokenWrites(case.text)
            val tokens = tokens(native)
            val tiers = listOf(TokenPriceTier(1u, 10u))

            assertEquals(Unit, tokens.freeze(id, contract, 0, other, signingKeyId = 1, signerHandle = 2))
            case.expect(tokens.freezeWithWaitResult(id, contract, 0, other, signingKeyId = 1, signerHandle = 2))
            assertEquals(Unit, tokens.unfreeze(id, contract, 0, other, signingKeyId = 1, signerHandle = 2))
            case.expect(tokens.unfreezeWithWaitResult(id, contract, 0, other, signingKeyId = 1, signerHandle = 2))
            assertEquals(Unit, tokens.destroyFrozenFunds(id, contract, 0, other, signingKeyId = 1, signerHandle = 2))
            case.expect(tokens.destroyFrozenFundsWithWaitResult(id, contract, 0, other, signingKeyId = 1, signerHandle = 2))
            assertEquals(Unit, tokens.pause(id, contract, 0, signingKeyId = 1, signerHandle = 2))
            case.expect(tokens.pauseWithWaitResult(id, contract, 0, signingKeyId = 1, signerHandle = 2))
            assertEquals(Unit, tokens.resume(id, contract, 0, signingKeyId = 1, signerHandle = 2))
            case.expect(tokens.resumeWithWaitResult(id, contract, 0, signingKeyId = 1, signerHandle = 2))
            assertEquals(Unit, tokens.setPrice(id, contract, 0, 7u, signingKeyId = 1, signerHandle = 2))
            case.expect(tokens.setPriceWithWaitResult(id, contract, 0, 7u, signingKeyId = 1, signerHandle = 2))
            assertEquals(Unit, tokens.setPriceTiers(id, contract, 0, tiers, signerHandle = 2))
            case.expect(tokens.setPriceTiersWithWaitResult(id, contract, 0, tiers, signerHandle = 2))
            assertEquals(Unit, tokens.purchase(id, contract, 0, 5u, 50u, signingKeyId = 1, signerHandle = 2))
            case.expect(tokens.purchaseWithWaitResult(id, contract, 0, 5u, 50u, signingKeyId = 1, signerHandle = 2))
            assertEquals(Unit, tokens.claim(id, contract, 0, TokenDistributionType.PERPETUAL, signingKeyId = 1, signerHandle = 2))
            case.expect(tokens.claimWithWaitResult(id, contract, 0, TokenDistributionType.PERPETUAL, signingKeyId = 1, signerHandle = 2))
            native.assertFlagsPlainThenAsked(9)
        }
    }

    /**
     * The native write cannot observe cancellation, so it can finish after its caller was
     * cancelled: a mint (a value) and a freeze (evidence only), twin and plain form, still hand
     * the completed result back. With and without a teardown gate.
     */
    @Test
    fun `a cancelled caller still receives a completed token write`() {
        for (gate in listOf(TeardownGate(), null)) {
            for (twin in listOf(true, false)) {
                val blocking = BlockingNative()
                val native = FakeTokenWrites(WalletWriteEvidenceFixtures.WAITED).apply { block = blocking::block }
                val minted = resultReachingACancelledCaller(blocking) {
                    val tokens = tokens(native, gate)
                    if (twin) {
                        tokens.mintWithWaitResult(id, contract, 0, 5u, signingKeyId = 1, signerHandle = 2)
                    } else {
                        tokens.mint(id, contract, 0, 5u, signingKeyId = 1, signerHandle = 2)
                    }
                }
                assertEquals(
                    if (twin) WalletWriteResult(BALANCES, WalletWriteEvidenceFixtures.waited) else BALANCES,
                    minted,
                )

                val blockingFreeze = BlockingNative()
                val freezeNative = FakeTokenWrites(WalletWriteEvidenceFixtures.WAITED).apply { block = blockingFreeze::block }
                val frozen = resultReachingACancelledCaller(blockingFreeze) {
                    val tokens = tokens(freezeNative, gate)
                    if (twin) {
                        tokens.freezeWithWaitResult(id, contract, 0, other, signingKeyId = 1, signerHandle = 2)
                    } else {
                        tokens.freeze(id, contract, 0, other, signingKeyId = 1, signerHandle = 2)
                    }
                }
                assertEquals(if (twin) WalletWriteEvidenceFixtures.waited else Unit, frozen)
            }
            gate?.let { runBlocking { withTimeout(5_000) { it.closeAndAwait() } } }
        }
    }

    private companion object {
        const val BALANCES = """{"GgBaCs3NCBuZN12kCJgAW63ydqohFkHEdfdEXBPzLHq":"5"}"""
        const val PENDING = """{"outcome":"pending"}"""
    }
}
