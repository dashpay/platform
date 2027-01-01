package org.dashfoundation.example.ui.tokens

import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.wallet.ShieldedTokenPurchaseAvailability
import org.dashfoundation.example.testing.consensusRefusal
import org.dashfoundation.example.testing.nativeWalletError
import org.dashfoundation.example.testing.spendUnconfirmed
import org.dashfoundation.example.util.PLATFORM_REFUSAL_NOTE
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

/** When a deposit into a token's shielded pool is offered, and what a form says about one. */
class TokenPoolDepositsTest {

    private val available = ShieldedPurchaseAvailabilityState.Loaded(ShieldedTokenPurchaseAvailability.Available)
    private val noPool = ShieldedPurchaseAvailabilityState.Loaded(ShieldedTokenPurchaseAvailability.NoShieldedPool)
    private val unreadable =
        ShieldedPurchaseAvailabilityState.Loaded(ShieldedTokenPurchaseAvailability.ConfigurationUnreadable)

    @Test
    fun `should offer the pool only on Rust's available answer`() {
        assertNull(shieldUnavailableNote(available))
        assertNull(mintPoolUnavailableNote(available, allowsChoosingDestination = true))
        assertTrue(shieldUnavailableNote(noPool)!!.text.contains("no shielded pool"))
        assertTrue(mintPoolUnavailableNote(noPool, true)!!.text.contains("only be minted to an identity"))
        assertTrue(mintPoolUnavailableNote(available, false)!!.text.contains("fixed destination"))
        for (state in listOf(unreadable, ShieldedPurchaseAvailabilityState.Failed)) {
            for (note in listOf(shieldUnavailableNote(state)!!, mintPoolUnavailableNote(state, true)!!)) {
                assertTrue(note.offersRetry)
                assertTrue(note.isError)
            }
        }
        for (state in listOf(
            ShieldedPurchaseAvailabilityState.Loading, ShieldedPurchaseAvailabilityState.Unsupported,
        )) {
            assertFalse(shieldUnavailableNote(state)!!.offersRetry)
            assertFalse(mintPoolUnavailableNote(state, true)!!.offersRetry)
        }
    }

    @Test
    fun `should wait for the pool a mint or a purchase was meant for instead of paying another way`() {
        // After a rotation the choice is restored before Rust has answered again.
        val asking = mintPoolUnavailableNote(ShieldedPurchaseAvailabilityState.Loading, true)
        assertFalse(canMintTo(MintDestination.ShieldedPool, asking, hasWallet = true, hasRecipient = true))
        assertTrue(canMintTo(MintDestination.ShieldedPool, null, hasWallet = true, hasRecipient = false))
        assertFalse(canMintTo(MintDestination.ShieldedPool, null, hasWallet = false, hasRecipient = true))
        assertTrue(canMintTo(MintDestination.IdentityBalance, asking, hasWallet = true, hasRecipient = true))

        val toPool = PurchaseFundingSource.IdentityCreditsToPool
        for (state in listOf(ShieldedPurchaseAvailabilityState.Loading, ShieldedPurchaseAvailabilityState.Failed, noPool)) {
            assertFalse(canPayWith(toPool, state, hasWallet = true, shieldedBalance = 5))
            assertFalse(canPayWith(PurchaseFundingSource.ShieldedPool, state, hasWallet = true, shieldedBalance = 5))
            assertTrue(canPayWith(PurchaseFundingSource.IdentityCredits, state, hasWallet = true, shieldedBalance = null))
        }
        assertTrue(canPayWith(toPool, available, hasWallet = true, shieldedBalance = null))
        assertFalse(canPayWith(toPool, available, hasWallet = false, shieldedBalance = null))
    }

    @Test
    fun `should check the amount against the balance only when it is known`() {
        assertTrue(canShield(5uL, 5uL))
        assertFalse(canShield(6uL, 5uL))
        assertFalse(canShield(0uL, 5uL))
        assertFalse(canShield(null, null))
        assertTrue("an unknown balance is not zero", canShield(6uL, null))
    }

    @Test
    fun `should report a deposit that returned as submitted, never as complete`() = runTest {
        for (deposit in PoolDeposit.entries) {
            val notice = poolDepositNotice(deposit) {}
            assertEquals(deposit.title, notice.title)
            assertTrue(notice.message.contains("submitted"))
            assertTrue(notice.message.contains("after a shielded sync"))
            assertFalse(notice.message.contains("complete", ignoreCase = true))
        }
    }

    @Test
    fun `should tell a deposit that may have been sent not to be repeated`() = runTest {
        for (deposit in PoolDeposit.entries) {
            val message = poolDepositNotice(deposit) { throw spendUnconfirmed("result not proved") }.message
            assertTrue(message.startsWith(deposit.mayHaveGoneThrough))
            assertTrue(message.contains("before"))
            assertTrue(message.contains("result not proved"))
        }
    }

    @Test
    fun `should name a refusal by Platform after the deposit was sent, with its code`() = runTest {
        val refused = consensusRefusal("token is paused", 40711, PaymentDelivery.MAYBE_SENT, platformRefusal = true)
        val message = poolDepositNotice(PoolDeposit.MINT) { throw refused }.message
        assertTrue(message.startsWith(PLATFORM_REFUSAL_NOTE))
        assertTrue(message.contains("token is paused"))
        assertTrue(message.contains("40711"))
    }

    @Test
    fun `should leave an earlier unsettled deposit to the error dialog`() = runTest {
        // `ErrorShieldedIdentityDebitPending` (55): this deposit was never sent.
        val pending = nativeWalletError(55, "wait for a shielded sync", PaymentDelivery.NOT_SENT)
        try {
            poolDepositNotice(PoolDeposit.SHIELD) { throw pending }
            fail("a deposit that was not sent must reach the form's error dialog")
        } catch (e: Exception) {
            assertSame(pending, e)
        }
    }
}
