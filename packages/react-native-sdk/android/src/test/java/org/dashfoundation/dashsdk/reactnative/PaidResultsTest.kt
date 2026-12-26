package org.dashfoundation.dashsdk.reactnative

import java.security.GeneralSecurityException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.cancel
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.wallet.KeyExchangeRequestOutcome
import org.junit.Assert.assertEquals
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * What the caller of a paying call gets once that call returned: its outcome,
 * whatever happens while the result is read or closed. Each case settles a
 * promise as the module does ([launchSettlingOnce]).
 */
class PaidResultsTest {

    /** What a promise was settled with. */
    private class Settled : PromiseTarget {
        var value: Any? = NOTHING
        var error: Throwable? = null

        override fun resolve(value: Any?) {
            this.value = value
        }

        override fun reject(error: Throwable) {
            this.error = error
        }
    }

    /** A result of the SDK, whose close and whose outcome can fail. */
    private class FakeResult(
        private val outcome: KeyExchangeRequestOutcome = KeyExchangeRequestOutcome.SENT,
        private val unreadable: Throwable? = null,
        private val closeFailure: Throwable? = null,
    ) : AutoCloseable {
        var closes = 0

        fun outcome(): KeyExchangeRequestOutcome = unreadable?.let { throw it } ?: outcome

        override fun close() {
            closes++
            closeFailure?.let { throw it }
        }
    }

    private val reports = mutableListOf<Throwable>()
    private val report: (String, Throwable) -> Unit = { _, error -> reports += error }

    private fun settled(block: suspend () -> Any?): Settled = Settled().also {
        CoroutineScope(SupervisorJob() + Dispatchers.Unconfined).launchSettlingOnce(it, report, block)
    }

    private fun send(result: FakeResult) = settled {
        takingPaidResult(result, "The contact request", report) {
            DashPayMarshal.keyExchangeRequestOutcome(it.outcome())
        }
    }

    /** First requests and rotations are the same call: a rotation can end either way too. */
    @Test
    fun shouldGiveTheOutcomeOfASendWhoseResultCannotBeClosed() {
        for (closeFailure in listOf(IllegalStateException("closed twice"), OutOfMemoryError("heap"))) {
            for ((outcome, word) in listOf(
                KeyExchangeRequestOutcome.SENT to "sent",
                KeyExchangeRequestOutcome.ALREADY_SENT to "alreadySent",
            )) {
                reports.clear()
                val result = FakeResult(outcome, closeFailure = closeFailure)

                val settled = send(result)

                assertEquals(word, settled.value)
                assertEquals(null, settled.error)
                assertEquals(1, result.closes)
                assertEquals(listOf(closeFailure), reports)
            }
        }
    }

    @Test
    fun shouldResolveAnAcceptWhoseResultOrRequestCannotBeClosed() {
        val resultFailure = OutOfMemoryError("the contact")
        val requestFailure = IllegalStateException("the request")
        val request = FakeResult(closeFailure = requestFailure)
        val contact = FakeResult(closeFailure = resultFailure)

        val settled = settled { payingWith(request, report) { takingPaidResult(contact, "The reply", report) { null } } }

        assertEquals(null, settled.value)
        assertEquals(null, settled.error)
        assertEquals(listOf(resultFailure, requestFailure), reports)
        assertEquals(1, request.closes)
        assertEquals(1, contact.closes)
    }

    /** The class of code 18 as `maybeSent`: never one without a class. */
    @Test
    fun shouldSayThatASendMayHaveBeenSentWhenItsOutcomeCannotBeRead() {
        for (unreadable in listOf(IllegalStateException("unknown outcome"), OutOfMemoryError("heap"))) {
            val result = FakeResult(unreadable = unreadable, closeFailure = IllegalStateException("closed twice"))

            val info = ErrorInfo.of(checkNotNull(send(result).error))

            assertEquals("wallet", info.domain)
            assertEquals(18, info.code)
            assertEquals("maybeSent", info.delivery)
            assertEquals(false, info.retryable)
            assertTrue(info.message, info.message.startsWith("The contact request may have been sent"))
            assertEquals(1, result.closes)
        }
    }

    /** A log that fails must not turn a sent request into an error either. */
    @Test
    fun shouldGiveTheOutcomeWhenTheFailedCloseCannotBeReported() {
        val settled = settled {
            takingPaidResult(
                FakeResult(closeFailure = OutOfMemoryError("heap")),
                "The contact request",
                report = { _, _ -> throw OutOfMemoryError("the log") },
            ) { DashPayMarshal.keyExchangeRequestOutcome(it.outcome()) }
        }

        assertEquals("sent", settled.value)
        assertEquals(null, settled.error)
    }

    /** What the paying call itself throws keeps Rust's class, whatever the request's close does. */
    @Test
    fun shouldPassOnWhatThePayingCallThrew() {
        val refusal = DashSdkError.fromNative(
            DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 71, "another one", 0, 0, 1, false),
        )

        val settled = settled {
            payingWith(FakeResult(closeFailure = IllegalStateException("closed twice")), report) { throw refusal }
        }

        assertSame(refusal, settled.error)
        assertEquals("notSent", ErrorInfo.of(refusal).delivery)
    }

    // ── Before and after the payment starts ────────────────────────────

    private fun wallet(code: Int, delivery: Int) = DashSdkError.fromNative(
        DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + code, "wallet says why", 0, 0, delivery, false),
    )

    private fun rejection(block: suspend (onPaying: () -> Unit) -> Any?): ErrorInfo =
        ErrorInfo.of(checkNotNull(settled { classingByPayment(block) }.error))

    /** A bad id, a closed manager, a store that is missing, or a read of the wallet, whatever class Rust gives that. */
    @Test
    fun shouldSayThatNothingWasSentForWhatFailsBeforeThePayment() {
        for ((failure, domain, code) in listOf(
            Triple(BridgeException("args.senderId is not hex"), "bridge", null),
            Triple(IllegalStateException("PlatformWalletManager is closed"), "bridge", null),
            Triple(GeneralSecurityException("no store"), "keystore", null),
            Triple(wallet(6, MAYBE_SENT), "wallet", 6),
            Triple(wallet(6, UNKNOWN), "wallet", 6),
        )) {
            val info = rejection { throw failure }

            assertEquals(domain, info.domain)
            assertEquals(code, info.code)
            assertEquals(failure.message, info.message)
            assertEquals("notSent", info.delivery)
        }
    }

    @Test
    fun shouldSayThatItMayHaveBeenSentForWhatFailsWithNoClassFromThePaymentOn() {
        for (failure in listOf(IllegalStateException("a panic"), OutOfMemoryError("heap"), wallet(6, UNKNOWN))) {
            val info = rejection { onPaying ->
                onPaying()
                throw failure
            }

            assertEquals("maybeSent", info.delivery)
        }
    }

    @Test
    fun shouldKeepTheClassOfTheWalletFromThePaymentOn() {
        for ((delivery, name) in listOf(NOT_SENT to "notSent", MAYBE_SENT to "maybeSent")) {
            val info = rejection { onPaying ->
                onPaying()
                throw wallet(71, delivery)
            }

            assertEquals(71, info.code)
            assertEquals(name, info.delivery)
        }
    }

    /** The app is torn down while the SDK pays: the call is cancelled, and the payment may still go out. */
    @Test
    fun shouldSayThatItMayHaveBeenSentWhenTheCallIsCancelledWhileItPays() {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
        val settled = Settled()
        scope.launchSettlingOnce(settled, report) {
            classingByPayment { onPaying ->
                onPaying()
                awaitCancellation()
            }
        }

        scope.cancel()

        assertEquals("maybeSent", ErrorInfo.of(checkNotNull(settled.error)).delivery)
    }

    @Test
    fun shouldGiveTheResultOfACallThatPaid() {
        val settled = settled {
            classingByPayment { onPaying ->
                onPaying()
                "sent"
            }
        }

        assertEquals("sent", settled.value)
        assertEquals(null, settled.error)
    }

    private companion object {
        val NOTHING = Any()

        // `PlatformWalletFFIPaymentDelivery` discriminants.
        const val NOT_SENT = 1
        const val MAYBE_SENT = 2
        const val UNKNOWN = 4
    }
}
