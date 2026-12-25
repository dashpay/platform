package org.dashfoundation.example.util

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.runBlocking
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.persistence.entities.PlatformAddressEntity
import org.dashfoundation.dashsdk.persistence.entities.PlatformP2pqkhAddressEntity
import org.dashfoundation.dashsdk.wallet.P2pqkhAddress
import org.dashfoundation.dashsdk.wallet.PlatformAddressDestination
import org.dashfoundation.example.testing.nativeWalletError
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

/** What the screens read off Rust's answer about the wallet's own Platform addresses. */
class OwnPlatformAddressesTest {

    private val hash = ByteArray(32) { 7 }
    private val offered = P2pqkhAddress(hash, PlatformAddressDestination(byteArrayOf(2) + hash), "tdash1qnew")

    private fun classicalRow(account: Int, index: Int, balance: Long = 0) = PlatformAddressEntity(
        address = "tdash1k$account$index",
        addressType = 0,
        addressHash = ByteArray(20) { (account * 16 + index).toByte() },
        accountIndex = account,
        addressIndex = index,
        derivationPath = "m",
        balance = balance,
        walletId = ByteArray(32),
    )

    private fun postQuantumRow(account: Long, index: Long, balance: Long?) = PlatformP2pqkhAddressEntity(
        walletId = ByteArray(32),
        accountIndex = account,
        keyClass = 0,
        keyType = 6,
        addressIndex = index,
        addressHash = ByteArray(32) { index.toByte() },
        balance = balance,
        createdAtMillis = 0,
        lastUpdatedMillis = 0,
    )

    private fun refusal(code: Int, message: String = "refused") =
        nativeWalletError(code, message, PaymentDelivery.NOT_SENT)

    private fun ask(
        offer: suspend () -> P2pqkhAddress,
        toDerive: suspend () -> Long = { error("not asked") },
    ) = runBlocking { OwnFundingRecipient.ask(offer, toDerive) }

    // ── Rust's answer ────────────────────────────────────────────────

    @Test
    fun `should use the post-quantum address Rust offers`() {
        assertEquals(OwnFundingRecipient.PostQuantum(offered), ask({ offered }))
    }

    @Test
    fun `should use a classical address only when Rust says the network has no post-quantum ones`() {
        // 70 = ErrorProtocolVersionNotActive.
        assertEquals(OwnFundingRecipient.Classical, ask({ throw refusal(70) }))
    }

    @Test
    fun `should offer no address when only the SDK is pinned below the version`() {
        // 75 = ErrorSdkPinnedBelowProtocolVersion: says nothing about the network.
        val answer = ask({ throw refusal(75, "pinned") }) as OwnFundingRecipient.Unavailable
        assertFalse(answer.canDerive)
        assertTrue(answer.message.contains("pinned"))
    }

    @Test
    fun `should carry Rust's message and whether addresses are left to derive`() {
        val left = ask({ throw refusal(98, "none left") }, { 20L }) as OwnFundingRecipient.Unavailable
        assertTrue(left.canDerive)
        assertTrue(left.message.contains("none left"))
        assertFalse((ask({ throw refusal(98) }, { 0L }) as OwnFundingRecipient.Unavailable).canDerive)
        // Not known is not "some are left".
        val unknown = ask({ throw refusal(98) }, { throw refusal(6) }) as OwnFundingRecipient.Unavailable
        assertFalse(unknown.canDerive)
    }

    @Test
    fun `should pass a cancellation on`() {
        assertThrows(CancellationException::class.java) { ask({ throw CancellationException("gone") }) }
        assertThrows(CancellationException::class.java) {
            ask({ throw refusal(98) }, { throw CancellationException("gone") })
        }
    }

    // ── Receive ──────────────────────────────────────────────────────

    @Test
    fun `should show the post-quantum address with the classical one retired`() {
        val row = classicalRow(0, 0)
        assertEquals(
            PlatformReceiveAddress.PostQuantum("tdash1qnew", row.address),
            PlatformReceiveAddress.of(OwnFundingRecipient.PostQuantum(offered), row),
        )
        assertEquals(
            PlatformReceiveAddress.PostQuantum("tdash1qnew", null),
            PlatformReceiveAddress.of(OwnFundingRecipient.PostQuantum(offered), null),
        )
    }

    @Test
    fun `should show the classical address where the network has no post-quantum ones`() {
        val row = classicalRow(0, 0)
        assertEquals(
            PlatformReceiveAddress.Classical(row),
            PlatformReceiveAddress.of(OwnFundingRecipient.Classical, row),
        )
        assertEquals(
            PlatformReceiveAddress.Unavailable(PlatformReceiveAddress.NO_CLASSICAL_ADDRESS),
            PlatformReceiveAddress.of(OwnFundingRecipient.Classical, null),
        )
    }

    @Test
    fun `should not fall back to the classical address when Rust offered none`() {
        val shown = PlatformReceiveAddress.of(
            OwnFundingRecipient.Unavailable("offline", canDerive = false),
            classicalRow(0, 0),
        )
        assertTrue((shown as PlatformReceiveAddress.Unavailable).notice.contains("offline"))
        assertEquals(
            PlatformReceiveAddress.Asking,
            PlatformReceiveAddress.of(OwnFundingRecipient.Asking, classicalRow(0, 0)),
        )
    }

    // ── Fallback of a shielded identity creation ─────────────────────

    @Test
    fun `should name the address Rust offers as the creation fallback`() {
        assertEquals(
            ShieldedCreationFallback.Use(offered.destination),
            ShieldedCreationFallback.of(OwnFundingRecipient.PostQuantum(offered), listOf(classicalRow(0, 0))),
        )
    }

    @Test
    fun `should name the lowest classical address, funded or not, below version 16`() {
        val rows = listOf(classicalRow(1, 0, balance = 5), classicalRow(0, 2), classicalRow(0, 1))
        assertEquals(
            ShieldedCreationFallback.Use(PlatformAddressDestination(byteArrayOf(0) + rows[2].addressHash)),
            ShieldedCreationFallback.of(OwnFundingRecipient.Classical, rows),
        )
        assertEquals(
            ShieldedCreationFallback.Refuse(ShieldedCreationFallback.NO_CLASSICAL_ADDRESS),
            ShieldedCreationFallback.of(OwnFundingRecipient.Classical, emptyList()),
        )
    }

    @Test
    fun `should refuse the creation, and never use a classical address, without an answer`() {
        val rows = listOf(classicalRow(0, 0))
        val derivable = ShieldedCreationFallback.of(OwnFundingRecipient.Unavailable("none left", true), rows)
        assertTrue((derivable as ShieldedCreationFallback.Refuse).reason.contains("none left"))
        assertTrue(derivable.reason.contains("Derive"))
        val offline = ShieldedCreationFallback.of(OwnFundingRecipient.Unavailable("offline", false), rows)
        assertFalse((offline as ShieldedCreationFallback.Refuse).reason.contains("Derive"))
        assertTrue(ShieldedCreationFallback.of(OwnFundingRecipient.Asking, rows) is ShieldedCreationFallback.Refuse)
    }

    // ── Balances ─────────────────────────────────────────────────────

    @Test
    fun `should tell an unknown post-quantum balance from zero`() {
        val none = PostQuantumBalance.of(emptyList())
        assertTrue(none.isKnownZero)
        val unproven = PostQuantumBalance.of(listOf(postQuantumRow(0, 0, null), postQuantumRow(0, 1, 0)))
        assertFalse(unproven.isKnownZero)
        assertNull(unproven.shownAmount)
        val partial = PostQuantumBalance.of(listOf(postQuantumRow(0, 0, null), postQuantumRow(0, 1, 9)))
        assertEquals(9L, partial.shownAmount)
        assertFalse(partial.isComplete)
        val proven = PostQuantumBalance.of(listOf(postQuantumRow(0, 0, 0), postQuantumRow(0, 1, 0)))
        assertTrue(proven.isKnownZero)
        assertEquals(0L, proven.shownAmount)
    }

    @Test
    fun `should leave the wallet card as it was below version 16`() {
        val unproven = PostQuantumBalance.of(listOf(postQuantumRow(0, 0, null)))
        assertTrue(unproven.holdsNothing(OwnFundingRecipient.Classical))
        assertFalse(unproven.isShown(OwnFundingRecipient.Classical))
        // From version 16, or with no answer, an unknown balance is not empty.
        val offline = OwnFundingRecipient.Unavailable("offline", false)
        listOf(OwnFundingRecipient.PostQuantum(offered), offline).forEach {
            assertFalse(unproven.holdsNothing(it))
            assertTrue(unproven.isShown(it))
        }
        assertFalse(unproven.holdsNothing(OwnFundingRecipient.Asking))
        assertFalse("nothing to show before the answer", unproven.isShown(OwnFundingRecipient.Asking))
        assertTrue(PostQuantumBalance(9, 1).isShown(OwnFundingRecipient.Asking))
        assertFalse(PostQuantumBalance(0, 0).isShown(OwnFundingRecipient.PostQuantum(offered)))
    }

    @Test
    fun `should sum both address types per account and offer one holding only post-quantum credits`() {
        val funds = PlatformAccountFunds.of(
            classical = listOf(classicalRow(0, 0, 100), classicalRow(0, 1, 5), classicalRow(2, 0, 0)),
            postQuantum = listOf(
                postQuantumRow(0, 0, 30),
                postQuantumRow(1, 0, 70),
                postQuantumRow(1, 1, 7),
                postQuantumRow(1, 2, null),
                postQuantumRow(3, 0, 9),
            ),
            minInput = 10,
        )
        // Rust spends from no address below the minimum input, of either type.
        assertEquals(listOf(PlatformAccountFunds(0, 100, 30), PlatformAccountFunds(1, 0, 70)), funds)
        assertEquals(130L, funds.first().total)
    }

    // ── Typed recipients ─────────────────────────────────────────────

    @Test
    fun `should read a bare hash as a P2PKH address without asking the parser`() {
        val typed = PlatformRecipientInput.destination(" ${"aB".repeat(20)} ", Network.TESTNET) { _, _ -> error("asked") }
        assertEquals(PlatformAddressDestination(byteArrayOf(0) + ByteArray(20) { 0xab.toByte() }), typed)
    }

    @Test
    fun `should leave any other text to the address parser`() {
        val parse: (String, Network) -> DashAddressType = { text, network ->
            if (text == "tdash1qnew" && network == Network.TESTNET) {
                DashAddressType.Platform(offered.destination)
            } else {
                DashAddressType.Unknown
            }
        }
        assertEquals(offered.destination, PlatformRecipientInput.destination(" tdash1qnew\n", Network.TESTNET, parse))
        assertNull(PlatformRecipientInput.destination("tdash1qnew", Network.MAINNET, parse))
        listOf("ab".repeat(19), "ab".repeat(21), "zz".repeat(20), "+1" + "0".repeat(38), "").forEach {
            assertNull(it, PlatformRecipientInput.destination(it, Network.TESTNET, parse))
        }
        // Only a Platform address is one: a Core or shielded recipient is not.
        assertNull(PlatformRecipientInput.destination("x", Network.TESTNET) { _, _ -> DashAddressType.Core("x") })
    }

    @Test
    fun `should build a row's destination from its type byte and hash`() {
        val row = classicalRow(0, 3).copy(addressType = 1)
        assertEquals(PlatformAddressDestination(byteArrayOf(1) + row.addressHash), row.destination())
    }
}
