package org.dashfoundation.dashsdk.reactnative

/**
 * Delivers events until [close], and never after it.
 *
 * React Native's emitter must not be called once the module is torn down:
 * the callback `emitOnEvent` invokes captures a raw pointer to the C++
 * `JavaTurboModule` (`JavaTurboModule::configureEventEmitterCallback`), which
 * the runtime frees right after invalidating the modules, and the Java side
 * keeps the callback (`BaseJavaModule.mEventEmitterCallback`). A late call
 * reads freed memory, which no `try` can catch. So the check and the delivery
 * run under one lock, and [close] takes that lock: once it returns, no
 * delivery is running and none starts.
 *
 * [convert] (building React Native's map) runs outside the lock.
 */
internal class EventGate<T>(
    private val convert: (Map<String, Any?>) -> T,
    private val deliver: (T) -> Unit,
    private val report: (String, Throwable) -> Unit,
) {
    private val lock = Any()

    @Volatile
    var isClosed: Boolean = false
        private set

    /** Delivers [event], or drops it once closed. Never throws. */
    fun emit(event: Map<String, Any?>) {
        if (isClosed) return
        val value = try {
            convert(event)
        } catch (error: Throwable) {
            report("Dropped a ${event["type"]} event", error)
            return
        }
        synchronized(lock) {
            if (isClosed) return
            try {
                deliver(value)
            } catch (error: Throwable) {
                report("Dropped a ${event["type"]} event", error)
            }
        }
    }

    /** Stops delivery. Returns once a delivery in progress has ended. */
    fun close() {
        synchronized(lock) { isClosed = true }
    }
}
