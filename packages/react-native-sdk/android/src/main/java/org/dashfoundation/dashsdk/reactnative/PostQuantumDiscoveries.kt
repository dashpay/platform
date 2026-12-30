package org.dashfoundation.dashsdk.reactnative

/**
 * The stops of the searches for post-quantum addresses that one
 * [DashSdkAddressesModule] runs, by the id JavaScript made for each
 * (`src/internal/post-quantum-discovery.ts`).
 *
 * [begin] runs as the module takes the call, before its coroutine starts, and
 * React Native hands the module its calls in order: a stop JavaScript sends
 * after the call always finds the search, also before [withStop] made the SDK's
 * stop object. That object lives as long as the search: [withStop] makes it
 * and closes it once the search returned.
 *
 * A module that goes away cancels its calls, which stops their searches in
 * the Kotlin SDK, so nothing is done here for that.
 *
 * @param S the SDK's `P2pqkhDiscoveryStop`; generic so that JVM tests run
 *   without the native library.
 * @param create makes a stop.
 * @param signal stops the search a stop was handed to.
 */
internal class PostQuantumDiscoveries<S : AutoCloseable>(
    private val create: () -> S,
    private val signal: (S) -> Unit,
) {
    private val lock = Any()

    /** The searches begun and not returned, by id. Under [lock]. */
    private val searches = HashMap<String, Search<S>>()

    /** How many searches were begun and not ended. */
    val count: Int get() = synchronized(lock) { searches.size }

    /** One search, before and while it runs. Its fields are under the lock of its owner. */
    class Search<S>(internal val id: String) {
        internal var stopped = false
        internal var stop: S? = null
    }

    /** Registers the search [id]. [end] it when its call settles, however it does. */
    fun begin(id: String): Search<S> {
        val search = Search<S>(id)
        synchronized(lock) { searches[id] = search }
        return search
    }

    /**
     * Runs [block], the one SDK call, with a stop of its own, already stopped
     * when [stop] named [search] before. It is closed when [block] returns or
     * throws.
     */
    suspend fun <T> withStop(search: Search<S>, block: suspend (S) -> T): T = create().use { stop ->
        synchronized(lock) {
            search.stop = stop
            if (search.stopped) signal(stop)
        }
        try {
            block(stop)
        } finally {
            // Before the close, so no stop is sent to a closed one.
            synchronized(lock) { search.stop = null }
        }
    }

    /** The call of [search] settled. */
    fun end(search: Search<S>) {
        synchronized(lock) { searches.remove(search.id) }
    }

    /** Stops the search [id]. An id that names none is ignored. */
    fun stop(id: String) {
        synchronized(lock) {
            val search = searches[id] ?: return
            search.stopped = true
            search.stop?.let(signal)
        }
    }
}
