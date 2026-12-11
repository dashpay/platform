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
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.persistence.DashDatabase
import org.dashfoundation.example.services.shielded.asWalletDrainWallet
import org.dashfoundation.example.state.AppState
import org.dashfoundation.example.state.AppUiState
import org.dashfoundation.example.util.Base58
import org.dashfoundation.example.util.hexToBytes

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

    val appState = AppState(dataStore, applicationScope)

    val dashPayActiveIdentityStore =
        org.dashfoundation.example.ui.dashpay.DashPayActiveIdentityStore(dataStore)

    val dashPayActiveIdentityRestorationCoordinator =
        org.dashfoundation.example.ui.dashpay.DashPayActiveIdentityRestorationCoordinator(
            dashPayActiveIdentityStore,
        )

    /** Once-per-identity distributions this device knows were already claimed. */
    val oncePerIdentityClaimStore =
        org.dashfoundation.example.services.tokens.OncePerIdentityClaimStore(dataStore)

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
     * observer).
     */
    val walletManagerStore = org.dashfoundation.dashsdk.wallet.WalletManagerStore(
        database = database,
        walletStorage = walletStorage,
        biometricGate = biometricGate,
    )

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
    val shieldedService = org.dashfoundation.dashsdk.services.ShieldedService(database)

    private var spvOverlayJob: kotlinx.coroutines.Job? = null
    private var rebindJob: kotlinx.coroutines.Job? = null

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
                val activatedManager = walletManagerStore.activate(sdk.network, sdk)
                // The manager now serves the SDK its SPV quorum keys.
                appState.refreshQuorumSource()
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
                loadPersistedWalletsStartingSpvIfNeeded(activatedManager)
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
        platformBalanceSyncService.configure(manager)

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

        // Adapt the SDK's SPV progress into the app's overlay feed. Only
        // the leaf overlay composable collects it (ContentView.swift
        // leaf-isolation note).
        val publisher = org.dashfoundation.dashsdk.services.SpvProgressPublisher(manager)
        spvOverlayJob?.cancel()
        spvOverlayJob = applicationScope.launch {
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
     * Load [manager]'s persisted wallets; if that fails while this network
     * has persisted wallets and no SPV client runs, start SPV and load once
     * more (dashpay/platform#6878, ← the auto-start then `loadFromPersistor`
     * retry in `SwiftExampleAppApp.bootstrap`).
     *
     * A wallet whose stored history holds an InstantLock that needs finality
     * evidence (an interrupted identity registration or top-up) fails to
     * load with `MissingFinalityEvidence` until an SPV client runs. With one
     * running, Rust verifies the lock, or drops one it cannot verify and
     * restores its transaction as a pending spend, so one retry is enough.
     * A failure of the retry is thrown; SPV is left running, so a later
     * activation (Retry) can load again.
     */
    private suspend fun loadPersistedWalletsStartingSpvIfNeeded(
        manager: org.dashfoundation.dashsdk.wallet.PlatformWalletManager,
    ) {
        val firstError = try {
            manager.loadPersistedWallets()
            return
        } catch (cancellation: kotlinx.coroutines.CancellationException) {
            throw cancellation
        } catch (error: Exception) {
            error
        }
        val hasPersistedWallets = database.walletDao()
            .getByNetwork(manager.network.ffiValue)
            .isNotEmpty()
        val spvRunning = runCatching { manager.isSpvRunning() }.getOrDefault(true)
        if (!hasPersistedWallets || spvRunning) throw firstError
        android.util.Log.w(
            "AppContainer",
            "Loading persisted wallets failed with no SPV client running; " +
                "starting SPV and retrying",
            firstError,
        )
        try {
            startCoreSpv(manager)
        } catch (cancellation: kotlinx.coroutines.CancellationException) {
            throw cancellation
        } catch (error: Exception) {
            firstError.addSuppressed(error)
            throw firstError
        }
        manager.loadPersistedWallets()
    }

    /**
     * Start Core SPV on [manager] with the settings of the SDK it was built
     * for (← `CoreSpvLauncher.start`): data under `filesDir/spv/<network>`,
     * the devnet name, and the peer override. Throws [IllegalStateException]
     * with a message for the user when [manager] belongs to an SDK being
     * replaced, or when devnet has no applied name.
     */
    suspend fun startCoreSpv(manager: org.dashfoundation.dashsdk.wallet.PlatformWalletManager) {
        // The manager is built for one SDK and is replaced only after a new
        // SDK is published (a network switch, or a devnet Apply): never start
        // the old one with the new SDK's settings.
        val network = manager.network
        val switching = "The wallet manager is still switching " +
            "to ${appState.currentNetwork.value.displayName}. Try again in a moment."
        check(manager.sdk === appState.sdk.value) { switching }
        // ← CoreContentView.startSync(): Documents/SPV/<network>.
        val dataDir = java.io.File(context.filesDir, "spv/${network.networkName}")
            .apply { mkdirs() }
        // Devnet needs its name (SPV user agent) and takes its peers from the
        // quorum service, both from the settings the current SDK was built
        // with, not the fields being edited.
        val devnetName = appState.spvDevnetName(network)
        check(network != org.dashfoundation.dashsdk.Network.DEVNET || devnetName != null) {
            "Set the devnet name in Settings and press " +
                "Apply Devnet Settings to start SPV on devnet."
        }
        val peers = appState.spvPeerOverride(network)
        // The peer lookup suspends: an SDK published meanwhile makes this
        // manager, name and peers stale.
        check(manager.sdk === appState.sdk.value) { switching }
        manager.startSpv(
            dataDir = dataDir.absolutePath,
            peers = peers,
            restrictToConfiguredPeers = peers.isNotEmpty(),
            devnetName = devnetName,
        )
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
        // Mirrors iOS `PlatformWalletManager.firstWallet` — the
        // lexicographically smallest wallet id; the map keys are fixed-width
        // lowercase hex, so string order equals byte order.
        val walletEntry = manager.wallets.value.entries.minByOrNull { it.key }
        if (walletEntry == null) {
            // No wallets on the active network: stop the loops and reset the
            // per-wallet service surfaces, so the Sync tab shows zeros instead
            // of leaking values from another network's wallet.
            try {
                manager.stopPlatformAddressSync()
                if (shieldedService.isAvailable) {
                    manager.stopShieldedSync()
                }
                manager.stopDashPaySync()
                manager.stopDpnsSync()
            } catch (e: Exception) {
                android.util.Log.w(TAG, "Failed to stop sync coordinators", e)
            }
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
                // Fallible sync-start calls run AFTER the shielded bind +
                // engine-bind pass above: if the platform-address running
                // check or start throws, control jumps to the catch — and
                // starting it earlier would strand the non-mirror wallets'
                // shielded coordinators unregistered until a later rebind
                // or relaunch (review lesson).
                if (!manager.isPlatformAddressSyncRunning()) {
                    manager.startPlatformAddressSync()
                }
                if (shieldedService.isAvailable && !manager.isShieldedSyncRunning()) {
                    manager.startShieldedSync()
                }
                // DashPay contact/profile/payment sync — the load-bearing
                // prerequisite for the DashPay tab (← iOS
                // rebindWalletScopedServices starting it alongside the
                // address/shielded loops on the wallet-present branch).
                if (!manager.isDashPaySyncRunning()) {
                    manager.startDashPaySync()
                }
                if (!manager.isDpnsSyncRunning()) {
                    manager.startDpnsSync()
                }
            } catch (e: Exception) {
                android.util.Log.e(TAG, "Failed to bind wallet-scoped services", e)
            }
        }
    }

    /** Bootstrap phase — drives the AppRoot gate (← ContentView isInitialized). */
    sealed interface BootstrapState {
        data object Loading : BootstrapState
        data object Ready : BootstrapState
        data class Failed(val error: Throwable) : BootstrapState
    }

    private val _bootstrapState = MutableStateFlow<BootstrapState>(BootstrapState.Loading)
    val bootstrapState: StateFlow<BootstrapState> = _bootstrapState.asStateFlow()

    /**
     * App bootstrap — port of `SwiftExampleAppApp.bootstrap()`:
     * one-time SDK init + logging, restore persisted network, build the
     * per-network SDK. (Wallet-manager activation and sync-service binding
     * attach here as those layers land — same ordering as iOS.)
     */
    suspend fun bootstrap() {
        _bootstrapState.value = BootstrapState.Loading
        try {
            Sdk.initialize()
            Sdk.enableLogging(Sdk.LogLevel.DEBUG)
            appState.restorePreferences()
            appState.initializeSdk()
            loadKnownContractsIntoSdk()
            backfillOncePerIdentityDistributions()
            rederiveTokenRules()
            activateManager()
            _bootstrapState.value = BootstrapState.Ready
        } catch (e: Exception) {
            _bootstrapState.value = BootstrapState.Failed(e)
        }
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
            val filled = org.dashfoundation.example.services.tokens.TokenMaterializer
                .backfillOncePerIdentityDistributions(contracts, database.tokenDao())
            dataStore.edit { it[ONCE_PER_IDENTITY_BACKFILL_DONE] = true }
            android.util.Log.i(TAG, "Backfilled $filled once-per-identity token blocks")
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
            val rewritten = org.dashfoundation.example.services.tokens.TokenMaterializer
                .rederiveRules(contracts, database.tokenDao())
            if (rewritten > 0) {
                android.util.Log.i(TAG, "Re-derived the rules of $rewritten token rows")
            }
        } catch (e: Exception) {
            android.util.Log.w(TAG, "Failed to re-derive token rules", e)
        }
    }

    /**
     * Pre-load every locally-stored data contract into the SDK's context
     * provider — port of `AppState.loadKnownContractsIntoSDK`. This
     * lets proof verification resolve those contracts without a network
     * fetch. Best-effort and non-fatal: any failure is logged, never thrown,
     * so it can't stall or fail bootstrap (mirrors iOS, where the load is
     * "not critical for SDK operation").
     *
     * Only contracts with a non-null [DataContractEntity.binarySerialization]
     * are loaded — that field holds the versioned binary serialization the
     * native `addKnownContracts` deserializes; the JSON `serializedContract`
     * is the wrong shape. Ids are base58-encoded to match what
     * `addKnownContracts` splits from its CSV.
     */
    private suspend fun loadKnownContractsIntoSdk() {
        val sdk = appState.sdk.value ?: return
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
        } catch (e: Exception) {
            // Non-fatal, exactly like iOS — a preload failure must not block
            // the SDK from operating (it falls back to network fetches).
            android.util.Log.w(TAG, "Failed to load known contracts into SDK", e)
        }
    }

    private companion object {
        const val TAG = "AppContainer"
        val ONCE_PER_IDENTITY_BACKFILL_DONE =
            booleanPreferencesKey("once_per_identity_backfill_done")
    }
}
