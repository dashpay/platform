package org.dashfoundation.example.ui.wallet

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import kotlinx.coroutines.withContext
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.wallet.PendingOperation
import org.dashfoundation.dashsdk.wallet.PendingOperationStatus
import org.dashfoundation.dashsdk.wallet.PendingOperationStoreStatus
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

/**
 * [PendingOperationsViewModel]. The lambdas stand in for the wallet manager's calls; no
 * native library is loaded.
 */
@OptIn(ExperimentalCoroutinesApi::class)
class PendingOperationsViewModelTest {

    private val dispatcher = StandardTestDispatcher()

    @Before
    fun setMain() {
        Dispatchers.setMain(dispatcher)
    }

    @After
    fun resetMain() {
        Dispatchers.resetMain()
    }

    /** A manager's calls: what they return can be changed between reads. */
    private class Calls(
        var rows: List<PendingOperation> = emptyList(),
        var store: PendingOperationStoreStatus = PendingOperationStoreStatus.IN_MEMORY,
    ) {
        var storeFailure: Exception? = null
        var listFailure: Exception? = null
        var abandonFailure: Exception? = null
        var reads = 0
        val abandoned = ArrayList<ByteArray>()

        val access = PendingOperationsAccess(
            storeStatus = { storeFailure?.let { throw it } ?: store },
            operations = {
                reads++
                listFailure?.let { throw it } ?: rows
            },
            abandon = { id ->
                abandoned.add(id)
                abandonFailure?.let { throw it }
            },
        )
    }

    @Test
    fun shouldShowTheRowsAndTheStoreRustReturned() = runTest(dispatcher) {
        val model = PendingOperationsViewModel()
        val calls = Calls(rows = listOf(operation(id = 1), operation(id = 2)))
        assertNull("nothing is shown as read before the first read", model.state.operations)
        assertNull(model.state.storeStatus)

        model.load(Any(), calls.access)
        advanceUntilIdle()

        assertEquals(calls.rows, model.state.operations)
        assertEquals(PendingOperationStoreStatus.IN_MEMORY, model.state.storeStatus)
        assertNull(model.state.loadError)
        assertFalse(model.state.refreshing)
    }

    @Test
    fun shouldShowAnEmptyListAsReadNotAsUnread() = runTest(dispatcher) {
        val model = PendingOperationsViewModel()

        model.load(Any(), Calls().access)
        advanceUntilIdle()

        assertEquals(emptyList<PendingOperation>(), model.state.operations)
    }

    @Test
    fun shouldShowNoRowsWhenTheListCannotBeRead() = runTest(dispatcher) {
        val model = PendingOperationsViewModel()
        val manager = Any()
        val calls = Calls(rows = listOf(operation()), store = PendingOperationStoreStatus.DATABASE)
        model.load(manager, calls.access)
        advanceUntilIdle()

        calls.listFailure = DashSdkError.PlatformWallet.PendingOperationStore("store failed: SQLiteFullException")
        model.load(manager, calls.access)
        advanceUntilIdle()

        // Rows read before the failure are not shown as current.
        assertNull(model.state.operations)
        assertEquals("store failed: SQLiteFullException", model.state.loadError)
        assertEquals(PendingOperationStoreStatus.DATABASE, model.state.storeStatus)

        calls.listFailure = null
        model.load(manager, calls.access)
        advanceUntilIdle()
        assertEquals(calls.rows, model.state.operations)
        assertNull(model.state.loadError)
    }

    @Test
    fun shouldNotReadTheRowsWhenTheStoreStatusCannotBeRead() = runTest(dispatcher) {
        val model = PendingOperationsViewModel()
        val calls = Calls(rows = listOf(operation()))
        calls.storeFailure = IllegalStateException("PlatformWalletManager is closed")

        model.load(Any(), calls.access)
        advanceUntilIdle()

        assertNull(model.state.storeStatus)
        assertEquals("PlatformWalletManager is closed", model.state.loadError)
        assertEquals(0, calls.reads)
    }

    @Test
    fun shouldNotKeepShowingRowsReadBeforeTheStoreStatusFailed() = runTest(dispatcher) {
        val model = PendingOperationsViewModel()
        val manager = Any()
        val calls = Calls(rows = listOf(operation(canAbandon = true)))
        model.load(manager, calls.access)
        advanceUntilIdle()
        assertEquals(calls.rows, model.state.operations)

        calls.storeFailure = IllegalStateException("PlatformWalletManager is closed")
        model.load(manager, calls.access)
        advanceUntilIdle()

        assertNull("rows of an earlier read are not what the store holds now", model.state.operations)
        assertEquals("PlatformWalletManager is closed", model.state.loadError)
    }

    @Test
    fun shouldShowTheRefreshIndicatorOnlyForAReadTheUserAskedFor() = runTest(dispatcher) {
        val model = PendingOperationsViewModel()
        val manager = Any()
        val calls = Calls()

        model.load(manager, calls.access)
        assertFalse(model.state.refreshing)
        advanceUntilIdle()

        model.load(manager, calls.access, userAsked = true)
        assertTrue(model.state.refreshing)
        advanceUntilIdle()
        assertFalse(model.state.refreshing)
    }

    @Test
    fun shouldReadAgainAfterAGiveUpRustTook() = runTest(dispatcher) {
        val model = PendingOperationsViewModel()
        val manager = Any()
        val open = operation(id = 7, canAbandon = true)
        val calls = Calls(rows = listOf(open))
        model.load(manager, calls.access)
        advanceUntilIdle()

        // No event is promised for a give-up: the list is read again anyway.
        calls.rows = listOf(operation(id = 7, status = PendingOperationStatus.Abandoned, isOpen = false))
        model.abandon(manager, calls.access, open.id)
        advanceUntilIdle()

        assertEquals(1, calls.abandoned.size)
        assertArrayEquals(open.id, calls.abandoned[0])
        assertEquals(calls.rows, model.state.operations)
        assertNull(model.state.abandonError)
        assertEquals(2, calls.reads)
    }

    @Test
    fun shouldShowWhyAGiveUpWasRefusedAndStillReadAgain() = runTest(dispatcher) {
        val model = PendingOperationsViewModel()
        val manager = Any()
        val open = operation(id = 7, canAbandon = true)
        val calls = Calls(rows = listOf(open))
        model.load(manager, calls.access)
        advanceUntilIdle()

        // The operation settled while the confirmation was on screen.
        calls.abandonFailure = DashSdkError.PlatformWallet.PendingOperationNotAbandoned("it is no longer open")
        calls.rows = listOf(operation(id = 7, status = PendingOperationStatus.Landed(99), isOpen = false))
        model.abandon(manager, calls.access, open.id)
        advanceUntilIdle()

        assertEquals("it is no longer open", model.state.abandonError)
        assertEquals(calls.rows, model.state.operations)

        model.dismissAbandonError()
        assertNull(model.state.abandonError)
        assertEquals(calls.rows, model.state.operations)
    }

    @Test
    fun shouldFinishAGiveUpAndShowItsRefusalWhenAReadStartsMeanwhile() = runTest(dispatcher) {
        val model = PendingOperationsViewModel()
        val manager = Any()
        val open = operation(id = 7, canAbandon = true)
        val settled = listOf(operation(id = 7, status = PendingOperationStatus.Landed(99), isOpen = false))
        val answer = CompletableDeferred<Unit>()
        var giveUps = 0
        val access = PendingOperationsAccess(
            storeStatus = { PendingOperationStoreStatus.IN_MEMORY },
            operations = { settled },
            abandon = {
                giveUps++
                answer.await()
            },
        )

        // Asked for, and before it even starts the poll reads the list.
        model.abandon(manager, access, open.id)
        model.load(manager, access)
        advanceUntilIdle()
        assertEquals("a read does not cancel a give-up the user confirmed", 1, giveUps)
        assertTrue("the screen offers no other give-up while one runs", model.state.abandoning)

        // A second confirmation while the first runs starts nothing.
        model.abandon(manager, access, open.id)
        model.load(manager, access)
        advanceUntilIdle()
        assertEquals(1, giveUps)

        answer.completeExceptionally(
            DashSdkError.PlatformWallet.PendingOperationNotAbandoned("it is no longer open"),
        )
        advanceUntilIdle()

        assertEquals("it is no longer open", model.state.abandonError)
        assertEquals(settled, model.state.operations)
        assertFalse(model.state.abandoning)
    }

    @Test
    fun shouldDropAnAnswerThatArrivesAfterANewerReadStarted() = runTest(dispatcher) {
        val model = PendingOperationsViewModel()
        val manager = Any()
        val slow = CompletableDeferred<List<PendingOperation>>()
        val slowAccess = PendingOperationsAccess(
            storeStatus = { PendingOperationStoreStatus.IN_MEMORY },
            // A native read does not stop when its coroutine is cancelled: it still returns.
            operations = { withContext(NonCancellable) { slow.await() } },
            abandon = {},
        )
        val newer = Calls(rows = listOf(operation(id = 2)))

        model.load(manager, slowAccess)
        dispatcher.scheduler.runCurrent()
        model.load(manager, newer.access)
        advanceUntilIdle()
        slow.complete(listOf(operation(id = 1)))
        advanceUntilIdle()

        assertEquals(newer.rows, model.state.operations)
    }

    @Test
    fun shouldNotShowOneManagersRowsForAnother() = runTest(dispatcher) {
        val model = PendingOperationsViewModel()
        val testnet = Calls(rows = listOf(operation(id = 1)), store = PendingOperationStoreStatus.DATABASE)
        model.load(Any(), testnet.access)
        advanceUntilIdle()

        // A network switch replaced the manager; its read has not returned yet.
        val pending = CompletableDeferred<List<PendingOperation>>()
        model.load(
            Any(),
            PendingOperationsAccess(
                storeStatus = { PendingOperationStoreStatus.IN_MEMORY },
                operations = { pending.await() },
                abandon = {},
            ),
        )
        dispatcher.scheduler.runCurrent()

        assertNull(model.state.operations)
        assertNull(model.state.storeStatus)

        pending.complete(emptyList())
        advanceUntilIdle()
        assertEquals(emptyList<PendingOperation>(), model.state.operations)
        assertEquals(PendingOperationStoreStatus.IN_MEMORY, model.state.storeStatus)
    }

    @Test
    fun shouldSayThereIsNoManagerAndDropWhatItRead() = runTest(dispatcher) {
        val model = PendingOperationsViewModel()
        val manager = Any()
        val calls = Calls(rows = listOf(operation()))
        model.load(manager, calls.access)
        advanceUntilIdle()

        model.unavailable()

        assertNull(model.state.operations)
        assertNull(model.state.storeStatus)
        assertEquals("Wallet manager is not available.", model.state.loadError)

        // The same manager published again is read again, not taken as already shown.
        model.load(manager, calls.access)
        advanceUntilIdle()
        assertEquals(calls.rows, model.state.operations)
        assertNull(model.state.loadError)
    }
}
