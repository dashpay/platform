package org.dashfoundation.dashsdk.wallet

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.ffi.NativeCleaner
import org.dashfoundation.dashsdk.ffi.P2pqkhNative
import org.dashfoundation.dashsdk.persistence.toHex
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong
import kotlin.time.Duration
import kotlin.time.Duration.Companion.seconds

// The search for a wallet's own post-quantum (P2PQKH) Platform addresses:
// one call in which Rust derives the addresses the wallet lacks, runs a
// balance pass, and does both again until a pass finds no further address
// used (`platform_wallet_manager_discover_p2pqkh_addresses` in
// `rs-platform-wallet-ffi/src/platform_addresses/p2pqkh_discovery.rs`). The
// Swift SDK wraps the same C calls under the same names.
//
// A wallet cannot extend these addresses without its seed, which it does not
// keep, so a balance sync can mark an address used and cannot derive the
// ones after it. A host calls [discoverP2pqkhAddresses] once when a wallet is
// restored and once each time it is unlocked. When to derive more, how many
// and when the search is done are Rust's to decide: this file marshals, and
// a host never loops over `deriveP2pqkhAddresses` and a sync itself.

/**
 * How a search for a wallet's P2PQKH addresses ended: Kotlin mirror of
 * Rust's `P2pqkhDiscoveryEndFFI`, whose numbers [raw] carries. Only
 * [COMPLETE] says that the wallet holds every address it should and knows
 * what each holds. Whether to tell the user that the balance may be short is
 * not read from the end: it is [P2pqkhDiscovery.showsEveryCredit].
 */
enum class P2pqkhDiscoveryEnd(val raw: Int) {
    /** The search has no end to report. Also what a number this build does not know reads as. */
    NOT_ENDED(0),

    /**
     * The wallet holds every address up to Rust's gap limit past the highest
     * used one in each account, and a balance pass of this session looked at
     * every one.
     */
    COMPLETE(1),

    /**
     * The network does not have the address type yet. The addresses the
     * wallet lacked were derived and stored, and no pass looked at them. No
     * credit can be at such an address there.
     */
    NETWORK_WITHOUT_ADDRESS_TYPE(2),

    /**
     * Several passes in a row found no further address used and still left
     * the state of an address unknown. A further address may be used.
     */
    UNRESOLVED(3),

    /**
     * The search ran as many passes as one search may and was not done. The
     * same call continues from where this one ended.
     */
    PASS_LIMIT(4),

    /** The search was stopped ([P2pqkhDiscoveryStop.stop], or its caller was cancelled). */
    STOPPED(5),

    /**
     * The wallet's platform address sync state was reset while the search
     * ran, or the manager's balance sync takes no pass because a reset or a
     * shutdown is under way.
     */
    SYNC_CLOSED(6),
    ;

    companion object {
        /**
         * The end [raw] numbers. A newer native library can report an end
         * this build predates: it reads as [NOT_ENDED], never as [COMPLETE].
         * Callers that want to tell the two apart check [isKnownRaw].
         */
        fun fromRaw(raw: Int): P2pqkhDiscoveryEnd = entries.firstOrNull { it.raw == raw } ?: NOT_ENDED

        /** True when [raw] is a number this build knows. */
        fun isKnownRaw(raw: Int): Boolean = entries.any { it.raw == raw }
    }
}

/**
 * What a search for a wallet's P2PQKH addresses did and how it ended.
 *
 * @property end how the search ended.
 * @property derived how many addresses the search derived and stored.
 * @property passes how many balance passes the search ran.
 * @property showsEveryCredit whether the credits the wallet shows for its
 *   P2PQKH addresses are all it owns there, as far as the search can say.
 *   Rust's answer (`P2pqkhDiscoveryFFI.shows_every_credit`): true after a
 *   complete search and on a network that does not have the address type
 *   yet, where no credit can be at such an address; false for every other
 *   end, and when native did not say. While it is false, tell the user that
 *   the balance may be missing credits. Decide that from this, never from a
 *   list of ends.
 */
data class P2pqkhDiscovery(
    val end: P2pqkhDiscoveryEnd,
    val derived: Long,
    val passes: Int,
    val showsEveryCredit: Boolean,
) {
    /**
     * Whether every address was found and looked at: true for
     * [P2pqkhDiscoveryEnd.COMPLETE] only. After any other end the same call
     * may find more later. What to tell the user about the balance is
     * [showsEveryCredit].
     */
    val isComplete: Boolean get() = end == P2pqkhDiscoveryEnd.COMPLETE
}

/**
 * Ends one search for a wallet's P2PQKH addresses early
 * ([discoverP2pqkhAddresses]). Make it before the search starts and pass it
 * to the search: [stop] then ends that search whenever it is called after
 * this, from any thread, also before the search took its first step.
 *
 * For a host that locks the wallet or goes to the background while a search
 * holds the seed. A search handed a stop that was already used ends at once,
 * so make a new one for the next search. Keep it open until the search
 * returned, then [close] it; a `Cleaner` frees one that was dropped.
 *
 * It owns a native handle: hold it in a view model or a service, never in
 * composition.
 */
class P2pqkhDiscoveryStop : AutoCloseable {
    /** Held by [stop] and [close], so no stop is sent to a handle that was freed. */
    private val lock = Any()
    private val handleRef = AtomicLong(0L)

    /** Registered before the handle exists, so a registration that fails leaves no handle behind. */
    private val cleanable = NativeCleaner.register(this, Cleanup(handleRef))

    init {
        handleRef.set(mapNativeErrors { P2pqkhNative.discoveryStopCreate() })
    }

    /** The native handle the search is handed. Throws once closed: 0 would mean a search nothing stops. */
    internal val nativeHandle: Long
        get() = handleRef.get().also { check(it != 0L) { "P2pqkhDiscoveryStop has been closed" } }

    /**
     * End the search that was handed this stop: it returns with
     * [P2pqkhDiscoveryEnd.STOPPED] before its next step. A balance pass under
     * way is finished first, so the search may take as long as one pass to
     * return, and what it derived and found so far stays. Returns at once
     * and asks nothing of the network. Does nothing once closed.
     */
    fun stop() {
        synchronized(lock) {
            val handle = handleRef.get()
            if (handle != 0L) mapNativeErrors { P2pqkhNative.discoveryStop(handle) }
        }
    }

    /** Free the stop. A search that was handed it keeps running and can no longer be stopped by it. */
    override fun close() {
        synchronized(lock) { cleanable.clean() }
    }

    private class Cleanup(private val handleRef: AtomicLong) : Runnable {
        override fun run() {
            val handle = handleRef.getAndSet(0L)
            if (handle != 0L) P2pqkhNative.discoveryStopDestroy(handle)
        }
    }
}

/**
 * The searches of one manager that are running, so that its teardown and the
 * removal of a wallet end them instead of waiting for each to finish: a
 * search holds the manager's teardown gate, and may hold the wallet's seed,
 * for several network round trips.
 */
internal class RunningP2pqkhDiscoveries {
    /** One running search: the wallet it is for (lowercase id hex), and what stops it. */
    class Running(val walletId: String, private val stop: () -> Unit) {
        /** Completed once the search returned: Rust has wiped the seed by then. */
        val returned = CompletableDeferred<Unit>()

        fun stop() {
            runCatching(stop)
        }
    }

    private val running = LinkedHashSet<Running>()

    /** How many removals of each wallet are under way. */
    private val removing = HashMap<String, Int>()

    /** How many resets of the platform address sync state are under way. */
    private var resetting = 0
    private var closed = false

    /**
     * Count a search of [walletId] as running. One that starts after
     * [stopAll], during a reset, or while its wallet is being removed, is
     * stopped at once: Rust then ends it before its first step.
     */
    fun add(walletId: String, stop: () -> Unit): Running = synchronized(this) {
        val search = Running(walletId, stop)
        running.add(search)
        if (closed || resetting > 0 || walletId in removing) search.stop()
        search
    }

    fun remove(search: Running) {
        synchronized(this) { running.remove(search) }
        search.returned.complete(Unit)
    }

    /**
     * Run the blocking [search] of [walletId] under [gate], counted as
     * running from this call on. Not only from when [gate] has a thread for
     * it: a reset that ran in between would not see it, and it would write
     * the balances back.
     */
    suspend fun <T> run(gate: TeardownGate, walletId: String, stop: () -> Unit, search: () -> T): T {
        val running = add(walletId, stop)
        try {
            return gate.op { stoppingWhenCancelled(stop, search) }
        } finally {
            remove(running)
        }
    }

    /** Stop the running searches of [walletId]. One that starts later runs. */
    fun stopThoseOf(walletId: String) {
        synchronized(this) { running.filter { it.walletId == walletId }.forEach { it.stop() } }
    }

    /** Stop every running search and each one that starts from now on. */
    fun stopAll() {
        synchronized(this) {
            closed = true
            running.forEach { it.stop() }
        }
    }

    /**
     * Run [body], the native reset of the platform address sync state, with
     * every search stopped, those that start meanwhile included. Rust ends
     * and waits for the searches it runs. One that still waits for its thread
     * has not reached Rust, which would take it for one started later.
     */
    inline fun <T> stoppedDuringReset(body: () -> T): T {
        beginReset()
        try {
            return body()
        } finally {
            endReset()
        }
    }

    fun beginReset() {
        synchronized(this) {
            resetting += 1
            running.forEach { it.stop() }
        }
    }

    fun endReset() {
        synchronized(this) { resetting -= 1 }
    }

    /**
     * Run [body], the removal of the wallet [walletId], with its searches
     * stopped, those that start meanwhile included. Waits up to [limit] for
     * the running ones to return.
     *
     * The wait is for the seed, not for the stored rows: a search that is
     * still in a slow balance pass after [limit] writes nothing for a wallet
     * Rust has unregistered, so the removal then goes on without it.
     */
    suspend fun <T> withNoneOf(walletId: String, limit: Duration, body: suspend () -> T): T {
        val stopped = synchronized(this) {
            removing[walletId] = (removing[walletId] ?: 0) + 1
            running.filter { it.walletId == walletId }.onEach { it.stop() }
        }
        try {
            withTimeoutOrNull(limit) { stopped.forEach { it.returned.await() } }
            return body()
        } finally {
            synchronized(this) {
                val left = (removing[walletId] ?: 1) - 1
                if (left > 0) removing[walletId] = left else removing.remove(walletId)
            }
        }
    }
}

/** How long [PlatformWalletManager.removeWallet] waits for a stopped search: about one balance pass. */
internal val P2PQKH_DISCOVERY_REMOVAL_WAIT = 30.seconds

/**
 * [search]'s result, with [stop] called when the caller is cancelled while
 * the blocking [search] runs, or was cancelled before it started. [search]
 * is expected to return soon after [stop]; the cancellation is then thrown
 * in place of its result.
 *
 * [stop] runs on the thread that cancels, so it is sent also while every
 * thread of the caller's dispatcher is busy. It must return at once.
 */
internal suspend fun <T> stoppingWhenCancelled(stop: () -> Unit, search: () -> T): T = coroutineScope {
    val returned = AtomicBoolean(false)
    // Undispatched, so the watcher is waiting before the search starts: a
    // cancellation at any time after this line reaches `stop`. Unconfined, so
    // it needs no free thread of the dispatcher the search blocks.
    val watcher = launch(Dispatchers.Unconfined, CoroutineStart.UNDISPATCHED) {
        try {
            awaitCancellation()
        } finally {
            if (!returned.get()) runCatching(stop)
        }
    }
    try {
        search()
    } finally {
        returned.set(true)
        watcher.cancel()
    }
}

/**
 * Find every P2PQKH address of the wallet [walletId] that holds or held
 * credits, in one call: Rust derives the addresses of [keyType] the wallet
 * lacks, runs a balance pass over the wallet, and does both again until a
 * pass finds no further address used.
 *
 * It covers every key type such an address may use, not only [keyType], and
 * [P2pqkhDiscovery.isComplete] and [P2pqkhDiscovery.showsEveryCredit] speak
 * for all of them. Once per wallet Rust looks at the first addresses of the
 * key types the wallet does not hold, which reads the mnemonic, and keeps a
 * key type that was used.
 *
 * Call it once when a wallet is restored and once each time it is unlocked,
 * at a moment the mnemonic can be read. Do not loop over
 * [deriveP2pqkhAddresses] and a sync instead: when to derive more is this
 * call's to decide. [deriveP2pqkhAddresses] stays for a screen that needs an
 * address now.
 *
 * Rust reads the mnemonic through the manager's resolver at most once, when
 * the search first has an address to derive, keeps the seed until the search
 * ends and wipes it then. A search of a wallet that lacks none reads no
 * mnemonic, and when a pass of this session already looked at every address
 * it asks the network nothing either.
 *
 * Suspends until the search ends, which takes several network round trips
 * for every stretch of used addresses; the blocking call runs off the
 * caller's thread, under the manager's teardown gate. A second call for the
 * same wallet waits for the first. Five things end it early, each as
 * [P2pqkhDiscoveryEnd.STOPPED]: [stop], made before this call; cancelling
 * the caller, which then gets the cancellation in place of a result;
 * locking the wallet ([PlatformWalletManager.lockWallet]);
 * removing the wallet ([PlatformWalletManager.removeWallet], which waits for
 * the search); and closing the manager. The step under way, such as a balance
 * pass, is finished first, and when that ends or fails the search, the call
 * returns that end or throws.
 * [PlatformWalletManager.resetPlatformAddressSyncState] ends it too, as
 * [P2pqkhDiscoveryEnd.SYNC_CLOSED] or [P2pqkhDiscoveryEnd.STOPPED], and a
 * shutdown of the balance sync as [P2pqkhDiscoveryEnd.SYNC_CLOSED].
 *
 * Only [P2pqkhDiscovery.isComplete] says that every address was found and
 * looked at. Whether the balance shown may be less than the wallet owns is
 * [P2pqkhDiscovery.showsEveryCredit], Rust's answer: while it is false, and
 * after a failure, tell the user that the wallet's P2PQKH balance may be
 * missing credits, and call again later. Do not decide that from a list of
 * ends. Whatever the end, and after a failure too, the wallet keeps and has
 * handed to the store the addresses derived and the balances found before
 * the call returned, so the same call continues from there and
 * [p2pqkhAddresses] shows them.
 *
 * @param stop ends this search early; null for a search only cancellation
 *   and the manager's teardown end. It stays the caller's to close.
 *   Cancellation, a lock, removal and teardown end the search through it, so it is
 *   used after any of them: make a new one for the next search.
 * @throws org.dashfoundation.dashsdk.errors.DashSdkError without reading the
 *   mnemonic when no wallet is registered under [walletId], on a manager that
 *   does not store P2PQKH addresses, and for a key type no such address may
 *   use; with the resolver's own failure when it gives no seed; and when the
 *   seed is another wallet's, the store refuses the derived addresses, a
 *   balance pass fails, the store did not take what a pass found, or other
 *   balance passes keep the search waiting for two minutes while it finds
 *   nothing new.
 * @throws IllegalStateException when [stop] was closed or the manager is.
 */
suspend fun PlatformWalletManager.discoverP2pqkhAddresses(
    walletId: ByteArray,
    keyType: Int = P2pqkhDefaults.keyType,
    stop: P2pqkhDiscoveryStop? = null,
): P2pqkhDiscovery {
    // The stop exists before the native call starts, so none is lost.
    val owned = if (stop == null) P2pqkhDiscoveryStop() else null
    val active = stop ?: checkNotNull(owned)
    try {
        val stopHandle = active.nativeHandle
        return runningP2pqkhDiscoveries.run(teardownGate, walletId.toHex(), active::stop) {
            P2pqkhCodec.discovery(
                mapNativeErrors {
                    P2pqkhNative.discover(managerHandle, walletId, keyType, mnemonicResolverHandle, stopHandle)
                },
            )
        }
    } finally {
        owned?.close()
    }
}
