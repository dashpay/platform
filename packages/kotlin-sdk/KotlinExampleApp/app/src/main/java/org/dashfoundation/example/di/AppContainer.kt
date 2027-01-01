package org.dashfoundation.example.di

import android.content.Context
import androidx.datastore.preferences.core.booleanPreferencesKey
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.preferencesDataStore
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.withLock
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.persistence.DashDatabase
import org.dashfoundation.dashsdk.wallet.allIdentityTokenSyncRows
import org.dashfoundation.dashsdk.wallet.discoverP2pqkhAddresses
import org.dashfoundation.example.services.runWalletSyncOperationsBestEffort
import org.dashfoundation.example.services.shielded.asWalletDrainWallet
import org.dashfoundation.example.services.tokens.IdentityTokenSync
import org.dashfoundation.example.state.AppState
import org.dashfoundation.example.state.AppUiState
import org.dashfoundation.example.util.Base58
import org.dashfoundation.example.util.hexToBytes
import org.dashfoundation.example.util.toHex

private val Context.preferencesStore by preferencesDataStore(name = "example_prefs")

/**
 * Manual dependency container — the literal translation of the seven
 * `@StateObject` + `.environmentObject(...)` injections in
 * `SwiftExampleAppApp.swift`. No DI framework: constructor injection keeps
 * the example readable for SDK adopters.
 *
 * Lifetime: one per process, owned by [org.dashfoundation.example.ExampleApplication].
 */
class AppContainer(private val context: Context) {

    val applicationScope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)

    val database: DashDatabase = DashDatabase.create(context)

    val dataStore = context.preferencesStore

    val appState = AppState(
        dataStore,
        applicationScope,
        loadStoredContracts = ::loadKnownContractsIntoSdk,
    )

    val dashPayActiveIdentityStore =
        org.dashfoundation.example.ui.dashpay.DashPayActiveIdentityStore(dataStore)

    val dashPayActiveIdentityRestorationCoordinator =
        org.dashfoundation.example.ui.dashpay.DashPayActiveIdentityRestorationCoordinator(
            dashPayActiveIdentityStore,
        )

    /** Once-per-identity distributions this device knows were already claimed. */
    val oncePerIdentityClaimStore =
        org.dashfoundation.example.services.tokens.OncePerIdentityClaimStore(dataStore)

    /** The signed app transition of each network whose end is not known. */
    val signedAppTransitionStore =
        org.dashfoundation.example.services.transitions.SignedAppTransitionStore(dataStore)

    /** The requests of [scope] whose outcome this device does not know. */
    fun requestHolds(scope: String) = org.dashfoundation.example.services.holds.RequestHolds(dataStore, scope)

    val appUiState = AppUiState()

    /** Fast-cadence SPV progress feed for the global overlay (A-M4 wires the source). */
    val syncOverlayState = org.dashfoundation.example.state.SyncOverlayState()

    /** Keystore-wrapped secret store (mnemonics + identity keys). */
    val walletStorage = org.dashfoundation.dashsdk.security.WalletStorage(context)

    /**
     * Device-local DashPay contact metadata (alias / note / hidden / DPNS
     * hint). A single shared instance so a write's `version` bump invalidates
     * every DashPay screen that reads through it — a per-screen instance would
     * only recompose its own creator.
     */
    val dashPayContactMetaStore by lazy {
        org.dashfoundation.example.ui.dashpay.DashPayContactMetaStore(context)
    }

    /**
     * Auth gate for secret reveals / out-of-window key access. The
     * container is Application-scoped, so the gate is a delegating shell;
     * MainActivity binds the real Activity-bound `AuthPrompt` on create
     * (the B-M2 injection point). `KeystoreSigner` receives the same
     * instance via [walletManagerStore]'s manager factory.
     */
    val biometricGate = org.dashfoundation.example.services.auth.DelegatingBiometricGate()

    /**
     * Per-network wallet manager cache — port of `WalletManagerStore.swift`.
     * Activated during [bootstrap] and on every network switch (the AppRoot
     * observer). Its managers store the wallets' own post-quantum Platform
     * addresses, the only ones credits can arrive at from protocol version 16.
     */
    val walletManagerStore = org.dashfoundation.dashsdk.wallet.WalletManagerStore(
        database = database,
        walletStorage = walletStorage,
        biometricGate = biometricGate,
        storesP2pqkhAddresses = true,
    )

    /**
     * The search for each wallet's post-quantum Platform addresses and how
     * the last one ended (ADDR-26). Rust derives what a wallet is missing
     * and syncs until nothing is, in one call; the app asks once for each
     * wallet a manager loads or creates ([rebindWalletScopedServices]) and
     * when the user asks again ([findPostQuantumAddresses]). App-scoped, so
     * a search outlives the screen that shows it.
     */
    val p2pqkhDiscoveryCoordinator =
        org.dashfoundation.example.services.P2pqkhDiscoveryCoordinator(
            applicationScope,
        ) { manager: org.dashfoundation.dashsdk.wallet.PlatformWalletManager, walletId ->
            // Cancelling this call stops the search in Rust.
            manager.discoverP2pqkhAddresses(walletId)
        }

    /**
     * In-flight identity registrations — port of the
     * `RegistrationCoordinator` iOS hosts on `PlatformWalletManager`. Held
     * here (Application-scoped) because a single active-network manager is in
     * play at a time via [walletManagerStore]; a network switch tears down
     * the manager and any registrations belonged to the prior network
     * anyway. Its retention sweep runs on [applicationScope].
     */
    val registrationCoordinator =
        org.dashfoundation.example.services.RegistrationCoordinator(applicationScope)

    /**
     * In-flight "fund a Platform address from an asset lock" attempts —
     * port of the `AddressFundFromAssetLockCoordinator` iOS hosts on
     * `PlatformWalletManager`. App-scoped for the same reasons as
     * [registrationCoordinator]; its retention sweep runs on
     * [applicationScope].
     */
    val addressFundCoordinator =
        org.dashfoundation.example.services.assetlock.AddressFundFromAssetLockCoordinator(
            applicationScope,
        )

    /**
     * In-flight "shield funds from an asset lock" attempts — port of the
     * `ShieldedFundFromAssetLockCoordinator`. Enforces per-wallet
     * serialization on top of per-slot single-flight.
     */
    val shieldedFundCoordinator =
        org.dashfoundation.example.services.shielded.ShieldedFundFromAssetLockCoordinator(
            applicationScope,
        )

    /**
     * In-flight shields from an identity's balance (type 21), top-ups of
     * an identity from the shielded pool (type 22) and shielded tips to a
     * DashPay username, held past the screen
     * that started them so a rotation or tab switch cannot start a second
     * payment while the first is proving.
     */
    val shieldedIdentityPaymentCoordinator =
        org.dashfoundation.example.services.shielded.ShieldedIdentityPaymentCoordinator(
            applicationScope,
        )

    /**
     * The shielded transfer a form started, held in memory past that form.
     * What holds a wallet after one that may have been sent is the wallet's
     * own (`PlatformWalletManager.shieldedTransferHold`), not kept here.
     */
    val shieldedTransferCoordinator =
        org.dashfoundation.example.services.shielded.ShieldedTransferCoordinator(applicationScope)

    /**
     * MIGRATION, to be removed one release later: the records by which
     * earlier versions of the app held a wallet after a shielded transfer.
     */
    val legacyShieldedTransferHolds =
        org.dashfoundation.example.services.shielded.LegacyShieldedTransferHolds(applicationScope, dataStore)

    /**
     * The contact requests being sent, replies and rotations included. Some are
     * paid for, and none may be lost, so each is held past the screen that
     * started it.
     */
    internal val contactRequestCoordinator =
        org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator(applicationScope)

    /** What became of the looks before a contact request, for a screen that comes back. */
    internal val contactRequestLooks = org.dashfoundation.example.ui.dashpay.ContactRequestLooks()

    /** The scanned contact codes that the user is asked about, by their owner. In memory only (`AddContactForm`). */
    internal val scannedCodes = mutableMapOf<String, String>()

    /** How far the contact requests of each identity were read, held past the list that reads them. */
    internal val contactRequestReads = org.dashfoundation.example.ui.dashpay.ContactRequestReads(applicationScope)

    /**
     * In-flight creates of private document entries (type 29) and the requests that may have
     * gone through, held past the screen that started them so going back or a rotation cannot
     * lose a create's outcome or start the same create again.
     */
    val privateDocumentEntryCreateCoordinator =
        org.dashfoundation.example.services.shielded.PrivateDocumentEntryCreateCoordinator(
            applicationScope,
        )

    /**
     * Core to shielded "Max" transfers: the stored operation ids and what
     * Rust last reported for each. Port of the `WalletDrainCoordinator` iOS
     * hosts on `PlatformWalletManager`. App-scoped so a transfer survives
     * its screen, and reads the SDK database's `wallet_drain_operations`
     * table, so a stored id survives the process.
     */
    val walletDrainCoordinator =
        org.dashfoundation.example.services.shielded.WalletDrainCoordinator(
            store = org.dashfoundation.example.services.shielded.RoomWalletDrainOperationStore(
                database.walletDrainOperationDao(),
            ),
            fundingCoordinator = shieldedFundCoordinator,
        )

    /**
     * Ephemeral pricing / purchase-eligibility for the state-transition
     * catalog — port of `TransitionState.swift`. App-scoped (the Swift
     * `@StateObject` lives on the app) so it survives category ↔ detail
     * navigation within a single build session.
     */
    val transitionState = org.dashfoundation.example.state.TransitionState()

    /** BLAST platform-address sync state reflected to the UI (A-M4). */
    val platformBalanceSyncService =
        org.dashfoundation.dashsdk.services.PlatformBalanceSyncService(database)

    /** Shielded (Orchard) sync state reflected to the UI (A-M4). */
    val shieldedService = org.dashfoundation.dashsdk.services.ShieldedService()

    private var spvOverlayJob: kotlinx.coroutines.Job? = null
    private var rebindJob: kotlinx.coroutines.Job? = null
    private var tokenWatchJob: kotlinx.coroutines.Job? = null

    /**
     * Activate the manager for the current SDK/network, load wallets, and
     * rebind the wallet-scoped services — port of
     * `SwiftExampleAppApp.rebindWalletScopedServices`.
     */
    suspend fun activateManager() {
        val sdk = appState.sdk.value ?: return
        val manager = dashPayActiveIdentityRestorationCoordinator.restore(
            network = sdk.network,
            loadWallets = {
                val previousManager = walletManagerStore.activeManager.value
                val activatedManager = walletManagerStore.activate(sdk.network, sdk)
                // What was read is in the memory of the one before. Of the
                // requests only what it refused goes: a paid one the new
                // manager knows less of.
                if (previousManager != null && previousManager !== activatedManager) {
                    contactRequestReads.forgetAll()
                    contactRequestCoordinator.walletReplaced()
                    // Bound again once the new manager's wallets are loaded. If
                    // that fails it must not go on showing the old wallet.
                    shieldedService.unbind()
                }
                // Before the wallets load: the Sync tab's Platform balance is
                // then the new network's during the load, and also when the
                // load fails.
                platformBalanceSyncService.configure(activatedManager)
                // The manager now serves the SDK its SPV quorum keys.
                appState.refreshQuorumSource()
                // Rust starts every manager with streaming off: apply the
                // saved preference before its sync loops start the watch.
                applyStreamPlatformAddresses(activatedManager)
                // Open the shielded store before any wallet is loaded or
                // created: this app's persister keeps the private contact
                // request scan state, so Rust holds every wallet published
                // while no store is configured (code 72) until its private
                // payment journal is read, and a later bind may never come (no
                // mnemonic, declined biometric). With the store open first,
                // each wallet's journal is read as it is published, and the
                // binds' own calls on the same path are no-ops. A failure is
                // recorded and retried; the wallets stay held meanwhile.
                configureShieldedStore(activatedManager)
                activatedManager.loadPersistedWallets()
                org.dashfoundation.example.ui.dashpay.DashPayWalletLoad(
                    value = activatedManager,
                    loadedWalletIdsHex = activatedManager.wallets.value.keys,
                )
            },
            loadWalletOwnedIdentities = {
                database.identityDao()
                    .observeWalletOwnedByNetwork(sdk.network.ffiValue)
                    .first()
            },
        )

        // Ask Rust what became of every Max transfer stored before the last
        // process ended (← the launch reconcile in `SwiftExampleAppApp.swift`).
        // Its own coroutine: each read loads the wallet list from the store,
        // and activation must not wait on that.
        applicationScope.launch { reconcileWalletDrains(manager) }

        // Bind the wallet-scoped services against the deterministic first
        // wallet now, and re-bind whenever the wallet set changes (create /
        // import / remove) so a wallet created mid-session binds and starts
        // syncing without an app relaunch. `drop(1)` skips the current set,
        // already bound by the direct call above.
        rebindWalletScopedServices(manager)
        rebindJob?.cancel()
        rebindJob = applicationScope.launch {
            manager.wallets
                .map { it.keys }
                .distinctUntilChanged()
                .drop(1)
                .collect { rebindWalletScopedServices(manager) }
        }

        // Rust starts every manager with no token balance to follow: register
        // the stored identities and tokens now, and again whenever one of
        // them arrives or goes. New ones are read at once, not at the next
        // timed pass.
        tokenWatchJob?.cancel()
        tokenWatchJob = applicationScope.launch {
            combine(
                database.identityDao().observeWalletOwnedByNetwork(sdk.network.ffiValue),
                database.tokenDao().observeTokensByNetwork(sdk.network.ffiValue),
            ) { identities, tokens ->
                identities.map { it.identityId.toHex() }.toSet() to tokens.map { it.id.toHex() }.toSet()
            }
                .distinctUntilChanged()
                .collect { if (refreshIdentityTokenWatch(manager, sdk)) syncIdentityTokens(manager) }
        }

        // Adapt the SDK's SPV progress into the app's overlay feed. Only
        // the leaf overlay composable collects it (ContentView.swift
        // leaf-isolation note).
        val publisher = org.dashfoundation.dashsdk.services.SpvProgressPublisher(manager)
        spvOverlayJob?.cancel()
        spvOverlayJob = applicationScope.launch {
            launch {
                // Not the pass the flow holds already: it says nothing about a
                // search that failed after it.
                manager.lastPlatformAddressSyncEvent.drop(1).collect { pass ->
                    val succeeded = pass?.walletResults.orEmpty().filter { it.success }
                    p2pqkhDiscoveryCoordinator.balancePassSucceeded(
                        manager,
                        succeeded.mapTo(HashSet()) { it.walletId.toHex() },
                    )
                }
            }
            publisher.progress.collect { p ->
                // In Auto the SDK's quorum source follows SPV readiness
                // (← QuorumSourceRefresh in SwiftExampleAppApp.swift). Its
                // own coroutine: the read can wait on the SPV client, and the
                // overlay must not.
                applicationScope.launch { appState.refreshQuorumSource() }
                syncOverlayState.publish(
                    org.dashfoundation.example.state.SpvProgress(
                        phaseTitle = p.phaseTitle,
                        overallPercentage = p.overallPercentage,
                        isSyncing = p.isSyncing,
                    ).takeIf { p.isSyncing },
                )
            }
        }
    }

    /**
     * Register the active network's stored identities and tokens with the
     * token sync and run one pass now, for a token screen that opens. In the
     * application scope: leaving the screen does not cancel the pass.
     */
    fun refreshIdentityTokens() {
        val manager = walletManagerStore.activeManager.value ?: return
        val sdk = appState.sdk.value ?: return
        // During a network switch the new SDK is published before its
        // manager: never pair them across networks.
        if (manager.network != sdk.network) return
        applicationScope.launch {
            refreshIdentityTokenWatch(manager, sdk)
            syncIdentityTokens(manager)
        }
    }

    /**
     * Run [delete], which removes stored contracts, tokens or identities,
     * without leaving their balances watched. The active network's identities
     * are registered with no tokens first, so a token sync pass that is
     * reading them stores nothing afterwards, and [delete] runs under the same
     * lock, so a refresh queued meanwhile sees the rows gone. What is left is
     * watched again after that. Returns false, and does not delete, when the
     * watches could not be cleared; with no active manager nothing is
     * watched, and it just deletes.
     */
    suspend fun unwatchTokensThenDelete(delete: suspend () -> Unit): Boolean {
        val manager = walletManagerStore.activeManager.value
            ?: return IdentityTokenSync.withWatchLock { delete(); true }
        return try {
            IdentityTokenSync.clear(
                readIdentityIds = {
                    database.identityDao().observeWalletOwnedByNetwork(manager.network.ffiValue).first()
                        .map { it.identityId }
                },
                register = manager::registerIdentityForTokenSync,
                then = delete,
            )
        } finally {
            refreshIdentityTokens()
        }
    }

    private suspend fun refreshIdentityTokenWatch(
        manager: org.dashfoundation.dashsdk.wallet.PlatformWalletManager,
        sdk: Sdk,
    ): Boolean = IdentityTokenSync.refresh(
        readIdentityIds = {
            database.identityDao().observeWalletOwnedByNetwork(sdk.network.ffiValue).first()
                .map { it.identityId }
        },
        readTokens = { database.tokenDao().getTokensByNetwork(sdk.network.ffiValue) },
        readWatched = { manager.allIdentityTokenSyncRows().map { it.identityId to it.tokenId } },
        calculateTokenId = sdk.tokenQueries::calculateTokenId,
        register = manager::registerIdentityForTokenSync,
    )

    private suspend fun syncIdentityTokens(
        manager: org.dashfoundation.dashsdk.wallet.PlatformWalletManager,
    ) {
        try {
            manager.syncIdentityTokensNow()
        } catch (e: kotlinx.coroutines.CancellationException) {
            throw e
        } catch (e: Exception) {
            android.util.Log.w(TAG, "Failed to sync token balances", e)
        }
    }

    /**
     * Held while the stream preference is applied to a manager, so the last
     * change is the one each manager keeps.
     */
    private val streamPreferenceLock = kotlinx.coroutines.sync.Mutex()

    /**
     * Save the Sync tab's "Stream platform addresses" preference and apply
     * it to the active manager.
     */
    fun setStreamPlatformAddresses(enabled: Boolean) {
        appState.setStreamPlatformAddresses(enabled)
        val manager = walletManagerStore.activeManager.value ?: return
        applicationScope.launch { applyStreamPlatformAddresses(manager) }
    }

    /**
     * Set [manager]'s platform address streaming to the saved preference,
     * read under [streamPreferenceLock] so the latest pick wins. A failure is
     * logged: the manager keeps polling, which is the default.
     */
    private suspend fun applyStreamPlatformAddresses(
        manager: org.dashfoundation.dashsdk.wallet.PlatformWalletManager,
    ) {
        streamPreferenceLock.withLock {
            try {
                manager.setStreamPlatformAddresses(appState.streamPlatformAddresses.value)
            } catch (e: kotlinx.coroutines.CancellationException) {
                throw e
            } catch (e: Exception) {
                android.util.Log.w(TAG, "Failed to apply the platform address streaming preference", e)
            }
        }
    }

    /**
     * Read the status of every stored Max transfer of [manager]'s network
     * whose wallet is loaded. Sends nothing.
     */
    private suspend fun reconcileWalletDrains(
        manager: org.dashfoundation.dashsdk.wallet.PlatformWalletManager,
    ) {
        if (!shieldedService.isAvailable) return
        try {
            walletDrainCoordinator.refreshFromStore()
            walletDrainCoordinator.reconcile(
                network = manager.network,
                walletIds = manager.wallets.value.keys.map { it.hexToBytes() },
                wallet = manager.asWalletDrainWallet(),
            )
        } catch (e: kotlinx.coroutines.CancellationException) {
            throw e
        } catch (e: Exception) {
            android.util.Log.w(TAG, "Failed to reconcile saved Max transfers", e)
        }
    }

    private val _shieldedStoreFailure = MutableStateFlow<String?>(null)

    /**
     * Why opening the active network's shielded store failed, until a later
     * attempt succeeds. The DashPay screens show it while the wallet's private
     * payments wait for that store, and retry it ([configureShieldedStoreAgain]).
     * ← Swift `WalletManagerStore.shieldedStoreFailures`.
     */
    val shieldedStoreFailure: StateFlow<String?> = _shieldedStoreFailure.asStateFlow()

    /**
     * Open [manager]'s network's shielded store, recording why it failed, or
     * clearing that once it opens. A repeat on the same path does not wait
     * on the store.
     */
    private suspend fun configureShieldedStore(manager: org.dashfoundation.dashsdk.wallet.PlatformWalletManager) {
        if (!shieldedService.isAvailable) return
        try {
            manager.configureShielded(shieldedDbPath(manager.network))
            _shieldedStoreFailure.value = null
        } catch (e: kotlinx.coroutines.CancellationException) {
            throw e
        } catch (e: Exception) {
            _shieldedStoreFailure.value = e.message ?: e.toString()
            android.util.Log.w(TAG, "Failed to configure the shielded store", e)
        }
    }

    /**
     * Open the active network's shielded store again and return why it
     * failed, or null once it is open. On a store already open this asks the
     * wallet to retry restoring every wallet whose private payments are still
     * held, a restoration that failed after the store opened included; it
     * never waits on a busy store (a busy store defers the restoration to a
     * task).
     * ← Swift `WalletManagerStore.configureShieldedAgain(_:)`.
     */
    suspend fun configureShieldedStoreAgain(): String? {
        val manager = walletManagerStore.activeManager.value ?: return _shieldedStoreFailure.value
        configureShieldedStore(manager)
        return _shieldedStoreFailure.value
    }

    /**
     * Wallet-scoped rebind — drive the manager-wide sync loops from the
     * deterministic first wallet (← iOS `rebindWalletScopedServices` in
     * SwiftExampleAppApp.swift). Idempotent: `configureShielded` /
     * `bindShielded` and the start-if-not-running guards make repeated calls
     * (on every wallet-set change) safe.
     */
    /** The per-network commitment-tree store, as iOS `ShieldedService.dbPath(for:)` names it. */
    private fun shieldedDbPath(network: org.dashfoundation.dashsdk.Network): String =
        java.io.File(context.filesDir, "shielded_tree_${network.networkName}.sqlite").absolutePath

    private suspend fun rebindWalletScopedServices(
        manager: org.dashfoundation.dashsdk.wallet.PlatformWalletManager,
    ) {
        // A manager replaced by a network switch reports no wallets when it
        // closes. The services already belong to the one that replaced it.
        if (walletManagerStore.activeManager.value !== manager) return
        // Mirrors iOS `PlatformWalletManager.firstWallet` — the
        // lexicographically smallest wallet id; the map keys are fixed-width
        // lowercase hex, so string order equals byte order.
        val walletEntry = manager.wallets.value.entries.minByOrNull { it.key }
        if (walletEntry == null) {
            // No wallets on the active network: stop the loops and reset the
            // per-wallet service surfaces, so the Sync tab shows zeros instead
            // of leaking values from another network's wallet.
            runWalletSyncOperationsBestEffort(
                "platform address" to { manager.stopPlatformAddressSync() },
                "shielded" to { if (shieldedService.isAvailable) manager.stopShieldedSync() },
                "DashPay" to { manager.stopDashPaySync() },
                "DPNS" to { manager.stopDpnsSync() },
                "token" to { manager.stopIdentitySync() },
            ) { name, e -> android.util.Log.w(TAG, "Failed to stop the $name sync", e) }
            platformBalanceSyncService.reset()
            shieldedService.unbind()
        } else {
            val wallet = walletEntry.value
            try {
                // Re-attach the balance-sync UI reflector: a prior no-wallet
                // pass reset() it (nulling its manager), and without this the
                // Sync tab stays "Not synced yet" with Sync Now a no-op until
                // an app restart.
                platformBalanceSyncService.configure(manager)
                // Best-effort like iOS — failures (no mnemonic in the store,
                // declined biometric) leave the service unbound; bind() logs
                // and doesn't throw. dbPath mirrors iOS's
                // `ShieldedService.dbPath(for:)` naming
                // (`shielded_tree_<networkName>.sqlite`), rooted in filesDir.
                val shieldedDbPath = shieldedDbPath(manager.network)
                shieldedService.bind(
                    manager = manager,
                    walletId = wallet.walletId,
                    dbPath = shieldedDbPath,
                )
                // Engine-bind every OTHER loaded wallet into the shared
                // network-scoped shielded coordinator (← iOS
                // rebindWalletScopedServices, the multi-wallet SH-14/15/16
                // enabler). The mirror bind above already registered the
                // first wallet; this pass registers the rest so a single
                // sync pass trial-decrypts against the union of every
                // wallet's viewing keys. Each bind is best-effort +
                // independent — one wallet's missing mnemonic must not
                // block the others — and the pass runs BEFORE the fallible
                // sync-start calls below so a start failure cannot leave
                // non-mirror wallets unregistered (iOS review lesson).
                org.dashfoundation.dashsdk.services.engineBindOtherWallets(
                    allWalletIds = manager.wallets.value.keys,
                    mirrorWalletId = walletEntry.key,
                ) { otherKey ->
                    manager.wallets.value[otherKey]?.let { other ->
                        shieldedService.bindEngine(
                            manager = manager,
                            walletId = other.walletId,
                            dbPath = shieldedDbPath,
                        )
                    }
                }
            } catch (e: kotlinx.coroutines.CancellationException) {
                throw e
            } catch (e: Exception) {
                android.util.Log.e(TAG, "Failed to bind wallet-scoped services", e)
            }
            // The starts run AFTER the shielded bind + engine-bind pass above,
            // so the first shielded pass covers every wallet, and each on its
            // own, so one that fails does not keep the later ones stopped.
            runWalletSyncOperationsBestEffort(
                "platform address" to {
                    if (!manager.isPlatformAddressSyncRunning()) manager.startPlatformAddressSync()
                },
                "shielded" to {
                    if (shieldedService.isAvailable && !manager.isShieldedSyncRunning()) {
                        manager.startShieldedSync()
                    }
                },
                // DashPay contact/profile/payment sync: the load-bearing
                // prerequisite for the DashPay tab.
                "DashPay" to { if (!manager.isDashPaySyncRunning()) manager.startDashPaySync() },
                "DPNS" to { if (!manager.isDpnsSyncRunning()) manager.startDpnsSync() },
                // Rust reads a token balance after a transfer only while this
                // sync runs. What it follows is registered by `tokenWatchJob`.
                "token" to { if (!manager.isIdentitySyncRunning()) manager.startIdentitySync() },
            ) { name, e -> android.util.Log.e(TAG, "Failed to start the $name sync", e) }
        }
        // Find every post-quantum address of each wallet not searched for
        // yet: all of them when the app starts or the network changes, and a
        // wallet created or restored since. Here because the wallets are
        // loaded, their recovery phrases are in the store and the platform
        // address sync was started just above. A balance sync alone cannot
        // derive the addresses past a used group, so a restored wallet would
        // show a part of its credits. The coordinator runs the searches in
        // its own coroutines: nothing here waits on one, and one that fails
        // is shown on the Post-Quantum Addresses screen.
        p2pqkhDiscoveryCoordinator.searchLoadedWallets(manager, manager.wallets.value.keys)
    }

    /**
     * Search the wallet's post-quantum addresses again, for the Post-Quantum
     * Addresses screen's **Find All Addresses**. In the application scope:
     * leaving the screen does not end the search.
     */
    fun findPostQuantumAddresses(walletIdHex: String) {
        val manager = walletManagerStore.activeManager.value ?: return
        p2pqkhDiscoveryCoordinator.searchAgain(manager, walletIdHex)
    }

    /** Bootstrap phase — drives the AppRoot gate (← ContentView isInitialized). */
    sealed interface BootstrapState {
        data object Loading : BootstrapState
        data object Ready : BootstrapState
        data class Failed(val error: Throwable) : BootstrapState
    }

    private val appBootstrap = AppBootstrap(applicationScope)
    val bootstrapState: StateFlow<BootstrapState> = appBootstrap.state

    /**
     * App bootstrap — port of `SwiftExampleAppApp.bootstrap()`:
     * one-time SDK init + logging, restore persisted network, build the
     * per-network SDK. (Wallet-manager activation and sync-service binding
     * attach here as those layers land — same ordering as iOS.)
     *
     * One run at a time, in [applicationScope]: a screen that leaves does not
     * cut it short, and the next one waits for the same run ([AppBootstrap]).
     */
    suspend fun bootstrap() = appBootstrap.start {
        Sdk.initialize()
        Sdk.enableLogging(Sdk.LogLevel.DEBUG)
        appState.restorePreferences()
        appState.initializeSdk()
        backfillOncePerIdentityDistributions()
        rederiveTokenRules()
        activateManager()
    }

    /**
     * One-time pass after the schema version 14 migration: token rows written
     * by an earlier build have no once-per-identity block even when their
     * stored contract carries one (see
     * `TokenMaterializer.backfillOncePerIdentityDistributions`). Best-effort
     * and non-fatal, and it only marks itself done when it ran to the end.
     */
    private suspend fun backfillOncePerIdentityDistributions() {
        try {
            if (dataStore.data.first()[ONCE_PER_IDENTITY_BACKFILL_DONE] == true) return
            val contracts = database.dataContractDao().observeWithTokens().first()
            val filled = org.dashfoundation.dashsdk.persistence.tokens.TokenMaterializer
                .backfillOncePerIdentityDistributions(contracts, database.tokenDao())
            dataStore.edit { it[ONCE_PER_IDENTITY_BACKFILL_DONE] = true }
            android.util.Log.i(TAG, "Backfilled $filled once-per-identity token blocks")
        } catch (e: kotlinx.coroutines.CancellationException) {
            throw e
        } catch (e: Exception) {
            android.util.Log.w(TAG, "Failed to backfill once-per-identity token blocks", e)
        }
    }

    /**
     * Repair token rows whose rule columns no longer match their stored
     * contract, such as rows written before the rules parser read rs-dpp's
     * `$type` action-taker maps (every rule stored as "NoOne", so Mint, Burn,
     * Freeze and the other rule-gated actions show as locked). Runs on every
     * launch rather than once, so rows an older build writes again after a
     * downgrade are repaired too; unchanged rows are not written
     * (`TokenMaterializer.rederiveRules`). Best-effort and non-fatal.
     */
    private suspend fun rederiveTokenRules() {
        try {
            val contracts = database.dataContractDao().observeWithTokens().first()
            val rewritten = org.dashfoundation.dashsdk.persistence.tokens.TokenMaterializer
                .rederiveRules(contracts, database.tokenDao())
            if (rewritten > 0) {
                android.util.Log.i(TAG, "Re-derived the rules of $rewritten token rows")
            }
        } catch (e: kotlinx.coroutines.CancellationException) {
            throw e
        } catch (e: Exception) {
            android.util.Log.w(TAG, "Failed to re-derive token rules", e)
        }
    }

    /**
     * Pre-load the data contracts stored for [sdk]'s network into its context
     * provider, a port of `AppState.loadKnownContractsIntoSDK`. [appState]
     * runs it on every SDK it builds. This
     * lets proof verification resolve those contracts without a network
     * fetch. Rust keeps a newer contract the provider already holds, so
     * loading again never puts an older copy back. Best-effort and non-fatal: any failure is logged, never thrown,
     * so it can't stall or fail bootstrap (mirrors iOS, where the load is
     * "not critical for SDK operation").
     *
     * Only contracts with a non-null [DataContractEntity.binarySerialization]
     * are loaded — that field holds the versioned binary serialization the
     * native `addKnownContracts` deserializes; the JSON `serializedContract`
     * is the wrong shape. Ids are base58-encoded to match what
     * `addKnownContracts` splits from its CSV.
     */
    private suspend fun loadKnownContractsIntoSdk(sdk: Sdk) {
        try {
            // Scope to the SDK's own network: the provider's contract cache is
            // keyed only by contract id, so seeding a network-locked SDK with
            // another network's contract could resolve the wrong/stale schema
            // (same network-scoping rule as onLoadWalletList).
            val stored = database.dataContractDao().observeByNetwork(sdk.network.ffiValue).first()
            val contracts = stored.mapNotNull { entity ->
                entity.binarySerialization?.let { bytes ->
                    Base58.encode(entity.id) to bytes
                }
            }
            if (contracts.isEmpty()) {
                android.util.Log.i(TAG, "No stored contracts with binary serialization to load")
                return
            }
            sdk.contracts.loadKnownContracts(contracts)
            android.util.Log.i(
                TAG,
                "Loaded ${contracts.size} known contracts into SDK's trusted provider",
            )
        } catch (e: kotlinx.coroutines.CancellationException) {
            throw e
        } catch (e: Exception) {
            // Non-fatal, exactly like iOS: a preload failure must not block
            // the SDK from operating (it falls back to network fetches). Rust
            // loaded the contracts it could read; the error names the others.
            android.util.Log.w(TAG, "Not every stored contract was loaded into the SDK", e)
        }
    }

    private companion object {
        const val TAG = "AppContainer"
        val ONCE_PER_IDENTITY_BACKFILL_DONE =
            booleanPreferencesKey("once_per_identity_backfill_done")
    }
}
