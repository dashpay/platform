package org.dashfoundation.example.ui.contracts.feeshares

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Before
import org.junit.Test

@OptIn(ExperimentalCoroutinesApi::class)
class ContractFeeSharesViewModelTest {
    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    @After
    fun tearDown() = Dispatchers.resetMain()

    /** Who a request was sent as stays with it while it is pending and after it failed. */
    @Test
    fun `should keep the identity a request was sent as until the next request`() {
        val writes = ContractFeeSharesViewModel()
        val answer = CompletableDeferred<FeeShareOutcome>()

        writes.send(FeeShareRequest.WithdrawOffer, "second identity") { answer.await() }
        assertEquals("second identity", writes.sentAs)

        // Another identity can not send while it is pending, and does not take its place.
        writes.send(FeeShareRequest.Claim, "first identity") { error("must not be sent") }
        assertEquals("second identity", writes.sentAs)
        assertEquals(FeeShareRequest.WithdrawOffer, writes.sending)

        answer.completeExceptionally(IllegalStateException("no answer"))
        assertNull(writes.sending)
        assertNotNull(writes.errorText)
        assertEquals("second identity", writes.sentAs)
        assertEquals(1, writes.writesEnded)

        writes.send(FeeShareRequest.Claim, "first identity") { error("refused") }
        assertEquals("first identity", writes.sentAs)
    }
}
