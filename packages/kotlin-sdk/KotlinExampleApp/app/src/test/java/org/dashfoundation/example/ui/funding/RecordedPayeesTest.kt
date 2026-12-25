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
        assertFalse(canSubmitResume(lock(byteArrayOf(1), status = 4), loaded, phase = null))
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
        assertEquals("Payment completed", completedText(Phase.Completed(null), isRecordedPayment = true))
        assertEquals("Address funded", completedText(Phase.Completed(null), isRecordedPayment = false))
        assertEquals("Address funded — 7 credits", completedText(Phase.Completed(7), isRecordedPayment = false))
    }
}
