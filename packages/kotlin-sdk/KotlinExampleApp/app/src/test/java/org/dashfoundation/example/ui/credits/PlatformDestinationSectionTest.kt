package org.dashfoundation.example.ui.credits

import org.dashfoundation.dashsdk.persistence.entities.PlatformAddressEntity
import org.dashfoundation.dashsdk.wallet.P2pqkhAddress
import org.dashfoundation.dashsdk.wallet.PlatformAddressDestination
import org.dashfoundation.example.util.OwnFundingRecipient
import org.dashfoundation.example.util.destination
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** The wallet's own addresses the transfer forms offer to pay, by Rust's answer. */
class PlatformDestinationSectionTest {

    private fun row(account: Int, index: Int) = PlatformAddressEntity(
        address = "tdash1krow$account$index",
        addressType = 0,
        addressHash = ByteArray(20) { (account * 32 + index).toByte() },
        accountIndex = account,
        addressIndex = index,
        derivationPath = "m",
        walletId = ByteArray(32),
    )

    private val rows = listOf(row(1, 0), row(0, 1), row(0, 0))

    @Test
    fun `should offer only the address the network credits`() {
        val hash = ByteArray(32) { 3 }
        val address = P2pqkhAddress(hash, PlatformAddressDestination(byteArrayOf(2) + hash), "tdash1qown")
        val offered = ownDestinations(OwnFundingRecipient.PostQuantum(address), rows)
        assertEquals(listOf(address.destination), offered.map { it.destination })
        assertTrue(offered.single().label.contains("tdash1qown"))
    }

    @Test
    fun `should offer the classical addresses in order where the network has no other`() {
        assertEquals(
            listOf(rows[2], rows[1], rows[0]).map { it.destination() },
            ownDestinations(OwnFundingRecipient.Classical, rows).map { it.destination },
        )
        assertEquals(20, ownDestinations(OwnFundingRecipient.Classical, List(25) { row(0, it) }).size)
    }

    @Test
    fun `should offer no address while Rust gave none`() {
        assertTrue(ownDestinations(OwnFundingRecipient.Asking, rows).isEmpty())
        assertTrue(ownDestinations(OwnFundingRecipient.Unavailable("offline", false), rows).isEmpty())
    }

    @Test
    fun `should take a used address off the screen while Rust is asked for the next one`() {
        val hash = ByteArray(32) { 3 }
        val shown = OwnFundingRecipient.PostQuantum(
            P2pqkhAddress(hash, PlatformAddressDestination(byteArrayOf(2) + hash), "tdash1qown"),
        )
        assertTrue(shown.staysShownWhileAsking(setOf("04".repeat(32))))
        assertFalse(shown.staysShownWhileAsking(setOf("03".repeat(32))))
        assertTrue(OwnFundingRecipient.Classical.staysShownWhileAsking(emptySet()))
        assertFalse(OwnFundingRecipient.Unavailable("offline", false).staysShownWhileAsking(emptySet()))
    }
}
