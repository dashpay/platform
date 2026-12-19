package org.dashfoundation.dashsdk.reactnative

import java.util.Collections
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.cancel
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class CallsTest {

    /** Records every settle; [settled] counts down on the first. */
    private class RecordingTarget(private val throwOnResolve: Boolean = false) : PromiseTarget {
        val calls: MutableList<String> = Collections.synchronizedList(mutableListOf())
        val settled = CountDownLatch(1)

        override fun resolve(value: Any?) {
            calls += "resolve:$value"
            settled.countDown()
            if (throwOnResolve) throw IllegalStateException("bridge gone")
        }

        override fun reject(error: Throwable) {
            calls += "reject:${error.javaClass.simpleName}:${error.message}"
            settled.countDown()
        }

        fun awaitSettled() = assertTrue("settled", settled.await(5, TimeUnit.SECONDS))
    }

    private val reports: MutableList<String> = Collections.synchronizedList(mutableListOf())
    private val report: (String, Throwable) -> Unit = { message, _ -> reports += message }

    /** The one thread every call of a test runs on. */
    private val worker = Executors.newSingleThreadExecutor()

    private fun scope() = CoroutineScope(SupervisorJob() + worker.asCoroutineDispatcher())

    /**
     * Waits until no call can settle or report any more. A call settles,
     * reports and runs its completion handler inside one task of [worker], so
     * a task queued once the call has settled runs after all of that.
     */
    private fun awaitCallsFinished() {
        worker.submit {}.get(5, TimeUnit.SECONDS)
    }

    @After
    fun stopWorker() {
        worker.shutdownNow()
    }

    @Test
    fun shouldResolveOnceWithTheResult() {
        val target = RecordingTarget()
        scope().launchSettlingOnce(target, report) { "id-1" }
        target.awaitSettled()
        awaitCallsFinished()
        assertEquals(listOf("resolve:id-1"), target.calls)
    }

    @Test
    fun shouldRejectOnceWithWhatTheCallThrows() {
        val target = RecordingTarget()
        scope().launchSettlingOnce(target, report) { throw BridgeException("Unknown manager id 'x'") }
        target.awaitSettled()
        awaitCallsFinished()
        assertEquals(listOf("reject:BridgeException:Unknown manager id 'x'"), target.calls)
    }

    /** A call in flight when the module is torn down rejects, once. */
    @Test
    fun shouldRejectOnceWhenTheCallIsCancelled() = runBlocking<Unit> {
        val target = RecordingTarget()
        val started = CompletableDeferred<Unit>()
        val scope = scope()
        scope.launchSettlingOnce(target, report) {
            started.complete(Unit)
            CompletableDeferred<Unit>().await()
        }
        started.await()
        scope.cancel()
        target.awaitSettled()
        awaitCallsFinished()
        assertEquals(1, target.calls.size)
        assertTrue(target.calls.single(), target.calls.single().startsWith("reject:"))
    }

    /**
     * A call cancelled while its block runs, whose block still returns (as the
     * Kotlin SDK's `opReturningCompletedResult` does for a reserved contact
     * address), resolves with that value, once, and is not rejected.
     */
    @Test
    fun shouldResolveWithTheValueABlockReturnsAfterItsCallWasCancelled() {
        val target = RecordingTarget()
        val running = CountDownLatch(1)
        val release = CountDownLatch(1)
        val scope = scope()
        scope.launchSettlingOnce(target, report) {
            running.countDown()
            // Blocks the worker without suspending, so the cancellation below
            // cannot interrupt the block.
            release.await(5, TimeUnit.SECONDS)
            "XaddressOfTheContact"
        }
        assertTrue("running", running.await(5, TimeUnit.SECONDS))
        scope.cancel()
        release.countDown()
        target.awaitSettled()
        awaitCallsFinished()
        assertEquals(listOf("resolve:XaddressOfTheContact"), target.calls)
        assertEquals(emptyList<String>(), reports)
    }

        /** A call made after teardown never starts, and still rejects, once. */
    @Test
    fun shouldRejectACallMadeAfterTeardown() {
        val target = RecordingTarget()
        val scope = scope()
        scope.cancel()
        var ran = false
        scope.launchSettlingOnce(target, report) { ran = true }
        target.awaitSettled()
        awaitCallsFinished()
        assertEquals(false, ran)
        assertEquals(1, target.calls.size)
        assertTrue(target.calls.single(), target.calls.single().startsWith("reject:"))
    }

    /** A target that throws while settling is reported, not settled again. */
    @Test
    fun shouldNotSettleAgainWhenTheTargetThrows() {
        val target = RecordingTarget(throwOnResolve = true)
        scope().launchSettlingOnce(target, report) { 7 }
        target.awaitSettled()
        awaitCallsFinished()
        assertEquals(listOf("resolve:7"), target.calls)
        assertEquals(listOf("Could not settle a promise"), reports)
    }
}
