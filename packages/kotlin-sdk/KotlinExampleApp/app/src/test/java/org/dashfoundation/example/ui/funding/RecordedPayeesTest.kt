package org.dashfoundation.example.ui.funding

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.persistence.entities.AssetLockEntity
import org.dashfoundation.dashsdk.wallet.PlatformAddressDestination
import org.dashfoundation.dashsdk.wallet.PlatformAddressDestinationFunding
import org.dashfoundation.example.services.assetlock.AddressFundFromAssetLockController.Phase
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
    ) = canSubmitFunding(true, lock, payees, confirmed, hasOwnAddress, amountDuffs = null)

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
     * The whole address, of either length, as its owner would give it out.
     * The texts are the ones `AddressPublicKeysSection` sends to Rust.
     */
    @Test
    fun `a payee is shown by its whole address and exact credits`() {
        val texts = mapOf(
            "tdash1qqenxvenxvenxvenxvenxvenxvenxvenxvenxvenxvenxvenxvenx2m592q" to p2pqkh,
            "tdash1kqg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zy6dv7vl" to p2pkh,
        )
        val decode: (String) -> ByteArray = { requireNotNull(texts[it]) }
        assertEquals(texts.keys.first(), payeeAddress(payee, Network.TESTNET, decode))
        assertEquals(texts.keys.last(), payeeAddress(remainder, Network.TESTNET, decode))
        assertTrue(payeeAmount(payee).startsWith("5000 credits"))
        assertEquals("Remainder (this wallet)", payeeAmount(remainder))
    }

    @Test
    fun `an address Rust does not read back is shown as its full bytes`() {
        val hex = "02" + "33".repeat(32)
        assertEquals(hex, payeeAddress(payee, Network.TESTNET) { p2pkh })
        assertEquals(hex, payeeAddress(payee, Network.TESTNET) { error("not an address") })
        val unknownType = PlatformAddressDestinationFunding(PlatformAddressDestination(byteArrayOf(9, 1)), 1)
        assertEquals("0901", payeeAddress(unknownType, Network.TESTNET) { byteArrayOf(9, 1) })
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
