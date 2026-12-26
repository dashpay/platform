package org.dashfoundation.dashsdk.wallet

import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.persistence.DashDatabase
import org.dashfoundation.dashsdk.security.BiometricGate
import org.dashfoundation.dashsdk.security.WalletStorage

/**
 * Per-network manager caching semantics — the testable core behind
 * [WalletManagerStore], generic over the manager type `M` so unit tests
 * can drive it with a fake factory (no native library required).
 *
 * Keyed by [Network]. Each cache entry remembers the SDK handle it was
 * built against so a rebuilt SDK (handle change) invalidates the stale
 * manager. All mutation is serialized by a [Mutex].
 *
 * **Switching networks is close-after-publish**: the fresh manager is
 * stored and published to [activeManager] BEFORE the manager of the other
 * network is closed.
 *
 * **Replacing a network's own manager is close-first**: a stale manager
 * (its SDK was rebuilt, or it was closed) is closed BEFORE the factory
 * builds its replacement, because the two would use the same rows of
 * pending operations and one live manager uses a network's rows at a time.
 * If the stale manager was the active one, [activeManager] is null until
 * the replacement is published, and stays null if the factory fails.
 *
 * Either way no observer ever sees a closed manager as active.
 *
 * The SDK context `S` is passed per activate() call and reaches the
 * factory inside the mutex — never through shared mutable state — so
 * concurrent activations can never build a manager from another call's
 * SDK.
 *
 * @param isClosedOf probe: has this manager been closed?
 * @param closeOf tear down a manager. Suspending: teardown joins in-flight
 *   native calls, and [activate]/[closeAll] may run on the Main dispatcher
 *   (the network switch arrives from Compose), so it must suspend rather
 *   than block the caller's thread.
 * @param handleOf the native handle identifying an SDK context (a
 *   rebuilt SDK changes handle, invalidating the cached manager).
 * @param factory build a manager for `(network, sdk)`.
 */
internal class WalletManagerCache<S, M>(
    private val isClosedOf: (M) -> Boolean,
    private val closeOf: suspend (M) -> Unit,
    private val handleOf: (S) -> Long,
    private val factory: (network: Network, sdk: S) -> M,
) {
    private val lock = Mutex()
    private val managers = HashMap<Network, M>()
    private val managerSdkHandles = HashMap<Network, Long>()

    private val _activeManager = MutableStateFlow<M?>(null)
    val activeManager: StateFlow<M?> = _activeManager.asStateFlow()

    suspend fun activate(network: Network, sdk: S, makeActive: Boolean): M =
        lock.withLock {
            val sdkHandle = handleOf(sdk)
            val cached = managers[network]
            val cachedHandle = managerSdkHandles[network]
            if (cached != null && !isClosedOf(cached) && cachedHandle == sdkHandle) {
                if (makeActive && _activeManager.value !== cached) _activeManager.value = cached
                return@withLock cached
            }

            // The network's own stale manager goes first: its replacement
            // uses the same pending operation rows. A stale manager that is
            // the active one is unpublished before it is closed, and its
            // replacement is published in its place even when the caller
            // did not ask to switch.
            val replacesActive = cached != null && _activeManager.value === cached
            if (cached != null) {
                if (replacesActive) _activeManager.value = null
                managers.remove(network)
                managerSdkHandles.remove(network)
                runCatching { closeOf(cached) }
            }

            val manager = factory(network, sdk)
            managers[network] = manager
            managerSdkHandles[network] = sdkHandle

            val previousActive = if (makeActive || replacesActive) {
                val prev = _activeManager.value
                _activeManager.value = manager // publish FIRST
                prev
            } else {
                null
            }

            // Retire the previously-active manager of another network
            // AFTER publishing.
            if (previousActive != null && previousActive !== manager) {
                runCatching { closeOf(previousActive) }
            }
            manager
        }

    fun manager(forNetwork: Network): M? =
        managers[forNetwork]?.takeUnless { isClosedOf(it) }

    suspend fun closeAll() = lock.withLock {
        _activeManager.value = null
        val all = managers.values.toList()
        managers.clear()
        managerSdkHandles.clear()
        all.forEach { runCatching { closeOf(it) } }
    }
}

/**
 * Per-network cache of [PlatformWalletManager]s and the currently-active
 * one — port of `WalletManagerStore.swift`.
 *
 * A [PlatformWalletManager] is network-locked at construction, so
 * switching networks means building a fresh manager for the target
 * network and tearing down the previous one. This is a thin binding over
 * [WalletManagerCache]:
 *
 * - [activate] get-or-builds the manager for a network and (by default)
 *   publishes it as [activeManager].
 * - [manager] returns a cached manager without building.
 * - [backgroundManager] get-or-builds a manager WITHOUT changing the
 *   active one (orphan-recovery routing to a wallet's original network).
 *
 * The store is not a singleton; hold one instance per app session.
 *
 * @param database shared Room database handed to every manager.
 * @param walletStorage shared Keystore-wrapped secret store.
 * @param biometricGate optional auth gate forwarded to each manager.
 * @param storesP2pqkhAddresses whether each manager stores the wallets' own
 *   post-quantum (P2PQKH) Platform addresses; see [PlatformWalletManager].
 *   Off in the constructor without it.
 */
class WalletManagerStore(
    private val database: DashDatabase,
    private val walletStorage: WalletStorage,
    private val biometricGate: BiometricGate?,
    private val storesP2pqkhAddresses: Boolean,
) {
    /** Its own constructor, not a default value, so callers compiled against it keep working. */
    constructor(
        database: DashDatabase,
        walletStorage: WalletStorage,
        biometricGate: BiometricGate? = null,
    ) : this(database, walletStorage, biometricGate, storesP2pqkhAddresses = false)

    private val cache = WalletManagerCache<Sdk, PlatformWalletManager>(
        isClosedOf = { it.isClosed },
        // closeSuspending, not close(): the switch arrives on Compose Main
        // and teardown joins an in-flight (network-bound) DashPay drain —
        // the blocking close() there is a textbook ANR.
        closeOf = { it.closeSuspending() },
        handleOf = { it.handle },
        factory = { network, sdk ->
            PlatformWalletManager(
                sdk,
                network,
                database,
                walletStorage,
                biometricGate,
                storesP2pqkhAddresses,
            )
        },
    )

    /** The currently-active manager, or null before the first [activate]. */
    val activeManager: StateFlow<PlatformWalletManager?> = cache.activeManager

    /**
     * Get-or-build the manager for [network] against [sdk], optionally
     * publishing it as [activeManager]. `require`s `sdk.network == network`
     * (the manager is network-locked). Idempotent when the cached manager
     * was built against the same live SDK handle; a rebuilt SDK replaces
     * the stale manager, which is closed before its replacement is built
     * ([activeManager] is null meanwhile if it was the active one). A
     * switch to another network publishes the new manager before it closes
     * the old one. Both orders are the underlying cache's.
     */
    suspend fun activate(
        network: Network,
        sdk: Sdk,
        makeActive: Boolean = true,
    ): PlatformWalletManager {
        require(sdk.network == network) {
            "activate: sdk.network=${sdk.network} does not match requested network=$network"
        }
        return cache.activate(network, sdk, makeActive)
    }

    /** The cached manager for [network], or null if none is activated. */
    fun manager(forNetwork: Network): PlatformWalletManager? = cache.manager(forNetwork)

    /**
     * Get-or-build the manager for [network] WITHOUT changing the active
     * one — port of Swift `backgroundManager(for:)`.
     */
    suspend fun backgroundManager(network: Network, sdk: Sdk): PlatformWalletManager =
        activate(network, sdk, makeActive = false)

    /** Close every cached manager and clear the store. */
    suspend fun closeAll() = cache.closeAll()
}
