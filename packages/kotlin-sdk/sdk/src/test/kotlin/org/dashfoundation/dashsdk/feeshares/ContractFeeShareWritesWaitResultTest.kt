package org.dashfoundation.dashsdk.feeshares

import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.dashfoundation.dashsdk.batch.BlockingNative
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures.Slot
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures.cases
import org.dashfoundation.dashsdk.batch.WalletWriteResult
import org.dashfoundation.dashsdk.batch.resultReachingACancelledCaller
import org.dashfoundation.dashsdk.batch.sendWithWaitResult
import org.dashfoundation.dashsdk.wallet.ContractFeeShareWritesNative
import org.dashfoundation.dashsdk.wallet.TeardownGate
import org.dashfoundation.dashsdk.wallet.opReturningCompletedResult
import org.dashfoundation.dashsdk.wallet.sendFeeShareOffer
import org.dashfoundation.dashsdk.wallet.sendFeeShareOfferWithdrawal
import org.dashfoundation.dashsdk.wallet.sendFeeSharePurchase
import org.dashfoundation.dashsdk.wallet.sendFeeShareTransfer
import org.junit.Assert.assertEquals
import org.junit.Test

/**
 * The four fee share writes: each `...WithWaitResult` twin runs its plain form's body with a slot
 * for the evidence. The plain form passes none and returns the state it always returned; the twin
 * returns the same state with the evidence, an evidence with no steps, `NotWritten` or
 * `Unreadable`, and never fails the write for it. JVM tests cannot build a
 * `ManagedPlatformWallet`, so the shared bodies are driven with a stand-in for the JNI calls.
 */
class ContractFeeShareWritesWaitResultTest {
    private val sender = ByteArray(32) { 2 }
    private val contract = ByteArray(32) { 1 }
    private val recipient = ByteArray(32) { 3 }

    private class FakeWrites(private val slot: Slot, private val block: () -> Unit = {}) : ContractFeeShareWritesNative {
        val shares = mutableListOf<Long>()
        val prices = mutableListOf<Long>()

        override fun transfer(
            walletHandle: Long, senderIdentityId: ByteArray, contractId: ByteArray, recipientIdentityId: ByteArray,
            shares: Long, signerHandle: Long, waitResultOut: Array<String?>?,
        ): String {
            block()
            this.shares += shares
            slot.fill(waitResultOut)
            return TRANSFER
        }

        override fun offer(
            walletHandle: Long, sellerIdentityId: ByteArray, contractId: ByteArray, shares: Long, pricePerShare: Long,
            signerHandle: Long, waitResultOut: Array<String?>?,
        ): String {
            this.shares += shares
            prices += pricePerShare
            slot.fill(waitResultOut)
            return OFFER
        }

        override fun withdrawOffer(
            walletHandle: Long, sellerIdentityId: ByteArray, contractId: ByteArray, signerHandle: Long,
            waitResultOut: Array<String?>?,
        ): String {
            slot.fill(waitResultOut)
            return WITHDRAWN
        }

        override fun purchase(
            walletHandle: Long, buyerIdentityId: ByteArray, contractId: ByteArray, sellerIdentityId: ByteArray,
            shares: Long, totalAgreedPrice: Long, signerHandle: Long, waitResultOut: Array<String?>?,
        ): String {
            this.shares += shares
            prices += totalAgreedPrice
            slot.fill(waitResultOut)
            return PURCHASE
        }
    }

    @Test
    fun `should return the transfer state alone from the plain form and with the evidence from the twin`() {
        for (case in cases) {
            val slot = Slot(case.text)
            val native = FakeWrites(slot)
            val expected = ContractFeeSharesJson.transferState(TRANSFER)
            assertEquals(expected, sendFeeShareTransfer(1, sender, contract, recipient, 7u, 9, null, native))
            sendWithWaitResult { out -> sendFeeShareTransfer(1, sender, contract, recipient, 7u, 9, out, native) }.let {
                assertEquals(expected, it.value)
                case.expect(it.evidence)
            }
            slot.assertPlainThenAsked()
            assertEquals(listOf(7L, 7L), native.shares)
        }
    }

    @Test
    fun `should return the offer, withdrawal and purchase states with the evidence`() {
        for (case in cases) {
            val offer = Slot(case.text)
            val offers = FakeWrites(offer)
            val offered = ContractFeeSharesJson.offerState(OFFER)
            assertEquals(offered, sendFeeShareOffer(1, sender, contract, 5u, ULong.MAX_VALUE, 9, null, offers))
            sendWithWaitResult { out -> sendFeeShareOffer(1, sender, contract, 5u, ULong.MAX_VALUE, 9, out, offers) }.let {
                assertEquals(offered, it.value)
                case.expect(it.evidence)
            }
            offer.assertPlainThenAsked()
            // An unsigned price crosses JNI as its two's-complement Long, as before.
            assertEquals(listOf(-1L, -1L), offers.prices)

            val withdrawal = Slot(case.text)
            val withdrawals = FakeWrites(withdrawal)
            val withdrawn = ContractFeeSharesJson.offerState(WITHDRAWN)
            assertEquals(withdrawn, sendFeeShareOfferWithdrawal(1, sender, contract, 9, null, withdrawals))
            sendWithWaitResult { out -> sendFeeShareOfferWithdrawal(1, sender, contract, 9, out, withdrawals) }.let {
                assertEquals(withdrawn, it.value)
                case.expect(it.evidence)
            }
            withdrawal.assertPlainThenAsked()

            val purchase = Slot(case.text)
            val purchases = FakeWrites(purchase)
            val bought = ContractFeeSharesJson.purchaseState(PURCHASE)
            assertEquals(bought, sendFeeSharePurchase(1, recipient, contract, sender, 4u, 4_000u, 9, null, purchases))
            sendWithWaitResult { out ->
                sendFeeSharePurchase(1, recipient, contract, sender, 4u, 4_000u, 9, out, purchases)
            }.let {
                assertEquals(bought, it.value)
                case.expect(it.evidence)
            }
            purchase.assertPlainThenAsked()
        }
    }

    /**
     * A transfer that completes after its caller was cancelled still hands back the state, and the
     * twin its evidence, through the gate both forms open, with and without a teardown gate.
     */
    @Test
    fun `should hand a completed transfer to a cancelled caller`() {
        for (gate in listOf(TeardownGate(), null)) {
            for (twin in listOf(true, false)) {
                val blocking = BlockingNative()
                val native = FakeWrites(Slot(WalletWriteEvidenceFixtures.WAITED), blocking::block)
                val received = resultReachingACancelledCaller(blocking) {
                    gate.opReturningCompletedResult {
                        if (twin) {
                            sendWithWaitResult { out -> sendFeeShareTransfer(1, sender, contract, recipient, 7u, 9, out, native) }
                        } else {
                            sendFeeShareTransfer(1, sender, contract, recipient, 7u, 9, null, native)
                        }
                    }
                }
                val expected = ContractFeeSharesJson.transferState(TRANSFER)
                assertEquals(if (twin) WalletWriteResult(expected, WalletWriteEvidenceFixtures.waited) else expected, received)
            }
            gate?.let { runBlocking { withTimeout(5_000) { it.closeAndAwait() } } }
        }
    }

    private companion object {
        const val ID1 = "4vJ9JU1bJJE96FWSJKvHsmmFADCg4gpZQff4P3bkLKi"
        const val ID2 = "8qbHbw2BbbTHBW1sbeqakYXVKRQM8Ne7pLK7m6CVfeR"
        const val ID3 = "CktRuQ2mttgRGkXJtyksdKHjUdc2C4TgDzyB98oEzy8"
        const val TRANSFER =
            """{"contractId":"$ID1","senderId":"$ID2",""" +
                """"senderHolding":{"shares":500000,"settledIndex":"12","unclaimed":7200000},""" +
                """"senderOffer":null,"recipientId":"$ID3","recipientHolding":null}"""
        const val OFFER = """{"contractId":"$ID1","sellerId":"$ID2","offer":{"shares":5,"pricePerShare":1000}}"""
        const val WITHDRAWN = """{"contractId":"$ID1","sellerId":"$ID2","offer":null}"""
        const val PURCHASE =
            """{"contractId":"$ID1","buyerId":"$ID3","buyerHolding":null,"buyerBalance":1,""" +
                """"sellerId":"$ID2","sellerHolding":null,"sellerOffer":null,"sellerBalance":null}"""
    }
}
