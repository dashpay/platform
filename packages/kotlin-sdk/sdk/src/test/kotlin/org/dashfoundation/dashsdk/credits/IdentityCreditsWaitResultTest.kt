package org.dashfoundation.dashsdk.credits

import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.withTimeout
import org.dashfoundation.dashsdk.batch.BlockingNative
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures
import org.dashfoundation.dashsdk.batch.WalletWriteResult
import org.dashfoundation.dashsdk.batch.resultReachingACancelledCaller
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures.Flag
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures.Slot
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures.cases
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.ffi.IdentityTopUpNativeResult
import org.dashfoundation.dashsdk.wallet.PlatformAddressDestination
import org.dashfoundation.dashsdk.wallet.PlatformAddressDestinationCredit
import org.dashfoundation.dashsdk.wallet.TeardownGate
import org.dashfoundation.dashsdk.wallet.TrackedAssetLock
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Test

/**
 * Each credit write's `...WithWaitResult` form is its plain form's call with a slot for the
 * evidence: the plain form passes none and returns what it always returned; the evidence form
 * returns the same value with the evidence, none ("not written") or unreadable evidence, and
 * never fails the write for it.
 */
class IdentityCreditsWaitResultTest {
    private val id = ByteArray(32) { 3 }
    private val inputs = listOf(FundingInput(0, ByteArray(20) { 1 }, 500))
    private val destinations =
        listOf(PlatformAddressDestinationCredit(PlatformAddressDestination(byteArrayOf(0x02) + ByteArray(32) { 0x33 }), 1_000))

    @Test
    fun `transfer returns nothing plainly and the evidence alone with it`() = runTest {
        for (case in cases) {
            val flag = Flag(case.text)
            val credits = IdentityCredits(
                transferNative = CreditTransferNativeCall { _, _, _, _, _, wanted -> flag.answer(wanted) },
            )

            assertEquals(Unit, credits.transfer(1, id, id, 10, 2))
            case.expect(credits.transferWithWaitResult(1, id, id, 10, 2))
            flag.assertPlainThenAsked()
        }
    }

    @Test
    fun `withdrawal returns nothing plainly and the evidence alone with it`() = runTest {
        for (case in cases) {
            val flag = Flag(case.text)
            val credits = IdentityCredits(
                withdrawalNative = CreditWithdrawalNativeCall { _, _, _, _, _, wanted -> flag.answer(wanted) },
            )

            assertEquals(Unit, credits.withdraw(1, id, 30_000_000, "yAddress", 2))
            case.expect(credits.withdrawWithWaitResult(1, id, 30_000_000, "yAddress", 2))
            flag.assertPlainThenAsked()
        }
    }

    @Test
    fun `top-up from addresses returns its balance with the evidence`() = runTest {
        for (case in cases) {
            val slot = Slot(case.text)
            val credits = IdentityCredits(
                addressTopUpNative = AddressTopUpNativeCall { _, _, _, _, out -> slot.fill(out); 70L },
            )

            assertEquals(70L, credits.topUpIdentityFromAddresses(1, id, inputs, 2))
            val result = credits.topUpIdentityFromAddressesWithWaitResult(1, id, inputs, 2)
            assertEquals(70L, result.value)
            case.expect(result.evidence)
            slot.assertPlainThenAsked()
        }
    }

    /** The deprecated managed-only top-up hands out no evidence: its bridge is passed no slot. */
    @Suppress("DEPRECATION")
    @Test
    fun `deprecated top-up from addresses asks for no evidence`() = runTest {
        val slot = Slot(null)
        val credits = IdentityCredits(
            managedAddressTopUpNative = AddressTopUpNativeCall { _, _, _, _, out -> slot.fill(out); 71L },
        )

        assertEquals(71L, credits.topUpFromAddresses(1, id, inputs, 2))
        assertEquals(listOf<Array<String?>?>(null), slot.seen)
    }

    @Test
    fun `top-up from account addresses returns its balance with the evidence`() = runTest {
        for (case in cases) {
            val slot = Slot(case.text)
            val credits = IdentityCredits(
                accountAddressTopUpNative = AccountAddressTopUpNativeCall { _, _, _, _, _, _, _, out ->
                    slot.fill(out)
                    80L
                },
                managerSignerHandle = { 5L },
                managerMnemonicResolverHandle = { 6L },
            )

            assertEquals(80L, credits.topUpIdentityFromAccountAddresses(1, id, 0, 1_000))
            val result = credits.topUpIdentityFromAccountAddressesWithWaitResult(1, id, 0, 1_000)
            assertEquals(80L, result.value)
            case.expect(result.evidence)
            slot.assertPlainThenAsked()
        }
    }

    @Test
    fun `transfer to destinations returns the sender's balance with the evidence`() = runTest {
        for (case in cases) {
            val slot = Slot(case.text)
            val credits = IdentityCredits(
                destinationTransferNative = DestinationTransferNativeCall { _, _, _, _, out -> slot.fill(out); 90L },
            )

            assertEquals(90L, credits.transferToDestinations(1, id, destinations, 2))
            val result = credits.transferToDestinationsWithWaitResult(1, id, destinations, 2)
            assertEquals(90L, result.value)
            case.expect(result.evidence)
            slot.assertPlainThenAsked()
        }
    }

    @Test
    fun `top-up from a new asset lock returns its balance with the evidence`() = runTest {
        for (case in cases) {
            val slot = Slot(case.text)
            val credits = IdentityCredits(
                coreTopUpNative = CoreTopUpNativeCall { _, _, _, _, _, out -> slot.fill(out); 100L },
            )

            assertEquals(100L, credits.topUpFromCore(1, id, 50_000, 0, 3))
            val result = credits.topUpFromCoreWithWaitResult(1, id, 50_000, 0, 3)
            assertEquals(100L, result.value)
            case.expect(result.evidence)
            slot.assertPlainThenAsked()
        }
    }

    @Test
    fun `resumed top-up and invitation reclaim return the balance with the evidence`() = runTest {
        for (case in cases) {
            val slot = Slot(case.text)
            val vouchers = mutableListOf<Boolean>()
            val credits = IdentityCredits(
                native = object : UnexpectedTopUpNative() {
                    override fun topUpIdentityWithExistingAssetLock(
                        walletHandle: Long,
                        outpointTxid: ByteArray,
                        outpointVout: Int,
                        identityId: ByteArray,
                        coreSignerHandle: Long,
                        consumeInvitationVoucher: Boolean,
                        waitResultOut: Array<String?>?,
                    ): Long {
                        vouchers += consumeInvitationVoucher
                        slot.fill(waitResultOut)
                        return 110L
                    }
                },
            )

            assertEquals(110L, credits.resumeTopUpWithExistingAssetLock(1, id, topUpLock, 3))
            val resumed = credits.resumeTopUpWithExistingAssetLockWithWaitResult(1, id, topUpLock, 3)
            assertEquals(110L, resumed.value)
            case.expect(resumed.evidence)
            slot.assertPlainThenAsked()

            assertEquals(110L, credits.reclaimInvitationAsTopUp(1, id, ByteArray(32) { 6 }, 1, 3))
            val reclaimed = credits.reclaimInvitationAsTopUpWithWaitResult(1, id, ByteArray(32) { 6 }, 1, 3)
            assertEquals(110L, reclaimed.value)
            case.expect(reclaimed.evidence)
            assertNull(slot.seen[2])
            assertEquals(1, slot.seen[3]?.size)
            assertEquals(listOf(false, false, true, true), vouchers)
        }
    }

    @Test
    fun `top-up resumed to its recorded recipient returns the identity paid with the evidence`() = runTest {
        for (case in cases) {
            val slot = Slot(case.text)
            val credits = IdentityCredits(
                native = object : UnexpectedTopUpNative() {
                    override fun resumeTopUpToRecordedRecipient(
                        walletHandle: Long,
                        outpointTxid: ByteArray,
                        outpointVout: Int,
                        coreSignerHandle: Long,
                        waitResultOut: Array<String?>?,
                    ): IdentityTopUpNativeResult {
                        slot.fill(waitResultOut)
                        return IdentityTopUpNativeResult(ByteArray(32) { 7 }, 4_000L)
                    }
                },
            )

            val paid = IdentityTopUpResult(ByteArray(32) { 7 }, 4_000L)
            assertEquals(paid, credits.resumeTopUpToRecordedRecipient(1, topUpLock, 3))
            val result = credits.resumeTopUpToRecordedRecipientWithWaitResult(1, topUpLock, 3)
            assertEquals(paid, result.value)
            case.expect(result.evidence)
            slot.assertPlainThenAsked()
        }
    }

    /**
     * A failed write fails both forms alike, with the plain form's error and its payment class:
     * a thrown error is the call's, never one made of its evidence.
     */
    @Test
    fun `a failed write throws the same error in both forms`() = runTest {
        val credits = IdentityCredits(
            addressTopUpNative = AddressTopUpNativeCall { _, _, _, _, _ ->
                throw DashSDKException(
                    code = DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 20,
                    message = "unconfirmed",
                    consensusError = null,
                    paymentDelivery = PaymentDelivery.MAYBE_SENT,
                )
            },
        )

        val plain = assertThrows(DashSdkError::class.java) {
            kotlinx.coroutines.runBlocking { credits.topUpIdentityFromAddresses(1, id, inputs, 2) }
        }
        val withEvidence = assertThrows(DashSdkError::class.java) {
            kotlinx.coroutines.runBlocking { credits.topUpIdentityFromAddressesWithWaitResult(1, id, inputs, 2) }
        }
        assertEquals(plain::class, withEvidence::class)
        assertEquals(PaymentDelivery.MAYBE_SENT, withEvidence.delivery)
        assertEquals(plain.message, withEvidence.message)
    }

    /**
     * The native write cannot observe cancellation, so it can finish after its caller was
     * cancelled: the twins and the plain forms they share a body with still hand the completed
     * result back, and the credits are not moved a second time by a retry. With and without a
     * teardown gate.
     */
    @Test
    fun `a cancelled caller still receives a completed transfer and its evidence`() {
        for (gate in listOf(TeardownGate(), null)) {
            val twin = BlockingNative()
            val evidence = resultReachingACancelledCaller(twin) {
                IdentityCredits(
                    gate = gate,
                    transferNative = CreditTransferNativeCall { _, _, _, _, _, wanted ->
                        twin.block()
                        if (wanted) WalletWriteEvidenceFixtures.PROVED_LATER else null
                    },
                ).transferWithWaitResult(1, id, id, 10, 2)
            }
            assertEquals(WalletWriteEvidenceFixtures.provedLater, evidence)

            val plain = BlockingNative()
            assertEquals(
                Unit,
                resultReachingACancelledCaller(plain) {
                    IdentityCredits(
                        gate = gate,
                        transferNative = CreditTransferNativeCall { _, _, _, _, _, _ -> plain.block(); null },
                    ).transfer(1, id, id, 10, 2)
                },
            )
            gate?.let { runBlocking { withTimeout(5_000) { it.closeAndAwait() } } }
        }
    }

    @Test
    fun `a cancelled caller still receives a completed top-up's balance and evidence`() {
        for (gate in listOf(TeardownGate(), null)) {
            val twin = BlockingNative()
            val result = resultReachingACancelledCaller(twin) {
                IdentityCredits(
                    gate = gate,
                    coreTopUpNative = CoreTopUpNativeCall { _, _, _, _, _, out ->
                        twin.block()
                        out?.set(0, WalletWriteEvidenceFixtures.PROVED_LATER)
                        100L
                    },
                ).topUpFromCoreWithWaitResult(1, id, 50_000, 0, 3)
            }
            assertEquals(WalletWriteResult(100L, WalletWriteEvidenceFixtures.provedLater), result)

            val plain = BlockingNative()
            assertEquals(
                100L,
                resultReachingACancelledCaller(plain) {
                    IdentityCredits(
                        gate = gate,
                        coreTopUpNative = CoreTopUpNativeCall { _, _, _, _, _, _ -> plain.block(); 100L },
                    ).topUpFromCore(1, id, 50_000, 0, 3)
                },
            )
            gate?.let { runBlocking { withTimeout(5_000) { it.closeAndAwait() } } }
        }
    }

    private val topUpLock = TrackedAssetLock(
        outpointTxid = ByteArray(32) { 5 },
        outpointVout = 9,
        fundingType = TrackedAssetLock.FundingType.IDENTITY_TOP_UP,
        status = TrackedAssetLock.Status.CHAIN_LOCKED,
        registrationIndex = 3,
        instantLockPresent = true,
        chainLockHeight = 100,
    )
}
