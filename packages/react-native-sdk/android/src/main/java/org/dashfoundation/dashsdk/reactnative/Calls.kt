package org.dashfoundation.dashsdk.reactnative

import java.util.concurrent.atomic.AtomicBoolean
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch

/** What a module call settles: React Native's `Promise` in the module, a fake in the JVM tests. */
internal interface PromiseTarget {
    fun resolve(value: Any?)

    fun reject(error: Throwable)
}

/**
 * Runs [block] on [this] scope and settles [target] exactly once: with what
 * [block] returns, or with what it throws, or, when the call is cancelled or
 * the scope was already cancelled so that [block] never starts, with that
 * cancellation. A [target] that throws while settling is reported, never
 * settled a second time. Nothing escapes to the caller or the scope.
 */
internal fun CoroutineScope.launchSettlingOnce(
    target: PromiseTarget,
    report: (String, Throwable) -> Unit,
    block: suspend () -> Any?,
) {
    val settled = AtomicBoolean(false)
    fun settle(action: () -> Unit) {
        if (!settled.compareAndSet(false, true)) return
        try {
            action()
        } catch (failure: Throwable) {
            report("Could not settle a promise", failure)
        }
    }
    try {
        val job = launch {
            val result = try {
                block()
            } catch (error: Throwable) {
                settle { target.reject(error) }
                return@launch
            }
            settle { target.resolve(result) }
        }
        job.invokeOnCompletion { cause -> if (cause != null) settle { target.reject(cause) } }
    } catch (error: Throwable) {
        settle { target.reject(error) }
    }
}
