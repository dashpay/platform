package org.dashfoundation.example.ui.identity

import org.dashfoundation.dashsdk.wallet.TrackedAssetLock
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class CreateIdentityFundingPolicyTest {

    /**
     * Rust's minimum is in credits; a lock holds whole duffs, so it rounds up.
     * 601,350,070 is Rust's pinned version 16 figure and 228,000,000 version
     * 15's classical four keys; the others are rounding examples.
     */
    @Test
    fun `should round Rust's credits up to whole duffs`() {
        // Version 16's six keys, pinned in Rust by platform-wallet's
        // should_pin_the_funding_minimum_of_the_six_keys_at_the_latest_protocol_version.
        assertEquals(601_351L, creditsToDuffsRoundingUp(601_350_070L))
        assertEquals(434_954L, creditsToDuffsRoundingUp(434_954_000L)) // a whole number of duffs
        assertEquals(228_000L, creditsToDuffsRoundingUp(228_000_000L))
        assertEquals(0L, creditsToDuffsRoundingUp(0L))
        assertEquals(1L, creditsToDuffsRoundingUp(1L))
        assertEquals(9_223_372_036_854_776L, creditsToDuffsRoundingUp(Long.MAX_VALUE))
        assertTrue(runCatching { creditsToDuffsRoundingUp(-1L) }.exceptionOrNull() is IllegalArgumentException)
    }

    /**
     * The Core amount is prefilled with the larger of the screen's default
     * and Rust's minimum, and only once Rust answered: nothing is prefilled
     * while the network is asked, after it could not be, or with no wallet.
     */
    @Test
    fun `should prefill the larger of the default and Rust's minimum, and nothing without it`() {
        assertEquals(50_000_000L, DEFAULT_CORE_FUNDING_DUFFS)
        // Version 16, Rust's six keys and no DashPay pair (the same figure with the pair asked for).
        assertEquals(
            50_000_000L,
            coreFundingPrefillDuffs(CoreFundingMinimum.Known(duffs = 601_351L, credits = 601_350_070L)),
        )
        // Version 15, the classical four and the pair.
        assertEquals(50_000_000L, coreFundingPrefillDuffs(CoreFundingMinimum.Known(duffs = 241_000L, credits = 241_000_000L)))
        // A minimum above the default is the prefill.
        assertEquals(60_000_000L, coreFundingPrefillDuffs(CoreFundingMinimum.Known(duffs = 60_000_000L, credits = 60_000_000_000L)))
        assertNull(coreFundingPrefillDuffs(CoreFundingMinimum.Loading))
        assertNull(coreFundingPrefillDuffs(CoreFundingMinimum.Failed("unreachable")))
        assertNull(coreFundingPrefillDuffs(null))
    }

    @Test
    fun `the minimum note gives Rust's single figure`() {
        // Version 16: Rust's six keys, no DashPay pair.
        val note = coreFundingMinimumNote(minimumDuffs = 601_351L, includesDashPayKeys = false)
        assertTrue(note, note.startsWith("Minimum: 0.00601351 DASH (601351 duffs)"))
        assertFalse(note, note.contains("DashPay"))
        assertTrue(note, note.contains("refused before any funds move"))
        assertFalse(note, note.contains("for each"))
        // Below version 16, where the network takes the pair.
        assertTrue(
            coreFundingMinimumNote(minimumDuffs = 241_000L, includesDashPayKeys = true).contains("DashPay keys included"),
        )
    }

    @Test
    fun `the failure note says why and offers no figure`() {
        val note = coreFundingMinimumFailureNote("Could not prove the network's protocol version.")
        assertTrue(note, note.contains("(Could not prove the network's protocol version)"))
        assertTrue(note, note.contains("Enter an amount"))
        assertFalse(note, note.any { it.isDigit() })
    }

    /**
     * Without Rust's minimum the form only needs a positive amount: whether
     * it covers the keys is Rust's check before any funds move.
     */
    @Test
    fun `every fresh funding source needs a positive amount without Rust's minimum`() {
        for (source in listOf(
            CreateIdentityFundingSource.CoreBalance,
            CreateIdentityFundingSource.PlatformAddress,
            CreateIdentityFundingSource.ShieldedBalance,
        )) {
            assertTrue(isCreateIdentityFundingAmountValid(source, 1L))
            assertFalse(isCreateIdentityFundingAmountValid(source, 0L))
            assertFalse(isCreateIdentityFundingAmountValid(source, -1L))
            assertFalse(isCreateIdentityFundingAmountValid(source, null))
        }
    }

    /**
     * A Core amount, in credits (duffs times 1,000), below the minimum Rust
     * gave keeps Create off; one equal to it does not. While the minimum is
     * unknown nothing is refused on it, and only the Core path has it.
     */
    @Test
    fun `should refuse a Core amount below Rust's minimum in credits and only then`() {
        val core = CreateIdentityFundingSource.CoreBalance
        // Version 16's pinned minimum, not a whole number of duffs: 601,351
        // duffs is the first to cover it.
        val minimum = CoreFundingMinimum.Known(duffs = 601_351L, credits = 601_350_070L)
        assertFalse(isCreateIdentityFundingAmountValid(core, 601_350L, minimum))
        assertTrue(isCreateIdentityFundingAmountValid(core, 601_351L, minimum))

        // A minimum that is a whole number of duffs (an example figure).
        val whole = CoreFundingMinimum.Known(duffs = 434_954L, credits = 434_954_000L)
        assertFalse(isCreateIdentityFundingAmountValid(core, 434_953L, whole))
        assertTrue(isCreateIdentityFundingAmountValid(core, 434_954L, whole))
        // An amount past Long's range in credits is compared exactly, not wrapped.
        assertTrue(isCreateIdentityFundingAmountValid(core, Long.MAX_VALUE, whole))
        assertFalse(isCreateIdentityFundingAmountValid(core, 0L, whole))

        for (unknown in listOf(CoreFundingMinimum.Loading, CoreFundingMinimum.Failed("unreachable"), null)) {
            assertTrue(isCreateIdentityFundingAmountValid(core, 1L, unknown))
        }
        for (source in listOf(
            CreateIdentityFundingSource.PlatformAddress,
            CreateIdentityFundingSource.ShieldedBalance,
        )) {
            assertTrue(isCreateIdentityFundingAmountValid(source, 1L, whole))
        }
        assertTrue(isCreateIdentityFundingAmountValid(CreateIdentityFundingSource.AssetLockResume, null, whole))
    }

    @Test
    fun `resume has no new funding amount to validate`() {
        assertTrue(
            isCreateIdentityFundingAmountValid(
                CreateIdentityFundingSource.AssetLockResume,
                null,
            ),
        )
    }

    @Test
    fun `should leave the slot to the wallet on every fresh funding path`() {
        for (source in listOf(
            CreateIdentityFundingSource.CoreBalance,
            CreateIdentityFundingSource.PlatformAddress,
            CreateIdentityFundingSource.ShieldedBalance,
        )) {
            val snapshot = requireNotNull(
                createIdentitySubmissionSnapshot(
                    fundingSource = source,
                    amountText = "999",
                    selectedRecoveryLock = registrationLock(registrationIndex = 5, txid = ByteArray(32)),
                ),
            )
            // No slot of the app's own: the wallet picks it when it provisions.
            assertEquals(null, snapshot.identityIndex)
            assertEquals(null, snapshot.recoveryLock)
            assertEquals(999L, snapshot.amount)
            assertTrue(snapshot.includesDashPayKeys)
        }
    }

    @Test
    fun `submission snapshot is not redirected by later form changes`() {
        val originalTxid = ByteArray(32) { 7 }
        var source = CreateIdentityFundingSource.AssetLockResume
        var selectedLock = registrationLock(registrationIndex = 5, txid = originalTxid)

        val snapshot = requireNotNull(
            createIdentitySubmissionSnapshot(
                fundingSource = source,
                amountText = "999",
                selectedRecoveryLock = selectedLock,
            ),
        )

        source = CreateIdentityFundingSource.CoreBalance
        selectedLock = registrationLock(registrationIndex = 9, txid = ByteArray(32) { 9 })
        originalTxid.fill(3)

        assertEquals(CreateIdentityFundingSource.AssetLockResume, snapshot.fundingSource)
        assertFalse(snapshot.includesDashPayKeys)
        assertEquals(5, snapshot.identityIndex)
        assertEquals(null, snapshot.amount)
        val lock = requireNotNull(snapshot.recoveryLock)
        assertEquals(5, lock.registrationIndex)
        assertArrayEquals(ByteArray(32) { 7 }, lock.outpointTxid)
        // Keep assignments observable so the test documents the controls did change.
        assertEquals(CreateIdentityFundingSource.CoreBalance, source)
        assertEquals(9, selectedLock.registrationIndex)
    }

    private fun registrationLock(registrationIndex: Int, txid: ByteArray) = TrackedAssetLock(
        outpointTxid = txid,
        outpointVout = 0,
        fundingType = TrackedAssetLock.FundingType.IDENTITY_REGISTRATION,
        status = TrackedAssetLock.Status.BUILT,
        registrationIndex = registrationIndex,
        instantLockPresent = false,
        chainLockHeight = 0,
    )
}
