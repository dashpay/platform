package org.dashfoundation.example.di

import java.io.IOException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.Job
import kotlinx.coroutines.TimeoutCancellationException
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import kotlinx.coroutines.plus
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.withTimeout
import org.dashfoundation.example.di.AppContainer.BootstrapState
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/** The start of the app outlives the screen that asked for it. */
@OptIn(ExperimentalCoroutinesApi::class)
class AppBootstrapTest {

    private var runs = 0
    private val step = CompletableDeferred<Unit>()

    /** What the activity's composition runs in: cancelled by Back and by a rotation. */
    private fun TestScope.activity(): CoroutineScope = backgroundScope + Job()

    private fun CoroutineScope.open(bootstrap: AppBootstrap) = launch {
        bootstrap.start {
            runs++
            step.await()
        }
    }

    @Test
    fun `should go on when the screen that started it leaves`() = runTest {
        val bootstrap = AppBootstrap(backgroundScope)
        val first = activity()
        first.open(bootstrap)
        runCurrent()

        first.cancel()
        runCurrent()
        assertEquals(BootstrapState.Loading, bootstrap.state.value)

        step.complete(Unit)
        runCurrent()
        assertEquals(BootstrapState.Ready, bootstrap.state.value)
        assertEquals(1, runs)
    }

    @Test
    fun `should run once when a second screen asks while it runs`() = runTest {
        val bootstrap = AppBootstrap(backgroundScope)
        activity().open(bootstrap)
        activity().open(bootstrap)
        runCurrent()
        assertEquals(1, runs)

        step.complete(Unit)
        runCurrent()
        activity().open(bootstrap)
        runCurrent()
        assertEquals(1, runs)
        assertEquals(BootstrapState.Ready, bootstrap.state.value)
    }

    @Test
    fun `should show a failure and run again on Retry`() = runTest {
        val bootstrap = AppBootstrap(backgroundScope)
        val failure = IOException("no quorum service")
        activity().launch { bootstrap.start { throw failure } }
        runCurrent()
        assertEquals(BootstrapState.Failed(failure), bootstrap.state.value)

        activity().open(bootstrap)
        runCurrent()
        assertEquals(BootstrapState.Loading, bootstrap.state.value)
        step.complete(Unit)
        runCurrent()
        assertEquals(BootstrapState.Ready, bootstrap.state.value)
    }

    @Test
    fun `should not show its own cancellation as a failure`() = runTest {
        val application = activity()
        val bootstrap = AppBootstrap(application)
        activity().open(bootstrap)
        runCurrent()

        application.cancel()
        runCurrent()
        assertEquals(BootstrapState.Loading, bootstrap.state.value)
    }

    /** Nothing would start it again, so a spinner without an end would be left. */
    @Test
    fun `should show a step that timed out as a failure`() = runTest {
        val bootstrap = AppBootstrap(backgroundScope)
        activity().launch { bootstrap.start { withTimeout(1) { step.await() } } }
        testScheduler.advanceTimeBy(2)
        runCurrent()
        val state = bootstrap.state.value
        assertTrue("$state", state is BootstrapState.Failed && state.error is TimeoutCancellationException)
    }
}
