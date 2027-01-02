package org.dashfoundation.dashsdk.wallet

import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.cancel
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.dashfoundation.dashsdk.batch.BlockingNative
import org.dashfoundation.dashsdk.batch.resultReachingACancelledCaller
import org.dashfoundation.dashsdk.credits.AddressTransferNativeCall
import org.dashfoundation.dashsdk.credits.FundingInput
import org.dashfoundation.dashsdk.credits.IdentityCredits
import org.dashfoundation.dashsdk.identity.IdentityPubkey
import org.dashfoundation.dashsdk.identity.IdentityPubkeyCodec
import org.dashfoundation.dashsdk.identity.IdentityRegistration
import org.dashfoundation.dashsdk.identity.IdentityUpdates
import org.dashfoundation.dashsdk.identity.RegisterFromAddressesNativeCall
import org.dashfoundation.dashsdk.identity.UpdateKeyLimitsNativeCall
import org.dashfoundation.dashsdk.tokens.CreateInvitationNativeCall
import org.dashfoundation.dashsdk.tokens.Dashpay
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The payments that have no `...WithWaitResult` twin, under coroutine cancellation. The blocking
 * JNI call cannot observe it, so a payment can complete after its caller was cancelled; the
 * caller must still get the result, or it may pay again. Each ran on `gate.op` before, which
 * dropped it. With and without a teardown gate.
 */
class PaymentsWithoutTwinCancellationTest {
    private val id = ByteArray(32) { 3 }
    private val rows = listOf(FundingInput(0, ByteArray(20) { 1 }, 500))

    /** Runs [call] with its native call completing only after its caller was cancelled. */
    private fun <T> eachGate(call: suspend (TeardownGate?, BlockingNative) -> T, check: (T) -> Unit) {
        for (gate in listOf(TeardownGate(), null)) {
            val blocking = BlockingNative()
            check(resultReachingACancelledCaller(blocking) { call(gate, blocking) })
            // The gate's slot was released on that path too.
            gate?.let { runBlocking { withTimeout(5_000) { it.closeAndAwait() } } }
        }
    }

    @Test
    fun `should hand a completed transfer to addresses to a cancelled caller`() = eachGate({ gate, blocking ->
        IdentityCredits(
            gate = gate,
            addressTransferNative = AddressTransferNativeCall { wallet, from, blob, signer ->
                assertEquals(listOf(42L, 5L), listOf(wallet, signer))
                assertArrayEquals(id, from)
                assertArrayEquals(FundingInput.encode(rows), blob)
                blocking.block()
                777L
            },
        ).transferToAddresses(42, id, rows, 5)
    }) { assertEquals(777L, it) }

    @Test
    fun `should hand the id of an identity registered from addresses to a cancelled caller`() = eachGate({ gate, blocking ->
        val keys = emptyList<IdentityPubkey>()
        IdentityRegistration(
            gate = gate,
            registerFromAddressesNative = RegisterFromAddressesNativeCall { wallet, index, pubkeys, signer, inputs ->
                assertEquals(listOf<Any>(42L, 7, 5L), listOf<Any>(wallet, index, signer))
                assertArrayEquals(IdentityPubkeyCodec.encode(keys), pubkeys)
                assertArrayEquals(FundingInput.encode(rows), inputs)
                blocking.block()
                id.copyOf()
            },
        ).registerFromAddresses(42, 7, keys, 5, rows)
    }) { assertArrayEquals(id, it) }

    @Test
    fun `should hand the link of a funded invitation to a cancelled caller`() = eachGate({ gate, blocking ->
        Dashpay(
            walletHandle = 42,
            gate = gate,
            createInvitationNative = CreateInvitationNativeCall { wallet, amount, account, inviter, name, now, signer ->
                assertEquals(
                    listOf<Any?>(42L, 50_000L, 0, null, null, 9L, 5L),
                    listOf<Any?>(wallet, amount, account, inviter, name, now, signer),
                )
                blocking.block()
                "dashpay://invite"
            },
        ).createInvitation(50_000, 0, null, null, 5, nowUnix = 9)
    }) { assertEquals("dashpay://invite", it) }

    /** Run again, it would add the budget a second time. */
    @Test
    fun `should return a completed key budget raise to a cancelled caller`() = eachGate({ gate, blocking ->
        IdentityUpdates(
            gate = gate,
            updateKeyLimitsNative = UpdateKeyLimitsNativeCall { wallet, _, key, hasBudget, budget, hasExpiry, expiry, signer ->
                assertEquals(
                    listOf<Any>(42L, 4, true, 1_000L, false, 0L, 5L),
                    listOf<Any>(wallet, key, hasBudget, budget, hasExpiry, expiry, signer),
                )
                blocking.block()
            },
        ).updateKeyLimits(42, id, 4, addBudget = 1_000, signerHandle = 5)
    }) { assertEquals(Unit, it) }

    @Test
    fun `should throw and send nothing when cancelled before the call is dispatched`() = runBlocking {
        for (gate in listOf(TeardownGate(), null)) {
            val nativeCalls = AtomicInteger(0)
            val credits = IdentityCredits(
                gate = gate,
                addressTransferNative = AddressTransferNativeCall { _, _, _, _ ->
                    nativeCalls.incrementAndGet()
                    777L
                },
            )
            val registration = IdentityRegistration(
                gate = gate,
                registerFromAddressesNative = RegisterFromAddressesNativeCall { _, _, _, _, _ ->
                    nativeCalls.incrementAndGet()
                    id
                },
            )
            for (call in listOf<suspend () -> Any>(
                { credits.transferToAddresses(42, id, rows, 5) },
                { registration.registerFromAddresses(42, 7, emptyList(), 5, rows) },
            )) {
                val outcome = CompletableDeferred<Throwable?>()
                val op = launch(Dispatchers.Default) {
                    currentCoroutineContext().cancel()
                    outcome.complete(runCatching { call() }.exceptionOrNull())
                }
                withTimeout(5_000) { op.join() }
                assertTrue(outcome.await() is CancellationException)
            }
            assertEquals("a payment was sent", 0, nativeCalls.get())
        }
    }
}
