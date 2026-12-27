package org.dashfoundation.example.ui.contracts

import androidx.lifecycle.SavedStateHandle
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.example.testing.broadcastUnconfirmed
import org.dashfoundation.example.testing.nativeWalletError
import org.dashfoundation.example.ui.contracts.ContractRegistrationViewModel.Outcome
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

/**
 * A registration that may have landed is never offered again from the same screen: every
 * registration makes, and pays for, a new contract.
 */
@OptIn(ExperimentalCoroutinesApi::class)
class ContractRegistrationViewModelTest {

    private val dispatcher = StandardTestDispatcher()
    private var sent = 0

    @Before
    fun setMain() {
        Dispatchers.setMain(dispatcher)
    }

    @After
    fun resetMain() {
        Dispatchers.resetMain()
    }

    private fun ContractRegistrationViewModel.send(answer: suspend () -> ByteArray) = submit {
        sent++
        answer()
    }

    @Test
    fun shouldHoldRegisterAfterAnUnconfirmedBroadcast() = runTest(dispatcher) {
        val state = ContractRegistrationViewModel(SavedStateHandle())
        state.send { throw broadcastUnconfirmed("state transition outcome is unconfirmed") }
        advanceUntilIdle()

        // The SDK adds its own "do NOT retry" to the native text
        val outcome = state.outcome as Outcome.Unconfirmed
        assertTrue(outcome.message.startsWith("state transition outcome is unconfirmed"))
        assertTrue(state.isHeld)
        assertFalse(state.canSubmit)

        // Closing the alert does not release the hold, and another tap sends nothing
        state.dismissOutcome()
        state.send { ByteArray(32) }
        advanceUntilIdle()
        assertEquals(1, sent)
        assertNull(state.outcome)
        assertFalse(state.canSubmit)
    }

    @Test
    fun shouldOfferRegisterAgainWhenNothingWasSent() = runTest(dispatcher) {
        val state = ContractRegistrationViewModel(SavedStateHandle())
        state.send { throw nativeWalletError(6, "Failed to build contract", PaymentDelivery.NOT_SENT) }
        advanceUntilIdle()
        assertEquals(Outcome.Failed("Failed to build contract"), state.outcome)
        assertTrue(state.canSubmit)

        state.send { ByteArray(32) { 1 } }
        advanceUntilIdle()
        assertEquals(Outcome.Registered("01".repeat(32)), state.outcome)
        assertEquals(2, sent)
    }

    @Test
    fun shouldSendOneRegistrationAtATime() = runTest(dispatcher) {
        val state = ContractRegistrationViewModel(SavedStateHandle())
        val answer = CompletableDeferred<ByteArray>()
        state.send { answer.await() }
        state.send { ByteArray(32) }
        advanceUntilIdle()
        assertTrue(state.isSubmitting)
        assertEquals(1, sent)

        answer.complete(ByteArray(32))
        advanceUntilIdle()
        assertFalse(state.isSubmitting)
    }

    /** The form is restored filled in, so Register must not be on again beside it. */
    @Test
    fun shouldComeBackHeldWhenTheProcessDiedDuringTheSendOrAfterAnUnconfirmedOne() = runTest(dispatcher) {
        val duringSend = SavedStateHandle()
        ContractRegistrationViewModel(duringSend).send { CompletableDeferred<ByteArray>().await() }
        advanceUntilIdle()
        assertTrue(ContractRegistrationViewModel(duringSend).isHeld)

        val unconfirmed = SavedStateHandle()
        ContractRegistrationViewModel(unconfirmed).send { throw broadcastUnconfirmed("unconfirmed") }
        advanceUntilIdle()
        assertTrue(ContractRegistrationViewModel(unconfirmed).isHeld)

        val refused = SavedStateHandle()
        ContractRegistrationViewModel(refused).send {
            throw nativeWalletError(6, "refused", PaymentDelivery.NOT_SENT)
        }
        advanceUntilIdle()
        assertFalse(ContractRegistrationViewModel(refused).isHeld)
    }

    /** The filled form behind the alert must not be offered again as a new registration. */
    @Test
    fun shouldShowTheSuccessAgainWhenTheProcessDiedBeforeItWasDismissed() = runTest(dispatcher) {
        val saved = SavedStateHandle()
        ContractRegistrationViewModel(saved).send { ByteArray(32) { 1 } }
        advanceUntilIdle()

        val restored = ContractRegistrationViewModel(saved)
        assertEquals(Outcome.Registered("01".repeat(32)), restored.outcome)
        assertFalse(restored.canSubmit)
        restored.send { ByteArray(32) }
        advanceUntilIdle()
        assertEquals(1, sent)

        restored.dismissOutcome()
        assertNull(ContractRegistrationViewModel(saved).outcome)
    }
}
