package org.dashfoundation.dashsdk.reactnative

import kotlin.coroutines.CoroutineContext
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Runnable
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** The stops of the searches for post-quantum addresses, with a fake for the SDK's native-backed stop. */
class PostQuantumDiscoveriesTest {

    private class FakeStop : AutoCloseable {
        var stopped = false
        var closed = false

        override fun close() {
            closed = true
        }
    }

    private val made = mutableListOf<FakeStop>()
    private val discoveries = PostQuantumDiscoveries(
        create = { FakeStop().also(made::add) },
        signal = { stop ->
            assertFalse("a closed stop was used", stop.closed)
            stop.stopped = true
        },
    )

    @Test
    fun `should stop the running search the id names and no other`() = runBlocking {
        val first = discoveries.begin("a")
        val second = discoveries.begin("b")

        discoveries.withStop(first) { stopOfFirst ->
            discoveries.withStop(second) { stopOfSecond ->
                discoveries.stop("b")

                assertFalse(stopOfFirst.stopped)
                assertTrue(stopOfSecond.stopped)
            }
        }
    }

    @Test
    fun `should not lose a stop that came before the search made its stop object`() = runBlocking {
        val search = discoveries.begin("a")
        discoveries.stop("a")
        assertTrue(made.isEmpty())

        discoveries.withStop(search) { stop -> assertTrue(stop.stopped) }
    }

    @Test
    fun `should close the stop when the search returns and ignore a stop after that`() = runBlocking {
        val search = discoveries.begin("a")

        assertEquals("result", discoveries.withStop(search) { "result" })
        assertTrue(made.single().closed)

        // Between the search's return and the end of its call, and after it.
        discoveries.stop("a")
        discoveries.end(search)
        discoveries.stop("a")
        assertFalse(made.single().stopped)
    }

    @Test
    fun `should close the stop when the search fails`() = runBlocking {
        val search = discoveries.begin("a")

        val failure = runCatching { discoveries.withStop(search) { error("the store refused") } }

        assertEquals("the store refused", failure.exceptionOrNull()?.message)
        assertTrue(made.single().closed)
    }

    /** Holds every task until [runAll], as a busy dispatcher does. */
    private class HeldDispatcher : CoroutineDispatcher() {
        private val tasks = ArrayDeque<Runnable>()

        override fun dispatch(context: CoroutineContext, block: Runnable) {
            tasks.add(block)
        }

        fun runAll() {
            while (tasks.isNotEmpty()) tasks.removeFirst().run()
        }
    }

    /** Begins a search and runs its call on [scope] as the module does; returns what settled the call. */
    private fun call(scope: CoroutineScope, onStart: () -> Unit): List<String> {
        val settled = mutableListOf<String>()
        val target = object : PromiseTarget {
            override fun resolve(value: Any?) {
                settled += "resolved"
            }

            override fun reject(error: Throwable) {
                settled += "rejected"
            }
        }
        val search = discoveries.begin("a")
        scope.launchSettlingOnce(target, { _, _ -> }, onSettled = { discoveries.end(search) }) {
            onStart()
            discoveries.withStop(search) { }
        }
        return settled
    }

    @Test
    fun `should forget a search whose call was cancelled before it started`() {
        val dispatcher = HeldDispatcher()
        val scope = CoroutineScope(SupervisorJob() + dispatcher)
        var started = false
        val queued = call(scope) { started = true }
        assertEquals(1, discoveries.count)

        scope.cancel()
        dispatcher.runAll()

        assertFalse(started)
        assertEquals(listOf("rejected"), queued)
        assertEquals(0, discoveries.count)

        // Called after the scope was cancelled.
        val late = call(scope) { started = true }
        dispatcher.runAll()
        assertFalse(started)
        assertEquals(listOf("rejected"), late)
        assertEquals(0, discoveries.count)
    }

    @Test
    fun `should forget a search once its call settled`() {
        val dispatcher = HeldDispatcher()
        val settled = call(CoroutineScope(SupervisorJob() + dispatcher)) {}

        dispatcher.runAll()

        assertEquals(listOf("resolved"), settled)
        assertEquals(0, discoveries.count)
    }

    @Test
    fun `should ignore an id that names no search`() {
        discoveries.stop("unknown")

        assertTrue(made.isEmpty())
    }
}
