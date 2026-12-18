package org.dashfoundation.dashsdk.reactnative

import android.content.Context
import android.util.Log
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import kotlinx.coroutines.CoroutineExceptionHandler
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.config.SdkConfig
import org.dashfoundation.dashsdk.persistence.DashDatabase
import org.dashfoundation.dashsdk.security.KeySecurityPolicy
import org.dashfoundation.dashsdk.security.WalletStorage
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager
import org.dashfoundation.dashsdk.wallet.ShieldedBalanceUpdate

/** The arguments of `openManager`, converted from `NativeOpenManagerOptions`. */
internal data class OpenOptions(
    val network: Network,
    /** `null`: the SDK's own default, `Sdk.create(config)`. */
    val contextProvider: Sdk.ContextProviderKind?,
    /** `null`: the SDK's own default, `WalletStorage(context)`. */
    val keySecurityPolicy: KeySecurityPolicy?,
) {
    companion object {
        /** Reads the strings of `NativeOpenManagerOptions`; `iosStorePath` is iOS only and not passed. */
        fun of(network: String, contextProvider: String?, androidKeySecurityPolicy: String?): OpenOptions =
            OpenOptions(
                network = network(network),
                contextProvider = when (contextProvider) {
                    null -> null
                    "trusted" -> Sdk.ContextProviderKind.TRUSTED
                    "adaptive" -> Sdk.ContextProviderKind.ADAPTIVE
                    else -> throw BridgeException(
                        "contextProvider must be 'trusted' or 'adaptive', got '$contextProvider'",
                    )
                },
                keySecurityPolicy = when (androidKeySecurityPolicy) {
                    null -> null
                    "authGated" -> KeySecurityPolicy.AUTH_GATED
                    "deviceBound" -> KeySecurityPolicy.DEVICE_BOUND
                    else -> throw BridgeException(
                        "androidKeySecurityPolicy must be 'authGated' or 'deviceBound', " +
                            "got '$androidKeySecurityPolicy'",
                    )
                },
            )

        /** The contract's `Network`: the networks this version supports. */
        fun network(name: String): Network = when (name) {
            "mainnet" -> Network.MAINNET
            "testnet" -> Network.TESTNET
            else -> throw BridgeException("network must be 'mainnet' or 'testnet', got '$name'")
        }
    }
}

/** The module a manager belongs to: it receives the manager's events, and its teardown closes the manager. */
internal interface ManagerOwner {
    /** Set once the module is torn down; a manager that finishes opening after that is closed again. */
    val isTornDown: Boolean

    /** Delivers one event to JavaScript. Must not throw. */
    fun emit(event: Map<String, Any?>)
}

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
    val owner: ManagerOwner,
    /** Collects the manager's signals into events; cancelled on close. */
    val events: Job,
) {
    /** The loaded wallet [walletIdHex] names. */
    fun wallet(walletIdHex: String, field: String = "walletId"): ManagedPlatformWallet {
        val walletId = Marshal.bytes(walletIdHex, field, ByteLength.WALLET_ID)
        return manager.wallet(forWalletId = walletId)
            ?: throw BridgeException("No wallet $walletIdHex is loaded in manager $id")
    }
}

/**
 * The managers this process has open, by the id `openManager` issued.
 * Process-wide rather than per module: a JavaScript reload builds a new
 * module while the old one's managers are still closing, and the new
 * module's `openManager` waits for that teardown under the same lock.
 *
 * One manager per network: each open creates its own SDK, and the Kotlin SDK
 * refuses a second manager only on the same SDK, so two managers of one
 * network would both run over the one Room database and secrets store. A
 * second open of a network that has an open manager is refused before
 * anything is created. Each manager's SDK is closed with it.
 *
 * The Room database and each `WalletStorage` are built once per process and
 * shared, as KotlinExampleApp's container shares them across its
 * per-network managers. They are never closed: they live as long as the
 * process, like the app's.
 */
internal object ManagerRegistry {
    private const val TAG = "DashSdkReactNative"

    private val lock = Mutex()

    // Written under [lock]; read without it by the module's calls.
    private val entries = ConcurrentHashMap<String, ManagerEntry>()

    // Read and written under [lock].
    private var database: DashDatabase? = null
    private val storages = HashMap<KeySecurityPolicy?, WalletStorage>()

    /** Logs what a collector or a teardown throws instead of letting it end the process. */
    private val logFailures = CoroutineExceptionHandler { _, error ->
        Log.w(TAG, "Unexpected failure in the React Native module", error)
    }

    /** Runs teardowns that outlive the module that started them. */
    private val teardownScope = CoroutineScope(SupervisorJob() + Dispatchers.IO + logFailures)

    /** The entry of [managerId]. */
    fun get(managerId: String): ManagerEntry =
        entries[managerId] ?: throw BridgeException("Unknown manager id '$managerId'")

    /**
     * Builds the SDK, the manager and its event collection, and returns the
     * new manager's id. Refused, before anything is created, for a network
     * that already has an open manager. Not cancellable once started: a
     * cancellation part way would leave native objects no entry holds. If
     * [owner] was torn down meanwhile, the manager is closed again and this
     * throws.
     */
    suspend fun open(context: Context, options: OpenOptions, owner: ManagerOwner): String =
        withContext(NonCancellable) {
            lock.withLock {
                val open = entries.values.firstOrNull { it.network == options.network }
                if (open != null) {
                    throw BridgeException(
                        "${options.network.networkName} already has an open manager (${open.id}); " +
                            "close it before opening another",
                    )
                }
                val database = database ?: DashDatabase.create(context).also { database = it }
                val walletStorage = storages.getOrPut(options.keySecurityPolicy) {
                    val policy = options.keySecurityPolicy
                    if (policy == null) WalletStorage(context) else WalletStorage(context, policy)
                }
                val sdk = createSdk(options)
                val manager = try {
                    PlatformWalletManager(sdk, options.network, database, walletStorage)
                } catch (error: Throwable) {
                    runCatching { sdk.closeSuspending() }
                    throw error
                }
                if (owner.isTornDown) {
                    closeManagerAndSdk(manager, sdk)
                    throw BridgeException("The React Native module was torn down while the manager opened")
                }
                val id = UUID.randomUUID().toString()
                entries[id] = ManagerEntry(
                    id = id,
                    network = options.network,
                    sdk = sdk,
                    database = database,
                    walletStorage = walletStorage,
                    manager = manager,
                    owner = owner,
                    events = collectEvents(id, manager, owner),
                )
                id
            }
        }

    /**
     * Stops the manager's events, closes the manager with
     * `closeSuspending()`, then its SDK. The network can be opened again once
     * this returns. Not cancellable once started, as the SDK's own teardown
     * is not.
     */
    suspend fun close(managerId: String) {
        withContext(NonCancellable) {
            lock.withLock {
                val entry = entries.remove(managerId)
                    ?: throw BridgeException("Unknown manager id '$managerId'")
                entry.events.cancelAndJoin()
                closeManagerAndSdk(entry.manager, entry.sdk)
            }
        }
    }

    /**
     * Closes every manager [owner] opened, in the background: called from
     * the module's `invalidate`, which must not block. The owned managers
     * are listed under the lock, so a manager whose `open` holds it is
     * either listed here or sees [ManagerOwner.isTornDown] and closes
     * itself. A later `open` waits for these teardowns under the lock.
     */
    fun closeAllOwnedBy(owner: ManagerOwner) {
        teardownScope.launch {
            val owned = lock.withLock { entries.values.filter { it.owner === owner }.map { it.id } }
            for (managerId in owned) {
                try {
                    close(managerId)
                } catch (error: BridgeException) {
                    // Closed meanwhile by a closeManager.
                } catch (error: Throwable) {
                    Log.w(TAG, "Closing manager $managerId failed", error)
                }
            }
        }
    }

    /** The manager first, as it serves the SDK, then the SDK, even when the manager's teardown threw. */
    private suspend fun closeManagerAndSdk(manager: PlatformWalletManager, sdk: Sdk) {
        try {
            manager.closeSuspending()
        } finally {
            sdk.closeSuspending()
        }
    }

    private suspend fun createSdk(options: OpenOptions): Sdk {
        val config = SdkConfig(network = options.network)
        val provider = options.contextProvider
        return if (provider == null) Sdk.create(config) else Sdk.create(config, provider)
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
        return job
    }
}
