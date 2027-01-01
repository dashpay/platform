package org.dashfoundation.dashsdk.reactnative

import android.content.Context
import android.util.Log
import kotlinx.coroutines.CoroutineExceptionHandler
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.config.SdkConfig
import org.dashfoundation.dashsdk.persistence.DashDatabase
import org.dashfoundation.dashsdk.security.KeySecurityPolicy
import org.dashfoundation.dashsdk.security.WalletStorage
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager
import org.dashfoundation.dashsdk.wallet.ShieldedBalanceUpdate

/** An open devnet: the name SPV announces, and the quorum service the SDK was created with. */
internal data class OpenDevnet(val name: String, val quorumUrl: String)

/**
 * One open manager: what `openManager` built, held until `closeManager` or
 * the module's teardown.
 */
internal class ManagerEntry(
    val id: String,
    val network: Network,
    val sdk: Sdk,
    val database: DashDatabase,
    val walletStorage: WalletStorage,
    val manager: PlatformWalletManager,
    /** Collects the manager's signals into events; cancelled on close. */
    val events: Job,
    /** The devnet the manager was opened on; `null` on every other network. */
    val devnet: OpenDevnet?,
) {
    /** Orders `stopSpv` with a start that is still looking its peers up. */
    val spvStarts = PendingSpvStarts()

    /** Run by [KotlinSdkBackend.close], before anything of the manager is closed. */
    internal val closeHooks = CloseHooks { message, error -> Log.w(KotlinSdkBackend.TAG, message, error) }

    /**
     * Runs [hook] when this manager's close begins (`closeManager`, or the
     * teardown of the module that opened it), before the SDK's own teardown;
     * at once when it has already begun. The registry has forgotten the id by
     * then. An area module cancels here what it started for this manager:
     * its event collectors, its loops. On any thread; [hook] must not block.
     */
    fun onClose(hook: () -> Unit) = closeHooks.add(hook)

    /** The loaded wallet [walletId] names. */
    fun wallet(walletId: ByteArray): ManagedPlatformWallet =
        manager.wallet(forWalletId = walletId) ?: throw BridgeException("walletId names no wallet loaded in this manager")
}

/**
 * The Kotlin SDK's objects behind [ManagerRegistry]: per manager its own
 * `Sdk` and `PlatformWalletManager` (no `BiometricGate`); per process one
 * Room database, built on first use and never closed, like the app's.
 */
internal class KotlinSdkBackend(private val context: Context) : ManagerBackend<WalletStorage, ManagerEntry> {
    private var database: DashDatabase? = null

    /** `WalletStorage(context)`'s own policy: what an omitted `androidKeySecurityPolicy` gets. */
    private val sdkDefaultPolicy: KeySecurityPolicy by lazy { WalletStorage(context).keySecurityPolicy }

    override fun defaultPolicy(): KeySecurityPolicy = sdkDefaultPolicy

    override fun createStorage(policy: KeySecurityPolicy?): WalletStorage =
        if (policy == null) WalletStorage(context) else WalletStorage(context, policy)

    override suspend fun open(
        id: String,
        options: OpenOptions,
        storage: WalletStorage,
        owner: ManagerOwner,
    ): ManagerEntry {
        val database = database()
        // The name is checked by the SDK also when a URL is given: SPV uses it.
        val devnet = options.devnet?.let {
            val ownUrl = Sdk.devnetQuorumBaseUrl(it.name)
            OpenDevnet(it.name, it.quorumUrl ?: ownUrl)
        }
        val config = SdkConfig(network = options.network, quorumUrl = devnet?.quorumUrl)
        val provider = options.contextProvider
        val sdk = if (provider == null) Sdk.create(config) else Sdk.create(config, provider)
        val manager = try {
            // An omitted option is left out of the call, so the Kotlin SDK's
            // own default applies.
            val stores = options.storesPostQuantumAddresses
            if (stores == null) {
                PlatformWalletManager(sdk, options.network, database, storage)
            } else {
                PlatformWalletManager(sdk, options.network, database, storage, storesP2pqkhAddresses = stores)
            }
        } catch (error: Throwable) {
            runCatching { sdk.closeSuspending() }
            throw error
        }
        val events = collectEvents(id, manager, owner)
        return ManagerEntry(id, options.network, sdk, database, storage, manager, events, devnet)
    }

    /** The manager first, as it serves the SDK, then the SDK, even when the manager's teardown threw. */
    override suspend fun close(manager: ManagerEntry) {
        try {
            manager.closeHooks.run()
            manager.events.cancelAndJoin()
            manager.manager.closeSuspending()
        } finally {
            manager.sdk.closeSuspending()
        }
    }

    private fun database(): DashDatabase = synchronized(this) {
        database ?: DashDatabase.create(context).also { database = it }
    }

    /**
     * Collects the manager's signals into events from now on: the SDK's
     * `syncEvents` keeps no history, so collection starts before `open`
     * returns (`UNDISPATCHED` subscribes in this call).
     *
     * - `syncEvents`: the shielded progress, tree progress and pass
     *   completion events ([Events.syncEvent]).
     * - `shieldedBalances`: a `shieldedBalance` event for every wallet whose
     *   latest update changed ([Events.changedBalances]).
     * - `dashPaySyncIsSyncing`: a `dashPaySyncing` event when it changes; its
     *   value at subscription is a state, not a change, and is skipped.
     * - `lastResolvedPendingOperation`: a `pendingOperationResolved` event for
     *   every operation it holds. The manager is new, so one it already holds
     *   at subscription was closed just now and is sent too; `null` is the SDK
     *   clearing it as the manager closes.
     */
    private fun collectEvents(managerId: String, manager: PlatformWalletManager, owner: ManagerOwner): Job {
        val job = SupervisorJob()
        val scope = CoroutineScope(job + Dispatchers.Default + logFailures)
        scope.launch(start = CoroutineStart.UNDISPATCHED) {
            manager.syncEvents.collect { event ->
                Events.syncEvent(managerId, event)?.let(owner::emit)
            }
        }
        scope.launch(start = CoroutineStart.UNDISPATCHED) {
            var previous = emptyMap<String, ShieldedBalanceUpdate>()
            manager.shieldedBalances.collect { next ->
                for (update in Events.changedBalances(previous, next)) {
                    owner.emit(Events.shieldedBalance(managerId, update))
                }
                previous = next
            }
        }
        scope.launch(start = CoroutineStart.UNDISPATCHED) {
            manager.dashPaySyncIsSyncing.drop(1).collect { syncing ->
                owner.emit(Events.dashPaySyncing(managerId, syncing))
            }
        }
        scope.launch(start = CoroutineStart.UNDISPATCHED) {
            manager.lastResolvedPendingOperation.filterNotNull().collect { operation ->
                owner.emit(Events.pendingOperationResolved(managerId, operation))
            }
        }
        return job
    }

    companion object {
        const val TAG = "DashSdkReactNative"

        /** Logs what an event collector or a teardown throws instead of letting it end the process. */
        private val logFailures = CoroutineExceptionHandler { _, error ->
            Log.w(TAG, "Unexpected failure in the React Native module", error)
        }

        @Volatile
        private var shared: ManagerRegistry<WalletStorage, ManagerEntry>? = null

        /** The process's registry over the Kotlin SDK, built by the first module. */
        fun registry(context: Context): ManagerRegistry<WalletStorage, ManagerEntry> =
            shared ?: synchronized(this) {
                shared ?: ManagerRegistry(
                    backend = KotlinSdkBackend(context.applicationContext),
                    teardownScope = CoroutineScope(SupervisorJob() + Dispatchers.IO + logFailures),
                    report = { message, error -> Log.w(TAG, message, error) },
                ).also { shared = it }
            }
    }
}
