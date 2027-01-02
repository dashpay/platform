import SwiftUI
import SwiftDashSDK

struct OptionsView: View {
    @EnvironmentObject var appState: AppState
    @EnvironmentObject var walletManager: PlatformWalletManager
    @EnvironmentObject var walletManagerStore: WalletManagerStore
    @EnvironmentObject var platformBalanceSyncService: PlatformBalanceSyncService
    @EnvironmentObject var shieldedService: ShieldedService
    @State private var showingDataManagement = false
    @State private var showingAbout = false
    @State private var isExportingLogs = false
    @State private var exportedLogs: ExportedLogsArchive?
    @State private var logExportError: String?
    @State private var sdkStatus: SDKStatus?
    @State private var isLoadingStatus = false

    /// Live-edit copy of the faucet RPC password. Round-trips through
    /// `UserDefaults` on every `.onChange` so other surfaces
    /// (`ReceiveAddressView.requestFromFaucet`) keep reading the
    /// authoritative value, while a local `@State` lets the
    /// debounced `.task(id:)` validator see edits immediately
    /// without a fetch round-trip per keystroke.
    @State private var faucetPassword: String =
        UserDefaults.standard.string(forKey: "faucetRPCPassword") ?? ""
    @State private var faucetValidation: FaucetValidationStatus = .idle

    /// Snapshot of `devnetQuorumURL` / `devnetName` at the moment the
    /// devnet section appeared. Captured so the `.onDisappear` rebuild
    /// only fires when the user actually edited a value — without this
    /// every Options-tab dismissal would tear down and rebuild the SDK,
    /// even on read-only visits. Set to `nil` outside the devnet branch
    /// so a mainnet/testnet visit can't accidentally trigger a rebuild
    /// on dismissal.
    @State private var devnetQuorumURLSnapshot: String? = nil
    @State private var devnetNameSnapshot: String? = nil

    /// Devnet edits whose rebuild has not completed: Options closed while
    /// another rebuild was running, from any window, or the rebuild's stop,
    /// SDK build or wallet-manager move failed. The next close rebuilds for them; a
    /// completed network switch clears them, since every devnet SDK build
    /// reads the edited settings.
    @State private var devnetRebuildPending = false

    /// A switch to Devnet failed, usually for a missing or unreachable Quorum
    /// URL, and the app stayed on its network. The devnet fields then show on
    /// that network so they can be fixed before picking Devnet again. Cleared
    /// by any completed switch and when the fields leave the screen.
    @State private var devnetSettingsNeeded = false

    /// Driven by the 0.5s-debounced `.task(id: faucetPassword)`.
    /// Runs a single cheap `getblockcount` JSON-RPC against the
    /// dashmate-managed Core (`127.0.0.1:<faucetRPCPort>`) and
    /// classifies the response so the UI can render an inline
    /// state line under the password field.
    private enum FaucetValidationStatus: Equatable {
        case idle
        case checking
        case valid
        case invalid
        case unreachable(String)

        var label: String? {
            switch self {
            case .idle:                return nil
            case .checking:            return "Checking…"
            case .valid:               return "Authorized"
            case .invalid:             return "Wrong password"
            case .unreachable(let r):  return "Unreachable (\(r))"
            }
        }

        var systemImage: String? {
            switch self {
            case .idle:        return nil
            case .checking:    return "ellipsis.circle"
            case .valid:       return "checkmark.circle.fill"
            case .invalid:     return "xmark.circle.fill"
            case .unreachable: return "exclamationmark.triangle.fill"
            }
        }

        var color: Color {
            switch self {
            case .idle, .checking: return .secondary
            case .valid:           return .green
            case .invalid:         return .red
            case .unreachable:     return .orange
            }
        }
    }

    // Bind the SPV peer-override settings directly to the same
    // UserDefaults keys that CoreContentView reads when starting SPV
    // (`useLocalhostCore`, `localCorePeers`). This re-exposes the
    // pre-rewrite "connect SPV to a local rust-dashcore" capability on
    // testnet/mainnet/devnet — regtest still uses the Docker toggle
    // above, which sets these same keys via AppState.useDockerSetup.
    @AppStorage("useLocalhostCore") private var customSpvPeersEnabled: Bool = false
    @AppStorage("localCorePeers") private var customSpvPeers: String = ""

    // Devnet endpoint override — Quorum URL only. DAPI nodes are
    // auto-discovered from `{quorumURL}/masternodes` at SDK build
    // time (see `SDK.discoverDAPIAddresses`); no manual DAPI input.
    // Read by `SDK.init` on every network switch / launch; editing
    // here redirects the next SDK construction.
    @AppStorage("platformQuorumURL") private var devnetQuorumURL: String = ""

    // Devnet identity (`-devnet=<name>` in Dash Core). Required by
    // `DevnetConfig` so the SPV client embeds `devnet.devnet-<name>`
    // in its user agent — Dash Core devnet peers drop inbound
    // handshakes that don't carry the name. Read by SPV start in
    // CoreContentView (`startSync`); editing here applies on the
    // next SPV start.
    @AppStorage("platformDevnetName") private var devnetName: String = ""

    /// Default localhost peer string for a given network. Used to
    /// pre-populate the peers text field when the user enables the
    /// custom-SPV toggle. The FFI drops bare-IP entries (no port),
    /// so the default must include the network's standard P2P port.
    private func defaultSpvPeers(for network: Network) -> String {
        switch network {
        case .mainnet: return "127.0.0.1:9999"
        case .testnet: return "127.0.0.1:19999"
        case .devnet:  return "127.0.0.1:29999"
        case .regtest: return "127.0.0.1:19899"
        }
    }

    var body: some View {
        // `NavigationStack` (iOS 16+) instead of the deprecated
        // `NavigationView`. With `NavigationView`, `NavigationLink`s
        // embedded in a `List` (e.g. under Settings → Storage /
        // Keychain Explorer, whose detail views themselves list
        // NavigationLinks) push-then-immediately-pop on iOS 16+ —
        // visible to users as "I tap a row and it bounces me out."
        // `NavigationStack` has reliable push semantics.
        NavigationStack {
            Form {
                Section("Network") {
                    Picker("Current Network", selection: Binding(
                        get: { appState.currentNetwork },
                        set: { newNetwork in
                            // One rebuild at a time, across windows:
                            // `AppState.rebuildSdk` refuses this one while
                            // another runs, and the picker is disabled then.
                            if newNetwork != appState.currentNetwork {
                                let network = appState.currentNetwork
                                Task {
                                    // Leaving Local turns Docker off before the
                                    // new network's SDK is built, so the build
                                    // reads the cleared flag; a failed switch
                                    // turns it back on.
                                    var disabledDocker = false
                                    // Devnet's SPV peers come from
                                    // `{platformQuorumURL}/masternodes`
                                    // — no UserDefaults state to seed
                                    // here. See `CoreSpvLauncher.peerOverride`
                                    // for the devnet branch.

                                    // The old network's SPV stops first. An
                                    // incomplete stop can leave the old run loop
                                    // parked; the app then stays on this network,
                                    // so picking again retries the stop. The new
                                    // network is published only with its SDK, once
                                    // the manager has moved onto that SDK; if the
                                    // build or the move fails, the app stays on
                                    // this network with its SDK and manager.
                                    // TODO(platform-wallet): Once
                                    // PlatformWalletManager supports network
                                    // switching cleanly, call into it here.
                                    let outcome = await rebuildSdk(
                                        on: network,
                                        switchingTo: newNetwork,
                                        failurePrefix: "Failed to stop SPV, staying on \(network.displayName)",
                                        prepare: {
                                            if newNetwork != .regtest && appState.useDockerSetup {
                                                appState.useDockerSetup = false
                                                disabledDocker = true
                                            }
                                        },
                                        rollBack: {
                                            if disabledDocker { appState.useDockerSetup = true }
                                        },
                                        beforePublish: {
                                            platformBalanceSyncService.reset()
                                            shieldedService.reset()
                                            devnetRebuildPending = false
                                            devnetSettingsNeeded = false
                                            if newNetwork == .devnet {
                                                // The new SDK was built from the
                                                // devnet fields as they are now.
                                                devnetQuorumURLSnapshot = devnetQuorumURL
                                                devnetNameSnapshot = devnetName
                                            }
                                        }
                                    )
                                    if newNetwork == .devnet && outcome == .failed {
                                        devnetSettingsNeeded = true
                                    }
                                }
                            }
                        }
                    )) {
                        ForEach(Network.allCases, id: \.self) { network in
                            Text(network.displayName).tag(network)
                        }
                    }
                    // Disable + footer driven by the in-flight gate;
                    // wrapped in a sub-view so the
                    // `RegistrationCoordinator`'s `@Published`
                    // mutations are observed reactively (a plain
                    // `walletManager.registrationCoordinator.hasInFlightRegistrations`
                    // read here wouldn't subscribe — the env object
                    // is `walletManager`, not the coordinator).
                    .pickerStyle(SegmentedPickerStyle())
                    .modifier(
                        NetworkPickerInFlightGate(
                            registrations: walletManager.registrationCoordinator,
                            topUps: walletManager.identityTopUpCoordinator,
                            isSwitching: appState.isRebuildingSdk
                        )
                    )

                    NetworkInFlightFooter(
                        registrations: walletManager.registrationCoordinator,
                        topUps: walletManager.identityTopUpCoordinator
                    )

                    if appState.currentNetwork == .regtest && !devnetSettingsNeeded {
                        Toggle("Use Docker Setup", isOn: Binding(
                            get: { appState.useDockerSetup },
                            set: { useDocker in
                                guard useDocker != appState.useDockerSetup else { return }
                                // Docker changes the SDK's endpoints and the
                                // SPV peers. The setting is written only after
                                // SPV has stopped, so a running client never
                                // disagrees with it; a failed stop leaves it
                                // unchanged. A refused rebuild changes nothing.
                                let network = appState.currentNetwork
                                Task {
                                    var previous = appState.useDockerSetup
                                    _ = await rebuildSdk(
                                        on: network,
                                        failurePrefix: "Failed to stop SPV, so the Docker setting was not changed",
                                        prepare: {
                                            previous = appState.useDockerSetup
                                            appState.useDockerSetup = useDocker
                                        },
                                        rollBack: { appState.useDockerSetup = previous }
                                    )
                                }
                            }
                        ))
                            // A rebuild keeps this section on screen until it
                            // publishes; the toggle stays off-limits until then.
                            .disabled(appState.isRebuildingSdk)
                            .help("Connect to local dashmate Docker network. Stops SPV; restart it from the Wallet tab.")

                        if appState.useDockerSetup {
                            TextField("Faucet RPC Password", text: $faucetPassword)
                                .font(.system(.body, design: .monospaced))
                                .textInputAutocapitalization(.never)
                                .autocorrectionDisabled()
                                .onChange(of: faucetPassword) { _, newValue in
                                    UserDefaults.standard.set(newValue, forKey: "faucetRPCPassword")
                                }
                                // Debounce keystrokes via `.task(id:)`: every
                                // edit cancels the prior task (the sleep
                                // throws `CancellationError`), so validation
                                // only fires when the user pauses for 0.5s.
                                .task(id: faucetPassword) {
                                    do {
                                        try await Task.sleep(nanoseconds: 500_000_000)
                                    } catch {
                                        return
                                    }
                                    await validateFaucetPassword(faucetPassword)
                                }

                            if let label = faucetValidation.label,
                               let icon = faucetValidation.systemImage {
                                HStack(spacing: 6) {
                                    if faucetValidation == .checking {
                                        ProgressView()
                                            .scaleEffect(0.7)
                                    } else {
                                        Image(systemName: icon)
                                            .foregroundColor(faucetValidation.color)
                                    }
                                    Text(label)
                                        .font(.caption)
                                        .foregroundColor(faucetValidation.color)
                                    Spacer()
                                }
                            }
                        }
                    } else if appState.currentNetwork == .devnet || devnetSettingsNeeded {
                        // Devnet UX: a single user input — the quorum
                        // list service URL. SPV peers and DAPI nodes
                        // are both derived from `{quorumURL}/masternodes`
                        // at SDK build / SPV start time. Each
                        // masternode entry carries the ip + Core P2P
                        // port (SPV) and platformHTTPPort (DAPI), so
                        // we never have to guess. Self-healing on
                        // node churn — the list re-fetches on every
                        // network switch / launch.
                        VStack(alignment: .leading, spacing: 6) {
                            if appState.currentNetwork != .devnet {
                                Text("Switching to Devnet failed. Fix these settings, then pick Devnet again.")
                                    .font(.caption)
                                    .foregroundColor(.orange)
                            }
                            Text("Quorum URL")
                                .font(.caption)
                                .foregroundColor(.secondary)
                            TextField(
                                "http://<host>:8080  (quorum-list-server)",
                                text: $devnetQuorumURL
                            )
                            .font(.system(.body, design: .monospaced))
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()
                            .keyboardType(.URL)

                            Text("Required, alongside Devnet Name. SPV Peers + DAPI nodes are auto-discovered from {Quorum URL}/masternodes. The SDK rebuilds automatically when you leave Options.")
                                .font(.caption2)
                                .foregroundColor(.secondary)

                            Text("Devnet Name")
                                .font(.caption)
                                .foregroundColor(.secondary)
                                .padding(.top, 8)
                            TextField(
                                "e.g. paloma  (matches dashd -devnet=<name>)",
                                text: $devnetName
                            )
                            .font(.system(.body, design: .monospaced))
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()

                            Text("Required to start SPV on devnet. The name is embedded in the SPV user agent (`devnet.devnet-<name>`) so Dash Core devnet peers accept the handshake. Applies on the next SPV start.")
                                .font(.caption2)
                                .foregroundColor(.secondary)
                        }
                        .padding(.top, 4)
                        .onAppear {
                            devnetQuorumURLSnapshot = devnetQuorumURL
                            devnetNameSnapshot = devnetName
                        }
                        .onDisappear {
                            // Rebuild the SDK once on close if either
                            // devnet field actually changed. Avoids
                            // per-keystroke churn (TextField onChange
                            // would fire every character) while still
                            // saving the user from having to manually
                            // bounce to testnet and back to pick up
                            // edits.
                            let quorumChanged = devnetQuorumURLSnapshot != devnetQuorumURL
                            let nameChanged = devnetNameSnapshot != devnetName
                            devnetQuorumURLSnapshot = nil
                            devnetNameSnapshot = nil
                            devnetSettingsNeeded = false
                            guard quorumChanged || nameChanged || devnetRebuildPending else { return }
                            guard appState.currentNetwork == .devnet else { return }
                            devnetRebuildPending = false
                            Task {
                                let outcome = await rebuildSdk(
                                    on: .devnet,
                                    failurePrefix: "Failed to stop SPV, so the devnet settings were not applied"
                                )
                                // Another rebuild running, a network switch
                                // included, may fail and leave the app on
                                // devnet: keep the edits pending for the next
                                // close, as after a failed rebuild. A refusal
                                // for a funding in progress is kept pending
                                // the same way.
                                if outcome == .busy || outcome == .fundingInFlight
                                    || outcome == .stopFailed || outcome == .failed {
                                    devnetRebuildPending = true
                                }
                            }
                        }
                    } else {
                        Toggle("Use Custom SPV Peers", isOn: $customSpvPeersEnabled)
                            // Its peer seed is network-specific, and during a
                            // switch `currentNetwork` is still the old one.
                            .disabled(appState.isRebuildingSdk)
                            .onChange(of: customSpvPeersEnabled) { _, isOn in
                                // When enabling, seed the peers field with
                                // the network's localhost default if the
                                // user hasn't entered anything (or has the
                                // legacy port-less "127.0.0.1" the FFI
                                // would otherwise drop).
                                if isOn && (customSpvPeers.isEmpty || !customSpvPeers.contains(":")) {
                                    customSpvPeers = defaultSpvPeers(for: appState.currentNetwork)
                                }
                                // Stop SPV, cancelling any in-flight start (it
                                // captured the pre-toggle peer config), so the
                                // next start picks up the new peers in
                                // CoreContentView.
                                Task {
                                    _ = await stopSpvForReconfiguration(
                                        failurePrefix: "Failed to stop SPV, so the new peer setting is not applied yet")
                                }
                            }
                            .help("Connect Core SPV to specific peers (e.g. a local rust-dashcore) instead of the public seed nodes. Restart SPV from the Wallet tab to apply.")

                        if customSpvPeersEnabled {
                            TextField(defaultSpvPeers(for: appState.currentNetwork), text: $customSpvPeers)
                                .font(.system(.body, design: .monospaced))
                                .textInputAutocapitalization(.never)
                                .autocorrectionDisabled()
                        }
                    }

                    VStack(alignment: .leading, spacing: 4) {
                        Text("Quorum Source")
                        Picker("Quorum Source", selection: $appState.quorumMode) {
                            ForEach(AppState.QuorumMode.allCases) { mode in
                                Text(mode.label).tag(mode)
                            }
                        }
                        .pickerStyle(.segmented)
                    }
                    .help("Which quorum public-key source to use for Platform proof verification, applied live. Auto: SPV once its masternode list is synced, trusted before that and for any key SPV cannot serve; losing the SPV peers falls back to trusted. SPV: force SPV now (proofs fail closed whenever SPV is not synced; no trusted fallback). Trusted: force the trusted HTTP quorum service. The Proof Quorum Source below shows the source asked first.")

                    HStack {
                        Text("Proof Quorum Source")
                        Spacer()
                        switch appState.quorumSource {
                        case .spv:
                            Label("SPV", systemImage: "checkmark.shield.fill")
                                .foregroundColor(.green)
                                .font(.caption.weight(.semibold))
                        case .trusted:
                            Label("Trusted (HTTP)", systemImage: "network")
                                .foregroundColor(.orange)
                                .font(.caption.weight(.semibold))
                        case .custom:
                            Label("Custom", systemImage: "questionmark.circle")
                                .foregroundColor(.secondary)
                                .font(.caption.weight(.semibold))
                        }
                    }
                    .help("Which quorum public-key source the SDK asks first to verify Platform proofs. In Auto it switches to SPV once the masternode list has synced (start SPV sync from the Sync tab); keys SPV cannot serve still come from the trusted service.")

                    HStack {
                        Text("Network Status")
                        Spacer()
                        if appState.isRebuildingSdk {
                            HStack(spacing: 4) {
                                ProgressView()
                                    .scaleEffect(0.8)
                                Text("Switching...")
                                    .font(.caption)
                                    .foregroundColor(.secondary)
                            }
                        } else if appState.sdk != nil {
                            Label("Connected", systemImage: "checkmark.circle.fill")
                                .font(.caption)
                                .foregroundColor(.green)
                        } else {
                            Label("Disconnected", systemImage: "xmark.circle.fill")
                                .font(.caption)
                                .foregroundColor(.red)
                        }
                    }

                }

                Section("Data") {
                    NavigationLink(destination: StorageExplorerView()) {
                        Label("Storage Explorer", systemImage: "cylinder.split.1x2")
                    }

                    NavigationLink(destination: KeychainExplorerView()) {
                        Label("Keychain Explorer", systemImage: "key.viewfinder")
                    }

                    NavigationLink(destination: WalletMemoryExplorerView()) {
                        Label("Wallet Memory Explorer", systemImage: "memorychip")
                    }

                    NavigationLink(destination: BannedAddressesView()) {
                        Label("Banned Addresses", systemImage: "nosign")
                    }

                    Button(action: { showingDataManagement = true }) {
                        Label("Manage Local Data", systemImage: "internaldrive")
                    }

                    if let stats = appState.dataStatistics {
                        VStack(alignment: .leading, spacing: 8) {
                            Text("Storage Statistics")
                                .font(.caption)
                                .foregroundColor(.secondary)
                            HStack {
                                Text("Identities:")
                                Spacer()
                                Text("\(stats.identities)")
                            }
                            .font(.caption)
                            HStack {
                                Text("Documents:")
                                Spacer()
                                Text("\(stats.documents)")
                            }
                            .font(.caption)
                            HStack {
                                Text("Contracts:")
                                Spacer()
                                Text("\(stats.contracts)")
                            }
                            .font(.caption)
                            HStack {
                                Text("Token Balances:")
                                Spacer()
                                Text("\(stats.tokenBalances)")
                            }
                            .font(.caption)
                        }
                        .padding(.vertical, 4)
                    }
                }

                Section("Developer") {
                    NavigationLink(destination: SignedPaymentView()) {
                        Label("Signed Payment", systemImage: "signature")
                    }
                    .accessibilityIdentifier("settings.signedPaymentLink")
                }

                Section("Diagnostics") {
                    Button(action: exportLogs) {
                        HStack {
                            Label("Export Logs", systemImage: "square.and.arrow.up")
                            Spacer()
                            if isExportingLogs {
                                ProgressView()
                                    .scaleEffect(0.8)
                            }
                        }
                    }
                    .disabled(isExportingLogs)

                    Text("Bundles the SDK logs from this launch and the two before it (a crashed run is usually the previous session) into a zip you can AirDrop, mail, or save to Files.")
                        .font(.caption)
                        .foregroundColor(.secondary)
                }

                Section(header: Text("Platform")) {
                    // Contracts moved here from its own root tab. Pushed
                    // without its own NavigationStack so it attaches to
                    // this Settings stack (native back button), matching
                    // the other rows in this screen.
                    NavigationLink(
                        destination: ContractsTabView(
                            network: appState.currentNetwork,
                            embedsOwnNavigationStack: false
                        )
                    ) {
                        Label("Contracts", systemImage: "doc.text")
                    }

                    NavigationLink(destination: PlatformQueriesView()) {
                        Label("Queries", systemImage: "magnifyingglass")
                    }

                    NavigationLink(destination: PlatformStateTransitionsView()) {
                        Label("State Transitions", systemImage: "arrow.up.arrow.down")
                    }

                    HStack {
                        Text("SDK Initialized")
                        Spacer()
                        Image(systemName: appState.sdk != nil ? "checkmark.circle.fill" : "xmark.circle.fill")
                            .foregroundColor(appState.sdk != nil ? .green : .red)
                    }

                    if let status = sdkStatus {
                        HStack {
                            Text("Version")
                            Spacer()
                            Text(status.version)
                                .foregroundColor(.secondary)
                        }

                        HStack {
                            Text("Network")
                            Spacer()
                            Text(status.network.capitalized)
                                .foregroundColor(.secondary)
                        }

                        HStack {
                            Text("Mode")
                            Spacer()
                            Text(status.mode.uppercased())
                                .foregroundColor(status.mode == "trusted" ? .blue : .orange)
                        }

                        HStack {
                            Text("Trusted Quorums Cached")
                            Spacer()
                            Text("\(status.quorumCount)")
                                .foregroundColor(status.quorumCount > 0 ? .green : .red)
                        }
                    }

                    Button(action: loadSDKStatus) {
                        HStack {
                            Label("Refresh SDK Status", systemImage: "arrow.clockwise")
                            Spacer()
                            if isLoadingStatus {
                                ProgressView()
                                    .scaleEffect(0.8)
                            }
                        }
                    }
                    .disabled(isLoadingStatus)
                }

                Section("About") {
                    Button(action: { showingAbout = true }) {
                        HStack {
                            Text("About Dash SDK Example")
                            Spacer()
                            Image(systemName: "chevron.right")
                                .font(.caption)
                                .foregroundColor(.secondary)
                        }
                    }

                    HStack {
                        Text("SDK Version")
                        Spacer()
                        Text("1.0.0")
                            .foregroundColor(.secondary)
                    }

                    HStack {
                        Text("App Version")
                        Spacer()
                        Text("1.0.0")
                            .foregroundColor(.secondary)
                    }
                }
            }
            .navigationTitle("Options")
            .task {
                await loadDataStatistics()
                loadSDKStatus()
            }
            .sheet(isPresented: $showingDataManagement) {
                DataManagementView()
                    .environmentObject(appState)
            }
            .sheet(isPresented: $showingAbout) {
                AboutView()
            }
            .sheet(item: $exportedLogs) { archive in
                ShareSheet(items: [archive.url])
            }
            .alert(
                "Log Export Failed",
                isPresented: Binding(
                    get: { logExportError != nil },
                    set: { if !$0 { logExportError = nil } }
                )
            ) {
                Button("OK", role: .cancel) { logExportError = nil }
            } message: {
                Text(logExportError ?? "")
            }
        }
    }

    /// Rebuild the SDK for `newNetwork` (by default `network`, the network the
    /// flow started on), move the wallet manager onto it, then publish the
    /// SDK and its network, through `AppState.rebuildSdk`: `.busy`, with
    /// nothing done, while another rebuild runs from any window, and
    /// `.fundingInFlight`, with nothing done and the reason shown, while
    /// the active manager runs a funding, an identity registration or an
    /// identity top-up. See
    /// `rebuildSdkAndMoveWalletManager` for the order and the rollback:
    /// `prepare` writes the settings the build reads, `rollBack` restores them
    /// if the build or the move fails, and `beforePublish` runs just before a
    /// successful publish.
    @MainActor
    private func rebuildSdk(
        on network: Network,
        switchingTo newNetwork: Network? = nil,
        failurePrefix: String,
        prepare: @MainActor () -> Void = {},
        rollBack: @MainActor () -> Void = {},
        beforePublish: @MainActor () -> Void = {}
    ) async -> SdkRebuildOutcome {
        let outcome = await appState.rebuildSdk(
            from: network,
            to: newNetwork ?? network,
            fundingInFlight: {
                walletManager.shieldedFundFromAssetLockCoordinator.hasInFlightFundings
                    || walletManager.addressFundFromAssetLockCoordinator.hasInFlightFundings
                    || walletManager.registrationCoordinator.hasInFlightRegistrations
                    || walletManager.identityTopUpCoordinator.hasInFlightTopUps
            },
            stopSpv: { await stopSpvForReconfiguration(failurePrefix: failurePrefix) },
            prepare: prepare,
            activateManager: { (target: Network, sdk: SDK) async -> Bool in
                do {
                    try await walletManagerStore.activate(network: target, sdk: sdk)
                    return true
                } catch {
                    SDKLogger.event(
                        "manager_activation_failed",
                        category: .lifecycle,
                        severity: .error,
                        fields: ["network": .publicText(target.displayName)],
                        error: error
                    )
                    appState.showError(
                        message: "The wallet manager could not move to the new \(target.displayName) SDK, so the app stays on its current SDK. SPV stays stopped until you restart it from the Wallet tab. \(error.localizedDescription)"
                    )
                    return false
                }
            },
            rollBack: rollBack,
            beforePublish: beforePublish
        )
        if outcome == .fundingInFlight {
            // Nothing ran, so every caller is left as it was; only the
            // reason is shown here, once for all of them.
            appState.showError(
                message: "The change was not applied because a funding (shield, top-up or identity registration) is in progress. Try again after it finishes."
            )
        }
        return outcome
    }

    /// Stop the active manager's SPV before a flow replaces or reconfigures
    /// it, cancelling any in-flight start first
    /// (`WalletManagerStore.stopSpvForReconfiguration`). Returns false, after
    /// showing `failurePrefix` with the error, only when the stop may have
    /// left the old run loop behind. A manager that is not configured, or
    /// whose shutdown has begun, throws `invalidHandle`: it has nothing to
    /// stop, so the flow goes ahead.
    private func stopSpvForReconfiguration(failurePrefix: String) async -> Bool {
        do {
            try await walletManagerStore.stopSpvForReconfiguration()
            return true
        } catch {
            if case PlatformWalletError.invalidHandle = error { return true }
            appState.showError(message: "\(failurePrefix): \(error.localizedDescription)")
            return false
        }
    }

    /// Zip the most recent SDK log sessions and hand the archive to a
    /// share sheet. The staging + compression is file I/O, so it runs
    /// detached; only the resulting URL (or error) comes back to the
    /// main actor.
    private func exportLogs() {
        isExportingLogs = true
        let network = appState.currentNetwork.displayName
        let bundle = Bundle.main
        let short = bundle.infoDictionary?["CFBundleShortVersionString"] as? String ?? "?"
        let build = bundle.infoDictionary?["CFBundleVersion"] as? String ?? "?"
        let appVersion = "\(short) (\(build))"
        // Authoritative record of which directory this run is
        // writing to — timestamp sorting alone can be fooled by a
        // clock rollback or a stale future-dated directory.
        let currentSession = LoggingPreferences.currentSessionDirectory

        Task.detached(priority: .userInitiated) {
            let result: Result<URL, Error> = Result {
                try LogExporter.export(
                    network: network,
                    appVersion: appVersion,
                    currentSession: currentSession
                )
            }
            await MainActor.run {
                isExportingLogs = false
                switch result {
                case .success(let url):
                    exportedLogs = ExportedLogsArchive(url: url)
                case .failure(let error):
                    logExportError = error.localizedDescription
                }
            }
        }
    }

    private func loadDataStatistics() async {
        if let stats = await appState.getDataStatistics() {
            await MainActor.run {
                appState.dataStatistics = stats
            }
        }
    }

    /// Validate `password` against the dashmate-managed Core RPC.
    ///
    /// Issues a single `getblockcount` JSON-RPC call to
    /// `http://127.0.0.1:<faucetRPCPort>/` with HTTP basic auth and
    /// classifies the response into the `FaucetValidationStatus`
    /// the UI renders. Empty password short-circuits to `.idle` so
    /// the inline status row stays hidden until the user types.
    ///
    /// Called from the password field's `.task(id: faucetPassword)`,
    /// which already provides the 0.5s debounce — repeat keystrokes
    /// auto-cancel the in-flight task before it gets here.
    @MainActor
    private func validateFaucetPassword(_ password: String) async {
        guard !password.isEmpty else {
            faucetValidation = .idle
            return
        }
        faucetValidation = .checking

        let rpcPort = UserDefaults.standard.string(forKey: "faucetRPCPort") ?? "20302"
        let rpcUser = UserDefaults.standard.string(forKey: "faucetRPCUser") ?? "dashmate"

        guard let url = URL(string: "http://127.0.0.1:\(rpcPort)/") else {
            faucetValidation = .unreachable("invalid URL")
            return
        }

        let body: [String: Any] = [
            "jsonrpc": "1.0",
            "id": "validate",
            "method": "getblockcount",
            "params": []
        ]
        guard let jsonData = try? JSONSerialization.data(withJSONObject: body) else {
            faucetValidation = .unreachable("encode failed")
            return
        }

        var request = URLRequest(url: url)
        request.httpMethod = "POST"
        request.httpBody = jsonData
        request.setValue("text/plain", forHTTPHeaderField: "Content-Type")
        // Short timeout — Docker not running surfaces as a fast
        // failure rather than a hung "Checking…" spinner.
        request.timeoutInterval = 3

        let credentials = "\(rpcUser):\(password)"
        if let credData = credentials.data(using: .utf8) {
            request.setValue(
                "Basic \(credData.base64EncodedString())",
                forHTTPHeaderField: "Authorization"
            )
        }

        do {
            let (_, response) = try await URLSession.shared.data(for: request)
            // Bail if the user kept typing while we were waiting on
            // the network — the next `.task(id:)` invocation will
            // re-classify with the fresh value.
            guard !Task.isCancelled else { return }
            guard let http = response as? HTTPURLResponse else {
                faucetValidation = .unreachable("invalid response")
                return
            }
            switch http.statusCode {
            case 200:
                faucetValidation = .valid
            case 401, 403:
                faucetValidation = .invalid
            default:
                faucetValidation = .unreachable("HTTP \(http.statusCode)")
            }
        } catch is CancellationError {
            // Superseded by a fresher keystroke; the new task will
            // produce the next status.
            return
        } catch {
            faucetValidation = .unreachable(error.localizedDescription)
        }
    }

    /// Fetch the SDK version / network / mode / quorum count for
    /// display in the Platform section. Called once on appear and
    /// on demand via the refresh button.
    private func loadSDKStatus() {
        guard let sdk = appState.sdk else { return }

        isLoadingStatus = true

        Task {
            do {
                let status: SwiftDashSDK.SDKStatus = try sdk.getStatus()
                await MainActor.run {
                    self.sdkStatus = status
                    self.isLoadingStatus = false
                }
            } catch {
                print("Failed to get SDK status: \(error)")
                await MainActor.run {
                    self.isLoadingStatus = false
                }
            }
        }
    }
}

/// `Identifiable` wrapper so the exported zip can drive
/// `.sheet(item:)` — presenting keyed on the value (not a separate
/// bool) means the sheet can never race ahead of the URL being set.
private struct ExportedLogsArchive: Identifiable {
    let url: URL
    var id: URL { url }
}

struct DataManagementView: View {
    @EnvironmentObject var appState: AppState
    @Environment(\.dismiss) var dismiss
    @State private var showingClearConfirmation = false

    var body: some View {
        NavigationStack {
            Form {
                Section("Clear Data by Type") {
                    Button(role: .destructive, action: {
                        // Clear identities
                    }) {
                        Label("Clear All Identities", systemImage: "person.crop.circle.badge.xmark")
                    }

                    Button(role: .destructive, action: {
                        // Clear documents
                    }) {
                        Label("Clear All Documents", systemImage: "doc.badge.xmark")
                    }

                    Button(role: .destructive, action: {
                        // Clear contracts
                    }) {
                        Label("Clear All Contracts", systemImage: "doc.plaintext.badge.xmark")
                    }
                }

                Section("Clear All Data") {
                    Button(role: .destructive, action: {
                        showingClearConfirmation = true
                    }) {
                        Label("Clear All Data", systemImage: "trash")
                            .foregroundColor(.red)
                    }
                }

                Section {
                    Text("Warning: Clearing data will remove all locally stored information for the current network. This action cannot be undone.")
                        .font(.caption)
                        .foregroundColor(.secondary)
                }
            }
            .navigationTitle("Manage Data")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .navigationBarTrailing) {
                    Button("Done") {
                        dismiss()
                    }
                }
            }
            .alert("Clear All Data?", isPresented: $showingClearConfirmation) {
                Button("Cancel", role: .cancel) { }
                Button("Clear", role: .destructive) {
                    // Implement clear all data
                }
            } message: {
                Text("This will permanently delete all data for the \(appState.currentNetwork.displayName) network. This action cannot be undone.")
            }
        }
    }
}

struct AboutView: View {
    @Environment(\.dismiss) var dismiss

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(spacing: 20) {
                    Image(systemName: "app.fill")
                        .font(.system(size: 80))
                        .foregroundColor(.blue)

                    Text("Dash SDK Example")
                        .font(.title)
                        .fontWeight(.bold)

                    Text("A demonstration app showcasing the capabilities of the Dash Platform SDK for iOS.")
                        .multilineTextAlignment(.center)
                        .padding(.horizontal)

                    VStack(alignment: .leading, spacing: 16) {
                        FeatureRow(
                            icon: "person.3.fill",
                            title: "Identity Management",
                            description: "Create and manage Dash Platform identities"
                        )

                        FeatureRow(
                            icon: "doc.text.fill",
                            title: "Document Storage",
                            description: "Store and retrieve documents on the platform"
                        )

                        FeatureRow(
                            icon: "dollarsign.circle.fill",
                            title: "Token Support",
                            description: "Manage tokens and token balances"
                        )

                        FeatureRow(
                            icon: "network",
                            title: "Multi-Network",
                            description: "Switch between mainnet, testnet, and devnet"
                        )
                    }
                    .padding()

                    Link("Learn More", destination: URL(string: "https://www.dash.org/platform/")!)
                        .buttonStyle(.borderedProminent)
                }
                .padding()
            }
            .navigationTitle("About")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .navigationBarTrailing) {
                    Button("Done") {
                        dismiss()
                    }
                }
            }
        }
    }
}

struct FeatureRow: View {
    let icon: String
    let title: String
    let description: String

    var body: some View {
        HStack(alignment: .top, spacing: 16) {
            Image(systemName: icon)
                .font(.title2)
                .foregroundColor(.blue)
                .frame(width: 40)

            VStack(alignment: .leading, spacing: 4) {
                Text(title)
                    .font(.headline)
                Text(description)
                    .font(.caption)
                    .foregroundColor(.secondary)
            }

            Spacer()
        }
    }
}

/// ViewModifier wrapper that observes the `RegistrationCoordinator` and the
/// `IdentityTopUpCoordinator` so the picker's `.disabled(_:)` state
/// updates reactively when registrations or top-ups start or finish. A
/// direct read of `hasInFlightRegistrations` from the parent
/// view's `body` would not subscribe to the coordinators'
/// `@Published` changes — the env object is the wallet manager, not
/// the coordinators hung off it.
private struct NetworkPickerInFlightGate: ViewModifier {
    @ObservedObject var registrations: RegistrationCoordinator
    @ObservedObject var topUps: IdentityTopUpCoordinator
    let isSwitching: Bool

    func body(content: Content) -> some View {
        content.disabled(isSwitching || registrations.hasInFlightRegistrations || topUps.hasInFlightTopUps)
    }
}

/// Inline footer telling the user why the network picker is grayed
/// out. Visible only while at least one registration or top-up is in
/// flight; observes the coordinators the same way
/// `NetworkPickerInFlightGate` does so the footer disappears the moment
/// the last one terminates.
private struct NetworkInFlightFooter: View {
    @ObservedObject var registrations: RegistrationCoordinator
    @ObservedObject var topUps: IdentityTopUpCoordinator

    var body: some View {
        if registrations.hasInFlightRegistrations || topUps.hasInFlightTopUps {
            Text(
                "Network switching is disabled while an identity "
                + "registration or top-up is in flight."
            )
            .font(.caption2)
            .foregroundColor(.orange)
        }
    }
}
