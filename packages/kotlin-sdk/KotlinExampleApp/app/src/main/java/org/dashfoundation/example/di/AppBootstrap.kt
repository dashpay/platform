package org.dashfoundation.example.di

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Job
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import org.dashfoundation.example.di.AppContainer.BootstrapState

/**
 * Runs the start of the app in [scope], the application's, and not in the
 * scope of the screen that asks for it: Back or a rotation ends that screen,
 * and the start goes on, so the next one finds it running or done. There is at
 * most one run at a time.
 */
internal class AppBootstrap(private val scope: CoroutineScope) {
    private val _state = MutableStateFlow<BootstrapState>(BootstrapState.Loading)
    val state: StateFlow<BootstrapState> = _state.asStateFlow()

    private val lock = Any()
    private var run: Job? = null

    /**
     * Run [steps] and wait for the end, or wait for the run already under way.
     * Does nothing once the app is ready; after a failure it runs them again.
     * Cancelling the caller ends its wait, not the run.
     */
    suspend fun start(steps: suspend () -> Unit) {
        val current = synchronized(lock) {
            if (_state.value is BootstrapState.Ready) return
            run?.takeUnless { it.isCompleted } ?: newRun(steps).also {
                run = it
                _state.value = BootstrapState.Loading
            }
        }
        current.join()
    }

    /** Lazy, so no step runs under [lock]: [Job.join] starts it. */
    private fun newRun(steps: suspend () -> Unit): Job = scope.launch(start = CoroutineStart.LAZY) {
        _state.value = try {
            steps()
            BootstrapState.Ready
        } catch (e: CancellationException) {
            // This run was cancelled: not a failure, and the next start runs
            // the steps again. One a step throws while the run goes on (its
            // own timeout) is a failure like any other, or the app would stay
            // on "Initializing...".
            currentCoroutineContext().ensureActive()
            BootstrapState.Failed(e)
        } catch (e: Exception) {
            BootstrapState.Failed(e)
        }
    }
}
