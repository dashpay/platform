package org.dashfoundation.example.ui.funding

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.persistence.entities.AssetLockEntity
import org.dashfoundation.dashsdk.wallet.PlatformAddressDestination
import org.dashfoundation.dashsdk.wallet.PlatformAddressDestinationFunding
import org.dashfoundation.example.services.assetlock.AddressFundFromAssetLockController.Phase
import org.dashfoundation.example.services.assetlock.FundingPurpose
import org.dashfoundation.example.services.assetlock.RefundFailure
import org.dashfoundation.example.services.assetlock.RefundNotStartedException
import org.dashfoundation.example.util.PaymentFailure
import org.dashfoundation.example.util.toHex
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * What the resume form decides about a lock that pays, or may pay, someone
 * else: whom it shows, when it may submit, and that such a lock is never
 * credited to this wallet unasked. ← Swift `RecordedPayeesLoadTests`,
 * `PlatformAddressLockResumeTests`.
 */
class RecordedPayeesTest {

    private val outPointHex = "ab".repeat(32) + ":1"
    private val p2pkh = byteArrayOf(0) + ByteArray(20) { 0x11 }
    private val p2pqkh = byteArrayOf(2) + ByteArray(32) { 0x33 }
    private val payee = PlatformAddressDestinationFunding(PlatformAddressDestination(p2pqkh), 5_000L)
    private val remainder = PlatformAddressDestinationFunding(PlatformAddressDestination(p2pkh), null)
    private val loaded = RecordedPayeesLoad.Loaded(listOf(payee, remainder))

    private fun lock(recipients: ByteArray?, fundingType: Int = 4, status: Int = 1) = AssetLockEntity(
        outPointHex = outPointHex,
        walletId = ByteArray(32),
        transactionBytes = ByteArray(4),
        fundingTypeRaw = fundingType,
        identityIndexRaw = 0,
        amountDuffs = 1,
        statusRaw = status,
        platformAddressRecipients = recipients,
    )

    private fun canSubmitResume(
        lock: AssetLockEntity?,
        payees: RecordedPayeesLoad = RecordedPayeesLoad.WaitingForWallet,
        confirmed: String? = null,
        hasOwnAddress: Boolean = true,
        phase: Phase? = null,
    ) = canSubmitFunding(true, lock, payees, confirmed, hasOwnAddress, amountDuffs = null, phase)

    // ── Reading the payees ────────────────────────────────────────────

    @Test
    fun `the payees come from a successful read at the lock's wire-order outpoint`() = runTest {
        var readAt: Pair<ByteArray, Int>? = null
        val load = readRecordedPayees("01" + "00".repeat(31) + ":1") { txid, vout ->
            readAt = txid to vout
            loaded.payees
        }
        assertEquals(loaded, load)
        assertEquals("display order is reversed", 1.toByte(), readAt!!.first[31])
        assertEquals(1, readAt!!.second)
    }

    @Test
    fun `waiting, none recorded and a failed read are told apart`() = runTest {
        assertEquals(RecordedPayeesLoad.WaitingForWallet, readRecordedPayees(outPointHex, null))
        for (none in listOf(null, emptyList<PlatformAddressDestinationFunding>())) {
            assertEquals(RecordedPayeesLoad.NotFound, readRecordedPayees(outPointHex) { _, _ -> none })
        }
        assertEquals(
            RecordedPayeesLoad.Failed("store unavailable"),
            readRecordedPayees(outPointHex) { _, _ -> error("store unavailable") },
        )
        assertTrue(readRecordedPayees("not-an-outpoint") { _, _ -> loaded.payees } is RecordedPayeesLoad.Failed)
    }

    @Test
    fun `a cancelled read is not reported as a failure`() = runTest {
        val thrown = runCatching {
            readRecordedPayees(outPointHex) { _, _ -> throw CancellationException("left the screen") }
        }.exceptionOrNull()
        assertTrue(thrown is CancellationException)
    }

    // ── Submitting ────────────────────────────────────────────────────

    /** The wallet may hold no unused address: the payment uses none. */
    @Test
    fun `an external payment needs its payees on screen and no address of this wallet`() {
        val external = lock(byteArrayOf(1))
        assertTrue(canSubmitResume(external, loaded, hasOwnAddress = false))
        for (load in listOf(
            RecordedPayeesLoad.WaitingForWallet,
            RecordedPayeesLoad.Loading,
            RecordedPayeesLoad.NotFound,
            RecordedPayeesLoad.Failed("no"),
        )) {
            assertFalse("$load", canSubmitResume(external, load, confirmed = outPointHex))
        }
    }

    @Test
    fun `a lock recording no recipients is credited to this wallet only once confirmed`() {
        val unknown = lock(null)
        assertFalse(canSubmitResume(unknown))
        assertFalse("another lock's confirmation", canSubmitResume(unknown, confirmed = "cd:0"))
        assertTrue(canSubmitResume(unknown, confirmed = outPointHex))
        assertFalse(canSubmitResume(unknown, confirmed = outPointHex, hasOwnAddress = false))
        assertFalse("no longer tracked", canSubmitResume(null, loaded, confirmed = outPointHex))
    }

    /** A payment that may have gone through is not offered again; the resume of its held lock is. */
    @Test
    fun `an earlier attempt decides whether the payment may be completed again`() {
        // The raw outpoint of `outPointHex`: the wire txid, then the index 1 in little endian.
        val held = ByteArray(32) { 0xab.toByte() } + byteArrayOf(1, 0, 0, 0)
        fun failed(error: Throwable) = Phase.Failed(PaymentFailure.of(error))
        fun failed(delivery: Int, heldOutPoint: ByteArray? = null) = failed(
            DashSdkError.fromNative(
                DashSDKException(
                    DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 6, "lost", 0, 0, delivery, false, heldOutPoint,
                ),
            ),
        )
        fun mayComplete(phase: Phase?) = canSubmitResume(lock(byteArrayOf(1)), loaded, phase = phase)

        assertTrue(mayComplete(null))
        assertTrue("not sent", mayComplete(failed(delivery = 1)))
        assertFalse("maybe sent", mayComplete(failed(delivery = 2)))
        assertTrue("its lock is held", mayComplete(failed(delivery = 3, heldOutPoint = held)))
        assertFalse("another lock is held", mayComplete(failed(delivery = 3, heldOutPoint = ByteArray(36))))
        assertFalse("no class", mayComplete(failed(RuntimeException("unclassified"))))
        assertFalse(mayComplete(Phase.InFlight))
        assertFalse(mayComplete(Phase.Completed(null)))
    }

    /** A completed attempt leaves the coordinator after a while; its lock stays consumed. */
    @Test
    fun `a completed payment is not offered again once its attempt is gone`() {
        for (status in listOf(4, 7)) {
            assertFalse(canSubmitResume(lock(byteArrayOf(1), status = status), loaded, phase = null))
        }
        for (status in listOf(0, 1, 2, 3, 5)) {
            assertTrue("status $status", canSubmitResume(lock(byteArrayOf(1), status = status), loaded, phase = null))
        }
    }

    @Test
    fun `a lock that records its recipients is never credited to this wallet`() {
        assertFalse(lock(byteArrayOf(1)).allowsOwnedResume(outPointHex))
        assertTrue(lock(null).allowsOwnedResume(outPointHex))
    }

    @Test
    fun `a fresh funding needs an address and a positive amount`() {
        fun canFund(hasOwnAddress: Boolean, amount: Long?) = canSubmitFunding(
            false, null, RecordedPayeesLoad.WaitingForWallet, null, hasOwnAddress, amount,
        )
        assertTrue(canFund(true, 1))
        assertFalse(canFund(true, 0))
        assertFalse(canFund(true, null))
        assertFalse(canFund(false, 1))
    }

    // ── What the user reads ───────────────────────────────────────────

    /**
     * The whole text Rust writes for the payee's storage bytes, on the form's
     * network. `FfiSmokeTest.profilePaymentAddressSymbolsBindAndConvert` pins
     * the text itself.
     */
    @Test
    fun `a payee is shown by its whole address and exact credits`() {
        val render: (ByteArray, Network) -> String? = { storage, network -> "$network:${storage.toHex()}" }
        assertEquals("TESTNET:02" + "33".repeat(32), payeeAddress(payee, Network.TESTNET, render))
        assertEquals("MAINNET:00" + "11".repeat(20), payeeAddress(remainder, Network.MAINNET, render))
        assertTrue(payeeAmount(payee).startsWith("5000 credits"))
        assertEquals("Remainder (this wallet)", payeeAmount(remainder))
    }

    @Test
    fun `bytes Rust reads no address in are shown in full`() {
        val hex = "02" + "33".repeat(32)
        assertEquals(hex, payeeAddress(payee, Network.TESTNET) { _, _ -> null })
        assertEquals(hex, payeeAddress(payee, Network.TESTNET) { _, _ -> error("not loaded") })
    }

    @Test
    fun `a pending row says whom the lock pays`() {
        assertEquals("Payment to someone else", lock(byteArrayOf(1)).payeeLabel)
        assertEquals("Recipient not recorded", lock(null).payeeLabel)
        assertEquals(null, lock(null, fundingType = 5).payeeLabel)
    }

    @Test
    fun `a completed payment to someone else is not called a funded address`() {
        assertEquals("Payment completed", completedText(Phase.Completed(null), FundingPurpose.ExternalPayment))
        assertEquals("Address funded", completedText(Phase.Completed(null), FundingPurpose.OwnAddress))
        assertEquals("Address funded — 7 credits", completedText(Phase.Completed(7), FundingPurpose.OwnAddress))
    }

    // ── Taking the payment back ───────────────────────────────────────

    private val external = lock(byteArrayOf(1))

    @Test
    fun `the check asks about the lock and an unanswered one is no answer`() = runTest {
        var askedAt: Pair<ByteArray, Int>? = null
        val unpayable = checkRecordedPayment("01" + "00".repeat(31) + ":1") { txid, vout ->
            askedAt = txid to vout
            true
        }
        assertEquals(PaymentCheck.Unpayable, unpayable)
        assertEquals("display order is reversed", 1.toByte(), askedAt!!.first[31])
        assertEquals(1, askedAt!!.second)
        assertEquals(PaymentCheck.Payable, checkRecordedPayment(outPointHex) { _, _ -> false })
        assertEquals(PaymentCheck.Failed("offline"), checkRecordedPayment(outPointHex) { _, _ -> error("offline") })
        assertTrue(checkRecordedPayment("not-an-outpoint") { _, _ -> true } is PaymentCheck.Failed)
        val cancelled = runCatching {
            checkRecordedPayment(outPointHex) { _, _ -> throw CancellationException("left the screen") }
        }.exceptionOrNull()
        assertTrue(cancelled is CancellationException)
    }

    @Test
    fun `the money is offered back only once the wallet says the payment is impossible`() {
        assertTrue(offersRefund(external, loaded, PaymentCheck.Unpayable))
        for (check in listOf(PaymentCheck.Checking, PaymentCheck.Payable, PaymentCheck.Failed("offline"))) {
            assertFalse("$check", offersRefund(external, loaded, check))
            assertTrue("the payment stays: $check", canSubmitResume(external, loaded))
        }
        for (load in listOf(
            RecordedPayeesLoad.WaitingForWallet,
            RecordedPayeesLoad.Loading,
            RecordedPayeesLoad.NotFound,
            RecordedPayeesLoad.Failed("no"),
        )) {
            assertFalse("$load", offersRefund(external, load, PaymentCheck.Unpayable))
        }
        assertFalse("records no payees", offersRefund(lock(null), loaded, PaymentCheck.Unpayable))
        assertFalse(offersRefund(null, loaded, PaymentCheck.Unpayable))
        for (used in listOf(4, 6, 7)) {
            assertFalse("status $used", offersRefund(lock(byteArrayOf(1), status = used), loaded, PaymentCheck.Unpayable))
        }
    }

    /** A refund that went through but was not stored: the check then only says the lock is used. */
    @Test
    fun `a failed refund stays offered when the check gives no answer`() {
        val failed = Phase.Failed(PaymentFailure.of(RuntimeException("x")))
        fun offered(check: PaymentCheck, purpose: FundingPurpose, phase: Phase = failed) =
            offersRefund(external, loaded, check, purpose, phase)
        assertTrue(offered(PaymentCheck.Failed("used"), FundingPurpose.Refund))
        assertFalse(offered(PaymentCheck.Failed("used"), FundingPurpose.ExternalPayment))
        assertFalse(offered(PaymentCheck.Failed("used"), FundingPurpose.Refund, Phase.Completed(null)))
        assertFalse("it can be paid after all", offered(PaymentCheck.Payable, FundingPurpose.Refund))
    }

    @Test
    fun `a refund needs the confirmation of this very lock and these payees`() {
        fun canRefund(confirmation: RefundConfirmation?, load: RecordedPayeesLoad = loaded) =
            canSubmitRefund(external, load, confirmation, phase = null)
        assertFalse(canRefund(null))
        assertTrue(canRefund(RefundConfirmation(outPointHex, loaded.payees)))
        assertFalse("another lock's", canRefund(RefundConfirmation("cd:0", loaded.payees)))
        assertFalse("other payees", canRefund(RefundConfirmation(outPointHex, listOf(payee))))
        assertFalse(canRefund(RefundConfirmation(outPointHex, loaded.payees), RecordedPayeesLoad.Loading))
        assertFalse(canSubmitRefund(null, loaded, RefundConfirmation(outPointHex, loaded.payees), null))
    }

    @Test
    fun `a refund may follow any failure but not a running or finished attempt`() {
        fun canRefund(phase: Phase) =
            canSubmitRefund(external, loaded, RefundConfirmation(outPointHex, loaded.payees), phase)
        val unknown = Phase.Failed(PaymentFailure.of(RuntimeException("unclassified")))
        assertTrue(canRefund(unknown))
        assertFalse("the payment does not", canSubmitResume(external, loaded, phase = unknown))
        assertFalse(canRefund(Phase.InFlight))
        assertFalse(canRefund(Phase.Completed(null)))
    }

    @Test
    fun `the refund sends exactly the confirmed payees and derives only missing addresses`() = runTest {
        val confirmation = RefundConfirmation(outPointHex, loaded.payees)
        for ((missing, expected) in listOf(0L to listOf("refund"), 2L to listOf("derive", "refund"))) {
            val steps = mutableListOf<String>()
            var sent: List<PlatformAddressDestinationFunding>? = null
            refundConfirmedPayment(confirmation, { missing }, { steps += "derive" }) {
                steps += "refund"
                sent = it
            }
            assertEquals(expected, steps)
            assertEquals("the remainder included, in their order", listOf(payee, remainder), sent)
        }
    }

    private fun walletError(code: Int, delivery: Int, detail: String = "why") = DashSdkError.fromNative(
        DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + code, detail, 0, 0, delivery, false, null),
    )

    /** The outcome of a refund whose addresses could not be derived and that then ended with [refund]. */
    private suspend fun afterFailedDerivation(refund: () -> Unit): Pair<Int, Throwable?> {
        var refunds = 0
        val failure = runCatching {
            refundConfirmedPayment(
                RefundConfirmation(outPointHex, loaded.payees), { 1L }, { error("no mnemonic") },
            ) {
                refunds++
                assertEquals(loaded.payees, it)
                refund()
            }
        }.exceptionOrNull()
        return refunds to failure
    }

    /** A refund that went through but was not stored needs no address to be stored now. */
    @Test
    fun `a failed derivation does not stop a refund that succeeds`() = runTest {
        assertEquals(1 to null, afterFailedDerivation { })
    }

    @Test
    fun `a failed derivation is the reason when the refund then sent nothing`() = runTest {
        for (delivery in listOf(1, 3)) {
            val (refunds, failure) = afterFailedDerivation { throw walletError(99, delivery) }
            assertEquals(1, refunds)
            assertTrue("$failure", failure is RefundNotStartedException)
            val shown = RefundFailure.of(failure!!)
            assertEquals("Nothing was sent", shown.title)
            assertTrue(shown.message, shown.message.endsWith("of this wallet ready: no mnemonic"))
        }
    }

    @Test
    fun `a refund that may have been sent reports its own error after a failed derivation`() = runTest {
        for (own in listOf(walletError(99, 2), walletError(99, 4), walletError(24, 2), IllegalStateException("closed"))) {
            val (refunds, failure) = afterFailedDerivation { throw own }
            assertEquals(1, refunds)
            assertTrue("$failure", failure === own)
        }
    }

    @Test
    fun `a cancelled derivation or refund propagates at once`() = runTest {
        var refunds = 0
        val derivation = runCatching {
            refundConfirmedPayment(
                RefundConfirmation(outPointHex, loaded.payees), { 1L }, { throw CancellationException("gone") },
            ) { refunds++ }
        }.exceptionOrNull()
        assertTrue("$derivation", derivation is CancellationException)
        assertEquals("no refund after a cancelled derivation", 0, refunds)
        assertTrue(afterFailedDerivation { throw CancellationException("gone") }.second is CancellationException)
    }

    /** An earlier attempt may have gone through, so no text says where the money is. */
    @Test
    fun `a failed refund speaks of its own attempt only`() {
        val shown = listOf(
            // Reported as used, whatever class came with it.
            walletError(24, 1) to "Reported as already used",
            walletError(24, 2) to "Reported as already used",
            walletError(24, 3) to "Reported as already used",
            walletError(99, 1) to "Nothing was sent",
            walletError(61, 3) to "Nothing was sent",
            RefundNotStartedException("The wallet is not loaded.") to "Nothing was sent",
            walletError(99, 2) to "Refund not confirmed",
            RuntimeException("unclassified") to "Refund not confirmed",
        ).map { (error, title) ->
            RefundFailure.of(error).also { assertEquals(error.toString(), title, it.title) }
        }
        for (failure in shown) {
            assertTrue(failure.message, "You can try again" in failure.message)
            assertFalse(failure.message, "still holds" in failure.message)
            assertFalse(failure.message, "do not send it again" in failure.message)
        }
        val used = shown.first().message
        assertTrue(used, used.startsWith("Platform reported this asset lock as already used."))
        assertTrue(used, "payees may have been paid after all, or the money may have been returned already" in used)
        assertTrue(used, "Post-Quantum Addresses" in used)
        assertFalse("the wallet's detail contradicts Try Again", PaymentFailure.of(walletError(24, 2)).detail in used)
    }

    @Test
    fun `a refund is never called a payment or a top-up`() {
        assertEquals(
            "The money was returned to this wallet",
            completedText(Phase.Completed(null), FundingPurpose.Refund),
        )
        assertEquals("Returned", phaseLabel(Phase.Completed(null), FundingPurpose.Refund))
        assertEquals("Completed", phaseLabel(Phase.Completed(null), FundingPurpose.ExternalPayment))
        assertTrue("will be paid if you take the money back" in payeesIntro(external, offersRefund = true))
        assertTrue("Completing it pays exactly" in payeesIntro(external, offersRefund = false))
        assertTrue("None of these payees was paid" in payeesIntro(lock(byteArrayOf(1), status = 7), false))
        assertTrue("was returned" in heldText(FundingPurpose.Refund, Phase.Completed(null)))
        assertTrue("being returned" in heldText(FundingPurpose.Refund, Phase.InFlight))
        assertTrue("not sent again" in heldText(FundingPurpose.ExternalPayment, Phase.InFlight))
    }
}
