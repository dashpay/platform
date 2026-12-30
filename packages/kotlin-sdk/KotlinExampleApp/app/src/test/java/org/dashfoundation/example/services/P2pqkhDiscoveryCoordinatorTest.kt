package org.dashfoundation.example.services

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.wallet.P2pqkhDiscovery
import org.dashfoundation.dashsdk.wallet.P2pqkhDiscoveryEnd
import org.dashfoundation.example.util.toHex
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * When [P2pqkhDiscoveryCoordinator] asks for a search and what it keeps of
 * the answer. A fake search (a [CompletableDeferred] per call, resolved by
 * the test) stands in for `PlatformWalletManager.discoverP2pqkhAddresses`.
 */
@OptIn(ExperimentalCoroutinesApi::class)
class P2pqkhDiscoveryCoordinatorTest {

    private val walletA = "aa".repeat(32)
    private val walletB = "bb".repeat(32)
    private val complete = P2pqkhDiscovery(P2pqkhDiscoveryEnd.COMPLETE, derived = 20, passes = 2, showsEveryCredit = true)

    /** One call of the search: who asked, for which wallet, and its answer. */
    private class Call(val manager: String, val walletIdHex: String) {
        val answer = CompletableDeferred<P2pqkhDiscovery>()
        var cancelled = false
    }

    private class Fixture(scope: TestScope) {
        val calls = mutableListOf<Call>()
        val coordinator = P2pqkhDiscoveryCoordinator<String>(scope.backgroundScope) { manager, walletId ->
            val call = Call(manager, walletId.toHex()).also(calls::add)
            try {
                call.answer.await()
            } catch (e: kotlinx.coroutines.CancellationException) {
                call.cancelled = true
                throw e
            }
        }

        fun state(walletIdHex: String) = coordinator.searches.value[walletIdHex]
    }

    @Test
    fun shouldSearchEachLoadedWalletOnceAndKeepHowItEnded() = runTest {
        val fixture = Fixture(this)

        fixture.coordinator.searchLoadedWallets("testnet", setOf(walletA, walletB))
        runCurrent()

        // One search at a time: the second waits for the first.
        assertEquals(listOf(walletA), fixture.calls.map { it.walletIdHex })
        assertEquals(P2pqkhSearch.Running, fixture.state(walletA))
        assertEquals(P2pqkhSearch.Running, fixture.state(walletB))

        fixture.calls[0].answer.complete(complete)
        runCurrent()
        assertEquals(P2pqkhSearch.Ended(complete), fixture.state(walletA))
        assertEquals(listOf(walletA, walletB), fixture.calls.map { it.walletIdHex })

        val stopped = P2pqkhDiscovery(P2pqkhDiscoveryEnd.STOPPED, derived = 0, passes = 0, showsEveryCredit = false)
        fixture.calls[1].answer.complete(stopped)
        runCurrent()
        assertEquals(P2pqkhSearch.Ended(stopped), fixture.state(walletB))

        // The same set again, as after every change of the wallet list: no
        // new search, also not for the one that did not complete.
        fixture.coordinator.searchLoadedWallets("testnet", setOf(walletA, walletB))
        runCurrent()
        assertEquals(2, fixture.calls.size)
    }

    @Test
    fun shouldSearchAWalletCreatedOrRestoredLater() = runTest {
        val fixture = Fixture(this)
        fixture.coordinator.searchLoadedWallets("testnet", setOf(walletA))
        runCurrent()
        fixture.calls[0].answer.complete(complete)
        runCurrent()

        fixture.coordinator.searchLoadedWallets("testnet", setOf(walletA, walletB))
        runCurrent()

        assertEquals(listOf(walletA, walletB), fixture.calls.map { it.walletIdHex })
        assertEquals(P2pqkhSearch.Ended(complete), fixture.state(walletA))
        assertEquals(P2pqkhSearch.Running, fixture.state(walletB))
    }

    @Test
    fun shouldKeepTheReasonOfASearchThatFailedAndLeaveTheOthersRunning() = runTest {
        val fixture = Fixture(this)
        fixture.coordinator.searchLoadedWallets("testnet", setOf(walletA, walletB))
        runCurrent()

        fixture.calls[0].answer.completeExceptionally(IllegalStateException("the recovery phrase could not be read"))
        runCurrent()

        assertEquals(P2pqkhSearch.Failed("the recovery phrase could not be read"), fixture.state(walletA))
        assertEquals(walletB, fixture.calls[1].walletIdHex)
        assertEquals(P2pqkhSearch.Running, fixture.state(walletB))
    }

    @Test
    fun shouldSearchAgainOnlyWhenAskedAndNotWhileOneRuns() = runTest {
        val fixture = Fixture(this)
        fixture.coordinator.searchLoadedWallets("testnet", setOf(walletA))
        runCurrent()

        // Asked while the first search runs: nothing new starts.
        fixture.coordinator.searchAgain("testnet", walletA)
        runCurrent()
        assertEquals(1, fixture.calls.size)

        val limit = P2pqkhDiscovery(P2pqkhDiscoveryEnd.PASS_LIMIT, derived = 40, passes = 64, showsEveryCredit = false)
        fixture.calls[0].answer.complete(limit)
        runCurrent()
        assertEquals(P2pqkhSearch.Ended(limit), fixture.state(walletA))

        // Upper case, as a route argument may carry it: the same wallet.
        fixture.coordinator.searchAgain("testnet", walletA.uppercase())
        runCurrent()
        assertEquals(2, fixture.calls.size)
        assertEquals(P2pqkhSearch.Running, fixture.state(walletA))

        fixture.calls[1].answer.complete(complete)
        runCurrent()
        assertEquals(P2pqkhSearch.Ended(complete), fixture.state(walletA))
    }

    @Test
    fun shouldStopTheSearchOfAWalletThatIsNoLongerLoaded() = runTest {
        val fixture = Fixture(this)
        fixture.coordinator.searchLoadedWallets("testnet", setOf(walletA, walletB))
        runCurrent()

        fixture.coordinator.searchLoadedWallets("testnet", setOf(walletB))
        runCurrent()

        assertTrue(fixture.calls[0].cancelled)
        assertFalse(walletA in fixture.coordinator.searches.value)
        // The next one takes its turn.
        assertEquals(walletB, fixture.calls[1].walletIdHex)
        assertFalse(fixture.calls[1].cancelled)
    }

    @Test
    fun shouldStopEverySearchWhenAnotherManagerTakesOver() = runTest {
        val fixture = Fixture(this)
        fixture.coordinator.searchLoadedWallets("testnet", setOf(walletA, walletB))
        runCurrent()

        // A network switch: the same wallet ids may load on the new manager.
        fixture.coordinator.searchLoadedWallets("devnet", setOf(walletA))
        runCurrent()

        assertTrue(fixture.calls[0].cancelled)
        assertEquals(setOf(walletA), fixture.coordinator.searches.value.keys)
        assertEquals("devnet" to walletA, fixture.calls.last().let { it.manager to it.walletIdHex })
        assertEquals(P2pqkhSearch.Running, fixture.state(walletA))

        // What the old manager's search says after that is not kept.
        fixture.calls[0].answer.complete(complete)
        runCurrent()
        assertEquals(P2pqkhSearch.Running, fixture.state(walletA))

        fixture.coordinator.searchLoadedWallets("devnet", emptySet())
        runCurrent()
        assertTrue(fixture.calls.last().cancelled)
        assertTrue(fixture.coordinator.searches.value.isEmpty())
    }

    @Test
    fun shouldRunNoSearchInTheBackgroundAndGoOnWhenTheAppReturns() = runTest {
        val fixture = Fixture(this)
        fixture.coordinator.searchLoadedWallets("testnet", setOf(walletA, walletB))
        runCurrent()

        fixture.coordinator.setInBackground(true)
        runCurrent()
        assertTrue(fixture.calls[0].cancelled)
        assertEquals("the one that waited does not start", 1, fixture.calls.size)

        // A wallet that loads meanwhile waits too, and asking again starts nothing.
        val walletC = "cc".repeat(32)
        fixture.coordinator.searchLoadedWallets("testnet", setOf(walletA, walletB, walletC))
        fixture.coordinator.searchAgain("testnet", walletA)
        runCurrent()
        assertEquals(1, fixture.calls.size)
        assertEquals(P2pqkhSearch.Running, fixture.state(walletC))

        fixture.coordinator.setInBackground(false)
        repeat(3) {
            runCurrent()
            fixture.calls.last().answer.complete(complete)
        }
        runCurrent()
        assertEquals(listOf(walletA, walletB, walletC), fixture.calls.drop(1).map { it.walletIdHex }.sorted())
        assertEquals(P2pqkhSearch.Ended(complete), fixture.state(walletA))
        assertEquals(P2pqkhSearch.Ended(complete), fixture.state(walletC))

        // A finished search is not repeated by the next trip to the background.
        fixture.coordinator.setInBackground(true)
        fixture.coordinator.setInBackground(false)
        runCurrent()
        assertEquals(4, fixture.calls.size)
    }

    @Test
    fun shouldSearchAFailedWalletOnceMoreAfterABalancePassSucceededForIt() = runTest {
        val fixture = Fixture(this)
        fun fail(call: Int) {
            fixture.calls[call].answer.completeExceptionally(IllegalStateException("the proof could not be verified"))
            runCurrent()
        }
        fun pass(manager: String, vararg wallets: String) {
            fixture.coordinator.balancePassSucceeded(manager, wallets.toSet())
            runCurrent()
        }
        fixture.coordinator.searchLoadedWallets("testnet", setOf(walletA, walletB))
        runCurrent()
        fail(0)
        fixture.calls[1].answer.complete(complete)
        runCurrent()

        pass("testnet", walletB)
        pass("devnet", walletA)
        assertEquals("no pass of this manager succeeded for the failed one", 2, fixture.calls.size)

        pass("testnet", walletA.uppercase(), walletB)
        assertEquals(listOf(walletA, walletB, walletA), fixture.calls.map { it.walletIdHex })
        fail(2)
        // Every later pass, until a search is asked for.
        pass("testnet", walletA, walletB)
        assertEquals("one retry, not a loop", 3, fixture.calls.size)

        fixture.coordinator.searchAgain("testnet", walletA)
        runCurrent()
        fail(3)
        pass("testnet", walletA)
        assertEquals(5, fixture.calls.size)
    }

    @Test
    fun shouldForgetAWalletRemovedWhileTheAppIsInTheBackground() = runTest {
        val fixture = Fixture(this)
        fixture.coordinator.searchLoadedWallets("testnet", setOf(walletA))
        runCurrent()
        fixture.coordinator.setInBackground(true)
        fixture.coordinator.searchLoadedWallets("testnet", emptySet())
        fixture.coordinator.setInBackground(false)
        runCurrent()
        assertEquals(1, fixture.calls.size)
        assertTrue(fixture.coordinator.searches.value.isEmpty())
    }
}
