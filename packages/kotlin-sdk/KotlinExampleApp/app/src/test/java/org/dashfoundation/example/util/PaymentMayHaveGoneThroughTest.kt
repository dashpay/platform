package org.dashfoundation.example.util

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import org.dashfoundation.dashsdk.documents.DocumentEraseResultUnreadableException
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.example.testing.consensusRefusal
import org.dashfoundation.example.ui.contracts.submitDocumentTransaction
import org.dashfoundation.example.ui.tokens.TokenActionViewModel
import org.dashfoundation.example.ui.tokens.identityPurchaseNotice
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * [paymentMayHaveGoneThrough] reads the wallet's class before the error's
 * type, so Rust's prepared low-memory fallback (a `PlatformWallet.Generic`
 * classed MAYBE_SENT) offers no second payment.
 */
class PaymentMayHaveGoneThroughTest {

    @Test
    fun shouldTreatRustsPreparedFallbackAsMayHaveGoneThrough() {
        val fallback = preparedFallback()
        assertTrue(fallback is DashSdkError.PlatformWallet.Generic)
        assertEquals(PaymentDelivery.MAYBE_SENT, fallback.delivery)
        assertTrue(paymentMayHaveGoneThrough(fallback))
    }

    /**
     * The class decides whatever the type: a broadcast-unconfirmed type the
     * wallet classed NOT_SENT did not go through. Without a class the type
     * still counts, as some exports return it unclassed.
     */
    @Test
    fun shouldReadTheClassBeforeTheType() {
        val notSent = DashSdkError.fromNative(
            DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 20, "refused", 0, 0, NOT_SENT, false),
        )
        assertFalse(paymentMayHaveGoneThrough(notSent))
        assertTrue(
            paymentMayHaveGoneThrough(
                DashSdkError.PlatformWallet.TransactionBroadcastUnconfirmed("no class"),
            ),
        )
        assertFalse(paymentMayHaveGoneThrough(DashSdkError.PlatformWallet.Generic(6, "no class")))
    }

    /** Direct Purchase holds the form on the fallback instead of re-enabling Buy. */
    @Test
    fun shouldHoldAnIdentityPurchaseOnThePreparedFallback() = runTest {
        val notice = identityPurchaseNotice("5 TKN", 100uL) { throw preparedFallback() }
        assertEquals("Purchase may have gone through", notice.title)
    }

    /**
     * The shared document submit always ends (the spinner stops, Back works),
     * and holds the form after a failure that may have gone through: the
     * prepared fallback, and an erase whose outcome could not be decoded.
     */
    @Test
    fun shouldEndADocumentSubmitAndHoldItAfterAPossibleSend() = runTest {
        for ((failure, expectHeld) in listOf(
            preparedFallback() to true,
            DocumentEraseResultUnreadableException(IllegalStateException("bad json")) to true,
            IllegalStateException("Wallet not loaded") to false,
        )) {
            var busy = false
            var held = false
            var shown: String? = null
            submitDocumentTransaction(
                begin = { busy = true },
                end = { busy = false },
                hold = { held = true },
                fail = { shown = it },
                scope = this,
            ) { throw failure }
            testScheduler.advanceUntilIdle()
            assertEquals(false, busy)
            assertEquals(expectHeld, held)
            assertEquals(expectHeld, shown!!.contains("may have gone through"))
        }
    }

    /** Platform's refusal names its rule on a document change, held or not. */
    @Test
    fun shouldShowTheConsensusCodeOfARefusedDocumentChange() = runTest {
        for (delivery in listOf(PaymentDelivery.MAYBE_SENT, PaymentDelivery.NOT_SENT)) {
            var held = false
            var shown = ""
            submitDocumentTransaction(
                begin = {},
                end = {},
                hold = { held = true },
                fail = { shown = it },
                scope = this,
            ) { throw consensusRefusal("status is not yours to set", 40156, delivery) }
            testScheduler.advanceUntilIdle()
            val maySend = delivery == PaymentDelivery.MAYBE_SENT
            assertEquals(maySend, held)
            assertTrue(shown, shown.startsWith("status is not yours to set\n\nConsensus error code: 40156"))
            assertEquals(maySend, shown.contains("It may have gone through."))
        }
    }

    /** A token action form offers no second submit after the prepared fallback. */
    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun shouldHoldATokenActionAfterThePreparedFallback() {
        val dispatcher = StandardTestDispatcher()
        Dispatchers.setMain(dispatcher)
        try {
            runTest(dispatcher) {
                val form = TokenActionViewModel()
                var submits = 0
                form.submit {
                    submits++
                    throw preparedFallback()
                }
                advanceUntilIdle()
                assertTrue(form.held)
                form.submit { submits++ }
                advanceUntilIdle()
                assertEquals(1, submits)
            }
        } finally {
            Dispatchers.resetMain()
        }
    }

    companion object {
        // `PlatformWalletFFIPaymentDelivery` discriminants.
        private const val NOT_SENT = 1
        private const val MAYBE_SENT = 2

        /** Rust's prepared handback failure (`ErrorSerialization`, MAYBE_SENT, not retryable). */
        fun preparedFallback(): DashSdkError = DashSdkError.fromNative(
            DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 4, "handback", 0, 0, MAYBE_SENT, false),
        )
    }
}
