package org.dashfoundation.example.services.assetlock

import org.dashfoundation.dashsdk.wallet.TrackedAssetLock
import org.dashfoundation.example.util.PaymentFailure
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import kotlinx.coroutines.test.runTest

class IdentityAssetLockRecoveryTest {

    @Test
    fun `registration and topup rows route to separate recovery UIs`() {
        val registration = lock(TrackedAssetLock.FundingType.IDENTITY_REGISTRATION, 1)
        val topUp = lock(TrackedAssetLock.FundingType.IDENTITY_TOP_UP, 2)
        val unbound = lock(TrackedAssetLock.FundingType.IDENTITY_TOP_UP_NOT_BOUND, 3, recipient = ByteArray(32) { 9 })

        assertEquals(listOf(registration), IdentityAssetLockRecovery.registrations(listOf(topUp, registration, unbound)))
        assertEquals(
            listOf(topUp, unbound),
            IdentityAssetLockRecovery.topUps(listOf(topUp, registration, unbound), selectedIdentityIndex = 4),
        )
    }

    @Test
    fun `bound topup for another identity is excluded while unbound topup remains eligible`() {
        val selectedIdentityIndex = 4
        val boundToSelected = lock(TrackedAssetLock.FundingType.IDENTITY_TOP_UP, 2, registrationIndex = 4)
        val boundToOther = lock(TrackedAssetLock.FundingType.IDENTITY_TOP_UP, 3, registrationIndex = 5)
        val unbound = lock(
            TrackedAssetLock.FundingType.IDENTITY_TOP_UP_NOT_BOUND,
            4,
            registrationIndex = 5,
            recipient = ByteArray(32) { 9 },
        )

        assertEquals(
            listOf(boundToSelected, unbound),
            IdentityAssetLockRecovery.topUps(
                listOf(boundToSelected, boundToOther, unbound),
                selectedIdentityIndex,
            ),
        )
    }

    @Test
    fun `should preselect the wanted lock or none and never another one`() {
        val first = lock(TrackedAssetLock.FundingType.IDENTITY_TOP_UP, 2)
        val second = lock(TrackedAssetLock.FundingType.IDENTITY_TOP_UP, 3)
        fun outPoint(lock: TrackedAssetLock) = PaymentFailure.outPoint(lock.outpointTxid, lock.outpointVout)

        assertEquals(second, IdentityAssetLockRecovery.preselect(listOf(first, second), outPoint(second)))
        assertNull("it settled meanwhile", IdentityAssetLockRecovery.preselect(listOf(first), outPoint(second)))
        assertEquals(first, IdentityAssetLockRecovery.preselect(listOf(first, second), null))
    }

    @Test
    fun `should list an unassigned unbound topup apart and never as resumable`() {
        val recorded = lock(TrackedAssetLock.FundingType.IDENTITY_TOP_UP_NOT_BOUND, 2, recipient = ByteArray(32) { 9 })
        val unassigned = lock(TrackedAssetLock.FundingType.IDENTITY_TOP_UP_NOT_BOUND, 3, unassigned = true)
        val bound = lock(TrackedAssetLock.FundingType.IDENTITY_TOP_UP, 4)
        val rows = listOf(recorded, unassigned, bound)

        assertEquals(listOf(recorded, bound), IdentityAssetLockRecovery.topUps(rows, selectedIdentityIndex = 4))
        assertEquals(listOf(unassigned), IdentityAssetLockRecovery.unassignedTopUps(rows))
    }

    @Test
    fun `should offer a recovered unbound topup recording no identity for assignment`() {
        val recovered = lock(
            TrackedAssetLock.FundingType.IDENTITY_TOP_UP_NOT_BOUND,
            5,
            status = TrackedAssetLock.Status.RECOVERED_FROM_CHAIN,
        )

        assertEquals(emptyList<TrackedAssetLock>(), IdentityAssetLockRecovery.topUps(listOf(recovered), 4))
        assertEquals(listOf(recovered), IdentityAssetLockRecovery.unassignedTopUps(listOf(recovered)))
    }

    @Test
    fun `should label an unbound topup with the identity it pays`() {
        val label = IdentityAssetLockRecovery.label(
            lock(TrackedAssetLock.FundingType.IDENTITY_TOP_UP_NOT_BOUND, 2, recipient = ByteArray(32) { 0x0a }),
        )

        assertTrue(label.endsWith(" → 0a0a0a0a"))
    }

    @Test
    fun `display formatting does not mutate submission outpoint`() {
        val lock = lock(TrackedAssetLock.FundingType.IDENTITY_REGISTRATION, 7)
        val original = lock.outpointTxid.copyOf()

        val label = IdentityAssetLockRecovery.label(lock)

        assertTrue(label.endsWith(":7 · built"))
        assertTrue(original.contentEquals(lock.outpointTxid))
        assertEquals(7, lock.outpointVout)
    }

    @Test
    fun `registration resume dispatches the original outpoint without a fresh funding path`() = runTest {
        val lock = lock(TrackedAssetLock.FundingType.IDENTITY_REGISTRATION, 7)
        var resumed = false

        IdentityAssetLockRecovery.submitRegistrationResume(lock) { submitted ->
            resumed = true
            assertTrue(lock.outpointTxid.contentEquals(submitted.outpointTxid))
            assertEquals(lock.outpointVout, submitted.outpointVout)
            Unit
        }

        assertTrue(resumed)
    }

    @Test
    fun `topup resume dispatches the original outpoint without a fresh funding path`() = runTest {
        val lock = lock(TrackedAssetLock.FundingType.IDENTITY_TOP_UP, 8)
        var resumed = false

        IdentityAssetLockRecovery.submitTopUpResume(lock) { submitted ->
            resumed = true
            assertTrue(lock.outpointTxid.contentEquals(submitted.outpointTxid))
            assertEquals(lock.outpointVout, submitted.outpointVout)
            Unit
        }

        assertTrue(resumed)
    }

    private fun lock(
        type: TrackedAssetLock.FundingType,
        vout: Int,
        registrationIndex: Int = 4,
        recipient: ByteArray? = null,
        unassigned: Boolean = false,
        status: TrackedAssetLock.Status = TrackedAssetLock.Status.BUILT,
    ) = TrackedAssetLock(
        outpointTxid = ByteArray(32) { it.toByte() },
        outpointVout = vout,
        fundingType = type,
        status = status,
        registrationIndex = registrationIndex,
        instantLockPresent = false,
        chainLockHeight = 0,
        identityRecipient = recipient,
        identityRecipientUnassigned = unassigned,
    )
}
