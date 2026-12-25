package org.dashfoundation.example.ui.funding

import kotlinx.coroutines.runBlocking
import org.dashfoundation.dashsdk.persistence.entities.PlatformAddressEntity
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.P2pqkhAddress
import org.dashfoundation.dashsdk.wallet.P2pqkhAddressRecord
import org.dashfoundation.dashsdk.wallet.P2pqkhFunds
import org.dashfoundation.dashsdk.wallet.PlatformAddressDestination
import org.dashfoundation.dashsdk.wallet.PlatformAddressDestinationFunding
import org.dashfoundation.example.util.OwnFundingRecipient
import org.dashfoundation.example.util.destination
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Test

/** Which address of the wallet a top-up from Core credits, and the balance it reports. */
class OwnFundingTargetTest {

    private val hash = ByteArray(32) { 3 }
    private val address = P2pqkhAddress(hash, PlatformAddressDestination(byteArrayOf(2) + hash), "tdash1qown")

    private fun row(account: Int, index: Int, used: Boolean = false, balance: Long = 0) = PlatformAddressEntity(
        address = "tdash1k$account$index",
        addressType = 0,
        addressHash = ByteArray(20) { (account * 16 + index).toByte() },
        accountIndex = account,
        addressIndex = index,
        derivationPath = "m",
        isUsed = used,
        balance = balance,
        walletId = ByteArray(32),
    )

    private fun record(funds: P2pqkhFunds?) = P2pqkhAddressRecord(address, 0, 0, 5, 0, funds, isUsed = funds != null)

    private val target = OwnFundingTarget.of(OwnFundingRecipient.PostQuantum(address), listOf(row(0, 0))) { 3 }!!

    @Test
    fun `should fund the post-quantum address Rust offers with the whole lock`() {
        assertEquals(listOf(PlatformAddressDestinationFunding(address.destination, null)), target.fundings)
        assertArrayEquals(hash, target.hash)
        assertEquals(2, target.type)
        assertEquals("the account Rust derives in by default", 3, target.accountIndex)
        assertEquals("tdash1qown", target.text)
    }

    @Test
    fun `should fund the first fresh classical address where the network has no other`() {
        val rows = listOf(row(1, 0), row(0, 2), row(0, 0, used = true), row(0, 1, balance = 5))
        val classical = OwnFundingTarget.of(OwnFundingRecipient.Classical, rows)!!
        assertEquals(rows[1].destination(), classical.destination)
        assertEquals(0, classical.accountIndex)
        assertEquals(0, classical.type)
        assertFalse(classical.isPostQuantum)
        assertNull(OwnFundingTarget.of(OwnFundingRecipient.Classical, listOf(rows[2], rows[3])))
    }

    @Test
    fun `should never fund a classical address without Rust's word that the network credits it`() {
        val rows = listOf(row(0, 0))
        assertNull(OwnFundingTarget.of(OwnFundingRecipient.Asking, rows))
        assertNull(OwnFundingTarget.of(OwnFundingRecipient.Unavailable("offline", false), rows))
    }

    @Test
    fun `should read a post-quantum address's balance from the wallet, not from the changeset`() = runBlocking {
        val updates = listOf(ManagedPlatformWallet.UpdatedBalance(0, ByteArray(20), 1))
        assertEquals(700L, target.balanceAfter(updates) { listOf(record(P2pqkhFunds(700, 0, 9))) })
        // The funding went through: a balance that is not known is no failure.
        assertNull(target.balanceAfter(updates) { listOf(record(null)) })
        assertNull(target.balanceAfter(updates) { error("the read failed") })
    }

    @Test
    fun `should read a classical address's balance from the changeset`() = runBlocking {
        val classical = OwnFundingTarget.of(OwnFundingRecipient.Classical, listOf(row(0, 1)))!!
        val updates = listOf(
            ManagedPlatformWallet.UpdatedBalance(0, ByteArray(20) { 9 }, 1),
            ManagedPlatformWallet.UpdatedBalance(0, classical.hash, 55),
        )
        assertEquals(55L, classical.balanceAfter(updates) { error("not asked") })
        assertNull(classical.balanceAfter(emptyList()) { error("not asked") })
    }
}
