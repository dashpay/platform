package org.dashfoundation.dashsdk.credits

import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.withTimeout
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.wallet.TeardownGate
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

class IdentityAddressTopUpTest {

    /**
     * The top-up of any identity hands its arguments, the funding rows
     * encoded, to its own JNI bridge and returns the balance it reports;
     * whether the identity is the wallet's own is not decided here.
     */
    @Test
    fun `top up of any identity marshals to its own bridge and returns its balance`() = runTest {
        val calls = mutableListOf<List<Any>>()
        val credits = IdentityCredits(
            addressTopUpNative = AddressTopUpNativeCall { wallet, identity, blob, signer, _ ->
                calls += listOf(wallet, identity, blob, signer)
                777L
            },
        )
        val identityId = ByteArray(32) { 9 }
        val inputs = listOf(
            FundingInput(addressType = 0, hash = ByteArray(20) { 7 }, credits = 1_000),
            FundingInput(addressType = 1, hash = ByteArray(20) { 8 }, credits = 7),
        )

        val balance = credits.topUpIdentityFromAddresses(
            walletHandle = 42,
            identityId = identityId,
            inputs = inputs,
            signerHandle = 5,
        )

        assertEquals(777L, balance)
        assertEquals(1, calls.size)
        val (wallet, identity, blob, signer) = calls.single()
        assertEquals(42L, wallet)
        assertArrayEquals(identityId, identity as ByteArray)
        assertArrayEquals(FundingInput.encode(inputs), blob as ByteArray)
        assertEquals(5L, signer)
    }

    /**
     * The top-up from an account names no address: Rust chooses among both
     * kinds. A reserve that is not given is 0, which leaves it to Rust.
     */
    @Test
    fun `top up from account addresses hands Rust the account and both signers`() = runTest {
        val calls = mutableListOf<List<Any>>()
        val credits = IdentityCredits(
            accountAddressTopUpNative = AccountAddressTopUpNativeCall {
                    wallet, identity, account, amount, reserve, signer, resolver, _ ->
                calls += listOf(wallet, identity.toList(), account, amount, reserve, signer, resolver)
                777L
            },
            managerSignerHandle = { 5 },
            managerMnemonicResolverHandle = { 6 },
        )
        val identityId = ByteArray(32) { 9 }

        val balance = credits.topUpIdentityFromAccountAddresses(42, identityId, 1, 5_000)
        credits.topUpIdentityFromAccountAddresses(42, identityId, 1, 5_000, feeReserveCredits = 300)

        assertEquals(777L, balance)
        assertEquals(
            listOf(
                listOf(42L, identityId.toList(), 1, 5_000L, 0L, 5L, 6L),
                listOf(42L, identityId.toList(), 1, 5_000L, 300L, 5L, 6L),
            ),
            calls,
        )
    }

    /**
     * A top-up that completed natively after its caller was cancelled still
     * hands the balance back, so the caller can tell the credits moved and
     * does not retry the payment. Holds for the deprecated managed-only
     * route too.
     */
    @Suppress("DEPRECATION")
    @Test
    fun `a cancelled caller still receives a completed top-up's balance`() = runBlocking {
        for (route in TopUpRoute.entries)
        for (gate in listOf(TeardownGate(), null)) {
            val entered = CountDownLatch(1)
            val release = CountDownLatch(1)
            val received = CompletableDeferred<Long>()
            val native = AddressTopUpNativeCall { _, _, _, _, _ ->
                entered.countDown()
                // The blocking JNI call does not observe cancellation; it
                // completes only after the caller has been cancelled.
                release.await()
                777L
            }
            val unused = AddressTopUpNativeCall { _, _, _, _, _ -> error("wrong bridge") }
            val credits = when (route) {
                TopUpRoute.ANY_IDENTITY ->
                    IdentityCredits(gate = gate, addressTopUpNative = native, managedAddressTopUpNative = unused)
                TopUpRoute.MANAGED_DEPRECATED ->
                    IdentityCredits(gate = gate, addressTopUpNative = unused, managedAddressTopUpNative = native)
                TopUpRoute.ACCOUNT_ADDRESSES -> IdentityCredits(
                    gate = gate,
                    addressTopUpNative = unused,
                    accountAddressTopUpNative = AccountAddressTopUpNativeCall { wallet, identity, _, _, _, signer, _, _ ->
                        native.call(wallet, identity, ByteArray(0), signer, null)
                    },
                    managerSignerHandle = { 5 },
                    managerMnemonicResolverHandle = { 6 },
                )
            }
            val identityId = ByteArray(32) { 9 }
            val inputs = listOf(FundingInput(addressType = 0, hash = ByteArray(20) { 7 }, credits = 1_000))

            val op = launch(Dispatchers.Default) {
                val balance = when (route) {
                    TopUpRoute.ANY_IDENTITY ->
                        credits.topUpIdentityFromAddresses(42, identityId, inputs, 5)
                    TopUpRoute.MANAGED_DEPRECATED ->
                        credits.topUpFromAddresses(42, identityId, inputs, 5)
                    TopUpRoute.ACCOUNT_ADDRESSES ->
                        credits.topUpIdentityFromAccountAddresses(42, identityId, 0, 1_000)
                }
                received.complete(balance)
            }
            try {
                assertTrue("native top-up never started", entered.await(5, TimeUnit.SECONDS))
            } finally {
                // Always release the simulated native call: a failed start
                // assertion would otherwise leave it blocked and hang runBlocking.
                op.cancel()
                release.countDown()
            }
            withTimeout(5_000) { op.join() }

            assertTrue(op.isCancelled)
            assertTrue("$route: completed top-up balance was dropped", received.isCompleted)
            assertEquals(777L, received.await())
            gate?.let { withTimeout(5_000) { it.closeAndAwait() } }
        }
    }

    /**
     * A funding row whose address type does not fit the wire's one byte is
     * refused where it is built, so it never reaches either bridge truncated
     * to another type; every byte value is passed through for Rust to judge.
     */
    @Test
    fun `an address type outside a byte never reaches the native bridge`() {
        for (outOfRange in listOf(-1, 256, 257, Int.MAX_VALUE)) {
            assertThrows(IllegalArgumentException::class.java) {
                FundingInput(addressType = outOfRange, hash = ByteArray(20) { 7 }, credits = 1_000)
            }
        }
        val edges = listOf(0, 255).map { FundingInput(addressType = it, hash = ByteArray(20) { 7 }, credits = 1_000) }
        val blob = FundingInput.encode(edges)
        assertEquals(0, blob[4].toInt() and 0xFF)
        assertEquals(255, blob[4 + 29].toInt() and 0xFF)
    }

    /**
     * The outcomes the top-up's KDoc tells callers apart reach them as those
     * types: an unknown identity and a failed lookup were refused before
     * anything was sent (the lookup retryable), an unproved top-up must stay
     * pending and never be retried, and a removed wallet sent nothing.
     */
    @Test
    fun `the top-up of any identity reports each native outcome as its documented type`() = runTest {
        val unknown = failureFor(TopUpRoute.ANY_IDENTITY, 7) // ErrorIdentityNotFound
        assertTrue("7: got $unknown", unknown is DashSdkError.NotFound)

        // ErrorIdentityLookupFailed, with the class Rust sends it with: NotSent, retryable.
        val lookup = failureFor(TopUpRoute.ANY_IDENTITY, 80, PaymentDelivery.NOT_SENT, retryable = true)
        assertTrue("80: got $lookup", lookup is DashSdkError.PlatformWallet.IdentityLookupFailed)
        assertTrue("80 must be retryable", (lookup as DashSdkError).isRetryable)

        // ErrorTransactionBroadcastUnconfirmed, with the class Rust sends it with: MaybeSent, not retryable.
        val unconfirmed = failureFor(TopUpRoute.ANY_IDENTITY, 20, PaymentDelivery.MAYBE_SENT)
        assertTrue(
            "20: got $unconfirmed",
            unconfirmed is DashSdkError.PlatformWallet.TransactionBroadcastUnconfirmed,
        )
        assertTrue("20 must not be retryable", !(unconfirmed as DashSdkError).isRetryable)
        // The class reaches the caller through the public method's dispatcher handoff.
        assertEquals(PaymentDelivery.MAYBE_SENT, unconfirmed.delivery)

        val removed = failureFor(TopUpRoute.ANY_IDENTITY, 98) // NotFound: wallet removed before send
        assertTrue("98: got $removed", removed is DashSdkError.PlatformWallet.NotFound)
    }

    /**
     * The deprecated managed-only route reports Platform not showing the
     * wallet's identity yet as the retryable balance-unavailable outcome.
     */
    @Test
    fun `the deprecated managed top-up reports an unavailable balance as retryable`() = runTest {
        // ErrorIdentityBalanceUnavailable, with the class Rust sends it with: NotSent, retryable.
        val failure = failureFor(TopUpRoute.MANAGED_DEPRECATED, 58, PaymentDelivery.NOT_SENT, retryable = true)

        assertTrue("58: got $failure", failure is DashSdkError.PlatformWallet.IdentityBalanceUnavailable)
        assertTrue("58 must be retryable", (failure as DashSdkError).isRetryable)
    }

    /** Empty inputs are Rust's to refuse; Kotlin passes them through. */
    @Test
    fun `empty inputs reach the native bridge for Rust to judge`() = runTest {
        var blob: ByteArray? = null
        val credits = IdentityCredits(
            addressTopUpNative = AddressTopUpNativeCall { _, _, b, _, _ ->
                blob = b
                0L
            },
        )

        credits.topUpIdentityFromAddresses(42, ByteArray(32) { 9 }, emptyList(), 5)

        assertArrayEquals(FundingInput.encode(emptyList()), blob)
    }

    @Suppress("DEPRECATION")
    /**
     * The failure `route` reports for a native `platformWalletCode`, carrying
     * the class Rust sends it with: [delivery] and [retryable] are set apart,
     * as the native route sets them (code 20 comes as MaybeSent and not
     * retryable). The retry and the delivery are Rust's, never the type's.
     */
    private suspend fun failureFor(
        route: TopUpRoute,
        platformWalletCode: Int,
        delivery: PaymentDelivery? = null,
        retryable: Boolean = false,
    ): Throwable? {
        val failing = AddressTopUpNativeCall { _, _, _, _, _ ->
            throw DashSDKException(
                code = DashSdkError.PLATFORM_WALLET_CODE_OFFSET + platformWalletCode,
                message = "native failure $platformWalletCode",
                consensusError = null,
                paymentDelivery = delivery,
                retryable = retryable,
            )
        }
        val unused = AddressTopUpNativeCall { _, _, _, _, _ -> error("wrong bridge") }
        val identityId = ByteArray(32) { 9 }
        val inputs = listOf(FundingInput(addressType = 0, hash = ByteArray(20) { 7 }, credits = 1_000))
        return runCatching {
            when (route) {
                TopUpRoute.ANY_IDENTITY ->
                    IdentityCredits(addressTopUpNative = failing, managedAddressTopUpNative = unused)
                        .topUpIdentityFromAddresses(42, identityId, inputs, 5)
                TopUpRoute.MANAGED_DEPRECATED ->
                    IdentityCredits(addressTopUpNative = unused, managedAddressTopUpNative = failing)
                        .topUpFromAddresses(42, identityId, inputs, 5)
                TopUpRoute.ACCOUNT_ADDRESSES -> error("not covered here")
            }
        }.exceptionOrNull()
    }

    private enum class TopUpRoute { ANY_IDENTITY, MANAGED_DEPRECATED, ACCOUNT_ADDRESSES }
}
