package org.dashfoundation.example.ui.shielded

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.wallet.ShieldedSpendKind
import org.dashfoundation.dashsdk.wallet.ShieldedSpendPlan
import org.dashfoundation.example.testing.nativeWalletError
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** A plan is offered only for the very spend it was made for. */
@OptIn(ExperimentalCoroutinesApi::class)
class ShieldedPlanStateTest {
    private val state = ShieldedPlanState()
    private val request = ShieldedPlanRequest("ab", ShieldedSpendKind.Transfer, 100, 0)

    private fun plan(request: ShieldedPlanRequest) = ShieldedSpendPlan(
        kind = request.kind, coreFeePerByte = 0, amount = request.credits ?: 493,
        recipientAmount = request.credits ?: 493, fee = 7, totalInput = 500,
        totalDebited = (request.credits ?: 493) + 7, noteCount = 2, digest = ByteArray(32),
    )

    @Test
    fun `should offer a plan for its own request only`() = runTest {
        state.read(request, ::plan)
        assertEquals(7L, state.planFor(request)!!.fee)
        assertNull("another amount", state.planFor(request.copy(credits = 101)))
        assertNull("another address", state.planFor(request.copy(toCoreAddress = "yAddress")))
        assertNull("everything is not that amount", state.planFor(request.copy(credits = null)))
        assertNull(state.planFor(null))
    }

    @Test
    fun `should offer no plan while it is asked again`() = runTest(UnconfinedTestDispatcher()) {
        state.read(request, ::plan)
        val slow = CompletableDeferred<ShieldedSpendPlan>()
        val reading = launch { state.read(request) { slow.await() } }
        assertTrue(state.isPlanning)
        assertNull(state.planFor(request))
        slow.complete(plan(request))
        reading.join()
        assertFalse(state.isPlanning)
        assertEquals(2, state.planFor(request)!!.noteCount)
    }

    @Test
    fun `should show why there is no plan for its own request only`() = runTest {
        state.read(request) { throw nativeWalletError(78, "too many notes", PaymentDelivery.NOT_SENT) }
        assertNull(state.planFor(request))
        assertTrue(state.errorFor(request)!!.contains("too many notes"))
        assertNull(state.errorFor(request.copy(credits = 1)))
    }

    @Test
    fun `should drop the plan when asked to plan again`() = runTest {
        state.read(request, ::plan)
        state.refresh()
        assertNull(state.planFor(request))
        assertEquals(1, state.refreshes)
    }

    @Test
    fun `should leave no answer of a question that was cancelled`() = runTest(UnconfinedTestDispatcher()) {
        val reading = launch { state.read(request) { CompletableDeferred<ShieldedSpendPlan>().await() } }
        reading.cancel()
        reading.join()
        assertFalse(state.isPlanning)
        assertNull(state.planFor(request))
        assertNull(state.errorFor(request))
    }
}
