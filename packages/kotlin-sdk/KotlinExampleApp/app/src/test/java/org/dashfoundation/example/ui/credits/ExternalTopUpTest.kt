package org.dashfoundation.example.ui.credits

import org.dashfoundation.dashsdk.wallet.TrackedAssetLock
import org.dashfoundation.example.util.Base58
import org.dashfoundation.example.util.PaymentFailure
import org.dashfoundation.example.util.formatDuffs
import org.dashfoundation.example.util.toHex
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

/** What the form that tops up someone else's identity asks the wallet for. */
class ExternalTopUpTest {
    private val id = ByteArray(32) { 7 }

    @Test
    fun `should read the id as base58 or hex and the amount in the source's unit`() {
        assertEquals(
            ExternalTopUp.FromCore(id.toHex(), 50_000_000L, maxFeeDuffs = null),
            externalTopUp(Base58.encode(id), "0.5", ExternalTopUpSource.CORE, accountIndex = null),
        )
        assertEquals(
            ExternalTopUp.FromAddresses(id.toHex(), 1, 50_000_000_000L),
            externalTopUp(id.toHex(), "0.5", ExternalTopUpSource.PLATFORM_ADDRESSES, accountIndex = 1),
        )
    }

    @Test
    fun `should describe nothing while a field is missing`() {
        assertNull(externalTopUp("not an id", "0.5", ExternalTopUpSource.CORE, null))
        assertNull(externalTopUp(id.toHex(), "0", ExternalTopUpSource.CORE, null))
        assertNull("no account", externalTopUp(id.toHex(), "0.5", ExternalTopUpSource.PLATFORM_ADDRESSES, null))
    }

    @Test
    fun `should limit the Core fee and never read a bad limit as none`() {
        val limited = externalTopUp(id.toHex(), "0.5", ExternalTopUpSource.CORE, null, maxFeeText = "0.0001")
        assertEquals(10_000L, (limited as ExternalTopUp.FromCore).maxFeeDuffs)
        assertNull(externalTopUp(id.toHex(), "0.5", ExternalTopUpSource.CORE, null, maxFeeText = "x"))
    }

    @Test
    fun `should name the whole payment before it is confirmed`() {
        val wallet = "ab".repeat(32)
        val core = externalTopUpConfirmation(ConfirmedTopUp(wallet, ExternalTopUp.FromCore(id.toHex(), 50_000_000L, 10_000L)))
        assertTrue(core, core.contains(Base58.encode(id)))
        // In the words of the formatter: its decimal separator is the machine's.
        assertTrue(core, core.contains(formatDuffs(50_000_000L)) && core.contains(formatDuffs(10_000L)))
        assertTrue(core, core.contains("Core balance of wallet abababababab"))
        val addresses =
            externalTopUpConfirmation(ConfirmedTopUp(wallet, ExternalTopUp.FromAddresses(id.toHex(), 3, 50_000_000_000L)))
        assertTrue(addresses, addresses.contains("0.5 DASH from Platform account 3"))
    }

    @Test
    fun `should find the very lock a failed top-up holds`() {
        val lock = lock(1, vout = 1)
        val outPoint = PaymentFailure.outPoint(lock.outpointTxid, 1)
        assertSame(lock, heldTopUpLock(listOf(lock(2, 1), lock(1, 0), lock), outPoint))
        assertNull(heldTopUpLock(listOf(lock(2, 1), lock(1, 0)), outPoint))
    }

    private fun lock(fill: Int, vout: Int) = TrackedAssetLock(
        outpointTxid = ByteArray(32) { fill.toByte() },
        outpointVout = vout,
        fundingType = TrackedAssetLock.FundingType.IDENTITY_TOP_UP_NOT_BOUND,
        status = TrackedAssetLock.Status.BROADCAST,
        registrationIndex = 0,
        instantLockPresent = false,
        chainLockHeight = 0,
        identityRecipient = id,
    )
}
