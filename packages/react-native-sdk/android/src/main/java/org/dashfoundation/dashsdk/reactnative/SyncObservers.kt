package org.dashfoundation.dashsdk.reactnative

import kotlinx.coroutines.CoroutineExceptionHandler
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager

/**
 * The sync events one `DashSdkSync` module forwards (`SyncEvent` in
 * `src/sync.ts`), per manager.
 *
 * No hook runs when a manager opens, so a manager is observed from the first
 * call of the module that names it ([observe]), until its close begins
 * ([ManagerEntry.onClose]) or the module is torn down ([close]).
 *
 * - `spvProgress` and `spvTipUnixSecondsFlow`: an event when the value
 *   changes; the value at subscription is a state, not a change, and is
 *   skipped, as `DashSdk` does for `dashPaySyncIsSyncing`.
 * - `syncEvents`: the Platform address results and pass ends
 *   ([SyncEvents.syncEvent]). It keeps no history, so collection starts in
 *   [observe] itself (`UNDISPATCHED`), before the call that observed the
 *   manager makes its SDK call.
 *
 * @param emit delivers one event; must not throw ([EventGate.emit]).
 */
internal class SyncObservers(
    private val emit: (Map<String, Any?>) -> Unit,
    private val report: (String, Throwable) -> Unit,
) {
    private val scope = CoroutineScope(
        SupervisorJob() + Dispatchers.Default + CoroutineExceptionHandler { _, error ->
            report("Unexpected failure while forwarding sync events", error)
        },
    )

    private val lock = Any()

    /** The collectors of each observed manager, by id. Under [lock]. */
    private val observed = HashMap<String, Job>()

    /** Set by [close]: nothing is observed any more. Under [lock]. */
    private var closed = false

    /** Starts forwarding the events of [entry]'s manager, once. */
    fun observe(entry: ManagerEntry) {
        synchronized(lock) {
            if (closed || observed.containsKey(entry.id)) return
            observed[entry.id] = collect(entry.id, entry.manager)
        }
        entry.onClose { forget(entry.id) }
    }

    /** Stops every collector; later [observe] calls do nothing. */
    fun close() {
        val jobs = synchronized(lock) {
            closed = true
            observed.values.toList().also { observed.clear() }
        }
        jobs.forEach { it.cancel() }
        scope.cancel()
    }

    private fun forget(managerId: String) {
        synchronized(lock) { observed.remove(managerId) }?.cancel()
    }

    private fun collect(managerId: String, manager: PlatformWalletManager): Job {
        val job = SupervisorJob(scope.coroutineContext[Job])
        val collectors = CoroutineScope(scope.coroutineContext + job)
        collectors.launch(start = CoroutineStart.UNDISPATCHED) {
            manager.syncEvents.collect { event ->
                SyncEvents.syncEvent(managerId, event)?.let(emit)
            }
        }
        collectors.launch(start = CoroutineStart.UNDISPATCHED) {
            manager.spvProgress.drop(1).collect { progress ->
                emit(SyncEvents.spvProgress(managerId, progress))
            }
        }
        collectors.launch(start = CoroutineStart.UNDISPATCHED) {
            manager.spvTipUnixSecondsFlow.drop(1).collect { seconds ->
                emit(SyncEvents.spvTip(managerId, seconds))
            }
        }
        return job
    }
}
