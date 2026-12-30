package org.dashfoundation.dashsdk.reactnative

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

    @Test
    fun `should ignore an id that names no search`() {
        discoveries.stop("unknown")

        assertTrue(made.isEmpty())
    }
}
