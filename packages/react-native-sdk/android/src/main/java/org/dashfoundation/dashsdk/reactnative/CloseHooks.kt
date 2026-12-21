package org.dashfoundation.dashsdk.reactnative

/**
 * What runs when a manager's close begins ([ManagerEntry.onClose]): an area
 * module cancels there what it started for that manager (its event
 * collectors, its loops). Each hook runs once. A hook added after the close
 * began runs at once, in [add]. A hook that throws is reported and the others
 * still run.
 */
internal class CloseHooks(private val report: (String, Throwable) -> Unit) {
    private val lock = Any()

    /** The hooks to run; `null` once they have run. */
    private var hooks: MutableList<() -> Unit>? = mutableListOf()

    /** Runs [hook] when [run] is called, or now if it already was. */
    fun add(hook: () -> Unit) {
        val later = synchronized(lock) { hooks?.add(hook) != null }
        if (!later) runOne(hook)
    }

    /** Runs every hook added so far, in order, once; later calls do nothing. */
    fun run() {
        val due = synchronized(lock) { hooks.also { hooks = null } } ?: return
        due.forEach(::runOne)
    }

    private fun runOne(hook: () -> Unit) {
        try {
            hook()
        } catch (error: Throwable) {
            report("A close hook failed", error)
        }
    }
}
