//
//  SwiftExampleAppApp.swift
//  SwiftExampleApp
//
//  Created by Sam Westrich on 8/6/25.
//

import SwiftUI
import SwiftData

// Pull in logging helpers for SDKLogger and presets
import SwiftDashSDK

/// UI-only state that used to live on UnifiedAppState. Small bag of flags that
/// coordinate between views.
@MainActor
final class AppUIState: ObservableObject {
    /// Whether the detailed sync banner should be shown on the Wallets tab.
    @Published var showWalletsSyncDetails: Bool = true

    /// Root tab selection. Lives here (not as ContentView @State) so views
    /// deep inside other tabs' navigation stacks can deep-link — e.g.
    /// IdentityDetailView's "Contacts" row jumps to the DashPay tab with
    /// that identity pre-selected.
    @Published var selectedTab: RootTab = .sync

    /// A `dashpay://invite?data=…` link opened via `.onOpenURL`, awaiting the
    /// DashPay tab to pick it up and present the claim sheet pre-filled. Cleared
    /// by the tab once consumed. (The URL embeds a one-time voucher key — treat
    /// it as a secret; never log it.)
    @Published var pendingInviteURL: String?

    /// Whether an invitation claim is currently in flight. Set by
    /// `ClaimInvitationSheet` around its claim task; observed by
    /// `DashPayTabView` so a second invite link arriving mid-claim DEFERS
    /// (stays in `pendingInviteURL`) instead of re-presenting the sheet —
    /// replacing the sheet would orphan the running claim task and let a
    /// second claim race the first for the same unused identity index.
    @Published var invitationClaimInFlight = false
}

@main
struct SwiftExampleAppApp: App {
    // SwiftData container — shared across services and views.
    private let modelContainer: ModelContainer

    // Platform identity / document / contract state.
    @StateObject private var platformState: AppState

    // Per-network wallet managers. The Rust `PlatformWalletManager`
    // is network-locked at `configure(...)` time, so swapping
    // networks at runtime needs a different manager instance —
    // not a reconfigured one. The store lazy-creates a manager per
    // network and republishes the active one so the SwiftUI
    // environment rebinds to the right instance on switch.
    @StateObject private var walletManagerStore: WalletManagerStore

    // Remaining services.
    @StateObject private var shieldedService = ShieldedService()
    @StateObject private var platformBalanceSyncService = PlatformBalanceSyncService()
    @StateObject private var transitionState = TransitionState()
    @StateObject private var appUIState = AppUIState()

    /// Current manager exposed to views via the env object pipeline.
    /// Reads from the published `activeManager` on every body
    /// invocation so the env object rebinds whenever
    /// `walletManagerStore.activate(...)` swaps the active manager.
    private var walletManager: PlatformWalletManager {
        walletManagerStore.activeManager
    }

    @Environment(\.scenePhase) private var scenePhase

    @State private var isInitialized = false
    @State private var bootstrapError: Error?
    @State private var bootstrapTask: Task<Void, Never>?

    /// Guards the launch-time Core SPV auto-start so it fires at most
    /// once per process, even if `bootstrap()` re-runs via
    /// `retryBootstrap`.
    @State private var didAutoStartCoreSpv = false

    /// Resolver that backs the platform-wallet-ffi `MnemonicResolverHandle`
    /// for shielded wallet binding. Reuses the default `WalletStorage`
    /// keychain access — same shape as the identity-key signing path.
    /// Held for the lifetime of the App so the underlying handle is
    /// valid across every `bind_shielded` call.
    private let shieldedResolver = MnemonicResolver()

    init() {
        // Suppress auto layout constraint warnings in debug builds
        // These are typically harmless keyboard-related warnings
        #if DEBUG
        UserDefaults.standard.set(false, forKey: "_UIConstraintBasedLayoutLogUnsatisfiable")
        #endif

        // Wipe legacy keychain residue before any SDK component gets
        // a chance to read under a stale service name. Covers the
        // old `org.dash.wallet` / `com.dash.sdk.keys` /
        // `com.dash.swiftexampleapp.keys` services (now consolidated
        // under `org.dashfoundation.wallet`) and the pre-per-wallet
        // `wallet.seed` / `wallet.mnemonic` / `wallet.pin` accounts.
        // Best-effort — failures are silently ignored inside
        // `cleanupLegacyItems` itself.
        WalletStorage.cleanupLegacyItems()

        let container: ModelContainer
        do {
            container = try DashModelContainer.create()
        } catch {
            fatalError("Failed to create ModelContainer: \(error)")
        }
        self.modelContainer = container
        // Build the state and the store eagerly so the autoclosures for
        // `@StateObject` can capture the locals `container` and
        // `platformState` directly — referencing `self.modelContainer`
        // here would make the autoclosure capture `self` mutating, which
        // the compiler rejects. Same `container` is handed to every
        // per-network manager the store lazy-creates, and the store builds
        // its background SDKs with `platformState`'s builder.
        let platformState = AppState()
        _platformState = StateObject(wrappedValue: platformState)
        _walletManagerStore = StateObject(
            wrappedValue: WalletManagerStore(
                modelContainer: container,
                makeSdk: { network in try platformState.makeSdk(for: network) }
            )
        )
    }

    var body: some Scene {
        WindowGroup {
            ContentView(isInitialized: isInitialized, bootstrapError: bootstrapError, onRetry: retryBootstrap)
                .dragClosesKeyboard()
                .environmentObject(platformState)
                // Re-injected on every body invocation. When the
                // store swaps `activeManager` (network switch), the
                // computed `walletManager` returns the new instance
                // and SwiftUI rebinds the env object — the 40+
                // `@EnvironmentObject var walletManager:
                // PlatformWalletManager` consumers see the right
                // network's manager without any view changes.
                .environmentObject(walletManager)
                // Inject the store itself so flows that need to
                // operate on a non-active network's manager
                // (orphan-mnemonic recovery — wallets restored
                // from keychain may belong to networks the user
                // isn't currently looking at) can route through
                // `backgroundManager(for:)` without flipping the
                // user's active view.
                .environmentObject(walletManagerStore)
                .environmentObject(shieldedService)
                .environmentObject(platformBalanceSyncService)
                .environmentObject(transitionState)
                .environmentObject(appUIState)
                .environment(\.modelContext, modelContainer.mainContext)
                .onOpenURL { url in
                    // DashPay invitation deep link: route to the DashPay tab and
                    // hand the URL to the claim sheet. The URL carries a bearer
                    // voucher key, so it is NOT logged here.
                    guard url.scheme?.lowercased() == "dashpay",
                          url.host?.lowercased() == "invite" else { return }
                    appUIState.selectedTab = .dashpay
                    appUIState.pendingInviteURL = url.absoluteString
                }
                .task {
                    await bootstrapOnce()
                }
                // A search for post-quantum addresses holds the seed, so it
                // is stopped in the background and started again after it.
                .onChange(of: scenePhase, initial: true) { _, phase in
                    guard phase != .inactive else { return }
                    walletManagerStore.setP2pqkhSearchesInBackground(phase == .background)
                }
                // Rebind wallet-scoped services whenever the set of
                // managed wallets changes — wallet creation, restore
                // on launch, or a full wipe. The Rust manager holds
                // N wallets concurrently; BLAST sync is started once
                // at manager scope and iterates all of them.
                //
                // Keyed on the sorted id set so unrelated republishes
                // of the same dictionary don't retrigger.
                .onChange(of: walletManager.wallets.keys.sorted(by: {
                    $0.lexicographicallyPrecedes($1)
                })) { _, _ in
                    rebindWalletScopedServices()
                }
                // SDK rebuilds from OptionsView: a network switch, the
                // Docker toggle or a devnet edit. `AppState.rebuildSdk`
                // builds the SDK, moves the wallet manager onto it,
                // publishes the SDK and its network, then bumps this tick,
                // so the services rebind against the new manager. A
                // same-network rebuild changes neither the network nor the
                // wallet ID set, so only this tick covers it.
                .onChange(of: platformState.walletScopedServicesRebindTick) { _, _ in
                    rebindWalletScopedServices()
                }
                // A rebuild whose replacement failed to configure, after
                // which the store put a manager back on the kept SDK: the
                // rebuild reported a failure and bumped no tick, the wallet
                // IDs are the same, and the active manager is a new object.
                .onChange(of: walletManagerStore.restoredManagerTick) { _, _ in
                    rebindWalletScopedServices()
                }
                // Refresh the active-source indicator as SPV readiness
                // changes.
                .background {
                    QuorumSourceRefresh(
                        walletManager: walletManager,
                        platformState: platformState
                    )
                }
                // An identity or contract that arrives or goes after the
                // rebind above changes which token balances to follow.
                .background {
                    IdentityTokenWatchRefresh(
                        network: platformState.currentNetwork,
                        onChange: followStoredIdentityTokens
                    )
                    .environment(\.modelContext, modelContainer.mainContext)
                }
        }
    }

    /// Drive manager-wide BLAST sync state from the set of loaded
    /// wallets. With no wallets present on the active manager, sync
    /// is stopped and the per-wallet `PlatformBalanceSyncService`
    /// UI surface is reset — so the Sync Status tab shows zeros for
    /// a network the user hasn't created a wallet on yet, instead
    /// of leaking values from a wallet on a different network.
    /// Otherwise, we bind the balance service to a deterministic
    /// wallet on the active manager. (Detail views reconfigure the
    /// service per-wallet themselves.)
    ///
    /// The active manager is per-network now, so its `firstWallet`
    /// is already correctly scoped — no need for a separate
    /// network-filtering pass at this layer.
    @MainActor
    private func rebindWalletScopedServices() {
        let wallet = walletManager.firstWallet
        guard let wallet else {
            stopWalletSyncCoordinatorsBestEffort(
                stopPlatformAddress: walletManager.stopPlatformAddressSync,
                stopShielded: walletManager.stopShieldedSync,
                stopDashPay: walletManager.stopDashPaySync,
                stopDpns: walletManager.stopDpnsSync,
                stopTokens: walletManager.stopIdentityTokenSync
            ) { coordinator, error in
                SDKLogger.error(
                    "Failed to stop \(coordinator) sync coordinator: "
                        + error.localizedDescription
                )
            }
            platformBalanceSyncService.reset()
            shieldedService.reset()
            return
        }

        do {
            let platformAddressWallet = try wallet.platformAddressWallet()
            platformBalanceSyncService.configure(
                platformAddressWallet: platformAddressWallet,
                walletManager: walletManager,
                persistenceHandler: walletManager.persistence,
                walletId: wallet.walletId
            )
        } catch {
            SDKLogger.error(
                "Failed to bind platform balance service: \(error.localizedDescription)"
            )
        }

        // Bind the shielded service against the same wallet. The bind is
        // best-effort — failures (no mnemonic in keychain, biometric prompt
        // declined, etc.) leave the service in a "not bound" state and the
        // user can retry from the Sync Status surface.
        shieldedService.bind(
            walletManager: walletManager,
            walletId: wallet.walletId,
            network: platformState.currentNetwork,
            resolver: shieldedResolver
        )

        // Engine-bind every OTHER loaded wallet into the shared
        // network-scoped shielded coordinator. `firstWallet` above already
        // drives the UI mirror AND its own engine registration via `bind(...)`;
        // this loop registers the remaining wallets so a single shielded sync
        // pass trial-decrypts against every wallet's viewing keys. Each bind is
        // best-effort + independent, and this runs before coordinator starts.
        engineBindOtherWallets(
            allWalletIds: walletManager.wallets.keys,
            mirrorWalletId: wallet.walletId
        ) { otherWalletId in
            shieldedService.bindEngine(
                walletManager: walletManager,
                walletId: otherWalletId,
                network: platformState.currentNetwork,
                resolver: shieldedResolver
            )
        }

        // Each coordinator has its own error boundary. In particular, an
        // address, shielded, or DashPay failure must not suppress the DPNS
        // launch-time check/start pair.
        ensureWalletSyncCoordinatorsRunningBestEffort(
            ensurePlatformAddress: {
                if try !walletManager.isPlatformAddressSyncRunning() {
                    try walletManager.startPlatformAddressSync()
                }
                SDKLogger.log(
                    "🔗 BLAST sync running; balance-sync UI bound to wallet \(wallet.walletId.prefix(4).map { String(format: "%02x", $0) }.joined())… on \(platformState.currentNetwork.displayName) (of \(walletManager.wallets.count) loaded)",
                    minimumLevel: .medium
                )
            },
            ensureShielded: {
                if try !walletManager.isShieldedSyncRunning() {
                    try walletManager.startShieldedSync()
                }
            },
            ensureDashPay: {
                // DashPay contact-request + profile sweep. Idempotent:
                // starting while already running is a no-op.
                if try !walletManager.isDashPaySyncRunning() {
                    try walletManager.startDashPaySync()
                }
            },
            ensureDpns: {
                // DPNS sale state is session-scoped in the native wallet, so
                // every launch with a loaded wallet needs this check/start.
                if try !walletManager.isDpnsSyncRunning() {
                    try walletManager.startDpnsSync()
                }
            },
            ensureTokens: {
                // Rust reads a token balance after a transfer only while this
                // sync runs. Registered first, so its first pass, which starts
                // at once, reads every identity.
                refreshIdentityTokenWatch()
                if try !walletManager.isIdentityTokenSyncRunning() {
                    try walletManager.startIdentityTokenSync()
                }
            }
        ) { coordinator, error in
            SDKLogger.error(
                "Failed to inspect or start \(coordinator) sync coordinator: "
                    + error.localizedDescription
            )
        }

        // Find the credits of post-quantum addresses the wallets have not
        // derived yet, once per wallet this manager loaded. After the sync
        // above is running, and not awaited: a search takes several round
        // trips and keeps its own failures for `PostQuantumAddressesView`.
        // It reads the mnemonic only when an address is missing, and that
        // read does not prompt.
        walletManager.p2pqkhDiscoveryCoordinator.searchOnce(walletIds: walletManager.wallets.keys)

        // Read Max transfers (wallet drains) a process death interrupted, so
        // the wallet screen lists them. A separate task: reconcile cannot
        // throw, and a slow status read must not hold up the steps above.
        // Resuming stays user-initiated from the wallet screen, because it
        // needs the Keychain mnemonic and a ~30 s proof.
        let drainManager = walletManager
        let drainNetworkRaw = platformState.currentNetwork.rawValue
        let drainWalletIds = Array(walletManager.wallets.keys)
        Task {
            await drainManager.walletDrainCoordinator.reconcile(
                walletManager: drainManager,
                networkRaw: drainNetworkRaw,
                walletIds: drainWalletIds
            )
        }
    }

    /// Register the active network's identities and saved tokens with the
    /// token sync, and return whether that changed what it follows. Best
    /// effort: a failure is logged, and the next change or rebind tries again.
    @MainActor
    @discardableResult
    private func refreshIdentityTokenWatch() -> Bool {
        guard let sdk = platformState.sdk, walletManager.isConfigured else { return false }
        do {
            return try IdentityTokenWatch.refresh(
                walletManager,
                sdk: sdk,
                in: modelContainer.mainContext,
                network: platformState.currentNetwork
            )
        } catch {
            SDKLogger.error(
                "Failed to register identities for the token sync: "
                    + error.localizedDescription
            )
            return false
        }
    }

    /// Follow an identity or token that arrived or went. A new one is read at
    /// once, not at the next timed pass.
    @MainActor
    private func followStoredIdentityTokens() {
        guard refreshIdentityTokenWatch() else { return }
        let manager = walletManager
        Task {
            do {
                try await manager.syncIdentityTokensNow()
            } catch {
                SDKLogger.error("Failed to sync token balances: \(error.localizedDescription)")
            }
        }
    }

    /// Auto-start Core SPV sync for the launch network. The gate matrix
    /// (once-per-launch latch / wallet-gated / no-double-start) lives in
    /// the pure `CoreSpvAutoStart.decision` so it can be unit-tested; see
    /// its doc for why a no-wallets launch doesn't latch but an
    /// already-running client does.
    ///
    /// `CoreSpvLauncher.start` is `async` (it resolves peers off the main
    /// actor), so we **latch before the first `await`**: the latch write
    /// happens synchronously on the main actor, closing the window where
    /// a concurrent `bootstrap` (e.g. `retryBootstrap` overlapping the
    /// original `.task`) could pass the gate during the off-main peer
    /// resolution and double-start.
    ///
    /// Best-effort: a start failure is logged, never fatal — it must not
    /// propagate into `bootstrap`'s catch and trip the error UI.
    @MainActor
    private func autoStartCoreSpvIfNeeded() async {
        let network = platformState.currentNetwork
        let manager = walletManager
        let store = walletManagerStore
        let decision = CoreSpvAutoStart.decision(
            alreadyLatched: didAutoStartCoreSpv,
            hasWallets: !manager.wallets.isEmpty,
            spvRunning: manager.spvIsRunning
        )
        if decision.shouldLatch { didAutoStartCoreSpv = true }
        guard decision.shouldStart else { return }

        // Symmetry with the Start button's "latest wins": supersede any
        // prior in-flight start, then capture our own fresh generation
        // synchronously before the await. The latch above already prevents
        // auto-start from arming twice, so this is belt-and-suspenders —
        // done only on the shouldStart path so a bail (e.g. already
        // running) never bumps the generation and cancels a legitimate
        // pending start.
        store.invalidatePendingSpvStarts()
        let generation = store.spvStartGeneration

        // See `CoreContentView.startSync`: never start into a Pause that is
        // still tearing the client down.
        await store.awaitPendingSpvStop()
        do {
            try await CoreSpvLauncher.start(
                network: network,
                on: manager,
                stillCurrent: {
                    store.spvStartGeneration == generation
                        && store.activeManager === manager
                }
            )
            SDKLogger.log(
                "🟢 Auto-started Core SPV sync for " + network.displayName,
                minimumLevel: .medium
            )
        } catch is CancellationError {
            // A network switch / SDK rebuild superseded this start during
            // the peer lookup. The latch stays set (set before the await);
            // we deliberately do NOT unlatch. Auto-start is a
            // once-per-launch bootstrap step, so it does NOT re-fire for
            // the newly-selected network — the user starts that network's
            // Core SPV from the Sync tab's Start button. (The
            // platform/shielded/DashPay loops for the new network are
            // handled separately by `rebindWalletScopedServices`.)
            SDKLogger.log(
                "ℹ️ Core SPV auto-start superseded by a network switch",
                minimumLevel: .medium
            )
        } catch {
            SDKLogger.error(
                "Auto-start Core SPV sync failed: \(error.localizedDescription)"
            )
        }
    }

    @MainActor
    private func bootstrap() async {
        do {
            LoggingPreferences.configure()
            SDKLogger.event(
                "app_initialization_started",
                category: .lifecycle,
                fields: ["network": .publicText(platformState.currentNetwork.displayName)]
            )

            // Kick off Halo 2 proving-key build on a background
            // thread so the first shielded send doesn't pay the
            // ~30 s build cost inline. Idempotent — global
            // OnceLock on the Rust side guards repeat calls.
            Task.detached(priority: .background) {
                await PlatformWalletManager.warmUpShieldedProver()
            }

            platformState.initializeSDK(modelContext: modelContainer.mainContext)

            // Give the Platform SDK a moment to finish its internal init.
            try? await Task.sleep(for: .milliseconds(500))

            if let sdk = platformState.sdk {
                // Activate the per-network manager for the launch
                // network. The store creates + configures the
                // manager and runs `loadFromPersistor` against it
                // (filtered to the launch network's wallets via
                // the network-aware persistence handler), so no
                // separate restore pass is needed here.
                try await walletManagerStore.activate(
                    network: platformState.currentNetwork,
                    sdk: sdk
                )
                platformState.refreshQuorumSource()
                let restoredCount = walletManager.wallets.count
                if restoredCount > 0 {
                    SDKLogger.log(
                        "🔓 Restored \(restoredCount) wallet(s) from persister "
                            + "for \(platformState.currentNetwork.displayName)",
                        minimumLevel: .medium
                    )
                }

                // Pre-warm per-network managers for any orphan
                // mnemonic whose original network differs from
                // the active one, so the orphan-recovery flow
                // doesn't have to lazy-build them mid-session.
                // SwiftData's @Query observers in the main
                // context don't always reflect rows persisted
                // through a `backgroundContext` that was
                // created mid-session — pre-warming here means
                // those backgrounds are wired up alongside the
                // main context at launch and the recovered
                // wallet appears in its correct tab on the same
                // run instead of only after a relaunch.
                await preWarmOrphanNetworkManagers()

                rebindWalletScopedServices()
            }

            // Unlock the UI first, then kick off Core SPV sync for the
            // launch network so the user doesn't have to tap Start on the
            // Sync tab. Auto-start runs AFTER the unlock because it's
            // best-effort (all errors handled internally, so it can't trip
            // `bootstrapError`) and its devnet peer discovery can block
            // ~6 s off the main actor — no reason to make the first render
            // wait on it. It self-gates on wallet presence, so it no-ops
            // when the SDK path above didn't activate a manager. A user who
            // races a manual Start the instant the UI unlocks is safe: both
            // starts bump-then-capture the generation token, so whichever
            // bumps last wins and the other bails (never a double-start).
            isInitialized = true
            await autoStartCoreSpvIfNeeded()
            SDKLogger.event(
                "app_initialization_completed",
                category: .lifecycle,
                fields: [
                    "network": .publicText(platformState.currentNetwork.displayName),
                    "wallet_count": .integer(Int64(walletManager.wallets.count)),
                ]
            )
        } catch {
            bootstrapError = error
            SDKLogger.event(
                "app_initialization_failed",
                category: .lifecycle,
                severity: .error,
                fields: ["network": .publicText(platformState.currentNetwork.displayName)],
                error: error
            )
        }
    }

    /// Run `bootstrap()` once per process. Every window's content runs this
    /// task; a window opened later waits for, or finds finished, the first
    /// one's bootstrap instead of building and publishing an SDK and
    /// activating a manager of its own, which could interleave with an SDK
    /// rebuild another window runs. `retryBootstrap` replaces the task.
    @MainActor
    private func bootstrapOnce() async {
        if bootstrapTask == nil {
            bootstrapTask = Task { await bootstrap() }
        }
        await bootstrapTask?.value
    }

    @MainActor
    private func retryBootstrap() {
        bootstrapError = nil
        bootstrapTask?.cancel()
        bootstrapTask = Task {
            await bootstrap()
        }
    }

    // MARK: - Helpers

    /// Read local Core peers from UserDefaults (comma-separated addresses).
    private func readLocalCorePeers() -> [String] {
        if let csv = UserDefaults.standard.string(forKey: "localCorePeers"), !csv.isEmpty {
            return csv.split(separator: ",").map { $0.trimmingCharacters(in: .whitespaces) }
        }
        return ["127.0.0.1"]
    }

    /// Materialize a `PlatformWalletManager` for every network that
    /// has an orphan keychain mnemonic, except the already-active
    /// one. Used during bootstrap so the orphan-recovery flow has
    /// pre-warmed managers when the user authorizes recovery —
    /// avoids a SwiftData edge case where a mid-session-created
    /// background `ModelContext` doesn't propagate writes back to
    /// the launch-time main context's `@Query` observers.
    @MainActor
    private func preWarmOrphanNetworkManagers() async {
        let storage = WalletStorage()
        let keychainIds = (try? storage.listWalletIdsWithMnemonic()) ?? []
        guard !keychainIds.isEmpty else { return }

        var orphanNetworks: Set<Network> = []
        for walletId in keychainIds {
            guard let metadata = (try? storage.metadata(for: walletId)) ?? nil,
                  let resolved = metadata.resolvedNetworks.first
            else { continue }
            orphanNetworks.insert(resolved)
        }

        let active = platformState.currentNetwork
        for network in orphanNetworks where network != active {
            do {
                _ = try await walletManagerStore.backgroundManager(for: network)
                SDKLogger.log(
                    "🔥 Pre-warmed wallet manager for \(network.displayName) "
                        + "(orphan recovery target)",
                    minimumLevel: .medium
                )
            } catch {
                SDKLogger.error(
                    "Failed to pre-warm \(network.displayName) manager: "
                        + error.localizedDescription
                )
            }
        }
    }
}

/// Leaf that refreshes the active-source indicator whenever SPV readiness may
/// have changed. The adaptive provider follows readiness by itself; only the
/// indicator has to be read again. Readiness needs SPV running as well as
/// synced, and a failed sync loop stops SPV without changing its progress, so
/// both are observed.
///
/// The scene does not observe the wallet manager, so an `.onChange` on its
/// content would re-read these values only when one of the scene's own
/// objects publishes. This view observes the manager instead, and as a leaf
/// it is the only view that re-renders on every progress tick.
///
/// It also starts the failed searches for post-quantum addresses again once
/// SPV can serve quorum keys, for the same reason in the same place.
private struct QuorumSourceRefresh: View {
    @ObservedObject var walletManager: PlatformWalletManager
    let platformState: AppState

    private var spvServesQuorums: Bool {
        walletManager.spvIsRunning
            && walletManager.spvProgress.headers?.state == .synced
            && walletManager.spvProgress.masternodes?.state == .synced
    }

    var body: some View {
        Color.clear
            .onChange(of: walletManager.spvProgress) { _, _ in
                platformState.refreshQuorumSource()
            }
            .onChange(of: walletManager.spvIsRunning) { _, _ in
                platformState.refreshQuorumSource()
            }
            .onChange(of: spvServesQuorums) { _, serves in
                if serves { walletManager.p2pqkhDiscoveryCoordinator.searchFailedAgain() }
            }
    }
}
