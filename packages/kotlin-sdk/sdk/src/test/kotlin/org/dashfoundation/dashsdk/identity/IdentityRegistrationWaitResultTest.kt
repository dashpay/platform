package org.dashfoundation.dashsdk.identity

import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.withTimeout
import org.dashfoundation.dashsdk.batch.AbsentWait
import org.dashfoundation.dashsdk.batch.BlockingNative
import org.dashfoundation.dashsdk.batch.StepWait
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceResult
import org.dashfoundation.dashsdk.batch.WalletWriteResult
import org.dashfoundation.dashsdk.batch.WriteStep
import org.dashfoundation.dashsdk.batch.resultReachingACancelledCaller
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures.Slot
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceFixtures.cases
import org.dashfoundation.dashsdk.ffi.IdentityRegistrationNativeResult
import org.dashfoundation.dashsdk.wallet.TeardownGate
import org.dashfoundation.dashsdk.wallet.TrackedAssetLock
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/**
 * Each registration's `...WithWaitResult` form is its plain form's call with a slot for the
 * evidence: the plain form passes none and returns the identity id as it always did; the
 * evidence form returns the same id with the evidence, none ("not written") or unreadable
 * evidence, and never fails the registration for it.
 */
class IdentityRegistrationWaitResultTest {
    private val identityId = ByteArray(32) { 8 }

    @Test
    fun `resumed registration and invitation reclaim return the id with the evidence`() = runTest {
        for (case in cases) {
            val slot = Slot(case.text)
            val vouchers = mutableListOf<Boolean>()
            val destroyed = mutableListOf<Long>()
            val registration = IdentityRegistration(
                resumeNative = ResumeIdentityNativeCall { _, _, _, _, _, _, _, consume, out ->
                    vouchers += consume
                    slot.fill(out)
                    IdentityRegistrationNativeResult(identityId.copyOf(), 77L)
                },
                destroyManagedIdentity = destroyed::add,
            )

            assertArrayEquals(identityId, registration.resumeWithExistingAssetLock(1, registrationLock, 7, keySet(), 2, 3))
            val resumed = registration.resumeWithExistingAssetLockWithWaitResult(1, registrationLock, 7, keySet(), 2, 3)
            assertArrayEquals(identityId, resumed.value)
            case.expect(resumed.evidence)
            slot.assertPlainThenAsked()

            val outpoint = ByteArray(32) { 6 }
            assertArrayEquals(identityId, registration.reclaimInvitationAsNewIdentity(1, outpoint, 0, 7, keySet(), 2, 3))
            val reclaimed =
                registration.reclaimInvitationAsNewIdentityWithWaitResult(1, outpoint, 0, 7, keySet(), 2, 3)
            assertArrayEquals(identityId, reclaimed.value)
            case.expect(reclaimed.evidence)
            assertNull(slot.seen[2])
            assertEquals(1, slot.seen[3]?.size)

            assertEquals(listOf(false, false, true, true), vouchers)
            // Every form releases the standalone handle, as the plain one always did.
            assertEquals(listOf(77L, 77L, 77L, 77L), destroyed)
        }
    }

    @Test
    fun `funded registration returns the id with the evidence`() = runTest {
        for (case in cases) {
            val slot = Slot(case.text)
            val registration = IdentityRegistration(
                registerWithFundingNative = RegisterWithFundingNativeCall { _, _, _, _, _, _, _, out ->
                    slot.fill(out)
                    identityId.copyOf()
                },
            )

            assertArrayEquals(identityId, registration.registerWithWalletFunding(1, 50_000, 0, 7, listOf(key()), 2, 3))
            val result = registration.registerWithWalletFundingWithWaitResult(1, 50_000, 0, 7, listOf(key()), 2, 3)
            assertArrayEquals(identityId, result.value)
            case.expect(result.evidence)
            slot.assertPlainThenAsked()
        }
    }

    @Test
    fun `registration from account addresses returns the id with the evidence`() = runTest {
        for (case in cases) {
            val slot = Slot(case.text)
            val registration = IdentityRegistration(
                registerFromAccountAddressesNative = RegisterFromAccountAddressesNativeCall { _, _, _, _, _, _, _, out ->
                    slot.fill(out)
                    identityId.copyOf()
                },
                managerSignerHandle = { 5L },
                managerMnemonicResolverHandle = { 6L },
            )

            assertArrayEquals(identityId, registration.registerFromAccountAddresses(1, 7, listOf(key()), 0, 1_000))
            val result = registration.registerFromAccountAddressesWithWaitResult(1, 7, listOf(key()), 0, 1_000)
            assertArrayEquals(identityId, result.value)
            case.expect(result.evidence)
            slot.assertPlainThenAsked()
        }
    }

    /**
     * A registration that completes after its caller was cancelled still hands back the new
     * identity's id and the evidence, in the twin and in the plain form, so the caller does not
     * register again. With and without a teardown gate.
     */
    @Test
    fun `a cancelled caller still receives a completed registration's id and evidence`() {
        for (gate in listOf(TeardownGate(), null)) {
            val twin = BlockingNative()
            val result = resultReachingACancelledCaller(twin) {
                IdentityRegistration(
                    gate = gate,
                    registerWithFundingNative = RegisterWithFundingNativeCall { _, _, _, _, _, _, _, out ->
                        twin.block()
                        out?.set(0, WalletWriteEvidenceFixtures.EFFECT_PROVED_LATER)
                        identityId.copyOf()
                    },
                ).registerWithWalletFundingWithWaitResult(1, 50_000, 0, 7, listOf(key()), 2, 3)
            }
            assertEquals(WalletWriteResult(identityId, WalletWriteEvidenceFixtures.effectProvedLater), result)

            val plain = BlockingNative()
            assertArrayEquals(
                identityId,
                resultReachingACancelledCaller(plain) {
                    IdentityRegistration(
                        gate = gate,
                        registerWithFundingNative = RegisterWithFundingNativeCall { _, _, _, _, _, _, _, _ ->
                            plain.block()
                            identityId.copyOf()
                        },
                    ).registerWithWalletFunding(1, 50_000, 0, 7, listOf(key()), 2, 3)
                },
            )
            gate?.let { runBlocking { withTimeout(5_000) { it.closeAndAwait() } } }
        }
    }

    @Test
    fun `invitation claim returns the id with the evidence`() = runTest {
        for (case in cases) {
            val slot = Slot(case.text)
            val destroyed = mutableListOf<Long>()
            val registration = IdentityRegistration(
                claimInvitationNative = ClaimInvitationNativeCall { _, _, _, _, _, _, out ->
                    slot.fill(out)
                    IdentityRegistrationNativeResult(identityId.copyOf(), 55L)
                },
                destroyManagedIdentity = destroyed::add,
            )

            assertArrayEquals(identityId, registration.claimInvitation(1, INVITATION, 7, keySet(), 2, 3))
            val claimed = registration.claimInvitationWithWaitResult(1, INVITATION, 7, keySet(), 2, 3)
            assertArrayEquals(identityId, claimed.value)
            case.expect(claimed.evidence)
            slot.assertPlainThenAsked()
            assertEquals(listOf(55L, 55L), destroyed)
        }
    }

    /**
     * A claim the wallet adopted carries the reason on its one `identity_create` step, read as the
     * wallet writes it: the two it writes today (this call sent nothing, or only the claim's effect was
     * read after a submission of this call), and one this version does not know, which is kept.
     */
    @Test
    fun `an adopted claim reads the reason its step carries`() = runTest {
        fun adopted(type: String, tag: Int) =
            """{"steps":[{"step":"identity_create","wait_result":null,"absent":{"type":"$type","tag":$tag}}]}"""
        for ((text, reason) in listOf(
            adopted("earlier_result_adopted", 0) to AbsentWait.EarlierResultAdopted,
            adopted("effect_proved_by_later_read", 2) to AbsentWait.EffectProvedByLaterRead,
            adopted("a_later_reason", 9) to null,
        )) {
            val registration = IdentityRegistration(
                claimInvitationNative = ClaimInvitationNativeCall { _, _, _, _, _, _, out ->
                    out?.set(0, text)
                    IdentityRegistrationNativeResult(identityId.copyOf(), 55L)
                },
                destroyManagedIdentity = {},
            )
            val claimed = registration.claimInvitationWithWaitResult(1, INVITATION, 7, keySet(), 2, 3)
            assertArrayEquals(identityId, claimed.value)
            val step = (claimed.evidence as WalletWriteEvidenceResult.Available).evidence.steps.single()
            assertEquals(WriteStep.IdentityCreate, step.step)
            val absent = (step.wait as StepWait.Absent).reason
            if (reason == null) {
                assertEquals(9, (absent as AbsentWait.Other).tag)
            } else {
                assertEquals(reason, absent)
            }
        }
    }

    /**
     * A claim that completes after its caller was cancelled still hands back the identity's id, in
     * the twin with the evidence and in the plain form, which moved to `opReturningCompletedResult`
     * with this twin. With and without a teardown gate.
     */
    @Test
    fun `a cancelled caller still receives a completed claim's id`() {
        for (gate in listOf(TeardownGate(), null)) {
            for (twin in listOf(true, false)) {
                val blocking = BlockingNative()
                val result = resultReachingACancelledCaller(blocking) {
                    val registration = IdentityRegistration(
                        gate = gate,
                        claimInvitationNative = ClaimInvitationNativeCall { _, _, _, _, _, _, out ->
                            blocking.block()
                            out?.set(0, WalletWriteEvidenceFixtures.EFFECT_PROVED_LATER)
                            IdentityRegistrationNativeResult(identityId.copyOf(), 55L)
                        },
                        destroyManagedIdentity = {},
                    )
                    if (twin) {
                        registration.claimInvitationWithWaitResult(1, INVITATION, 7, keySet(), 2, 3)
                    } else {
                        registration.claimInvitation(1, INVITATION, 7, keySet(), 2, 3)
                    }
                }
                if (twin) {
                    assertEquals(WalletWriteResult(identityId, WalletWriteEvidenceFixtures.effectProvedLater), result)
                } else {
                    assertArrayEquals(identityId, result as ByteArray)
                }
            }
            gate?.let { runBlocking { withTimeout(5_000) { it.closeAndAwait() } } }
        }
    }

    private fun keySet() = RegistrationKeySet(identityIndex = 7, rows = listOf(key()))

    private fun key() = IdentityPubkey(
        keyId = 0,
        keyType = KeyType.ECDSA_SECP256K1,
        purpose = KeyPurpose.AUTHENTICATION,
        securityLevel = SecurityLevel.MASTER,
        pubkeyBytes = ByteArray(33) { 2 },
    )

    private val registrationLock = TrackedAssetLock(
        outpointTxid = ByteArray(32) { 4 },
        outpointVout = 3,
        fundingType = TrackedAssetLock.FundingType.IDENTITY_REGISTRATION,
        status = TrackedAssetLock.Status.BUILT,
        registrationIndex = 7,
        instantLockPresent = false,
        chainLockHeight = 0,
    )

    private companion object {
        /** An invitation link: a bearer credential in real use, a placeholder here. */
        const val INVITATION = "dashpay://invite?x"
    }
}
