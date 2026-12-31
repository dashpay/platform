package org.dashfoundation.dashsdk.wallet

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.cancel
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import kotlin.time.Duration.Companion.seconds

/**
 * The search for a wallet's P2PQKH addresses as Kotlin reads and ends it:
 * the JSON `P2pqkhNative.discover` returns, the numbers of Rust's
 * `P2pqkhDiscoveryEndFFI`, and the stop sent when the caller is cancelled or
 * the manager closes. Real dispatchers for the stop: it runs on another
 * thread than the blocked search.
 */
@OptIn(ExperimentalCoroutinesApi::class)
@RunWith(RobolectricTestRunner::class)
class P2pqkhDiscoveryTest {

    @Test
    fun shouldDecodeWhatASearchDidAndHowItEnded() {
        // The text `should_name_the_discovery_fields_kotlin_reads_and_number_its_end`
        // pins on the Rust side.
        val complete = P2pqkhCodec.discovery("""{"end":1,"derived":32,"passes":3,"showsEveryCredit":true}""")
        assertEquals(
            P2pqkhDiscovery(P2pqkhDiscoveryEnd.COMPLETE, derived = 32, passes = 3, showsEveryCredit = true),
            complete,
        )
        assertTrue(complete.isComplete)

        val stopped = P2pqkhCodec.discovery("""{"end":5,"derived":0,"passes":0,"showsEveryCredit":false}""")
        assertEquals(
            P2pqkhDiscovery(P2pqkhDiscoveryEnd.STOPPED, derived = 0, passes = 0, showsEveryCredit = false),
            stopped,
        )
        assertFalse(stopped.isComplete)

        // Not complete, and still no credit can be missing: both are Rust's
        // answers, and neither is worked out from the other here.
        val noSuchAddresses = P2pqkhCodec.discovery("""{"end":2,"derived":20,"passes":0,"showsEveryCredit":true}""")
        assertEquals(P2pqkhDiscoveryEnd.NETWORK_WITHOUT_ADDRESS_TYPE, noSuchAddresses.end)
        assertFalse(noSuchAddresses.isComplete)
        assertTrue(noSuchAddresses.showsEveryCredit)

        // More addresses than an Int holds stay a Long.
        assertEquals(5_000_000_000L, P2pqkhCodec.discovery("""{"end":4,"derived":5000000000,"passes":64}""").derived)
    }

    /**
     * Only a JSON `true` says that the balance shows every credit. An older
     * native library sends no such field, and a field of another type was
     * not read: neither may show a balance as whole.
     */
    @Test
    fun shouldReadAMissingOrUnreadableShowsEveryCreditAsFalse() {
        for (field in listOf(
            "",
            ""","showsEveryCredit":false""",
            ""","showsEveryCredit":null""",
            ""","showsEveryCredit":"true"""",
            ""","showsEveryCredit":1""",
            ""","showsEveryCredit":{}""",
            ""","showseverycredit":true""",
            ""","shows_every_credit":true""",
        )) {
            val discovery = P2pqkhCodec.discovery("""{"end":1,"derived":0,"passes":1$field}""")
            assertFalse(field, discovery.showsEveryCredit)
            // How the search ended is read all the same.
            assertTrue(field, discovery.isComplete)
        }
        assertTrue(P2pqkhCodec.discovery("""{"end":1,"derived":0,"passes":1,"showsEveryCredit":true}""").showsEveryCredit)
    }

    @Test
    fun shouldRefuseASearchResultWithAFieldMissing() {
        for (json in listOf("""{"derived":1,"passes":1}""", """{"end":1,"passes":1}""", """{"end":1,"derived":1}""")) {
            assertTrue(json, runCatching { P2pqkhCodec.discovery(json) }.isFailure)
        }
    }

    @Test
    fun shouldReadEveryNumberOfTheEndAndOnlyOneAsComplete() {
        val numbered = listOf(
            0 to P2pqkhDiscoveryEnd.NOT_ENDED,
            1 to P2pqkhDiscoveryEnd.COMPLETE,
            2 to P2pqkhDiscoveryEnd.NETWORK_WITHOUT_ADDRESS_TYPE,
            3 to P2pqkhDiscoveryEnd.UNRESOLVED,
            4 to P2pqkhDiscoveryEnd.PASS_LIMIT,
            5 to P2pqkhDiscoveryEnd.STOPPED,
            6 to P2pqkhDiscoveryEnd.SYNC_CLOSED,
        )
        // Every end Kotlin has is one of Rust's seven, under its number.
        assertEquals(P2pqkhDiscoveryEnd.entries, numbered.map { it.second })
        for ((raw, end) in numbered) {
            assertEquals(end, P2pqkhDiscoveryEnd.fromRaw(raw))
            assertEquals(raw, end.raw)
            assertTrue(P2pqkhDiscoveryEnd.isKnownRaw(raw))
            val discovery = P2pqkhCodec.discovery("""{"end":$raw,"derived":1,"passes":1}""")
            assertEquals(end, discovery.end)
            assertEquals("end $raw", raw == 1, discovery.isComplete)
        }
    }

    @Test
    fun shouldNeverReadAnUnknownEndAsComplete() {
        for (raw in listOf(7, 8, 255, -1, Int.MAX_VALUE, Int.MIN_VALUE)) {
            assertFalse(P2pqkhDiscoveryEnd.isKnownRaw(raw))
            assertEquals(P2pqkhDiscoveryEnd.NOT_ENDED, P2pqkhDiscoveryEnd.fromRaw(raw))
            val discovery = P2pqkhCodec.discovery("""{"end":$raw,"derived":0,"passes":0,"showsEveryCredit":true}""")
            assertFalse(discovery.isComplete)
            assertFalse("an end Kotlin cannot read vouches for no balance", discovery.showsEveryCredit)
        }
        // A number past an Int, as a u32 can be.
        assertFalse(P2pqkhCodec.discovery("""{"end":4294967297,"derived":0,"passes":0}""").isComplete)
    }

    @Test
    fun shouldReturnTheResultOfASearchNobodyCancelsAndSendNoStop() = runBlocking {
        val stops = AtomicInteger()
        val found = withContext(Dispatchers.IO) {
            stoppingWhenCancelled(stop = { stops.incrementAndGet() }) { "found" }
        }
        assertEquals("found", found)
        assertEquals(0, stops.get())
    }

    @Test
    fun shouldPassOnTheFailureOfASearchAndSendNoStop() = runBlocking {
        val stops = AtomicInteger()
        val failure = runCatching {
            withContext(Dispatchers.IO) {
                stoppingWhenCancelled<String>(stop = { stops.incrementAndGet() }) { error("no seed") }
            }
        }.exceptionOrNull()
        assertTrue(failure is IllegalStateException)
        assertEquals("no seed", failure?.message)
        assertEquals(0, stops.get())
    }

    /**
     * The search blocks its thread, as the native call does, until it is
     * stopped. Cancelling the caller must send the stop from another thread,
     * wait for the search to return, and end as a cancellation.
     */
    @Test
    fun shouldStopARunningSearchWhenItsCallerIsCancelled() = runBlocking {
        val started = CountDownLatch(1)
        val stopped = CountDownLatch(1)
        val returned = CountDownLatch(1)
        val stops = AtomicInteger()
        val search = async(Dispatchers.IO) {
            stoppingWhenCancelled(
                stop = {
                    stops.incrementAndGet()
                    stopped.countDown()
                },
            ) {
                started.countDown()
                val sawStop = stopped.await(10, TimeUnit.SECONDS)
                returned.countDown()
                sawStop
            }
        }
        assertTrue(started.await(10, TimeUnit.SECONDS))
        assertEquals(0, stops.get())

        search.cancel()
        val outcome = withTimeout(10_000) { runCatching { search.await() }.exceptionOrNull() }

        assertTrue("the caller is cancelled, with no result", outcome is CancellationException)
        // The search had returned before the call did: nothing borrowed is left in use.
        assertEquals(0L, returned.count)
        assertEquals(1, stops.get())
    }

    @Test
    fun shouldStopASearchWhoseCallerWasCancelledBeforeItStarted() = runBlocking {
        val stops = AtomicInteger()
        var stopsSeenByTheSearch = -1
        val outcome = runCatching {
            coroutineScope {
                cancel()
                stoppingWhenCancelled(stop = { stops.incrementAndGet() }) {
                    stopsSeenByTheSearch = stops.get()
                }
            }
        }.exceptionOrNull()
        assertTrue(outcome is CancellationException)
        // The stop was sent before the search began, so Rust ends it at its first step.
        assertEquals(1, stopsSeenByTheSearch)
        assertEquals(1, stops.get())
    }

    /**
     * One thread, and the search blocks it: the stop must not wait for a
     * thread of the search's dispatcher.
     */
    @Test
    fun shouldStopASearchWhoseDispatcherHasNoFreeThread() = runBlocking {
        val started = CountDownLatch(1)
        val stopped = CountDownLatch(1)
        val search = async(Dispatchers.IO.limitedParallelism(1)) {
            stoppingWhenCancelled(stop = { stopped.countDown() }) {
                started.countDown()
                sawStop.set(stopped.await(10, TimeUnit.SECONDS))
            }
        }
        assertTrue(started.await(10, TimeUnit.SECONDS))
        search.cancel()
        withTimeout(20_000) { search.join() }
        assertTrue("the search saw the stop while it held the only thread", sawStop.get())
    }

    private val sawStop = AtomicBoolean(false)

    @Test
    fun shouldStopEveryRunningSearchWhenTheManagerCloses() {
        val running = RunningP2pqkhDiscoveries()
        val first = AtomicInteger()
        val second = AtomicInteger()
        val finished = AtomicInteger()
        running.add("aa") { first.incrementAndGet() }
        running.add("bb") { second.incrementAndGet() }
        running.remove(running.add("cc") { finished.incrementAndGet() })
        assertEquals(0, first.get() + second.get())

        running.stopAll()

        assertEquals(1, first.get())
        assertEquals(1, second.get())
        assertEquals("a search that returned is not stopped", 0, finished.get())
    }

    @Test
    fun shouldStopASearchThatStartsAfterTheManagerBeganToClose() {
        val running = RunningP2pqkhDiscoveries()
        running.stopAll()
        val late = AtomicInteger()
        running.add("aa") { late.incrementAndGet() }
        assertEquals(1, late.get())
    }

    @Test
    fun shouldKeepStoppingTheOtherSearchesWhenOneStopFails() {
        val running = RunningP2pqkhDiscoveries()
        val reached = AtomicInteger()
        running.add("aa") { error("the stop was freed") }
        running.add("bb") { reached.incrementAndGet() }
        running.stopAll()
        assertEquals(1, reached.get())
    }

    /** One that has not reached Rust is not seen by the reset there. */
    @Test
    fun shouldStopTheSearchesCalledBeforeAResetReturned() {
        val running = RunningP2pqkhDiscoveries()
        val events = mutableListOf<String>()
        running.add("aa") { events += "stop earlier" }
        running.stoppedDuringReset {
            events += "reset"
            running.add("bb") { events += "stop meanwhile" }
        }
        running.add("cc") { events += "stop later" }
        assertEquals(listOf("stop earlier", "reset", "stop meanwhile"), events)
        runCatching { running.stoppedDuringReset { error("busy") } }
        events.clear()
        running.add("dd") { events += "stop after a failed reset" }
        assertTrue(events.isEmpty())
    }

    /**
     * Every IO thread is busy, so the search was called and has not begun
     * when the reset runs. It must begin stopped.
     */
    @Test
    fun shouldStopASearchThatWaitsForAThreadWhenTheStateIsReset() = runBlocking {
        val threads = maxOf(64, Runtime.getRuntime().availableProcessors())
        val busy = CountDownLatch(threads)
        val free = CountDownLatch(1)
        val blockers = List(threads) {
            launch(Dispatchers.IO) {
                busy.countDown()
                free.await(20, TimeUnit.SECONDS)
            }
        }
        try {
            assertTrue(busy.await(10, TimeUnit.SECONDS))
            val running = RunningP2pqkhDiscoveries()
            val stopped = AtomicBoolean(false)
            val begun = AtomicBoolean(false)
            val search = async(start = CoroutineStart.UNDISPATCHED) {
                running.run(TeardownGate(), "aa", { stopped.set(true) }) {
                    begun.set(true)
                    stopped.get()
                }
            }
            assertFalse("no thread is free for it", begun.get())
            running.stoppedDuringReset {}
            free.countDown()
            assertTrue("it began after the reset, stopped", withTimeout(10_000) { search.await() })
        } finally {
            free.countDown()
            blockers.forEach { it.join() }
        }
    }

    /** A locked wallet must not leave a search behind that holds its seed. */
    @Test
    fun shouldStopOnlyTheRunningSearchesOfAWalletThatIsLocked() {
        val running = RunningP2pqkhDiscoveries()
        val events = mutableListOf<String>()
        running.add("aa") { events += "stop aa" }
        running.add("bb") { events += "stop bb" }
        running.stopThoseOf("aa")
        running.add("aa") { events += "stop aa after an unlock" }
        assertEquals(listOf("stop aa"), events)
    }

    /** Removing a wallet ends its search, waits for it, and leaves the other wallets' alone. */
    @Test
    fun shouldRemoveAWalletOnlyOnceItsStoppedSearchReturned() = runTest {
        val running = RunningP2pqkhDiscoveries()
        val events = mutableListOf<String>()
        val search = running.add("aa") { events += "stop aa" }
        running.add("bb") { events += "stop bb" }

        val removal = launch {
            running.withNoneOf("aa", 30.seconds) {
                running.add("aa") { events += "stop a late aa" }
                events += "removed"
            }
        }
        runCurrent()
        assertEquals(listOf("stop aa"), events)

        running.remove(search)
        removal.join()
        assertEquals(listOf("stop aa", "stop a late aa", "removed"), events)
        assertEquals("nothing waited for the limit", 0L, testScheduler.currentTime)

        // The same wallet restored later is searched as any other.
        running.add("aa") { events += "stop a restored aa" }
        assertFalse("stop a restored aa" in events)
    }

    /** A search in a slow balance pass does not keep a wallet from being deleted. */
    @Test
    fun shouldRemoveAWalletWhoseSearchDoesNotReturnInTime() = runTest {
        val running = RunningP2pqkhDiscoveries()
        running.add("aa") {}
        var removed = false
        running.withNoneOf("aa", 30.seconds) { removed = true }
        assertTrue(removed)
        assertEquals(30_000L, testScheduler.currentTime)
    }
}
