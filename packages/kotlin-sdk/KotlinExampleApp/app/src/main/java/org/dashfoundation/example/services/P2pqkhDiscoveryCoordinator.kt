package org.dashfoundation.example.services

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.job
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.wallet.P2pqkhDiscovery
import org.dashfoundation.example.util.hexToBytes

/** What the app knows of the search for one wallet's post-quantum Platform addresses. */
sealed interface P2pqkhSearch {
    /** A search is running, or waiting for the one before it or for the app to be on screen again. */
    data object Running : P2pqkhSearch

    /**
     * The last search returned. Whether the balance may be missing credits is
     * Rust's [P2pqkhDiscovery.showsEveryCredit].
     */
    data class Ended(val discovery: P2pqkhDiscovery) : P2pqkhSearch

    /** The last search failed; the wallet keeps what it found before. */
    data class Failed(val reason: String) : P2pqkhSearch
}

/**
 * Runs the search for each wallet's post-quantum Platform addresses
 * (`PlatformWalletManager.discoverP2pqkhAddresses`, ADDR-26) and keeps how
 * the last one ended, for `PostQuantumAddressesScreen` to show.
 *
 * The search is one call into Rust, which derives what the wallet is
 * missing and syncs until nothing is. This class decides none of that: it
 * says when the app asks (once for each wallet a manager loads or creates,
 * and when the user asks again) and holds the answer. It never calls the
 * search again on its own after one that was not complete.
 *
 * Held on the app container, so a search outlives the screen that asked for
 * it and no screen holds a native handle. A search belongs to its manager
 * and its wallet: it is cancelled, which stops it in Rust, when another
 * manager takes over (a network switch) and when its wallet is no longer
 * loaded. While the app is in the background none runs, because a search may
 * hold the wallet's seed ([setInBackground]).
 *
 * @param M the manager type; generic so unit tests run without the native
 *   library.
 * @param search the one call; cancelling it must stop the search.
 */
class P2pqkhDiscoveryCoordinator<M : Any>(
    private val scope: CoroutineScope,
    private val search: suspend (manager: M, walletId: ByteArray) -> P2pqkhDiscovery,
) {
    private val _searches = MutableStateFlow<Map<String, P2pqkhSearch>>(emptyMap())

    /** The last search of each wallet of the current manager, by lowercase wallet id hex. */
    val searches: StateFlow<Map<String, P2pqkhSearch>> = _searches.asStateFlow()

    private val lock = Any()

    /** The manager whose wallets [searches] speaks for. Guarded by [lock]. */
    private var manager: M? = null

    /** The last search started for each wallet. Guarded by [lock]. */
    private val jobs = HashMap<String, Job>()

    /** Wallets to search once the app is on screen again. Guarded by [lock]. */
    private val due = LinkedHashSet<String>()

    /**
     * Wallets whose failed search was started again by itself. Not a second
     * time, until a search is asked for or does not fail. Guarded by [lock].
     */
    private val retried = HashSet<String>()

    /** Guarded by [lock]. */
    private var inBackground = false

    /** One search at a time: each one's balance passes take the manager's turn. */
    private val turn = Mutex()

    /**
     * Search each wallet of [walletIdsHex] that [manager] has not been
     * searched for yet, and stop the searches of wallets no longer loaded.
     * Called with the full set of loaded wallets each time it changes, so a
     * wallet is searched once when the app starts and once when it is
     * created or restored.
     */
    fun searchLoadedWallets(manager: M, walletIdsHex: Set<String>) {
        val loaded = walletIdsHex.mapTo(HashSet()) { it.lowercase() }
        synchronized(lock) {
            adopt(manager)
            (jobs.keys - loaded).forEach { jobs.remove(it)?.cancel() }
            due.retainAll(loaded)
            retried.retainAll(loaded)
            _searches.update { known -> known.filterKeys { it in loaded } }
            loaded.filter { it !in _searches.value }.sorted().forEach { start(manager, it) }
        }
    }

    /**
     * Search [walletIdHex] again because the user asked. Does nothing while
     * a search of the wallet is running.
     */
    fun searchAgain(manager: M, walletIdHex: String) {
        val id = walletIdHex.lowercase()
        synchronized(lock) {
            adopt(manager)
            if (jobs[id]?.isActive == true || id in due) return
            retried.remove(id)
            start(manager, id)
        }
    }

    /**
     * Search the wallets whose last search failed once more, now that a
     * regular balance pass of [manager] succeeded for [walletIdsHex].
     *
     * With SPV as the only quorum source no proof verifies until SPV can
     * serve the keys, so the search at launch fails. A pass that succeeded is
     * the best sign the app gets that it can now, and no proof of it: Rust
     * lets a pass succeed whose query for the recent changes failed. A retry
     * spent on such a pass leaves the wallet as [P2pqkhSearch.Failed], with
     * the warning and the button to search again.
     */
    fun balancePassSucceeded(manager: M, walletIdsHex: Set<String>) {
        synchronized(lock) {
            if (this.manager !== manager) return
            walletIdsHex.map { it.lowercase() }.sorted()
                .filter { _searches.value[it] is P2pqkhSearch.Failed && retried.add(it) }
                .forEach { start(manager, it) }
        }
    }

    /**
     * Stop the searches when the app leaves the screen, where they would keep
     * a seed in memory, and start the ones that were stopped, or asked for
     * meanwhile, when it returns.
     */
    fun setInBackground(background: Boolean) {
        synchronized(lock) {
            if (inBackground == background) return
            inBackground = background
            if (background) {
                jobs.forEach { (id, job) ->
                    if (job.isActive) {
                        due.add(id)
                        job.cancel()
                    }
                }
            } else {
                val waiting = due.toList()
                due.clear()
                manager?.let { current -> waiting.forEach { start(current, it) } }
            }
        }
    }

    /** Make [next] the manager spoken for: the searches of the one before are stopped and forgotten. */
    private fun adopt(next: M) {
        if (manager === next) return
        jobs.values.forEach { it.cancel() }
        jobs.clear()
        due.clear()
        retried.clear()
        _searches.value = emptyMap()
        manager = next
    }

    private fun start(manager: M, id: String) {
        _searches.update { it + (id to P2pqkhSearch.Running) }
        if (inBackground) {
            due.add(id)
            return
        }
        // Lazy, so the job is on record before its body can finish.
        val job = scope.launch(start = CoroutineStart.LAZY) {
            val outcome = try {
                turn.withLock { P2pqkhSearch.Ended(search(manager, id.hexToBytes())) }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                P2pqkhSearch.Failed(
                    (e as? DashSdkError)?.userMessage?.takeIf(String::isNotBlank)
                        ?: e.message
                        ?: e.javaClass.simpleName,
                )
            }
            record(id, coroutineContext.job, outcome)
        }
        jobs[id] = job
        job.start()
    }

    /** Keep [outcome] unless the wallet was searched again, removed, or its manager replaced meanwhile. */
    private fun record(id: String, job: Job, outcome: P2pqkhSearch) {
        synchronized(lock) {
            if (jobs[id] !== job) return
            if (outcome !is P2pqkhSearch.Failed) retried.remove(id)
            _searches.update { it + (id to outcome) }
        }
    }
}
